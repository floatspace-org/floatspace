//! macOS guests via reims-vgpu (steelbrain/reims-vgpu, its QEMU fork + our D-Bus display patches).
//!
//! The VM runs in the `IMAGE` container (rootless, same policy flags as Windows VMs) with QEMU's
//! D-Bus display on `vm_run_dir/dbus.sock` and QMP on `vm_run_dir/qmp.sock`, so the existing
//! display code attaches unchanged. Data lives in `vm_dir/reims` (reims-ctl's `$HOME`).
//!
//! Licensing: Apple's macOS licence only permits virtualisation on Apple hardware. Floatspace never
//! accepts a licence for the user and never downloads anything without an explicit user action.
//!
//! STATUS: interface stub written by the orchestrator (task M1 implements it, task M2 builds the UI
//! against it). Keep the signatures; extend only by adding items.

use std::path::PathBuf;

use anyhow::{bail, Result};

use crate::paths::Paths;
use crate::vm::VmConfig;

/// Local image tag, built from `macos-image/` in this repository (never pulled or published).
pub const IMAGE: &str = "localhost/floatspace-macos:latest";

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

/// Newest first. M1 fills in every release `reims-ctl create --macos` accepts.
pub const VERSIONS: &[MacosVersion] = &[MacosVersion {
    os: "macos-tahoe",
    title: "macOS 26 Tahoe",
    reims_arg: "tahoe",
}];

/// Progress lines for long operations (image build, installer download): shown in the UI as-is.
pub type Progress<'a> = &'a mut dyn FnMut(&str);

/// Whether `IMAGE` exists locally.
pub fn image_present() -> bool {
    false
}

/// Builds `IMAGE` (~30 min, needs ~6 GB RAM: refuses while any VM runs). Streams build output.
pub fn build_image(_progress: Progress) -> Result<()> {
    bail!("not implemented yet (task M1)")
}

/// Creates the VM's disk and downloads the installer from Apple (`reims-ctl create`, several GB).
/// `vm` must already be saved (`VmConfig::save`); `vm.os` is one of `VERSIONS`.
pub fn create(_paths: &Paths, _vm: &VmConfig, _progress: Progress) -> Result<()> {
    bail!("not implemented yet (task M1)")
}

/// Whether the installer is still attached (`true` right after `create`, until `eject_installer`).
pub fn installer_attached(_paths: &Paths, _vm: &VmConfig) -> bool {
    false
}

/// Removes the installer at the next start (macOS installed).
pub fn eject_installer(_paths: &Paths, _vm: &VmConfig) -> Result<()> {
    bail!("not implemented yet (task M1)")
}

/// Hot-plugs a read-only USB stick (FAT32, label FLOATSPACE) holding copies of `files` into the
/// running VM. FAT32: at most 4 GiB - 1 per file; total limited by free space in `vm_dir`.
pub fn attach_files(_paths: &Paths, _vm: &VmConfig, _files: &[PathBuf]) -> Result<()> {
    bail!("not implemented yet (task M1)")
}

/// Whether a file stick is plugged in.
pub fn files_attached(_paths: &Paths, _vm: &VmConfig) -> bool {
    false
}

/// Unplugs the file stick (the user should eject it in macOS first) and deletes its image.
pub fn detach_files(_paths: &Paths, _vm: &VmConfig) -> Result<()> {
    bail!("not implemented yet (task M1)")
}

/// The VM's reims-ctl home (inside `vm_dir`).
pub fn reims_home(paths: &Paths, vm: &VmConfig) -> PathBuf {
    paths.vm_dir(vm.uuid).join("reims")
}
