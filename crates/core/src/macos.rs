//! macOS guests via reims-vgpu (steelbrain/reims-vgpu, its QEMU fork + our D-Bus display patches).
//!
//! The VM runs in the `IMAGE` container (rootless, same policy flags as Windows VMs) with QEMU's
//! D-Bus display on `vm_run_dir/dbus.sock` and QMP on `vm_run_dir/qmp.sock`, so the existing
//! display code attaches unchanged. Data lives in `vm_dir/reims` (reims-ctl's `$HOME`).
//!
//! Licensing: Apple's macOS licence only permits virtualisation on Apple hardware. Floatspace never
//! accepts a licence for the user and never downloads anything without an explicit user action.

use std::collections::HashSet;
use std::fs::{self, File, OpenOptions};
use std::io::{self, BufReader, Read, Write as _};
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::sync::mpsc;
use std::thread;
use std::time::{Duration, Instant};

use anyhow::{bail, Context, Result};
use fatfs::{FatType, FileSystem, FormatVolumeOptions, FsOptions};
use serde_json::json;

use crate::fsutil::write_atomic;
use crate::paths::Paths;
use crate::podman::podman;
use crate::qmp::Qmp;
use crate::session::{self, container_name, VmState};
use crate::vm::VmConfig;

/// Local image tag, built from `macos-image/` in this repository (never pulled or published).
pub const IMAGE: &str = "localhost/floatspace-macos:latest";

const REIMS_VM_NAME: &str = "vm";
const CONTAINER_VM_DIR: &str = "/data/reims-ctl/vms/vm";
const FILES_IMG_NAME: &str = "files.img";
const QMP_FILES_ID: &str = "fsfiles";
const FAT32_MAX_FILE: u64 = 1u64 << 32;
const FAT_OVERHEAD_BASE: u64 = 64 * 1024 * 1024;
const VOLUME_LABEL: [u8; 11] = *b"FLOATSPACE ";

const IMAGE_FILES: &[(&str, &str)] = &[
    (
        "Containerfile",
        include_str!("../../../macos-image/Containerfile"),
    ),
    (
        "patches/qemu/0001-ui-dbus-allow-anonymous-auth-on-peer-to-peer-D-Bus-s.patch",
        include_str!(
            "../../../macos-image/patches/qemu/0001-ui-dbus-allow-anonymous-auth-on-peer-to-peer-D-Bus-s.patch"
        ),
    ),
    (
        "patches/qemu/0002-ui-dbus-send-UpdateDMABUF-after-registering-a-listen.patch",
        include_str!(
            "../../../macos-image/patches/qemu/0002-ui-dbus-send-UpdateDMABUF-after-registering-a-listen.patch"
        ),
    ),
    (
        "patches/qemu/0003-ui-dbus-refresh-listeners-at-60-Hz.patch",
        include_str!(
            "../../../macos-image/patches/qemu/0003-ui-dbus-refresh-listeners-at-60-Hz.patch"
        ),
    ),
];

/// One installable macOS release.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct MacosVersion {
    /// `VmConfig::os` value, e.g. "macos-tahoe".
    pub os: &'static str,
    /// What the UI shows, e.g. "macOS 26 Tahoe".
    pub title: &'static str,
    /// `reims-ctl create --macos <arg>`.
    pub reims_arg: &'static str,
}

/// Newest first. Every release `reims-ctl create --macos` accepts (macOS 11 and later).
pub const VERSIONS: &[MacosVersion] = &[
    MacosVersion {
        os: "macos-tahoe",
        title: "macOS 26 Tahoe",
        reims_arg: "tahoe",
    },
    MacosVersion {
        os: "macos-sequoia",
        title: "macOS 15 Sequoia",
        reims_arg: "sequoia",
    },
    MacosVersion {
        os: "macos-sonoma",
        title: "macOS 14 Sonoma",
        reims_arg: "sonoma",
    },
    MacosVersion {
        os: "macos-ventura",
        title: "macOS 13 Ventura",
        reims_arg: "ventura",
    },
    MacosVersion {
        os: "macos-monterey",
        title: "macOS 12 Monterey",
        reims_arg: "monterey",
    },
    MacosVersion {
        os: "macos-big-sur",
        title: "macOS 11 Big Sur",
        reims_arg: "big-sur",
    },
];

