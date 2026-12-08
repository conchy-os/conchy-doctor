//! Conchy's own programs: installed from a package or a local build, which
//! package version, and whether they run.

use std::collections::BTreeMap;
use std::path::Path;
use std::process::Command;

use serde::Deserialize;

use crate::ctx::{Ctx, user_processes};
use crate::report::{Check, Status};

/// `(program, package)`. The core three make a Conchy desktop.
const COMPONENTS: &[(&str, &str)] = &[
    ("conchy-session", "conchy-session"),
    ("conchy-wm", "conchy-wm"),
    ("conchy-shell", "conchy-shell"),
    ("conchy-config", "conchy-config"),
    ("xdg-desktop-portal-conchy", "xdg-desktop-portal-conchy"),
    ("conchy-files", "conchy-files"),
    ("conchy-lock", "conchy-lock"),
    ("conchy-shot", "conchy-shot"),
    ("conchy-greet", "conchy-greet"),
    ("conchy-idle", "conchy-idle"),
    ("conchy-vpnx", "conchy-vpnx"),
    ("conchy-doctor", "conchy-doctor"),
    ("conchy-system", "conchy-system"),
    ("conchy-update", "conchy-pkg"),
    ("conchy-snap-boot", "conchy-snap-boot"),
    ("conchy-dev", "conchy-dev"),
    ("conchy-install", "conchy-install"),
];
const CORE: &[&str] = &["conchy-session", "conchy-wm", "conchy-shell"];

#[derive(Debug, Deserialize)]
struct DevOverridesFile {
    #[serde(default)]
    overrides: BTreeMap<String, DevOverrideEntry>,
}

#[derive(Debug, Deserialize)]
struct DevOverrideEntry {
    #[serde(default)]
    version: String,
    #[serde(default)]
    git_commit: String,
    #[serde(default)]
    dirty: bool,
    #[serde(default)]
    source_dir: String,
}

fn read_dev_overrides(ctx: &Ctx) -> BTreeMap<String, DevOverrideEntry> {
    let Ok(raw) = std::fs::read_to_string(ctx.sys("var/lib/conchy-dev/overrides.json")) else {
        return BTreeMap::new();
    };
    serde_json::from_str::<DevOverridesFile>(&raw)
        .map(|f| f.overrides)
        .unwrap_or_default()
}

#[derive(Debug, Clone, PartialEq, Eq)]
struct BuildInfo {
    version: Option<String>,
    commit: Option<String>,
}

fn read_build_info(ctx: &Ctx, package: &str) -> Option<BuildInfo> {
    let raw =
        std::fs::read_to_string(ctx.sys(&format!("usr/share/conchy/build-info/{package}"))).ok()?;
    let mut version = None;
    let mut commit = None;
    for line in raw.lines() {
        if let Some(v) = line.strip_prefix("version=") {
            let v = v.trim();
            if !v.is_empty() {
                version = Some(v.to_string());
            }
        } else if let Some(c) = line.strip_prefix("commit=") {
            let c = c.trim();
            if !c.is_empty() {
                commit = Some(c.to_string());
            }
        }
    }
    (version.is_some() || commit.is_some()).then_some(BuildInfo { version, commit })
}

