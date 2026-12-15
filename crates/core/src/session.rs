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

/// Development override for macOS VMs: `FLOATSPACE_MACOS_DEV_QEMU=<dir>` (a QEMU install tree from
/// `manager/dev/fork-broker`'s `stage`) is mounted over the image's `/opt/reims/qemu`.
fn dev_qemu() -> Option<PathBuf> {
    let dir = PathBuf::from(std::env::var_os("FLOATSPACE_MACOS_DEV_QEMU")?);
    if dir.join("bin/qemu-system-x86_64").is_file() {
        eprintln!("macOS VM uses the development QEMU from {}", dir.display());
        Some(dir)
    } else {
        eprintln!("FLOATSPACE_MACOS_DEV_QEMU={} has no bin/qemu-system-x86_64; using the image's", dir.display());
        None
    }
}

pub fn macos_podman_run_args(
    vm: &VmConfig,
    reims_home: &Path,
    run_dir: &Path,
    image: &str,
    udmabuf: bool,
    render_node: &str,
    dev_qemu: Option<&Path>,
) -> Vec<String> {
    let name = container_name(vm.uuid);
    let label = format!("{LABEL}={}", vm.uuid);
    let data_mount = format!("{}:/data:Z", reims_home.display());
    let run_mount = format!("{}:/run/fs:Z", run_dir.display());
    // Headless dma-buf frames are paced at this rate (our reims fork's `refresh-hz`, 1..=500).
    let refresh = vm.refresh_hz.clamp(1, 500).to_string();
    let script = concat!(
        "dbus-daemon --session --nofork --nopidfile --address=unix:path=/run/fs/dbus.sock &\n",
        "cmd=$(reims-ctl command --headless \"$1\") || exit 1\n",
        "cmd=$(printf \"%s\\n\" \"$cmd\" | sed -e \"s|^  -display none|  -display dbus,addr=unix:path=/run/fs/dbus.sock,gl=on,rendernode=$2 -qmp unix:/run/fs/qmp.sock,server=on,wait=off|\" -e \"s|reims-graphics-pci,|reims-graphics-pci,refresh-hz=$3,|\")\n",
        "printf \"%s\\n\" \"$cmd\" > /data/last-command.sh\n",
        "i=0; while [ ! -S /run/fs/dbus.sock ] && [ $i -lt 50 ]; do sleep 0.05; i=$((i + 1)); done\n",
        "exec /bin/sh -c \"$cmd\"",
    );
    let mut a = Vec::new();
    add(&mut a, &["run", "-d", "--name", &name, "--label", &label]);
    add(&mut a, &["--userns=keep-id", "--group-add", "keep-groups"]);
    add(
        &mut a,
        &["--cap-drop=all", "--security-opt", "no-new-privileges"],
    );
    add(&mut a, &["--stop-timeout", "110"]);
    add(&mut a, &["--device", "/dev/kvm", "--device", render_node]);
    if udmabuf {
        add(&mut a, &["--device", "/dev/udmabuf"]);
    }
    add(&mut a, &["-v", &data_mount, "-v", &run_mount]);
    if let Some(dir) = dev_qemu {
        // Development: QEMU + reims-vgpu from the fork broker's `stage` instead of the image's.
        add(&mut a, &["-v", &format!("{}:/opt/reims/qemu:ro,z", dir.display())]);
    }
    add(&mut a, &["-e", "HOME=/data", "-e", "XDG_DATA_HOME=/data"]);
    add(
        &mut a,
        &[
            "-e",
            "XDG_CONFIG_HOME=/data/config",
            "-e",
            "XDG_CACHE_HOME=/data/cache",
        ],
    );
    add(
        &mut a,
        &[
            "--entrypoint",
            "/bin/sh",
            image,
            "-c",
            script,
            "_",
            "vm",
            render_node,
            &refresh,
        ],
    );
    a
}