/// Look up a `MacosVersion` by `VmConfig::os`.
pub fn version_by_os(os: &str) -> Option<&'static MacosVersion> {
    VERSIONS.iter().find(|v| v.os == os)
}

/// Progress lines for long operations (image build, installer download): shown in the UI as-is.
pub type Progress<'a> = &'a mut dyn FnMut(&str);

/// Whether `IMAGE` exists locally.
pub fn image_present() -> bool {
    Command::new("podman")
        .args(["image", "exists", IMAGE])
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .status()
        .is_ok_and(|s| s.success())
}

pub fn build_image_args(context_dir: &Path) -> Vec<String> {
    vec![
        "build".into(),
        "--memory".into(),
        "6g".into(),
        "-t".into(),
        IMAGE.into(),
        context_dir.display().to_string(),
    ]
}

fn write_image_recipe(dir: &Path) -> Result<()> {
    for &(rel, contents) in IMAGE_FILES {
        let dest = dir.join(rel);
        if let Some(parent) = dest.parent() {
            fs::create_dir_all(parent)?;
        }
        fs::write(&dest, contents).with_context(|| format!("write {}", dest.display()))?;
    }
    Ok(())
}

/// Builds `IMAGE` (~30 min, needs ~6 GB RAM: refuses while any VM runs). Streams build output.
pub fn build_image(progress: Progress) -> Result<()> {
    if !session::running_vms()?.is_empty() {
        bail!("stop running VMs before building the macOS image (requires ~6 GiB RAM)");
    }
    let paths = Paths::new()?;
    fs::create_dir_all(&paths.cache)?;
    let dir = tempfile::tempdir_in(&paths.cache).context("create macOS image build dir")?;
    write_image_recipe(dir.path())?;
    let args = build_image_args(dir.path());
    run_streaming(&args, progress)
}

fn policy_container_args(reims_home_dir: &Path) -> Vec<String> {
    vec![
        "run".into(),
        "--rm".into(),
        "--userns=keep-id".into(),
        "--group-add".into(),
        "keep-groups".into(),
        "--cap-drop=all".into(),
        "--security-opt".into(),
        "no-new-privileges".into(),
        "-v".into(),
        format!("{}:/data:Z", reims_home_dir.display()),
        "-e".into(),
        "HOME=/data".into(),
        "-e".into(),
        "XDG_DATA_HOME=/data".into(),
        "-e".into(),
        "XDG_CONFIG_HOME=/data/config".into(),
        "-e".into(),
        "XDG_CACHE_HOME=/data/cache".into(),
    ]
}

fn format_memory(memory_mib: u64) -> String {
    if memory_mib >= 1024 && memory_mib.is_multiple_of(1024) {
        format!("{}G", memory_mib / 1024)
    } else {
        format!("{memory_mib}M")
    }
}

pub fn create_args(vm: &VmConfig, reims_home_dir: &Path, reims_arg: &str) -> Vec<String> {
    let mut args = policy_container_args(reims_home_dir);
    args.extend([
        IMAGE.into(),
        "create".into(),
        REIMS_VM_NAME.into(),
        "--macos".into(),
        reims_arg.into(),
        "--cpus".into(),
        vm.cpus.to_string(),
        "--memory".into(),
        format_memory(vm.memory_mib),
        "--disk-size".into(),
        format!("{}G", vm.disk_gib),
        "--resolution".into(),
        format!("{}x{}", vm.width, vm.height),
    ]);
    args
}

/// Creates the VM's disk and downloads the installer from Apple (`reims-ctl create`, several GB).
/// `vm` must already be saved (`VmConfig::save`); `vm.os` is one of `VERSIONS`.
pub fn create(paths: &Paths, vm: &VmConfig, progress: Progress) -> Result<()> {
    let ver =
        version_by_os(&vm.os).with_context(|| format!("unsupported macOS version: {}", vm.os))?;
    let home = reims_home(paths, vm);
    fs::create_dir_all(&home)?;
    let args = create_args(vm, &home, ver.reims_arg);
    run_streaming(&args, progress)
}

/// Directory of the `vm` instance inside `reims_home`.
pub fn reims_vm_dir(paths: &Paths, vm: &VmConfig) -> PathBuf {
    reims_home(paths, vm)
        .join("reims-ctl")
        .join("vms")
        .join(REIMS_VM_NAME)
}

