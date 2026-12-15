use std::fs;
use std::path::{Path, PathBuf};
use std::process::Command;
use std::thread;
use std::time::{Duration, Instant};

use anyhow::{bail, Context, Result};
use uuid::Uuid;

use crate::host;
use crate::paths::Paths;
use crate::podman::{containers_with_label, podman};
use crate::qmp::Qmp;
use crate::spec::write_spec;
use crate::vm::VmConfig;

/// Temporary local runtime image until the runtime manager exists.
pub const LOCAL_IMAGE: &str = "localhost/floatspace-runtime:0.1.0-latest";
pub const LABEL: &str = "floatspace.vm";

pub fn container_name(uuid: Uuid) -> String {
    format!("floatspace-vm-{uuid}")
}

pub fn import_media(paths: &Paths, src: &Path) -> Result<PathBuf> {
    let name = src.file_name().context("media path has no file name")?;
    let dir = paths.data.join("media");
    fs::create_dir_all(&dir)?;
    let dest = dir.join(name);
    let same =
        fs::metadata(&dest).is_ok_and(|d| fs::metadata(src).is_ok_and(|s| d.len() == s.len()));
    if same {
        return Ok(dest);
    }
    let status = Command::new("cp")
        .args(["--reflink=auto", "--"])
        .arg(src)
        .arg(&dest)
        .status()
        .context("cp media")?;
    if !status.success() {
        bail!("cp {} failed: {status}", src.display());
    }
    Ok(dest)
}

fn add(a: &mut Vec<String>, xs: &[&str]) {
    a.extend(xs.iter().copied().map(str::to_owned));
}

