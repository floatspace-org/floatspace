use std::env;
use std::fs::{self, OpenOptions};
use std::path::Path;

use serde::Serialize;

#[derive(Debug, Serialize)]
pub struct Check {
    pub ok: bool,
    pub detail: String,
}

#[derive(Debug, Serialize)]
pub struct RenderNode {
    pub path: String,
    pub vendor: String,
    pub driver: Option<String>,
    pub accessible: bool,
}

#[derive(Debug, Serialize)]
pub struct HostReport {
    pub kvm: Check,
    pub podman: Check,
    pub rootless: Check,
    pub render_nodes: Vec<RenderNode>,
    pub selinux: Option<String>,
    pub session: Option<String>,
}

fn check(ok: bool, detail: String) -> Check {
    Check { ok, detail }
}

pub fn vendor_name(hex: &str) -> String {
    match hex.trim() {
        "0x1002" => "amd",
        "0x8086" => "intel",
        "0x10de" => "nvidia",
        other => other,
    }
    .to_owned()
}

fn accessible(path: &Path) -> bool {
    OpenOptions::new().read(true).write(true).open(path).is_ok()
}

fn render_nodes() -> Vec<RenderNode> {
    let Ok(entries) = fs::read_dir("/dev/dri") else {
        return Vec::new();
    };
    let mut nodes = Vec::new();
    for entry in entries.flatten() {
        let name = entry.file_name().to_string_lossy().into_owned();
        if !name.starts_with("renderD") {
            continue;
        }
        let device = Path::new("/sys/class/drm").join(&name).join("device");
        let vendor = fs::read_to_string(device.join("vendor"))
            .map_or_else(|_| "unknown".to_owned(), |v| vendor_name(&v));
        let driver = fs::read_link(device.join("driver"))
            .ok()
            .and_then(|p| p.file_name().map(|n| n.to_string_lossy().into_owned()));
        nodes.push(RenderNode {
            path: entry.path().display().to_string(),
            vendor,
            driver,
            accessible: accessible(&entry.path()),
        });
    }
    nodes
}

fn selinux() -> Option<String> {
    let value = fs::read_to_string("/sys/fs/selinux/enforce").ok()?;
    let state = match value.trim() {
        "1" => "enforcing",
        "0" => "permissive",
        other => other,
    };
    Some(state.to_owned())
}

pub fn report() -> HostReport {
    let kvm_ok = accessible(Path::new("/dev/kvm"));
    let kvm_detail = format!("/dev/kvm: {}", if kvm_ok { "ok" } else { "failed" });
    let kvm = check(kvm_ok, kvm_detail);
    let podman = match crate::podman::version() {
        Ok(v) => check(true, v),
        Err(e) => check(false, format!("{e:#}")),
    };
    let rootless = match crate::podman::rootless() {
        Ok(ok) => check(ok, format!("rootless={ok}")),
        Err(e) => check(false, format!("{e:#}")),
    };
    HostReport {
        kvm,
        podman,
        rootless,
        render_nodes: render_nodes(),
        selinux: selinux(),
        session: env::var("XDG_SESSION_TYPE").ok().filter(|s| !s.is_empty()),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn maps_vendor_ids() {
        assert_eq!(vendor_name("0x1002\n"), "amd");
        assert_eq!(vendor_name("0x10de"), "nvidia");
        assert_eq!(vendor_name("0x1234"), "0x1234");
    }
}
