use std::fs;
use std::io::ErrorKind;
use std::path::PathBuf;

use anyhow::{Context, Result};
use serde::{Deserialize, Serialize};

use crate::fsutil::write_atomic;
use crate::paths::Paths;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Channel {
    #[default]
    Stable,
    Beta,
    Dev,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct Settings {
    pub default_cpus: u32,
    pub default_memory_mib: u64,
    pub vm_dir: Option<PathBuf>,
    pub channel: Channel,
    pub check_updates: bool,
    pub default_runtime: Option<String>,
}

impl Default for Settings {
    fn default() -> Self {
        Self {
            default_cpus: 4,
            default_memory_mib: 8192,
            vm_dir: None,
            channel: Channel::Stable,
            check_updates: true,
            default_runtime: None,
        }
    }
}

impl Settings {
    fn path(paths: &Paths) -> PathBuf {
        paths.config.join("settings.toml")
    }

    pub fn load(paths: &Paths) -> Result<Self> {
        let path = Self::path(paths);
        match fs::read_to_string(&path) {
            Ok(text) => toml::from_str(&text).with_context(|| format!("parse {}", path.display())),
            Err(e) if e.kind() == ErrorKind::NotFound => Ok(Self::default()),
            Err(e) => Err(e).with_context(|| format!("read {}", path.display())),
        }
    }

    pub fn save(&self, paths: &Paths) -> Result<()> {
        let text = toml::to_string_pretty(self)?;
        write_atomic(&Self::path(paths), text.as_bytes())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use tempfile::tempdir;

    #[test]
    fn defaults_on_missing_file_and_roundtrips() {
        let root = tempdir().unwrap();
        let paths = Paths::with_root(root.path());
        assert_eq!(Settings::load(&paths).unwrap(), Settings::default());

        let settings = Settings {
            default_cpus: 8,
            vm_dir: Some(PathBuf::from("/vms")),
            channel: Channel::Dev,
            check_updates: false,
            ..Settings::default()
        };
        settings.save(&paths).unwrap();
        assert_eq!(Settings::load(&paths).unwrap(), settings);
    }
}