pub fn check(ctx: &Ctx) -> Check {
    let mut c = Check::new("components", "Components");
    let procs = user_processes(ctx);
    let packages = PackageDb::detect(ctx);
    let dev_overrides = read_dev_overrides(ctx);
    let conchy = ctx
        .var("XDG_CURRENT_DESKTOP")
        .is_some_and(|d| d.split(':').any(|d| d.eq_ignore_ascii_case("conchy")));
    let mut missing_core = Vec::new();
    let mut local = 0;
    let mut found = 0;
    for (program, package) in COMPONENTS {
        let running = procs.iter().any(|(_, n)| n == program);
        let state = if running { ", running" } else { "" };
        let build_info = read_build_info(ctx, package);
        let dev_ov = dev_overrides.get(*package);
        match ctx.which_or_libexec(program) {
            Some(path) => {
                found += 1;
                let source = if let Some(ov) = dev_ov {
                    local += 1;
                    let dirty_mark = if ov.dirty { "*" } else { "" };
                    format!(
                        "conchy-dev override {} (commit {}{}, {})",
                        ov.version, ov.git_commit, dirty_mark, ov.source_dir
                    )
                } else if is_system_path(ctx, &path) {
                    let db_ver = packages.version(ctx, package);
                    let ver =
                        db_ver.or_else(|| build_info.as_ref().and_then(|b| b.version.clone()));
                    let commit_suffix = build_info
                        .as_ref()
                        .and_then(|b| b.commit.as_deref())
                        .map(|c| format!(" ({})", &c[..c.len().min(7)]))
                        .unwrap_or_default();
                    match ver {
                        Some(v) => format!("package {v}{commit_suffix}"),
                        None if !commit_suffix.is_empty() => format!("package{commit_suffix}"),
                        None => "not from a known package".into(),
                    }
                } else {
                    local += 1;
                    format!("local conchy-dev build {}", path.display())
                };
                c.detail(format!("{program}: {source}{state}"));
            }
            None => {
                if let Some(ov) = dev_ov {
                    local += 1;
                    c.detail(format!(
                        "{program}: conchy-dev override {} recorded ({})",
                        ov.version, ov.source_dir
                    ));
                } else {
                    if CORE.contains(program) {
                        missing_core.push(*program);
                    }
                    c.detail(format!("{program}: not installed{state}"));
                }
            }
        }
    }
    if conchy && !missing_core.is_empty() {
        c.raise(Status::Warn);
        c.hint(format!(
            "Core components missing from PATH: {}.",
            missing_core.join(", ")
        ));
    }
    if local > 0 {
        c.raise(Status::Info);
    }
    c.summary = if local > 0 {
        format!("{found} installed, {local} from a local build")
    } else {
        format!("{found} installed")
    };
    c
}

fn is_system_path(ctx: &Ctx, path: &Path) -> bool {
    path.starts_with(ctx.sys("usr"))
        || path.starts_with("/usr/")
        || path.starts_with("/bin/")
        || path.starts_with("/sbin/")
}

/// The package manager to ask.
enum PackageDb {
    Xbps,
    Pacman,
    None,
}

impl PackageDb {
    fn detect(ctx: &Ctx) -> Self {
        if !ctx.live() {
            Self::None
        } else if ctx.which("xbps-query").is_some() {
            Self::Xbps
        } else if ctx.which("pacman").is_some() {
            Self::Pacman
        } else {
            Self::None
        }
    }