/// Whether the installer is still attached (`true` right after `create`, until `eject_installer`).
pub fn installer_attached(paths: &Paths, vm: &VmConfig) -> bool {
    let Ok(text) = fs::read_to_string(reims_vm_dir(paths, vm).join("vm.toml")) else {
        return false;
    };
    let Ok(tbl) = toml::from_str::<toml::Table>(&text) else {
        return false;
    };
    tbl.get("q35")
        .and_then(toml::Value::as_table)
        .and_then(|q| q.get("installer"))
        .and_then(toml::Value::as_str)
        .is_some_and(|s| !s.is_empty())
}

pub fn eject_args(vm: &VmConfig, reims_home_dir: &Path, running: bool) -> Vec<String> {
    if running {
        vec![
            "exec".into(),
            container_name(vm.uuid),
            "reims-ctl".into(),
            "eject".into(),
            REIMS_VM_NAME.into(),
        ]
    } else {
        let mut args = policy_container_args(reims_home_dir);
        args.extend([IMAGE.into(), "eject".into(), REIMS_VM_NAME.into()]);
        args
    }
}

/// Removes the installer at the next start (macOS installed).
pub fn eject_installer(paths: &Paths, vm: &VmConfig) -> Result<()> {
    let running = session::state(paths, vm) != VmState::Stopped;
    let args = eject_args(vm, &reims_home(paths, vm), running);
    let refs: Vec<&str> = args.iter().map(String::as_str).collect();
    podman(&refs).map(drop)
}

/// Host path for the temporary FAT32 file-transfer image inside `reims_home`.
pub fn files_image_path(paths: &Paths, vm: &VmConfig) -> PathBuf {
    reims_home(paths, vm).join(FILES_IMG_NAME)
}

fn fat_image_size(total_bytes: u64) -> u64 {
    let raw = total_bytes
        .saturating_add(total_bytes / 10)
        .saturating_add(FAT_OVERHEAD_BASE);
    raw.div_ceil(4096) * 4096
}

/// Build a FAT32 image at `dest` containing copies of `files`, labelled `FLOATSPACE`.
fn build_fat_image(dest: &Path, files: &[PathBuf]) -> Result<()> {
    if files.is_empty() {
        bail!("no files selected");
    }
    let mut entries = Vec::with_capacity(files.len());
    let mut names = HashSet::new();
    let mut total: u64 = 0;
    for path in files {
        let meta = fs::metadata(path).with_context(|| format!("read {}", path.display()))?;
        if !meta.is_file() {
            bail!("{} is not a regular file", path.display());
        }
        let len = meta.len();
        if len >= FAT32_MAX_FILE {
            bail!(
                "{} is 4 GiB or larger, which FAT32 cannot hold",
                path.display()
            );
        }
        let name = path
            .file_name()
            .and_then(|n| n.to_str())
            .with_context(|| format!("invalid file name: {}", path.display()))?
            .to_owned();
        if !names.insert(name.to_ascii_lowercase()) {
            bail!("duplicate file name: {name}");
        }
        total = total.checked_add(len).context("total file size overflow")?;
        entries.push((path.as_path(), name));
    }

    let img_size = fat_image_size(total);
    if let Some(parent) = dest.parent() {
        fs::create_dir_all(parent)?;
    }
    let write_res = (|| -> Result<()> {
        let mut file = OpenOptions::new()
            .read(true)
            .write(true)
            .create(true)
            .truncate(true)
            .open(dest)
            .with_context(|| format!("create {}", dest.display()))?;
        file.set_len(img_size)?;
        let cluster_bytes = if img_size < 512 * 1024 * 1024 {
            512
        } else {
            4096
        };
        let opts = FormatVolumeOptions::new()
            .fat_type(FatType::Fat32)
            .bytes_per_cluster(cluster_bytes)
            .volume_label(VOLUME_LABEL);
        fatfs::format_volume(&mut file, opts).context("format FAT32 image")?;

        let fs = FileSystem::new(file, FsOptions::new()).context("open FAT32 image")?;
        {
            let root = fs.root_dir();
            for (src_path, name) in &entries {
                let mut src = BufReader::new(
                    File::open(src_path).with_context(|| format!("open {}", src_path.display()))?,
                );
                let mut dst = root
                    .create_file(name)
                    .with_context(|| format!("create {name} in FAT32 image"))?;
                io::copy(&mut src, &mut dst)?;
                dst.flush()?;
            }
        }
        fs.unmount().context("flush FAT32 image")?;
        Ok(())
    })();
    if write_res.is_err() {
        let _ = fs::remove_file(dest);
    }
    write_res
}

