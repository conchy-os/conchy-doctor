//! Read-only gaming readiness check (`conchy-gaming`, `vm.max_map_count`, `nofile`, `ntsync`).

use std::fs;
use std::path::Path;

use crate::ctx::Ctx;
use crate::report::{Check, Status};

const TARGET_MAX_MAP_COUNT: u64 = 2_147_483_642;
const TARGET_NOFILE: u64 = 524_288;

/// Snapshot of gaming-related system configuration read from disk.
#[derive(Debug, Default)]
pub struct GamingSnapshot {
    pub metapackage_installed: bool,
    pub max_map_count: Option<u64>,
    pub nofile_limit: Option<u64>,
    pub ntsync_dev: bool,
    pub ntsync_configured: bool,
}

/// Checks whether the Conchy gaming profile and kernel/ulimit tuning are active.
pub fn check(ctx: &Ctx) -> Check {
    let snap = collect(&ctx.sys(""));
    evaluate(&snap)
}

fn collect(root: &Path) -> GamingSnapshot {
    let metapackage_installed = root
        .join("usr/share/conchy/build-info/conchy-gaming")
        .is_file()
        || root
            .join("usr/share/conchy/system/20-conchy-gaming.kdl")
            .is_file();

    let max_map_count = read_proc_max_map_count(root).or_else(|| read_sysctl_max_map_count(root));
    let nofile_limit = read_limits_nofile(root);
    let ntsync_dev = root.join("dev/ntsync").exists();
    let ntsync_configured = has_modules_load_entry(root, "ntsync");

    GamingSnapshot {
        metapackage_installed,
        max_map_count,
        nofile_limit,
        ntsync_dev,
        ntsync_configured,
    }
}

/// Pure decision logic for gaming readiness checks.
pub fn evaluate(snap: &GamingSnapshot) -> Check {
    let mut details = Vec::new();
    let mut missing = Vec::new();

    let map_ok = snap
        .max_map_count
        .is_some_and(|v| v >= TARGET_MAX_MAP_COUNT);
    match snap.max_map_count {
        Some(v) => details.push(format!("vm.max_map_count = {v}")),
        None => details.push("vm.max_map_count: unset".into()),
    }
    if !map_ok {
        missing.push(format!("vm.max_map_count>={TARGET_MAX_MAP_COUNT}"));
    }

    let nofile_ok = snap.nofile_limit.is_some_and(|v| v >= TARGET_NOFILE);
    match snap.nofile_limit {
        Some(v) => details.push(format!("nofile limit = {v}")),
        None => details.push("nofile limit: default".into()),
    }
    if !nofile_ok {
        missing.push(format!("nofile>={TARGET_NOFILE}"));
    }

    let ntsync_ok = snap.ntsync_dev || snap.ntsync_configured;
    details.push(format!(
        "ntsync: dev={}, modules-load={}",
        snap.ntsync_dev, snap.ntsync_configured
    ));
    if !ntsync_ok {
        missing.push("ntsync".into());
    }

    details.push(format!(
        "conchy-gaming profile: {}",
        if snap.metapackage_installed {
            "installed"
        } else {
            "not installed"
        }
    ));

    if map_ok && nofile_ok && ntsync_ok {
        return Check {
            id: "gaming",
            title: "Gaming",
            status: Status::Ok,
            summary: "gaming tuning active (max_map_count, nofile, ntsync)".into(),
            details,
            hint: None,
        };
    }

    if !snap.metapackage_installed {
        return Check {
            id: "gaming",
            title: "Gaming",
            status: Status::Info,
            summary: "gaming profile not installed".into(),
            details,
            hint: None,
        };
    }

    Check {
        id: "gaming",
        title: "Gaming",
        status: Status::Warn,
        summary: format!("gaming tuning incomplete (missing: {})", missing.join(", ")),
        details,
        hint: Some(
            "Run `conchy-system apply` and reboot to activate gaming kernel/ulimit tuning.".into(),
        ),
    }
}