    /// Conchy packages are dated (`YYYYMMDD`), so the version says how old
    /// the build is.
    fn version(&self, _ctx: &Ctx, package: &str) -> Option<String> {
        let out = match self {
            Self::Xbps => Command::new("xbps-query")
                .args(["-p", "pkgver", package])
                .output()
                .ok()?,
            Self::Pacman => Command::new("pacman").args(["-Q", package]).output().ok()?,
            Self::None => return None,
        };
        if !out.status.success() {
            return None;
        }
        let text = String::from_utf8_lossy(&out.stdout).trim().to_string();
        // `pacman -Q` says `name version`, xbps `name-version_revision`.
        let version = text
            .strip_prefix(package)
            .map(|v| v.trim_start_matches(['-', ' ']).to_string())
            .unwrap_or(text);
        (!version.is_empty()).then_some(version)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn local_builds_and_missing_core_parts_are_reported() {
        use std::os::unix::fs::PermissionsExt;
        let dir = tempfile::tempdir().unwrap();
        let bin = dir.path().join("bin");
        std::fs::create_dir_all(&bin).unwrap();
        let shell = bin.join("conchy-shell");
        std::fs::write(&shell, "#!/bin/sh\n").unwrap();
        std::fs::set_permissions(&shell, std::fs::Permissions::from_mode(0o755)).unwrap();
        let ctx = Ctx::fake(
            dir.path(),
            &[
                ("PATH", bin.to_str().unwrap()),
                ("XDG_CURRENT_DESKTOP", "conchy"),
            ],
        );
        let c = check(&ctx);
        assert_eq!(c.status, Status::Warn, "{c:?}");
        assert!(c.summary.contains("1 from a local build"));
        assert!(
            c.details
                .iter()
                .any(|d| d.starts_with("conchy-shell: local conchy-dev build"))
        );
        assert!(c.hint.unwrap().contains("conchy-session, conchy-wm"));
    }

    #[test]
    fn packaged_components_show_build_info_commit() {
        use std::os::unix::fs::PermissionsExt;
        let dir = tempfile::tempdir().unwrap();
        let bin = dir.path().join("usr/bin");
        let bi = dir.path().join("usr/share/conchy/build-info");
        std::fs::create_dir_all(&bin).unwrap();
        std::fs::create_dir_all(&bi).unwrap();
        let shell = bin.join("conchy-shell");
        std::fs::write(&shell, "#!/bin/sh\n").unwrap();
        std::fs::set_permissions(&shell, std::fs::Permissions::from_mode(0o755)).unwrap();
        std::fs::write(
            bi.join("conchy-shell"),
            "pkgname=conchy-shell\nversion=20261207_1\ncommit=abcdef1234567890\n",
        )
        .unwrap();

        let ctx = Ctx::fake(dir.path(), &[("PATH", bin.to_str().unwrap())]);
        let c = check(&ctx);
        assert!(
            c.details
                .iter()
                .any(|d| d == "conchy-shell: package 20261207_1 (abcdef1)"),
            "{:?}",
            c.details
        );
    }

    #[test]
    fn libexec_portal_binary_is_discovered_with_build_info() {
        use std::os::unix::fs::PermissionsExt;
        let dir = tempfile::tempdir().unwrap();
        let libexec = dir.path().join("usr/libexec");
        let bi = dir.path().join("usr/share/conchy/build-info");
        std::fs::create_dir_all(&libexec).unwrap();
        std::fs::create_dir_all(&bi).unwrap();
        let portal = libexec.join("xdg-desktop-portal-conchy");
        std::fs::write(&portal, "#!/bin/sh\n").unwrap();
        std::fs::set_permissions(&portal, std::fs::Permissions::from_mode(0o755)).unwrap();
        std::fs::write(
            bi.join("xdg-desktop-portal-conchy"),
            "pkgname=xdg-desktop-portal-conchy\nversion=20261207_1\ncommit=9fd881b0f71f\n",
        )
        .unwrap();

        let ctx = Ctx::fake(dir.path(), &[("PATH", "")]);
        let c = check(&ctx);
        assert!(
            c.details
                .iter()
                .any(|d| d == "xdg-desktop-portal-conchy: package 20261207_1 (9fd881b)"),
            "{:?}",
            c.details
        );
    }

    #[test]
    fn conchy_dev_overrides_are_reported() {
        use std::os::unix::fs::PermissionsExt;
        let dir = tempfile::tempdir().unwrap();
        let bin = dir.path().join("usr/bin");
        let ov_dir = dir.path().join("var/lib/conchy-dev");
        std::fs::create_dir_all(&bin).unwrap();
        std::fs::create_dir_all(&ov_dir).unwrap();
        let shell = bin.join("conchy-shell");
        std::fs::write(&shell, "#!/bin/sh\n").unwrap();
        std::fs::set_permissions(&shell, std::fs::Permissions::from_mode(0o755)).unwrap();
        std::fs::write(
            ov_dir.join("overrides.json"),
            r#"{"overrides":{"conchy-shell":{"version":"20261208.1.999_1","git_commit":"abc1234","dirty":true,"source_dir":"/home/u/src/conchy/conchy-shell"}}}"#,
        )
        .unwrap();

        let ctx = Ctx::fake(dir.path(), &[("PATH", bin.to_str().unwrap())]);
        let c = check(&ctx);
        assert_eq!(c.status, Status::Info);
        assert!(c.summary.contains("1 from a local build"));
        assert!(
            c.details
                .iter()
                .any(|d| d.contains("conchy-dev override 20261208.1.999_1 (commit abc1234*"))
        );
    }
}