fn qmp_sock(paths: &Paths, vm: &VmConfig) -> PathBuf {
    paths.vm_run_dir(vm.uuid).join("qmp.sock")
}

fn qmp_has_files_device(qmp: &mut Qmp) -> Result<bool> {
    let reply = qmp.execute("qom-list", Some(json!({"path": "/machine/peripheral"})))?;
    Ok(reply
        .as_array()
        .is_some_and(|items| items.iter().any(|i| i["name"] == QMP_FILES_ID)))
}

/// Hot-plugs a read-only USB stick (FAT32, label FLOATSPACE) holding copies of `files` into the
/// running VM. FAT32: at most 4 GiB - 1 per file; total limited by free space in `vm_dir`.
pub fn attach_files(paths: &Paths, vm: &VmConfig, files: &[PathBuf]) -> Result<()> {
    if files_attached(paths, vm) {
        bail!("files are already attached; unplug them first");
    }
    let img = files_image_path(paths, vm);
    build_fat_image(&img, files)?;
    let attach = (|| -> Result<()> {
        let mut qmp = Qmp::connect(&qmp_sock(paths, vm))?;
        qmp.execute(
            "blockdev-add",
            Some(json!({
                "driver": "raw",
                "node-name": QMP_FILES_ID,
                "read-only": true,
                "file": {
                    "driver": "file",
                    "filename": format!("/data/{FILES_IMG_NAME}"),
                    "read-only": true
                }
            })),
        )?;
        if let Err(e) = qmp.execute(
            "device_add",
            Some(json!({
                "driver": "usb-storage",
                "id": QMP_FILES_ID,
                "drive": QMP_FILES_ID,
                "bus": "xhci.0",
                "removable": true
            })),
        ) {
            let _ = qmp.execute("blockdev-del", Some(json!({"node-name": QMP_FILES_ID})));
            return Err(e);
        }
        Ok(())
    })();
    if attach.is_err() {
        let _ = fs::remove_file(&img);
    }
    attach
}

/// Whether a file stick is plugged in.
pub fn files_attached(paths: &Paths, vm: &VmConfig) -> bool {
    if !files_image_path(paths, vm).exists() {
        return false;
    }
    Qmp::connect(&qmp_sock(paths, vm))
        .and_then(|mut q| qmp_has_files_device(&mut q))
        .unwrap_or(false)
}

/// Unplugs the file stick (the user should eject it in macOS first) and deletes its image.
pub fn detach_files(paths: &Paths, vm: &VmConfig) -> Result<()> {
    let img = files_image_path(paths, vm);
    let sock = qmp_sock(paths, vm);
    if let Ok(mut qmp) = Qmp::connect(&sock) {
        if qmp_has_files_device(&mut qmp)? {
            qmp.execute("device_del", Some(json!({"id": QMP_FILES_ID})))?;
            let deadline = Instant::now() + Duration::from_secs(10);
            while qmp_has_files_device(&mut qmp)? {
                if Instant::now() >= deadline {
                    bail!(
                        "timed out waiting for {QMP_FILES_ID} to unplug (eject it in macOS first)"
                    );
                }
                thread::sleep(Duration::from_millis(100));
            }
        }
        let _ = qmp.execute("blockdev-del", Some(json!({"node-name": QMP_FILES_ID})));
    }
    match fs::remove_file(&img) {
        Ok(()) => Ok(()),
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(()),
        Err(e) => Err(e).with_context(|| format!("remove {}", img.display())),
    }
}

/// The VM's reims-ctl home (inside `vm_dir`).
pub fn reims_home(paths: &Paths, vm: &VmConfig) -> PathBuf {
    paths.vm_dir(vm.uuid).join("reims")
}

