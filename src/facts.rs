//! Hardware knowledge base generator (`conchy-doctor --facts`).
//!
//! Writes a concise Markdown summary of this machine's hardware identity,
//! drivers, matched Conchy device profile, audio/touchpad/sleep state, and
//! active diagnostics to `~/.local/share/conchy/knowledge/device.md` (respecting
//! `XDG_DATA_HOME`). AI assistants using `conchy-skill` read this file first so
//! their answers are grounded in the actual hardware.

use std::fmt::Write as _;
use std::fs;
use std::path::{Path, PathBuf};

use anyhow::{Context, Result};
use serde::Serialize;

use crate::checks::gpu;
use crate::ctx::Ctx;
use crate::device_profile::{self, DmiIdentity};
use crate::report::{Check, Report, Status, System};
use crate::sleep;

#[derive(Debug, Clone, Serialize)]
pub struct DrmDriverFact {
    pub card: String,
    pub driver: String,
}

#[derive(Debug, Clone, Serialize)]
pub struct CheckSummary {
    pub id: String,
    pub title: String,
    pub status: Status,
    pub summary: String,
    pub details: Vec<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub hint: Option<String>,
}

impl From<&Check> for CheckSummary {
    fn from(c: &Check) -> Self {
        Self {
            id: c.id.to_string(),
            title: c.title.to_string(),
            status: c.status,
            summary: c.summary.clone(),
            details: c.details.clone(),
            hint: c.hint.clone(),
        }
    }
}

#[derive(Debug, Clone, Serialize)]
pub struct SleepFact {
    pub status: Status,
    pub summary: String,
    pub active_mem_sleep: Option<String>,
    pub supported_mem_sleep: Vec<String>,
    pub power_states: Vec<String>,
    pub hibernation_ready: bool,
    pub findings: Vec<String>,
}

#[derive(Debug, Clone, Serialize)]
pub struct MatchedProfile {
    pub path: String,
    pub content: String,
}

#[derive(Debug, Clone, Serialize)]
pub struct DeviceFacts {
    pub generated: String,
    pub system: System,
    pub dmi: DmiIdentity,
    pub drm_drivers: Vec<DrmDriverFact>,
    pub gpu_check: Option<CheckSummary>,
    pub audio_check: Option<CheckSummary>,
    pub touchpad_drivers: Vec<String>,
    pub sleep: SleepFact,
    pub matched_profile: Option<MatchedProfile>,
    pub active_issues: Vec<CheckSummary>,
}

/// Default destination: `$XDG_DATA_HOME/conchy/knowledge/device.md` or
/// `~/.local/share/conchy/knowledge/device.md`.
pub fn default_output_path(ctx: &Ctx) -> Result<PathBuf> {
    let data_home = ctx
        .data_home()
        .context("cannot determine XDG_DATA_HOME or HOME for device knowledge path")?;
    Ok(data_home.join("conchy/knowledge/device.md"))
}

/// Collects hardware facts, matched device profile, and active diagnostics.
pub fn collect(ctx: &Ctx, report: &Report) -> DeviceFacts {
    let root = ctx.sys("/");
    let dmi = device_profile::read_dmi_identity(&root);

    let drm_drivers = gpu::drm_cards(ctx)
        .into_iter()
        .map(|c| DrmDriverFact {
            card: c.name,
            driver: c.driver,
        })
        .collect();

    let gpu_check = report
        .checks
        .iter()
        .find(|c| c.id == "gpu")
        .map(CheckSummary::from);

    let audio_check = report
        .checks
        .iter()
        .find(|c| c.id == "audio")
        .map(CheckSummary::from);

    let touchpad_drivers =
        device_profile::detect_touchpad_drivers(&ctx.sys("/proc/bus/input/devices"));

    let sleep_rep = sleep::inspect_sleep(ctx, None);
    let hibernation_ready = sleep_rep.hibernation.disk_supported
        && sleep_rep.hibernation.swap_active
        && sleep_rep.hibernation.cmdline_has_resume;
    let sleep = SleepFact {
        status: sleep_rep.status,
        summary: sleep_rep.summary,
        active_mem_sleep: sleep_rep.mem_sleep.active,
        supported_mem_sleep: sleep_rep.mem_sleep.supported,
        power_states: sleep_rep.power_states,
        hibernation_ready,
        findings: sleep_rep.findings,
    };

    let profiles_dir = ctx.sys("/usr/share/conchy/device-profiles");
    let matched_profile =
        device_profile::find_matching_profile(&profiles_dir, &dmi).map(|profile_path| {
            let rel = profile_path
                .strip_prefix(&profiles_dir)
                .map(|p| format!("/usr/share/conchy/device-profiles/{}", p.display()))
                .unwrap_or_else(|_| profile_path.display().to_string());
            let content = fs::read_to_string(&profile_path).unwrap_or_default();
            MatchedProfile { path: rel, content }
        });

    let active_issues = report
        .checks
        .iter()
        .filter(|c| matches!(c.status, Status::Warn | Status::Fail))
        .map(CheckSummary::from)
        .collect();

    DeviceFacts {
        generated: report.generated.clone(),
        system: report.system.clone(),
        dmi,
        drm_drivers,
        gpu_check,
        audio_check,
        touchpad_drivers,
        sleep,
        matched_profile,
        active_issues,
    }
}

