//! Dev helper: start a Floatspace VM by UUID with the manager's own session code (like the Start button).
use anyhow::Result;
use floatspace_core::{macos, paths::Paths, session, vm::VmConfig};

fn main() -> Result<()> {
    let uuid = std::env::args().nth(1).expect("usage: vm_start <uuid>");
    let paths = Paths::new()?;
    let vm = VmConfig::load(&paths.vm_dir(uuid.parse()?))?;
    session::start(&paths, &vm, macos::IMAGE)?;
    println!("started {}", vm.name);
    Ok(())
}