/// Adopts an existing reims VM directory (e.g. `~/.local/share/floatspace/macos/reims-ctl/vms/mac`)
/// as this VM's `vm` by moving (`rename`, same filesystem) it into `reims_home/reims-ctl/vms/vm`
/// and updating its `vm.toml` and `vms.toml`.
pub fn adopt(paths: &Paths, vm: &VmConfig, src_vm_dir: &Path) -> Result<()> {
    let src_toml = src_vm_dir.join("vm.toml");
    if !src_toml.is_file() {
        bail!("{} does not contain vm.toml", src_vm_dir.display());
    }
    let dest = reims_vm_dir(paths, vm);
    if dest.exists() {
        bail!("destination {} already exists", dest.display());
    }
    let vms_parent = dest.parent().context("invalid destination path")?;
    fs::create_dir_all(vms_parent)?;
    // Carry over what reims-ctl keeps beside its VMs in the old home (<home>/reims-ctl/vms/<name>), before moving
    // anything: migrations.toml records the migrations already run — without it the new home's reims-ctl would run
    // them all again on this VM (several rebuild its OpenCore image); prebuilt/ holds the GPU ROM and kexts.
    if let Some(src_home) = src_vm_dir.parent().and_then(Path::parent).and_then(Path::parent) {
        let home = reims_home(paths, vm);
        let migrations = src_home.join("config/reims-ctl/migrations.toml");
        if migrations.is_file() {
            let to = home.join("config/reims-ctl/migrations.toml");
            fs::create_dir_all(to.parent().context("invalid config path")?)?;
            fs::copy(&migrations, &to).with_context(|| format!("copy {}", migrations.display()))?;
        }
        let prebuilt = src_home.join("reims-ctl/prebuilt");
        if prebuilt.is_dir() {
            copy_dir(&prebuilt, &home.join("reims-ctl/prebuilt"))?;
        }
    }
    fs::rename(src_vm_dir, &dest).with_context(|| {
        format!(
            "move {} to {} (must be on the same filesystem)",
            src_vm_dir.display(),
            dest.display()
        )
    })?;

    let toml_path = dest.join("vm.toml");
    let raw =
        fs::read_to_string(&toml_path).with_context(|| format!("read {}", toml_path.display()))?;
    let updated = rewrite_vm_toml(&raw, src_vm_dir)?;
    write_atomic(&toml_path, updated.as_bytes())?;

    let registry_path = reims_home(paths, vm)
        .join("config")
        .join("reims-ctl")
        .join("vms.toml");
    let registry = format!("[[vm]]\nname = \"{REIMS_VM_NAME}\"\ndir = \"{CONTAINER_VM_DIR}\"\n");
    write_atomic(&registry_path, registry.as_bytes())?;
    Ok(())
}

fn copy_dir(from: &Path, to: &Path) -> Result<()> {
    fs::create_dir_all(to)?;
    for entry in fs::read_dir(from)? {
        let entry = entry?;
        let (src, dst) = (entry.path(), to.join(entry.file_name()));
        if entry.file_type()?.is_dir() {
            copy_dir(&src, &dst)?;
        } else {
            fs::copy(&src, &dst).with_context(|| format!("copy {}", src.display()))?;
        }
    }
    Ok(())
}

fn rewrite_vm_toml(text: &str, old_vm_dir: &Path) -> Result<String> {
    let mut table: toml::Table = toml::from_str(text).context("parse vm.toml")?;
    let old_name = table
        .get("name")
        .and_then(toml::Value::as_str)
        .map(str::to_owned)
        .or_else(|| {
            old_vm_dir
                .file_name()
                .map(|n| n.to_string_lossy().into_owned())
        });
    table.insert("name".into(), toml::Value::String(REIMS_VM_NAME.into()));

    let mut prefixes = vec![old_vm_dir.to_path_buf()];
    if let Some(name) = &old_name {
        prefixes.push(PathBuf::from(format!("/data/reims-ctl/vms/{name}")));
    }
    if let Some(dir_name) = old_vm_dir.file_name() {
        let p = PathBuf::from("/data/reims-ctl/vms").join(dir_name);
        if !prefixes.contains(&p) {
            prefixes.push(p);
        }
    }

    let rewrite_path = |val: &mut toml::Value| {
        let Some(s) = val.as_str() else { return };
        let p = Path::new(s);
        for prefix in &prefixes {
            if let Ok(rel) = p.strip_prefix(prefix) {
                if !rel.as_os_str().is_empty() {
                    *val = toml::Value::String(rel.display().to_string());
                    return;
                }
            }
        }
    };

    if let Some(v) = table.get_mut("disk") {
        rewrite_path(v);
    }
    if let Some(toml::Value::Table(q35)) = table.get_mut("q35") {
        for key in ["opencore", "firmware_code", "firmware_vars", "installer"] {
            if let Some(v) = q35.get_mut(key) {
                rewrite_path(v);
            }
        }
    }
    if let Some(toml::Value::Table(vmapple)) = table.get_mut("vmapple") {
        if let Some(v) = vmapple.get_mut("aux") {
            rewrite_path(v);
        }
    }

    Ok(toml::to_string_pretty(&table)?)
}