/// Renders `facts` into a clean Markdown document for AI assistants and users.
pub fn render_markdown(facts: &DeviceFacts) -> String {
    let mut out = String::new();
    let _ = writeln!(out, "# Conchy OS Device Knowledge Base");
    let _ = writeln!(out);
    let _ = writeln!(
        out,
        "> Generated by `conchy-doctor --facts` on {} · {} · kernel {} ({})",
        facts.generated, facts.system.os, facts.system.kernel, facts.system.arch
    );
    let _ = writeln!(out);

    // Hardware Model (DMI)
    let _ = writeln!(out, "## Hardware Model (DMI)");
    let _ = writeln!(out);
    let _ = writeln!(
        out,
        "- **Vendor (`sys_vendor`)**: {}",
        facts.dmi.sys_vendor.as_deref().unwrap_or("unknown")
    );
    let _ = writeln!(
        out,
        "- **Product (`product_name`)**: {}",
        facts.dmi.product_name.as_deref().unwrap_or("unknown")
    );
    let _ = writeln!(
        out,
        "- **Family (`product_family`)**: {}",
        facts.dmi.product_family.as_deref().unwrap_or("unknown")
    );
    if let Some(board) = &facts.dmi.board_name {
        let _ = writeln!(out, "- **Board (`board_name`)**: {board}");
    }
    let _ = writeln!(out);

    // GPU & DRM Drivers
    let _ = writeln!(out, "## GPU & DRM Drivers");
    let _ = writeln!(out);
    if facts.drm_drivers.is_empty() {
        let _ = writeln!(out, "- **DRM cards**: none detected");
    } else {
        for card in &facts.drm_drivers {
            let _ = writeln!(
                out,
                "- **DRM `{}`**: kernel driver `{}`",
                card.card, card.driver
            );
        }
    }
    if let Some(gpu) = &facts.gpu_check {
        let _ = writeln!(
            out,
            "- **GPU check (`{}`)**: {}",
            status_label(gpu.status),
            gpu.summary
        );
        for d in &gpu.details {
            let _ = writeln!(out, "  - {d}");
        }
    }
    let _ = writeln!(out);

    // Audio, Touchpad & Sleep
    let _ = writeln!(out, "## Audio, Touchpad & Sleep");
    let _ = writeln!(out);
    if let Some(audio) = &facts.audio_check {
        let _ = writeln!(
            out,
            "- **Audio (`{}`)**: {}",
            status_label(audio.status),
            audio.summary
        );
        for d in &audio.details {
            let _ = writeln!(out, "  - {d}");
        }
    } else {
        let _ = writeln!(out, "- **Audio**: not checked");
    }
    if facts.touchpad_drivers.is_empty() {
        let _ = writeln!(out, "- **Touchpad drivers**: none detected");
    } else {
        let _ = writeln!(
            out,
            "- **Touchpad drivers**: {}",
            facts.touchpad_drivers.join(", ")
        );
    }
    let _ = writeln!(
        out,
        "- **Sleep (`{}`)**: {}",
        status_label(facts.sleep.status),
        facts.sleep.summary
    );
    let _ = writeln!(
        out,
        "  - Active `mem_sleep`: {}",
        facts.sleep.active_mem_sleep.as_deref().unwrap_or("unknown")
    );
    if !facts.sleep.supported_mem_sleep.is_empty() {
        let _ = writeln!(
            out,
            "  - Supported `mem_sleep`: {}",
            facts.sleep.supported_mem_sleep.join(", ")
        );
    }
    if !facts.sleep.power_states.is_empty() {
        let _ = writeln!(
            out,
            "  - Kernel power states: {}",
            facts.sleep.power_states.join(", ")
        );
    }
    let _ = writeln!(
        out,
        "  - Hibernation ready: {}",
        if facts.sleep.hibernation_ready {
            "yes"
        } else {
            "no"
        }
    );
    for finding in &facts.sleep.findings {
        let _ = writeln!(out, "  - Finding: {finding}");
    }
    let _ = writeln!(out);

    // Matched Device Profile
    let _ = writeln!(out, "## Matched Device Profile");
    let _ = writeln!(out);
    if let Some(profile) = &facts.matched_profile {
        let _ = writeln!(out, "- **Profile**: `{}`", profile.path);
        let trimmed = profile.content.trim();
        if !trimmed.is_empty() {
            let _ = writeln!(out);
            let _ = writeln!(out, "```kdl");
            let _ = writeln!(out, "{trimmed}");
            let _ = writeln!(out, "```");
        }
    } else {
        let _ = writeln!(
            out,
            "No matching device profile found under `/usr/share/conchy/device-profiles`."
        );
        let _ = writeln!(
            out,
            "Run `conchy-doctor device-profile` to draft one for this hardware."
        );
    }
    let _ = writeln!(out);

    // Active Diagnostics (warn / fail)
    let _ = writeln!(out, "## Active Warnings & Failures");
    let _ = writeln!(out);
    if facts.active_issues.is_empty() {
        let _ = writeln!(out, "None — no active `warn` or `fail` diagnostics.");
    } else {
        for issue in &facts.active_issues {
            let _ = writeln!(
                out,
                "### {} (`{}` — `{}`)",
                issue.title,
                issue.id,
                status_label(issue.status)
            );
            let _ = writeln!(out);
            let _ = writeln!(out, "- **Summary**: {}", issue.summary);
            for detail in &issue.details {
                let _ = writeln!(out, "- {detail}");
            }
            if let Some(hint) = &issue.hint {
                let _ = writeln!(out, "- **Hint**: {}", hint.replace('\n', " "));
            }
            let _ = writeln!(out);
        }
    }

    out
}