pub fn macos_shutdown_args(vm: &VmConfig) -> Vec<String> {
    vec![
        "exec".into(),
        container_name(vm.uuid),
        "reims-ctl".into(),
        "stop".into(),
        "vm".into(),
    ]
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

fn pick_render_node() -> Result<String> {
    let report = host::report();
    report
        .render_nodes
        .iter()
        .find(|n| n.accessible && n.vendor == "amd")
        .or_else(|| report.render_nodes.iter().find(|n| n.accessible))
        .map(|n| n.path.clone())
        .context("no accessible render node")
}

fn clean_stale_sockets(run_dir: &Path) {
    if let Ok(entries) = fs::read_dir(run_dir) {
        for p in entries.flatten().map(|e| e.path()) {
            if p.extension().is_some_and(|x| x == "sock") {
                let _ = fs::remove_file(p);
            }
        }
    }
}

fn wait_qmp_ready(paths: &Paths, vm: &VmConfig) -> Result<()> {
    let deadline = Instant::now() + Duration::from_secs(30);
    loop {
        if Qmp::connect(&qmp_sock(paths, vm)).is_ok_and(|mut q| q.status().is_ok()) {
            return Ok(());
        }
        if container_state(vm.uuid).as_deref() == Some("exited") {
            let logs =
                podman(&["logs", "--tail", "20", &container_name(vm.uuid)]).unwrap_or_default();
            bail!("VM exited during startup:\n{}", logs.trim());
        }
        if Instant::now() >= deadline {
            bail!("QMP not ready after 30s");
        }
        thread::sleep(Duration::from_millis(200));
    }
}

fn start_macos(paths: &Paths, vm: &VmConfig, render_node: &str) -> Result<()> {
    if !crate::macos::reims_vm_dir(paths, vm)
        .join("vm.toml")
        .is_file()
    {
        bail!("macOS VM has not been created yet");
    }
    let reims_home = crate::macos::reims_home(paths, vm);
    let run_dir = paths.vm_run_dir(vm.uuid);
    fs::create_dir_all(&reims_home)?;
    fs::create_dir_all(&run_dir)?;
    clean_stale_sockets(&run_dir);
    let _ = fs::remove_file(crate::macos::files_image_path(paths, vm));
    if container_state(vm.uuid).is_some() {
        podman(&["rm", "-i", &container_name(vm.uuid)])?;
    }
    let args = macos_podman_run_args(
        vm,
        &reims_home,
        &run_dir,
        crate::macos::IMAGE,
        Path::new("/dev/udmabuf").exists(),
        render_node,
        dev_qemu().as_deref(),
    );
    podman(&args.iter().map(String::as_str).collect::<Vec<_>>())?;
    wait_qmp_ready(paths, vm)
}

pub fn start(paths: &Paths, vm: &VmConfig, image: &str) -> Result<()> {
    if container_state(vm.uuid).as_deref() == Some("running") {
        bail!("VM {} already running", vm.uuid);
    }
    let render_node = pick_render_node()?;
    if vm.is_macos() {
        return start_macos(paths, vm, &render_node);
    }
    let vm_dir = paths.vm_dir(vm.uuid);
    let run_dir = paths.vm_run_dir(vm.uuid);
    write_spec(paths, vm, &render_node)?;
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
    clean_stale_sockets(&run_dir);
    if container_state(vm.uuid).is_some() {
        podman(&["rm", "-i", &container_name(vm.uuid)])?;
    }
    #[rustfmt::skip]
    let media: Vec<PathBuf> = vm.isos.iter().map(|p| import_media(paths, p)).collect::<Result<_>>()?;
    #[rustfmt::skip]
    let args = podman_run_args(vm, &vm_dir, &run_dir, &media, image,
        Path::new("/dev/udmabuf").exists(), &render_node);
    podman(&args.iter().map(String::as_str).collect::<Vec<_>>())?;
    wait_qmp_ready(paths, vm)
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

/// Presses the ACPI power button (Windows, after Shift-wake) or runs `reims-ctl stop vm` (macOS).
pub fn shutdown(paths: &Paths, vm: &VmConfig) -> Result<()> {
    if vm.is_macos() {
        let args = macos_shutdown_args(vm);
        return podman(&args.iter().map(String::as_str).collect::<Vec<_>>()).map(drop);
    }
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

    #[test]
    fn golden_macos_run_and_shutdown_args() {
        let mut vm = VmConfig::new("Mac", "macos-tahoe", None);
        vm.uuid = Uuid::parse_str("11111111-2222-3333-4444-555555555555").unwrap();
        assert!(vm.is_macos());
        let args = macos_podman_run_args(
            &vm,
            Path::new("/vms/u/reims"),
            Path::new("/run/u"),
            crate::macos::IMAGE,
            true,
            "/dev/dri/renderD128",
            None,
        );
        assert_eq!(
            args[0..4],
            [
                "run",
                "-d",
                "--name",
                "floatspace-vm-11111111-2222-3333-4444-555555555555"
            ]
        );
        assert!(args.windows(2).any(|w| w
            == [
                "--label",
                "floatspace.vm=11111111-2222-3333-4444-555555555555"
            ]));
        assert!(args.windows(2).any(|w| w == ["--stop-timeout", "110"]));
        assert!(args.windows(2).any(|w| w == ["--device", "/dev/udmabuf"]));
        assert!(args.windows(2).any(|w| w == ["-v", "/vms/u/reims:/data:Z"]));
        assert!(args.windows(2).any(|w| w == ["-v", "/run/u:/run/fs:Z"]));
        assert!(args.iter().any(|a| a.contains("dbus-daemon --session")));
        assert!(args
            .iter()
            .any(|a| a
                .contains("-display dbus,addr=unix:path=/run/fs/dbus.sock,gl=on,rendernode=$2")));
        assert!(args
            .iter()
            .any(|a| a.contains("-qmp unix:/run/fs/qmp.sock,server=on,wait=off")));
        assert_eq!(args[args.len() - 4..], ["_", "vm", "/dev/dri/renderD128", "60"]);

        let off = macos_podman_run_args(
            &vm,
            Path::new("/v/reims"),
            Path::new("/r"),
            "img",
            false,
            "/dev/dri/renderD128",
            Some(Path::new("/stage/qemu")),
        );
        assert!(!off.iter().any(|a| a == "/dev/udmabuf"));
        assert!(off.iter().any(|a| a == "/stage/qemu:/opt/reims/qemu:ro,z"));

        assert_eq!(
            macos_shutdown_args(&vm),
            [
                "exec",
                "floatspace-vm-11111111-2222-3333-4444-555555555555",
                "reims-ctl",
                "stop",
                "vm",
            ]
        );
    }
}
