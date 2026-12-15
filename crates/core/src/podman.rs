use std::collections::HashMap;
use std::process::Command;

use anyhow::{bail, Context, Result};
use serde::Deserialize;

pub fn podman(args: &[&str]) -> Result<String> {
    let out = Command::new("podman")
        .args(args)
        .output()
        .context("run podman")?;
    if !out.status.success() {
        let stderr = String::from_utf8_lossy(&out.stderr);
        bail!("podman {} failed: {}", args.join(" "), stderr.trim());
    }
    Ok(String::from_utf8_lossy(&out.stdout).into_owned())
}

pub fn version() -> Result<String> {
    let out = podman(&["version", "--format", "{{.Client.Version}}"])?;
    Ok(out.trim().to_owned())
}

pub fn rootless() -> Result<bool> {
    Ok(podman(&["info", "--format", "{{.Host.Security.Rootless}}"])?.trim() == "true")
}

#[derive(Debug, Deserialize)]
#[serde(rename_all = "PascalCase")]
pub struct Image {
    pub id: String,
    #[serde(default)]
    pub names: Vec<String>,
    #[serde(default)]
    pub digest: String,
    #[serde(default)]
    pub size: u64,
}

#[derive(Debug, Deserialize)]
#[serde(rename_all = "PascalCase")]
pub struct Container {
    pub id: String,
    pub names: Vec<String>,
    pub state: String,
    pub labels: Option<HashMap<String, String>>,
}

pub fn parse_images(json: &str) -> Result<Vec<Image>> {
    Ok(serde_json::from_str(json)?)
}

pub fn parse_containers(json: &str) -> Result<Vec<Container>> {
    Ok(serde_json::from_str(json)?)
}

pub fn images(reference_filter: &str) -> Result<Vec<Image>> {
    let filter = format!("reference={reference_filter}");
    let args = ["images", "--format", "json", "--filter", &filter];
    parse_images(&podman(&args)?)
}

pub fn containers_with_label(label: &str) -> Result<Vec<Container>> {
    let filter = format!("label={label}");
    let args = ["ps", "-a", "--format", "json", "--filter", &filter];
    parse_containers(&podman(&args)?)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_podman_json() {
        let json = r#"[{"Id":"sha256:1","Names":["ghcr.io/a/b:1"],"Digest":"sha256:d","Size":42}]"#;
        let image = &parse_images(json).unwrap()[0];
        assert_eq!((image.id.as_str(), image.size), ("sha256:1", 42));
        assert_eq!((image.digest.as_str(), image.names.len()), ("sha256:d", 1));
        let json = r#"[{"Id":"c1","Names":["floatspace-vm-x"],"State":"running","Labels":{"floatspace.vm":"x"}}]"#;
        let container = &parse_containers(json).unwrap()[0];
        assert_eq!(container.state, "running");
        assert_eq!(container.labels.as_ref().unwrap()["floatspace.vm"], "x");
    }
}