#[rustfmt::skip]
pub fn podman_run_args(
    vm: &VmConfig, vm_dir: &Path, run_dir: &Path, media: &[PathBuf],
    image: &str, udmabuf: bool, render_node: &str,
) -> Vec<String> {
    let name = container_name(vm.uuid);
    let label = format!("{LABEL}={}", vm.uuid);
    let vm_mount = format!("{}:/vm:Z", vm_dir.display());
    let run_mount = format!("{}:/run/rt:Z", run_dir.display());
    let mut a = Vec::new();
    add(&mut a, &["run", "-d", "--name", &name, "--label", &label]);
    add(&mut a, &["--userns=keep-id", "--group-add", "keep-groups"]);
    add(&mut a, &["--cap-drop=all", "--security-opt", "no-new-privileges"]);
    // `podman stop` (e.g. at host shutdown) sends SIGTERM; rt then asks Windows to shut down, which
    // can take over a minute when the guest was idle. Podman's default would kill it after 10 s.
    add(&mut a, &["--stop-timeout", "200"]);
    add(&mut a, &["--device", "/dev/kvm", "--device", render_node]);
    if udmabuf {
        add(&mut a, &["--device", "/dev/udmabuf"]);
    }
    add(&mut a, &["-v", &vm_mount, "-v", &run_mount]);
    for (i, m) in media.iter().enumerate() {
        add(&mut a, &["-v", &format!("{}:/media/{i}:ro,z", m.display())]);
    }
    add(&mut a, &[image, "run", "--vm", "/vm/vm.json"]);
    a
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum VmState {
    Stopped,
    Starting,
    Running,
    Paused,
    ShuttingDown,
    NotResponding,
}

fn container_state(uuid: Uuid) -> Option<String> {
    let id = uuid.to_string();
    containers_with_label(LABEL)
        .ok()?
        .into_iter()
        .find(|c| c.labels.as_ref().is_some_and(|l| l.get(LABEL) == Some(&id)))
        .map(|c| c.state)
}

fn qmp_sock(paths: &Paths, vm: &VmConfig) -> PathBuf {
    paths.vm_run_dir(vm.uuid).join("qmp.sock")
}

pub fn start(paths: &Paths, vm: &VmConfig, image: &str) -> Result<()> {
    if container_state(vm.uuid).as_deref() == Some("running") {
        bail!("VM {} already running", vm.uuid);
    }
    let report = host::report();
    #[rustfmt::skip]
    let node = report.render_nodes.iter().find(|n| n.accessible && n.vendor == "amd")
        .or_else(|| report.render_nodes.iter().find(|n| n.accessible))
        .context("no accessible render node")?;
    let vm_dir = paths.vm_dir(vm.uuid);
    let run_dir = paths.vm_run_dir(vm.uuid);
    write_spec(paths, vm, &node.path)?;
    for d in ["disks", "firmware", "tpm", "logs"] {
        fs::create_dir_all(vm_dir.join(d))?;
    }
    fs::create_dir_all(&run_dir)?;
    if !vm_dir.join("disks/os.qcow2").exists() {
        let mount = format!("{}:/vm:Z", vm_dir.display());
        let size = format!("{}G", vm.disk_gib);
        #[rustfmt::skip]
        let out = podman(&[
            "run", "--rm", "--userns=keep-id", "-v", &mount, image,
            "disk", "create", "--path", "/vm/disks/os.qcow2", "--size", &size,
        ])?;
        let v: serde_json::Value = serde_json::from_str(&out).context("parse disk create")?;
        if v["ok"] != serde_json::Value::Bool(true) {
            bail!("disk create failed: {out}");
        }
    }
    if let Ok(entries) = fs::read_dir(&run_dir) {
        for p in entries.flatten().map(|e| e.path()) {
            if p.extension().is_some_and(|x| x == "sock") {
                let _ = fs::remove_file(p);
            }
        }
    }
    if container_state(vm.uuid).is_some() {
        podman(&["rm", "-i", &container_name(vm.uuid)])?;
    }
    #[rustfmt::skip]
    let media: Vec<PathBuf> = vm.isos.iter().map(|p| import_media(paths, p)).collect::<Result<_>>()?;
    #[rustfmt::skip]
    let args = podman_run_args(vm, &vm_dir, &run_dir, &media, image,
        Path::new("/dev/udmabuf").exists(), &node.path);
    podman(&args.iter().map(String::as_str).collect::<Vec<_>>())?;
    let deadline = Instant::now() + Duration::from_secs(30);
    loop {
        if Qmp::connect(&qmp_sock(paths, vm)).is_ok_and(|mut q| q.status().is_ok()) {
            return Ok(());
        }
        if Instant::now() >= deadline {
            bail!("QMP not ready after 30s");
        }
        thread::sleep(Duration::from_millis(200));
    }
}

pub fn state(paths: &Paths, vm: &VmConfig) -> VmState {
    if container_state(vm.uuid).as_deref() != Some("running") {
        return VmState::Stopped;
    }
    let status = Qmp::connect(&qmp_sock(paths, vm)).and_then(|mut q| q.status());
    match status.as_deref() {
        Ok("running") => VmState::Running,
        Ok("paused") => VmState::Paused,
        Ok("shutdown" | "down") => VmState::ShuttingDown,
        Ok(_) => VmState::Starting,
        Err(_) => VmState::NotResponding,
    }
}

/// Presses the ACPI power button. After a long idle period Windows ignores the press (tested:
/// 13 min idle, no shutdown within 300 s), so wake it with a Shift key press first; the shutdown
/// itself can then take over a minute.
pub fn shutdown(paths: &Paths, vm: &VmConfig) -> Result<()> {
    let mut qmp = Qmp::connect(&qmp_sock(paths, vm))?;
    qmp.wake()?;
    thread::sleep(Duration::from_secs(2));
    qmp.powerdown()
}

pub fn force_off(paths: &Paths, vm: &VmConfig) -> Result<()> {
    if Qmp::connect(&qmp_sock(paths, vm)).is_ok_and(|mut q| q.quit().is_ok()) {
        return Ok(());
    }
    podman(&["stop", "-t", "5", &container_name(vm.uuid)]).map(drop)
}

pub fn pause(paths: &Paths, vm: &VmConfig) -> Result<()> {
    Qmp::connect(&qmp_sock(paths, vm))?.pause()
}

pub fn resume(paths: &Paths, vm: &VmConfig) -> Result<()> {
    Qmp::connect(&qmp_sock(paths, vm))?.resume()
}

pub fn running_vms() -> Result<Vec<Uuid>> {
    Ok(containers_with_label(LABEL)?
        .into_iter()
        .filter(|c| c.state == "running")
        .filter_map(|c| c.labels?.get(LABEL).and_then(|v| Uuid::parse_str(v).ok()))
        .collect())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn golden_run_args() {
        let mut vm = VmConfig::new("Win11", "win11", None);
        vm.uuid = Uuid::parse_str("11111111-2222-3333-4444-555555555555").unwrap();
        #[rustfmt::skip]
        let expected = [
            "run", "-d", "--name", "floatspace-vm-11111111-2222-3333-4444-555555555555", "--label", "floatspace.vm=11111111-2222-3333-4444-555555555555", "--userns=keep-id", "--group-add", "keep-groups",
            "--cap-drop=all", "--security-opt", "no-new-privileges", "--stop-timeout", "200", "--device", "/dev/kvm", "--device", "/dev/dri/renderD128", "--device", "/dev/udmabuf",
            "-v", "/vms/u:/vm:Z", "-v", "/run/u:/run/rt:Z", "-v", "/data/media/win11.iso:/media/0:ro,z",
            LOCAL_IMAGE, "run", "--vm", "/vm/vm.json",
        ];
        #[rustfmt::skip]
        let args = podman_run_args(&vm, Path::new("/vms/u"), Path::new("/run/u"),
            &[PathBuf::from("/data/media/win11.iso")], LOCAL_IMAGE, true, "/dev/dri/renderD128");
        assert_eq!(args, expected.map(str::to_owned));
        #[rustfmt::skip]
        let off = podman_run_args(&vm, Path::new("/v"), Path::new("/r"), &[], "img", false, "/dev/dri/renderD128");
        assert!(!off.iter().any(|a| a == "/dev/udmabuf"));
    }
}
