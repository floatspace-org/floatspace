use std::fs;
use std::path::{Path, PathBuf};
use std::process::Command;

use anyhow::{bail, Context, Result};
use serde::Deserialize;
use serde_json::Value;

use crate::{paths::Paths, podman::podman};

#[derive(Debug, Clone, Deserialize)]
pub struct GuestTools {
    pub version: String,
    pub url: String,
    pub sha256: String,
}

pub fn parse_lock(json: &str) -> Result<GuestTools> {
    let mut v: Value = serde_json::from_str(json)?;
    Ok(serde_json::from_value(v["guest_tools"].take())?)
}

pub fn pinned(image: &str) -> Result<GuestTools> {
    let args = [
        "run",
        "--rm",
        "--entrypoint",
        "cat",
        image,
        "/opt/rt/lock.json",
    ];
    parse_lock(&podman(&args)?).context("parse /opt/rt/lock.json")
}

pub fn iso_path(paths: &Paths, gt: &GuestTools) -> PathBuf {
    paths
        .data
        .join(format!("media/utm-guest-tools-{}.iso", gt.version))
}

fn run(cmd: &mut Command, name: &str) -> Result<String> {
    let out = cmd.output().with_context(|| format!("run {name}"))?;
    if !out.status.success() {
        let err = String::from_utf8_lossy(&out.stderr);
        bail!("{name} failed: {}", err.trim());
    }
    Ok(String::from_utf8_lossy(&out.stdout).into_owned())
}

fn sha256(path: &Path) -> Result<String> {
    let out = run(Command::new("sha256sum").arg("--").arg(path), "sha256sum")?;
    let h = out.split_whitespace().next().context("empty sha256")?;
    Ok(h.into())
}

pub fn ensure(paths: &Paths, gt: &GuestTools) -> Result<PathBuf> {
    let path = iso_path(paths, gt);
    if path.exists() && sha256(&path).is_ok_and(|h| h.eq_ignore_ascii_case(&gt.sha256)) {
        return Ok(path);
    }
    fs::create_dir_all(path.parent().context("iso path has no parent")?)?;
    let part = path.with_extension("iso.part");
    let mut cmd = Command::new("curl");
    cmd.args(["-fL", "--retry", "3", "-o"])
        .arg(&part)
        .arg(&gt.url);
    let got = run(&mut cmd, "curl")
        .and_then(|_| sha256(&part))
        .inspect_err(|_| drop(fs::remove_file(&part)))?;
    if !got.eq_ignore_ascii_case(&gt.sha256) {
        let _ = fs::remove_file(&part);
        bail!("sha256 mismatch: expected {}, got {got}", gt.sha256);
    }
    fs::rename(&part, &path)?;
    Ok(path)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_lock_and_builds_iso_path() {
        let gt = parse_lock(r#"{"guest_tools":{"version":"1","url":"u","sha256":"h"}}"#).unwrap();
        assert_eq!((&*gt.version, &*gt.url, &*gt.sha256), ("1", "u", "h"));
        let p = iso_path(&Paths::with_root("/t"), &gt);
        assert_eq!(p, PathBuf::from("/t/data/media/utm-guest-tools-1.iso"));
    }
}
