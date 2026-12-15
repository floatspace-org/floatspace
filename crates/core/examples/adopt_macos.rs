//! One-off: make an existing reims-ctl macOS VM a Floatspace VM (moves its directory, see `macos::adopt`).
//! Usage: adopt_macos <name> <reims VM dir> <cpus> <memory MiB> <disk GiB> <width> <height>
//! The VM must be shut down. Prints the new VM's UUID.

use std::path::PathBuf;

use anyhow::{bail, Context, Result};
use floatspace_core::{macos, paths::Paths, settings::Settings, vm::VmConfig};

fn main() -> Result<()> {
    let a: Vec<String> = std::env::args().skip(1).collect();
    let [name, dir, cpus, mem, disk, w, h] = a.as_slice() else {
        bail!("usage: adopt_macos <name> <reims VM dir> <cpus> <memory MiB> <disk GiB> <width> <height>");
    };
    let dir = PathBuf::from(dir);
    if dir.join("qmp.sock").exists() && std::os::unix::net::UnixStream::connect(dir.join("qmp.sock")).is_ok() {
        bail!("{} looks like it is still running (QMP answers): shut it down first", dir.display());
    }
    let paths = Paths::new()?;
    let settings = Settings::load(&paths).ok();
    let mut vm = VmConfig::new(name, "macos-tahoe", settings.as_ref());
    vm.cpus = cpus.parse().context("cpus")?;
    vm.memory_mib = mem.parse().context("memory")?;
    vm.disk_gib = disk.parse().context("disk")?;
    vm.width = w.parse().context("width")?;
    vm.height = h.parse().context("height")?;
    vm.secure_boot = false;
    vm.tpm = false;
    vm.save(&paths)?;
    if let Err(e) = macos::adopt(&paths, &vm, &dir) {
        // Nothing was moved if adopt failed before its rename; drop the empty Floatspace entry again.
        if dir.join("vm.toml").is_file() {
            let _ = std::fs::remove_dir_all(paths.vm_dir(vm.uuid));
        }
        return Err(e);
    }
    println!("{}", vm.uuid);
    Ok(())
}
