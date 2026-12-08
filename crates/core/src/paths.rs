use std::env;
use std::path::PathBuf;

use anyhow::{Context, Result};
use directories::ProjectDirs;
use uuid::Uuid;

use crate::project::{APP_NAME, GH_ORG};

#[derive(Debug, Clone)]
pub struct Paths {
    pub config: PathBuf,
    pub data: PathBuf,
    pub cache: PathBuf,
    pub runtime: PathBuf,
}

impl Paths {
    pub fn new() -> Result<Self> {
        let dirs = ProjectDirs::from("io.github", GH_ORG, APP_NAME)
            .context("cannot determine XDG project directories")?;
        let cache = dirs.cache_dir().to_path_buf();
        let runtime = env::var_os("XDG_RUNTIME_DIR")
            .filter(|v| !v.is_empty())
            .map_or_else(|| cache.clone(), |v| PathBuf::from(v).join(APP_NAME));
        Ok(Self {
            config: dirs.config_dir().to_path_buf(),
            data: dirs.data_dir().to_path_buf(),
            cache,
            runtime,
        })
    }

    pub fn with_root(root: impl Into<PathBuf>) -> Self {
        let root = root.into();
        Self {
            config: root.join("config"),
            data: root.join("data"),
            cache: root.join("cache"),
            runtime: root.join("run"),
        }
    }

    pub fn vms_dir(&self) -> PathBuf {
        self.data.join("vms")
    }

    pub fn vm_dir(&self, uuid: Uuid) -> PathBuf {
        self.vms_dir().join(uuid.to_string())
    }

    pub fn vm_run_dir(&self, uuid: Uuid) -> PathBuf {
        self.runtime.join("vms").join(uuid.to_string())
    }

    pub fn trash_dir(&self) -> PathBuf {
        self.data.join("trash")
    }
}