fn read_proc_max_map_count(root: &Path) -> Option<u64> {
    fs::read_to_string(root.join("proc/sys/vm/max_map_count"))
        .ok()?
        .trim()
        .parse()
        .ok()
}

fn read_sysctl_max_map_count(root: &Path) -> Option<u64> {
    let dir = root.join("etc/sysctl.d");
    let entries = fs::read_dir(dir).ok()?;
    let mut best: Option<u64> = None;
    for entry in entries.flatten() {
        let Ok(raw) = fs::read_to_string(entry.path()) else {
            continue;
        };
        for line in raw.lines() {
            let trimmed = line.trim();
            if trimmed.is_empty() || trimmed.starts_with('#') {
                continue;
            }
            if let Some((k, v)) = trimmed.split_once('=')
                && k.trim() == "vm.max_map_count"
                && let Ok(val) = v.trim().parse::<u64>()
            {
                best = Some(best.map_or(val, |prev| prev.max(val)));
            }
        }
    }
    best
}

fn read_limits_nofile(root: &Path) -> Option<u64> {
    let dir = root.join("etc/security/limits.d");
    let entries = fs::read_dir(dir).ok()?;
    let mut best: Option<u64> = None;
    for entry in entries.flatten() {
        let Ok(raw) = fs::read_to_string(entry.path()) else {
            continue;
        };
        for line in raw.lines() {
            let trimmed = line.trim();
            if trimmed.is_empty() || trimmed.starts_with('#') {
                continue;
            }
            let cols: Vec<&str> = trimmed.split_whitespace().collect();
            if cols.len() >= 4
                && cols[2] == "nofile"
                && let Ok(val) = cols[3].parse::<u64>()
            {
                best = Some(best.map_or(val, |prev| prev.max(val)));
            }
        }
    }
    best
}

fn has_modules_load_entry(root: &Path, module: &str) -> bool {
    let dir = root.join("etc/modules-load.d");
    let Ok(entries) = fs::read_dir(dir) else {
        return false;
    };
    for entry in entries.flatten() {
        let Ok(raw) = fs::read_to_string(entry.path()) else {
            continue;
        };
        if raw.lines().any(|l| l.trim() == module) {
            return true;
        }
    }
    false
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn gaming_check_is_ok_when_all_tuning_items_are_present() {
        let dir = tempfile::tempdir().unwrap();
        let r = dir.path();
        fs::create_dir_all(r.join("usr/share/conchy/build-info")).unwrap();
        fs::write(
            r.join("usr/share/conchy/build-info/conchy-gaming"),
            "pkgname=conchy-gaming\n",
        )
        .unwrap();
        fs::create_dir_all(r.join("etc/sysctl.d")).unwrap();
        fs::write(
            r.join("etc/sysctl.d/90-conchy.conf"),
            "vm.max_map_count = 2147483642\n",
        )
        .unwrap();
        fs::create_dir_all(r.join("etc/security/limits.d")).unwrap();
        fs::write(
            r.join("etc/security/limits.d/90-conchy.conf"),
            "* soft nofile 524288\n* hard nofile 1048576\n",
        )
        .unwrap();
        fs::create_dir_all(r.join("etc/modules-load.d")).unwrap();
        fs::write(r.join("etc/modules-load.d/90-conchy.conf"), "ntsync\n").unwrap();

        let snap = collect(r);
        let res = evaluate(&snap);
        assert_eq!(res.status, Status::Ok);
        assert!(res.hint.is_none());
    }

    #[test]
    fn gaming_check_warns_when_profile_installed_but_tuning_missing() {
        let snap = GamingSnapshot {
            metapackage_installed: true,
            max_map_count: Some(65530),
            nofile_limit: None,
            ntsync_dev: false,
            ntsync_configured: false,
        };
        let res = evaluate(&snap);
        assert_eq!(res.status, Status::Warn);
        assert!(res.hint.is_some());
    }
}
