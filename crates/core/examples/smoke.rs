use anyhow::Result;
use floatspace_core::paths::Paths;
use floatspace_core::session::{force_off, start, state, VmState, LOCAL_IMAGE};
use floatspace_core::vm::{GraphicsMode, VmConfig};

fn main() -> Result<()> {
    let paths = Paths::with_root("/tmp/claude-1000/floatspace-smoke");
    let mut vm = VmConfig::new("smoke", "none", None);
    vm.graphics = GraphicsMode::Basic;
    vm.tpm = false;
    vm.secure_boot = false;
    vm.disk_gib = 1;
    vm.cpus = 1;
    vm.memory_mib = 1024;
    vm.isos.clear();
    start(&paths, &vm, LOCAL_IMAGE)?;
    println!("state after start: {:?}", state(&paths, &vm));
    force_off(&paths, &vm)?;
    for _ in 0..50 {
        if state(&paths, &vm) == VmState::Stopped {
            break;
        }
        std::thread::sleep(std::time::Duration::from_millis(100));
    }
    println!("state after force_off: {:?}", state(&paths, &vm));
    Ok(())
}