/// Writes the rendered Markdown facts to `path`, creating parent directories.
pub fn write_markdown(path: &Path, facts: &DeviceFacts) -> Result<()> {
    if let Some(parent) = path.parent()
        && !parent.as_os_str().is_empty()
    {
        fs::create_dir_all(parent)
            .with_context(|| format!("create directory {}", parent.display()))?;
    }
    let md = render_markdown(facts);
    fs::write(path, md).with_context(|| format!("write {}", path.display()))
}

fn status_label(status: Status) -> &'static str {
    match status {
        Status::Ok => "ok",
        Status::Info => "info",
        Status::Warn => "warn",
        Status::Fail => "fail",
        Status::Skip => "skip",
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn sample_report() -> Report {
        let mut gpu = Check::new("gpu", "GPU").with(Status::Ok, "AMD Radeon — GPU rendering");
        gpu.detail("DRM card0: kernel driver amdgpu");
        let mut audio = Check::new("audio", "Audio").with(Status::Fail, "PipeWire is not running");
        audio.detail("pipewire: not running");
        audio.hint("Check `conchy-session logs pipewire`.");
        let mut cfg = Check::new("config", "Config").with(Status::Warn, "wm.kdl has a warning");
        cfg.detail("line 4: deprecated option");

        Report {
            generated: "2026-12-09 15:00".into(),
            system: System {
                os: "Conchy OS (Void)".into(),
                kernel: "6.12.0".into(),
                arch: "x86_64".into(),
            },
            checks: vec![gpu, audio, cfg],
        }
    }

    #[test]
    fn default_output_path_respects_xdg_data_home() {
        let ctx = Ctx::fake(
            Path::new("/"),
            &[("HOME", "/home/alice"), ("XDG_DATA_HOME", "/tmp/xdg-data")],
        );
        assert_eq!(
            default_output_path(&ctx).unwrap(),
            PathBuf::from("/tmp/xdg-data/conchy/knowledge/device.md")
        );

        let fallback_ctx = Ctx::fake(Path::new("/"), &[("HOME", "/home/alice")]);
        assert_eq!(
            default_output_path(&fallback_ctx).unwrap(),
            PathBuf::from("/home/alice/.local/share/conchy/knowledge/device.md")
        );
    }

    #[test]
    fn collect_and_render_includes_dmi_drm_profile_sleep_and_issues() {
        let root = tempfile::tempdir().unwrap();
        let r = root.path();

        // DMI
        fs::create_dir_all(r.join("sys/class/dmi/id")).unwrap();
        fs::write(r.join("sys/class/dmi/id/sys_vendor"), "Apple Inc.\n").unwrap();
        fs::write(r.join("sys/class/dmi/id/product_name"), "MacBookPro16,1\n").unwrap();
        fs::write(r.join("sys/class/dmi/id/product_family"), "MacBook Pro\n").unwrap();

        // DRM card0 -> amdgpu
        let pci = r.join("sys/devices/pci/0000:03:00.0");
        let drv = r.join("sys/bus/pci/drivers/amdgpu");
        fs::create_dir_all(&pci).unwrap();
        fs::create_dir_all(&drv).unwrap();
        fs::create_dir_all(r.join("sys/class/drm/card0")).unwrap();
        std::os::unix::fs::symlink(&pci, r.join("sys/class/drm/card0/device")).unwrap();
        std::os::unix::fs::symlink(&drv, pci.join("driver")).unwrap();

        // Touchpad
        fs::create_dir_all(r.join("proc/bus/input")).unwrap();
        fs::write(
            r.join("proc/bus/input/devices"),
            "N: Name=\"Apple SPI Trackpad bcm5974\"\n",
        )
        .unwrap();

        // Sleep
        fs::create_dir_all(r.join("sys/power")).unwrap();
        fs::write(r.join("sys/power/mem_sleep"), "s2idle [deep]\n").unwrap();
        fs::write(r.join("sys/power/state"), "freeze mem disk\n").unwrap();

        // Device profile
        let prof_dir = r.join("usr/share/conchy/device-profiles/apple");
        fs::create_dir_all(&prof_dir).unwrap();
        fs::write(
            prof_dir.join("macbookpro.kdl"),
            "device-match vendor=\"Apple Inc.\" product=\"MacBookPro\"\nkernel-param \"mem_sleep_default\" value=\"deep\"\n",
        )
        .unwrap();

        let ctx = Ctx::fake(r, &[("HOME", r.to_str().unwrap())]);
        let facts = collect(&ctx, &sample_report());

        assert_eq!(facts.dmi.sys_vendor.as_deref(), Some("Apple Inc."));
        assert_eq!(facts.dmi.product_name.as_deref(), Some("MacBookPro16,1"));
        assert_eq!(facts.dmi.product_family.as_deref(), Some("MacBook Pro"));
        assert_eq!(facts.drm_drivers.len(), 1);
        assert_eq!(facts.drm_drivers[0].driver, "amdgpu");
        assert_eq!(facts.touchpad_drivers, vec!["bcm5974"]);
        assert_eq!(facts.sleep.active_mem_sleep.as_deref(), Some("deep"));
        assert_eq!(
            facts.matched_profile.as_ref().map(|p| p.path.as_str()),
            Some("/usr/share/conchy/device-profiles/apple/macbookpro.kdl")
        );
        assert_eq!(facts.active_issues.len(), 2);

        let md = render_markdown(&facts);
        assert!(md.contains("# Conchy OS Device Knowledge Base"));
        assert!(md.contains("Apple Inc."));
        assert!(md.contains("MacBookPro16,1"));
        assert!(md.contains("MacBook Pro"));
        assert!(md.contains("kernel driver `amdgpu`"));
        assert!(md.contains("bcm5974"));
        assert!(md.contains("/usr/share/conchy/device-profiles/apple/macbookpro.kdl"));
        assert!(md.contains("mem_sleep_default"));
        assert!(md.contains("PipeWire is not running"));
        assert!(md.contains("wm.kdl has a warning"));
    }
}
