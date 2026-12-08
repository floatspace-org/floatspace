use anyhow::Result;
use serde_json::{json, Value};

use crate::fsutil::write_atomic;
use crate::paths::Paths;
use crate::vm::{GraphicsMode, VmConfig};

/// Build the interface-v1 runtime `vm.json` for `vm`.
pub fn runtime_spec(vm: &VmConfig, render_node: &str) -> Value {
    let cdroms: Vec<Value> = (0..vm.isos.len())
        .map(|i| json!({"path": format!("/media/{i}"), "boot": i == 0}))
        .collect();
    let graphics = match vm.graphics {
        GraphicsMode::Neptune => json!({
            "mode": "neptune", "hostmem_mib": 4096, "render_node": render_node,
            "width": vm.width, "height": vm.height, "refresh_hz": vm.refresh_hz,
        }),
        GraphicsMode::Basic => json!({
            "mode": "basic",
            "width": vm.width, "height": vm.height, "refresh_hz": vm.refresh_hz,
        }),
    };
    json!({
        "schema": 1,
        "name": vm.name,
        "uuid": vm.uuid.to_string(),
        "cpus": vm.cpus,
        "memory_mib": vm.memory_mib,
        "firmware": {"secure_boot": vm.secure_boot},
        "tpm": vm.tpm,
        "disks": [{"path": "/vm/disks/os.qcow2", "bus": "nvme"}],
        "cdroms": cdroms,
        "graphics": graphics,
        "network": {"mode": "user", "model": "e1000e"},
        "display": {"type": "dbus"},
        "extra_args": [],
    })
}

pub fn write_spec(paths: &Paths, vm: &VmConfig, render_node: &str) -> Result<()> {
    let bytes = serde_json::to_vec_pretty(&runtime_spec(vm, render_node))?;
    write_atomic(&paths.vm_dir(vm.uuid).join("vm.json"), &bytes)
}

#[cfg(test)]
mod tests {
    use super::*;
    use uuid::Uuid;

    fn vm() -> VmConfig {
        let mut vm = VmConfig::new("Win11", "win11", None);
        vm.uuid = Uuid::parse_str("11111111-2222-3333-4444-555555555555").unwrap();
        vm.cpus = 8;
        vm.isos = vec!["/isos/win11.iso".into(), "/isos/drivers.iso".into()];
        vm
    }

    #[test]
    fn golden_spec() {
        assert_eq!(
            runtime_spec(&vm(), "/dev/dri/renderD128"),
            json!({
                "schema": 1, "name": "Win11", "uuid": "11111111-2222-3333-4444-555555555555",
                "cpus": 8, "memory_mib": 8192, "firmware": {"secure_boot": true}, "tpm": true,
                "disks": [{"path": "/vm/disks/os.qcow2", "bus": "nvme"}],
                "cdroms": [{"path": "/media/0", "boot": true}, {"path": "/media/1", "boot": false}],
                "graphics": {"mode": "neptune", "hostmem_mib": 4096, "render_node": "/dev/dri/renderD128", "width": 1920, "height": 1080, "refresh_hz": 60},
                "network": {"mode": "user", "model": "e1000e"}, "display": {"type": "dbus"}, "extra_args": []
            })
        );

        let mut basic = vm();
        basic.graphics = GraphicsMode::Basic;
        let spec = runtime_spec(&basic, "/dev/dri/renderD128");
        assert_eq!(
            spec["graphics"],
            json!({"mode": "basic", "width": 1920, "height": 1080, "refresh_hz": 60})
        );
        assert_eq!(spec["display"], json!({"type": "dbus"}));
    }
}
