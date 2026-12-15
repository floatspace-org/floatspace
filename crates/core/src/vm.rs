use std::fs;
use std::path::{Path, PathBuf};
use std::time::{SystemTime, UNIX_EPOCH};

use anyhow::{bail, Context, Result};
use serde::{Deserialize, Serialize};
use serde_json::Value;
use uuid::Uuid;

use crate::fsutil::write_atomic;
use crate::paths::Paths;
use crate::settings::Settings;

const CONFIG: &str = "config.json";
pub const SCHEMA: u32 = 1;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum GraphicsMode {
    #[default]
    Neptune,
    Basic,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct VmConfig {
    pub schema: u32,
    pub uuid: Uuid,
    pub name: String,
    pub os: String,
    pub cpus: u32,
    pub memory_mib: u64,
    pub disk_gib: u64,
    pub graphics: GraphicsMode,
    pub secure_boot: bool,
    pub tpm: bool,
    /// Runtime image digest pin; `None` means the settings default.
    pub runtime: Option<String>,
    #[serde(default = "default_width")]
    pub width: u32,
    #[serde(default = "default_height")]
    pub height: u32,
    #[serde(default = "default_refresh_hz")]
    pub refresh_hz: u32,
    #[serde(default)]
    pub auto_resize: bool,
    pub isos: Vec<PathBuf>,
    pub favorite: bool,
    pub created: u64,
}

impl VmConfig {
    pub fn new(name: &str, os: &str, settings: Option<&Settings>) -> Self {
        let settings = settings.cloned().unwrap_or_default();
        Self {
            schema: SCHEMA,
            uuid: Uuid::new_v4(),
            name: name.to_owned(),
            os: os.to_owned(),
            cpus: settings.default_cpus,
            memory_mib: settings.default_memory_mib,
            disk_gib: 64,
            graphics: GraphicsMode::Neptune,
            secure_boot: true,
            tpm: true,
            runtime: settings.default_runtime,
            width: default_width(),
            height: default_height(),
            refresh_hz: default_refresh_hz(),
            auto_resize: false,
            isos: Vec::new(),
            favorite: false,
            created: now(),
        }
    }

    /// macOS guest (reims-vgpu, `crate::macos`): `session` start/state/shutdown/force_off dispatch on it.
    pub fn is_macos(&self) -> bool {
        self.os.starts_with("macos")
    }

    pub fn save(&self, paths: &Paths) -> Result<()> {
        let json = serde_json::to_vec_pretty(self)?;
        write_atomic(&paths.vm_dir(self.uuid).join(CONFIG), &json)
    }

    pub fn load(dir: &Path) -> Result<Self> {
        let path = dir.join(CONFIG);
        let text = fs::read_to_string(&path).with_context(|| format!("read {}", path.display()))?;
        let value = serde_json::from_str(&text)?;
        Self::migrate(value).with_context(|| format!("load {}", path.display()))
    }

    /// All readable VMs, sorted by name; broken directories are skipped and logged.
    pub fn list(paths: &Paths) -> Vec<Self> {
        let mut vms = Vec::new();
        let Ok(entries) = fs::read_dir(paths.vms_dir()) else {
            return vms;
        };
        for entry in entries.flatten() {
            let dir = entry.path();
            if !dir.is_dir() {
                continue;
            }
            match Self::load(&dir) {
                Ok(vm) => vms.push(vm),
                Err(e) => eprintln!("skipping {}: {e:#}", dir.display()),
            }
        }
        vms.sort_by(|a, b| a.name.cmp(&b.name));
        vms
    }

    pub fn trash(paths: &Paths, uuid: Uuid) -> Result<()> {
        let trash = paths.trash_dir();
        fs::create_dir_all(&trash)?;
        fs::rename(paths.vm_dir(uuid), trash.join(format!("{uuid}-{}", now())))?;
        Ok(())
    }

    pub fn migrate(value: Value) -> Result<Self> {
        let schema = value.get("schema").and_then(Value::as_u64).unwrap_or(0);
        if schema != SCHEMA as u64 {
            bail!("unsupported vm config schema {schema}, expected {SCHEMA}");
        }
        Ok(serde_json::from_value(value)?)
    }
}

fn default_width() -> u32 {
    1920
}
fn default_height() -> u32 {
    1080
}
fn default_refresh_hz() -> u32 {
    60
}
fn now() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_or(0, |d| d.as_secs())
}

#[cfg(test)]
mod tests {
    use super::*;
    use tempfile::tempdir;

    #[test]
    fn save_load_list_trash() {
        let root = tempdir().unwrap();
        let paths = Paths::with_root(root.path());
        let a = VmConfig::new("a", "win10", Some(&Settings::default()));
        let b = VmConfig::new("b", "win11", None);
        b.save(&paths).unwrap();
        a.save(&paths).unwrap();
        assert_eq!(VmConfig::load(&paths.vm_dir(a.uuid)).unwrap(), a);
        let names: Vec<_> = VmConfig::list(&paths).into_iter().map(|v| v.name).collect();
        assert_eq!(names, ["a", "b"]);

        VmConfig::trash(&paths, a.uuid).unwrap();
        assert!(!paths.vm_dir(a.uuid).exists());
        assert_eq!(VmConfig::list(&paths).len(), 1);
        assert_eq!(fs::read_dir(paths.trash_dir()).unwrap().count(), 1);
    }

    #[test]
    fn defaults_without_resolution_fields() {
        let uuid = Uuid::new_v4();
        let json = format!(
            r#"{{"schema":1,"uuid":"{uuid}","name":"a","os":"win11","cpus":1,"memory_mib":1024,"disk_gib":1,"graphics":"basic","secure_boot":false,"tpm":false,"runtime":null,"isos":[],"favorite":false,"created":0}}"#
        );
        let vm: VmConfig = serde_json::from_str(&json).unwrap();
        assert_eq!((vm.width, vm.height, vm.refresh_hz), (1920, 1080, 60));
        assert!(!vm.auto_resize);
    }

    #[test]
    fn migrate_rejects_newer_schema() {
        let err = VmConfig::migrate(serde_json::json!({"schema": 99}))
            .unwrap_err()
            .to_string();
        assert!(err.contains("schema 99"), "{err}");
    }
}