fn spawn_line_reader(
    mut stream: impl Read + Send + 'static,
    tx: mpsc::Sender<String>,
) -> thread::JoinHandle<()> {
    thread::spawn(move || {
        let mut buf = [0u8; 512];
        let mut line = Vec::new();
        loop {
            let n = match stream.read(&mut buf) {
                Ok(0) | Err(_) => break,
                Ok(n) => n,
            };
            for &b in &buf[..n] {
                if b == b'\n' || b == b'\r' {
                    let s = String::from_utf8_lossy(&line).trim().to_owned();
                    line.clear();
                    if !s.is_empty() && tx.send(s).is_err() {
                        return;
                    }
                } else {
                    line.push(b);
                }
            }
        }
        let s = String::from_utf8_lossy(&line).trim().to_owned();
        if !s.is_empty() {
            let _ = tx.send(s);
        }
    })
}

fn run_streaming(args: &[String], progress: Progress) -> Result<()> {
    let mut child = Command::new("podman")
        .args(args)
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .context("run podman")?;
    let stdout = child.stdout.take().context("capture podman stdout")?;
    let stderr = child.stderr.take().context("capture podman stderr")?;
    let (tx, rx) = mpsc::channel();
    let t_out = spawn_line_reader(stdout, tx.clone());
    let t_err = spawn_line_reader(stderr, tx);

    let mut tail = Vec::new();
    for line in rx {
        progress(&line);
        if tail.len() >= 12 {
            tail.remove(0);
        }
        tail.push(line);
    }
    let _ = t_out.join();
    let _ = t_err.join();
    let status = child.wait()?;
    if !status.success() {
        let detail = tail.join("\n");
        bail!("podman {} failed ({status}): {detail}", args.join(" "));
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::os::unix::net::UnixListener;
    use tempfile::tempdir;
    use uuid::Uuid;

    #[test]
    fn versions_mapping_and_order() {
        assert!(!VERSIONS.is_empty());
        let mut seen = HashSet::new();
        for v in VERSIONS {
            assert_eq!(v.os, format!("macos-{}", v.reims_arg));
            assert!(seen.insert(v.os));
            assert_eq!(version_by_os(v.os), Some(v));
        }
        assert_eq!(VERSIONS[0].os, "macos-tahoe");
        assert_eq!(VERSIONS.last().unwrap().os, "macos-big-sur");
        assert_eq!(version_by_os("win11"), None);
    }

    #[test]
    fn image_recipe_embeds_all_files() {
        let dir = tempdir().unwrap();
        write_image_recipe(dir.path()).unwrap();
        assert!(dir.path().join("Containerfile").is_file());
        assert!(dir
            .path()
            .join("patches/qemu/0003-ui-dbus-refresh-listeners-at-60-Hz.patch")
            .is_file());
        assert_eq!(
            build_image_args(dir.path()),
            [
                "build",
                "--memory",
                "6g",
                "-t",
                IMAGE,
                &dir.path().display().to_string()
            ]
        );
    }

    #[test]
    fn create_and_eject_arg_builders() {
        let mut vm = VmConfig::new("Mac", "macos-tahoe", None);
        vm.uuid = Uuid::parse_str("11111111-2222-3333-4444-555555555555").unwrap();
        vm.cpus = 8;
        vm.memory_mib = 8192;
        vm.disk_gib = 128;
        vm.width = 2560;
        vm.height = 1440;
        assert_eq!(
            create_args(&vm, Path::new("/vms/u/reims"), "tahoe"),
            [
                "run",
                "--rm",
                "--userns=keep-id",
                "--group-add",
                "keep-groups",
                "--cap-drop=all",
                "--security-opt",
                "no-new-privileges",
                "-v",
                "/vms/u/reims:/data:Z",
                "-e",
                "HOME=/data",
                "-e",
                "XDG_DATA_HOME=/data",
                "-e",
                "XDG_CONFIG_HOME=/data/config",
                "-e",
                "XDG_CACHE_HOME=/data/cache",
                IMAGE,
                "create",
                "vm",
                "--macos",
                "tahoe",
                "--cpus",
                "8",
                "--memory",
                "8G",
                "--disk-size",
                "128G",
                "--resolution",
                "2560x1440",
            ]
        );
        assert_eq!(
            eject_args(&vm, Path::new("/vms/u/reims"), true),
            [
                "exec",
                "floatspace-vm-11111111-2222-3333-4444-555555555555",
                "reims-ctl",
                "eject",
                "vm",
            ]
        );
        let stopped = eject_args(&vm, Path::new("/vms/u/reims"), false);
        assert!(stopped.ends_with(&[IMAGE.into(), "eject".into(), "vm".into()]));
    }

    #[test]
    fn fat32_image_round_trip_and_4g_limit() {
        let dir = tempdir().unwrap();
        let a = dir.path().join("My Notes (1).txt");
        let b = dir.path().join("data.bin");
        fs::write(&a, b"hello macOS").unwrap();
        let payload = vec![0x5au8; 8192];
        fs::write(&b, &payload).unwrap();

        let img = dir.path().join("files.img");
        build_fat_image(&img, &[a, b]).unwrap();
        let meta = fs::metadata(&img).unwrap();
        assert!(meta.len() >= FAT_OVERHEAD_BASE);

        let file = File::open(&img).unwrap();
        let fs = FileSystem::new(file, FsOptions::new()).unwrap();
        assert_eq!(fs.fat_type(), FatType::Fat32);
        assert_eq!(fs.volume_label(), "FLOATSPACE");

        let root = fs.root_dir();
        let mut got_a = Vec::new();
        let mut f_a = root.open_file("My Notes (1).txt").unwrap();
        io::copy(&mut f_a, &mut got_a).unwrap();
        assert_eq!(got_a, b"hello macOS");

        let mut got_b = Vec::new();
        let mut f_b = root.open_file("data.bin").unwrap();
        io::copy(&mut f_b, &mut got_b).unwrap();
        assert_eq!(got_b, payload);

        // Sparse 4 GiB file must be rejected.
        let big = dir.path().join("huge.bin");
        let f = File::create(&big).unwrap();
        f.set_len(FAT32_MAX_FILE).unwrap();
        let err = build_fat_image(&dir.path().join("nope.img"), &[big])
            .unwrap_err()
            .to_string();
        assert!(err.contains("4 GiB"), "{err}");
    }

    #[test]
    fn qmp_files_attach_and_detach() {
        let root = tempdir().unwrap();
        let paths = Paths::with_root(root.path());
        let vm = VmConfig::new("Mac", "macos-tahoe", None);
        let run_dir = paths.vm_run_dir(vm.uuid);
        fs::create_dir_all(&run_dir).unwrap();
        let sock = run_dir.join("qmp.sock");
        let src_file = root.path().join("note.txt");
        fs::write(&src_file, b"abc").unwrap();

        let listener = UnixListener::bind(&sock).unwrap();
        let server = thread::spawn(move || {
            use std::io::{BufRead, Write};
            // 1. attach_files (files_attached is false since files.img doesn't exist yet)
            let (mut s, _) = listener.accept().unwrap();
            s.write_all(b"{\"QMP\":{\"version\":{},\"capabilities\":[]}}\n")
                .unwrap();
            let mut r = BufReader::new(s.try_clone().unwrap());
            let mut line = String::new();
            for expected in ["qmp_capabilities", "blockdev-add", "device_add"] {
                line.clear();
                r.read_line(&mut line).unwrap();
                assert!(line.contains(expected), "{line}");
                s.write_all(b"{\"return\":{}}\n").unwrap();
            }
            drop(r);
            drop(s);

            // 2. files_attached -> true
            let (mut s, _) = listener.accept().unwrap();
            s.write_all(b"{\"QMP\":{\"version\":{},\"capabilities\":[]}}\n")
                .unwrap();
            let mut r = BufReader::new(s.try_clone().unwrap());
            line.clear();
            r.read_line(&mut line).unwrap();
            s.write_all(b"{\"return\":{}}\n").unwrap();
            line.clear();
            r.read_line(&mut line).unwrap();
            assert!(line.contains("qom-list"), "{line}");
            s.write_all(b"{\"return\":[{\"name\":\"fsfiles\"}]}\n")
                .unwrap();
            drop(r);
            drop(s);

            // 3. detach_files: qom-list (present) -> device_del -> qom-list (gone) -> blockdev-del
            let (mut s, _) = listener.accept().unwrap();
            s.write_all(b"{\"QMP\":{\"version\":{},\"capabilities\":[]}}\n")
                .unwrap();
            let mut r = BufReader::new(s.try_clone().unwrap());
            line.clear();
            r.read_line(&mut line).unwrap();
            s.write_all(b"{\"return\":{}}\n").unwrap();
            line.clear();
            r.read_line(&mut line).unwrap();
            assert!(line.contains("qom-list"), "{line}");
            s.write_all(b"{\"return\":[{\"name\":\"fsfiles\"}]}\n")
                .unwrap();
            line.clear();
            r.read_line(&mut line).unwrap();
            assert!(line.contains("device_del"), "{line}");
            s.write_all(b"{\"return\":{}}\n").unwrap();
            line.clear();
            r.read_line(&mut line).unwrap();
            assert!(line.contains("qom-list"), "{line}");
            s.write_all(b"{\"return\":[]}\n").unwrap();
            line.clear();
            r.read_line(&mut line).unwrap();
            assert!(line.contains("blockdev-del"), "{line}");
            s.write_all(b"{\"return\":{}}\n").unwrap();
        });

        attach_files(&paths, &vm, &[src_file]).unwrap();
        assert!(files_image_path(&paths, &vm).exists());
        assert!(files_attached(&paths, &vm));
        detach_files(&paths, &vm).unwrap();
        assert!(!files_image_path(&paths, &vm).exists());
        server.join().unwrap();
    }

    #[test]
    fn adopt_moves_dir_and_rewrites_vm_toml() {
        let root = tempdir().unwrap();
        let paths = Paths::with_root(root.path());
        let vm = VmConfig::new("Mac", "macos-tahoe", None);
        let old_dir = root.path().join("old/reims-ctl/vms/mac");
        fs::create_dir_all(&old_dir).unwrap();
        fs::write(old_dir.join("disk.qcow2"), b"fake").unwrap();
        let fake_toml = format!(
            "name = \"mac\"\n\
             profile = \"q35-x86_64\"\n\
             cpus = 8\n\
             memory_mib = 8192\n\
             disk = \"{}/disk.qcow2\"\n\
             [q35]\n\
             opencore = \"/data/reims-ctl/vms/mac/opencore.qcow2\"\n\
             firmware_code = \"OVMF_CODE.fd\"\n\
             firmware_vars = \"OVMF_VARS.fd\"\n\
             installer = \"/data/reims-ctl/vms/mac/installer.img\"\n",
            old_dir.display()
        );
        fs::write(old_dir.join("vm.toml"), fake_toml).unwrap();

        adopt(&paths, &vm, &old_dir).unwrap();
        assert!(!old_dir.exists());

        let dest = reims_vm_dir(&paths, &vm);
        assert!(dest.join("disk.qcow2").is_file());
        assert!(installer_attached(&paths, &vm));

        let rewritten: toml::Table =
            toml::from_str(&fs::read_to_string(dest.join("vm.toml")).unwrap()).unwrap();
        assert_eq!(rewritten["name"].as_str(), Some("vm"));
        assert_eq!(rewritten["disk"].as_str(), Some("disk.qcow2"));
        assert_eq!(
            rewritten["q35"]["opencore"].as_str(),
            Some("opencore.qcow2")
        );
        assert_eq!(
            rewritten["q35"]["installer"].as_str(),
            Some("installer.img")
        );

        let reg =
            fs::read_to_string(reims_home(&paths, &vm).join("config/reims-ctl/vms.toml")).unwrap();
        assert!(reg.contains("name = \"vm\""), "{reg}");
        assert!(reg.contains(CONTAINER_VM_DIR), "{reg}");
    }
}
