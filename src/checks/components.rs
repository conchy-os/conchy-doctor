//! Conchy's own programs: installed from a package or a local build, which
//! package version, and whether they run.

use std::path::Path;
use std::process::Command;

use crate::ctx::{Ctx, user_processes};
use crate::report::{Check, Status};

/// `(program, package)`. The core three make a Conchy desktop.
const COMPONENTS: &[(&str, &str)] = &[
    ("conchy-session", "conchy-session"),
    ("conchy-wm", "conchy-wm"),
    ("conchy-shell", "conchy-shell"),
    ("conchy-config", "conchy-config"),
    ("xdg-desktop-portal-conchy", "conchy-portal"),
    ("conchy-files", "conchy-files"),
    ("conchy-lock", "conchy-lock"),
    ("conchy-shot", "conchy-shot"),
    ("conchy-vpnx", "conchy-vpnx"),
    ("conchy-doctor", "conchy-doctor"),
];
const CORE: &[&str] = &["conchy-session", "conchy-wm", "conchy-shell"];

pub fn check(ctx: &Ctx) -> Check {
    let mut c = Check::new("components", "Components");
    let procs = user_processes(ctx);
    let packages = PackageDb::detect(ctx);
    let conchy = ctx
        .var("XDG_CURRENT_DESKTOP")
        .is_some_and(|d| d.split(':').any(|d| d.eq_ignore_ascii_case("conchy")));
    let mut missing_core = Vec::new();
    let mut local = 0;
    let mut found = 0;
    for (program, package) in COMPONENTS {
        let running = procs.iter().any(|(_, n)| n == program);
        let state = if running { ", running" } else { "" };
        match ctx.which(program) {
            Some(path) => {
                found += 1;
                let source = if is_system_path(&path) {
                    match packages.version(ctx, package) {
                        Some(v) => format!("package {v}"),
                        None => "not from a known package".into(),
                    }
                } else {
                    local += 1;
                    format!("local build {}", path.display())
                };
                c.detail(format!("{program}: {source}{state}"));
            }
            None => {
                if CORE.contains(program) {
                    missing_core.push(*program);
                }
                c.detail(format!("{program}: not installed{state}"));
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

fn is_system_path(path: &Path) -> bool {
    path.starts_with("/usr/") || path.starts_with("/bin/") || path.starts_with("/sbin/")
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
                .any(|d| d.starts_with("conchy-shell: local build"))
        );
        assert!(c.hint.unwrap().contains("conchy-session, conchy-wm"));
    }
}
