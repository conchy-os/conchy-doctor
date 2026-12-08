//! Sleep and hibernation diagnostics (`conchy-doctor sleep`).

use std::fmt::Write as _;
use std::fs;
use std::path::Path;
use std::process::Command;

use serde::Serialize;

use crate::ctx::Ctx;
use crate::report::Status;

#[derive(Debug, Clone, Serialize, Default)]
pub struct MemSleepInfo {
    pub supported: Vec<String>,
    pub active: Option<String>,
}

#[derive(Debug, Clone, Serialize, Default)]
pub struct WakeupSource {
    pub name: String,
    pub sysfs_node: Option<String>,
    pub kind: String,
}

#[derive(Debug, Clone, Serialize, Default)]
pub struct ResidencyInfo {
    pub intel_slp_s0_residency_usec: Option<u64>,
    pub amd_s0ix_stats: Option<String>,
    pub suspend_success: Option<u64>,
    pub suspend_fail: Option<u64>,
    pub total_hw_sleep_usec: Option<u64>,
    pub last_failed_dev: Option<String>,
}

#[derive(Debug, Clone, Serialize, Default)]
pub struct NvidiaSleepInfo {
    pub detected: bool,
    pub preserve_video_memory_allocations: Option<bool>,
    pub has_elogind_sleep_hook: bool,
    pub has_modprobe_option: bool,
}

#[derive(Debug, Clone, Serialize, Default)]
pub struct HibernationInfo {
    pub disk_supported: bool,
    pub disk_modes: Vec<String>,
    pub active_disk_mode: Option<String>,
    pub swap_active: bool,
    pub cmdline_has_resume: bool,
    pub cmdline_has_resume_offset: bool,
}

#[derive(Debug, Clone, Serialize)]
pub struct SleepReport {
    pub status: Status,
    pub summary: String,
    pub mem_sleep: MemSleepInfo,
    pub power_states: Vec<String>,
    pub acpi_s_states: Vec<String>,
    pub enabled_acpi_wakeups: Vec<WakeupSource>,
    pub enabled_sysfs_wakeups: Vec<WakeupSource>,
    pub residency: ResidencyInfo,
    pub nvidia: NvidiaSleepInfo,
    pub hibernation: HibernationInfo,
    pub deep_sleep_reachable: bool,
    pub findings: Vec<String>,
    pub recommendations: Vec<String>,
}

impl SleepReport {
    pub fn to_text(&self, color: bool) -> String {
        let mut out = String::new();
        let (badge, reset) = if color {
            match self.status {
                Status::Ok => ("\x1b[32m✓\x1b[0m", ""),
                Status::Info => ("\x1b[36mℹ\x1b[0m", ""),
                Status::Warn => ("\x1b[33m⚠\x1b[0m", ""),
                Status::Fail => ("\x1b[31m✗\x1b[0m", ""),
                Status::Skip => ("\x1b[2m–\x1b[0m", ""),
            }
        } else {
            let m = match self.status {
                Status::Ok => "✓",
                Status::Info => "ℹ",
                Status::Warn => "⚠",
                Status::Fail => "✗",
                Status::Skip => "–",
            };
            (m, "")
        };
        let _ = writeln!(out, "{badge} Sleep Diagnostics: {}{reset}", self.summary);
        let _ = writeln!(
            out,
            "  mem_sleep: active={} supported=[{}]",
            self.mem_sleep.active.as_deref().unwrap_or("none"),
            self.mem_sleep.supported.join(", ")
        );
        let _ = writeln!(
            out,
            "  /sys/power/state: [{}]",
            self.power_states.join(", ")
        );
        if !self.acpi_s_states.is_empty() {
            let _ = writeln!(out, "  ACPI dmesg states: {}", self.acpi_s_states.join(" "));
        }
        if !self.enabled_acpi_wakeups.is_empty() {
            let names: Vec<&str> = self
                .enabled_acpi_wakeups
                .iter()
                .map(|w| w.name.as_str())
                .collect();
            let _ = writeln!(out, "  Enabled ACPI wakeups: {}", names.join(", "));
        }
        if !self.enabled_sysfs_wakeups.is_empty() {
            let names: Vec<&str> = self
                .enabled_sysfs_wakeups
                .iter()
                .map(|w| w.name.as_str())
                .collect();
            let _ = writeln!(out, "  Enabled device wakeups: {}", names.join(", "));
        }
        if let Some(v) = self.residency.intel_slp_s0_residency_usec {
            let _ = writeln!(out, "  Intel SLP_S0 residency: {v} usec");
        }
        if let Some(s) = &self.residency.amd_s0ix_stats {
            let _ = writeln!(out, "  AMD s0ix stats: {s}");
        }
        if let (Some(ok), Some(fail)) =
            (self.residency.suspend_success, self.residency.suspend_fail)
        {
            let _ = writeln!(out, "  Suspend stats: success={ok} fail={fail}");
        }
        let _ = writeln!(
            out,
            "  Hibernation (S4): disk_supported={} swap_active={} resume_cmdline={}",
            self.hibernation.disk_supported,
            self.hibernation.swap_active,
            self.hibernation.cmdline_has_resume
        );
        if self.nvidia.detected {
            let _ = writeln!(
                out,
                "  NVIDIA sleep: preserve_vmem={:?} hook={} modprobe={}",
                self.nvidia.preserve_video_memory_allocations,
                self.nvidia.has_elogind_sleep_hook,
                self.nvidia.has_modprobe_option
            );
        }
        for f in &self.findings {
            let _ = writeln!(out, "  • {f}");
        }
        if !self.recommendations.is_empty() {
            let _ = writeln!(out, "  Recommended actions:");
            for r in &self.recommendations {
                let _ = writeln!(out, "    -> {r}");
            }
        }
        out
    }
}

pub fn inspect_sleep(ctx: &Ctx, dmesg_override: Option<&str>) -> SleepReport {
    let mem_sleep = parse_bracket_modes(
        &fs::read_to_string(ctx.sys("sys/power/mem_sleep")).unwrap_or_default(),
    );
    let power_states: Vec<String> = fs::read_to_string(ctx.sys("sys/power/state"))
        .unwrap_or_default()
        .split_whitespace()
        .map(String::from)
        .collect();
    let disk_parsed =
        parse_bracket_modes(&fs::read_to_string(ctx.sys("sys/power/disk")).unwrap_or_default());

    let dmesg_text = match dmesg_override {
        Some(s) => s.to_string(),
        None => read_dmesg(ctx),
    };
    let acpi_s_states = parse_acpi_s_states(&dmesg_text);
    let enabled_acpi_wakeups = parse_proc_acpi_wakeup(
        &fs::read_to_string(ctx.sys("proc/acpi/wakeup")).unwrap_or_default(),
    );
    let enabled_sysfs_wakeups = scan_sysfs_wakeups(ctx);

    let residency = ResidencyInfo {
        intel_slp_s0_residency_usec: read_u64(
            &ctx.sys("sys/kernel/debug/pmc_core/slp_s0_residency_usec"),
        ),
        amd_s0ix_stats: fs::read_to_string(ctx.sys("sys/kernel/debug/amd_pmc/s0ix_stats"))
            .ok()
            .map(|s| s.trim().replace('\n', "; "))
            .filter(|s| !s.is_empty()),
        suspend_success: read_u64(&ctx.sys("sys/power/suspend_stats/success")),
        suspend_fail: read_u64(&ctx.sys("sys/power/suspend_stats/fail")),
        total_hw_sleep_usec: read_u64(&ctx.sys("sys/power/suspend_stats/total_hw_sleep")),
        last_failed_dev: fs::read_to_string(ctx.sys("sys/power/suspend_stats/last_failed_dev"))
            .ok()
            .map(|s| s.trim().to_string())
            .filter(|s| !s.is_empty()),
    };

    let nvidia = inspect_nvidia(ctx);

    let swaps_text = fs::read_to_string(ctx.sys("proc/swaps")).unwrap_or_default();
    let swap_active = swaps_text.lines().skip(1).any(|l| !l.trim().is_empty());
    let cmdline = fs::read_to_string(ctx.sys("proc/cmdline")).unwrap_or_default();
    let hibernation = HibernationInfo {
        disk_supported: power_states.iter().any(|s| s == "disk")
            && !disk_parsed.supported.is_empty(),
        disk_modes: disk_parsed.supported,
        active_disk_mode: disk_parsed.active,
        swap_active,
        cmdline_has_resume: cmdline.split_whitespace().any(|t| t.starts_with("resume=")),
        cmdline_has_resume_offset: cmdline
            .split_whitespace()
            .any(|t| t.starts_with("resume_offset=")),
    };

    let mut status = Status::Ok;
    let mut findings = Vec::new();
    let mut recommendations = Vec::new();

    let has_deep = mem_sleep.supported.iter().any(|m| m == "deep");
    let active_is_deep = mem_sleep.active.as_deref() == Some("deep");
    let active_is_s2idle = mem_sleep.active.as_deref() == Some("s2idle");
    let has_s0ix_residency = residency.intel_slp_s0_residency_usec.unwrap_or(0) > 0
        || residency
            .amd_s0ix_stats
            .as_deref()
            .is_some_and(|s| !s.is_empty())
        || residency.total_hw_sleep_usec.unwrap_or(0) > 0;

    let deep_sleep_reachable = active_is_deep
        || acpi_s_states.iter().any(|s| s == "S3") && active_is_deep
        || (active_is_s2idle && (!has_deep || has_s0ix_residency));

    if mem_sleep.supported.is_empty() && power_states.is_empty() {
        status = Status::Skip;
        findings.push("Sysfs sleep interfaces (/sys/power/mem_sleep) not exposed.".into());
    } else if active_is_s2idle && has_deep && !has_s0ix_residency {
        status = Status::Warn;
        findings.push(
            "Kernel uses s2idle (modern standby), even though BIOS exposes S3 deep sleep and no S0ix residency is recorded."
                .into(),
        );
        recommendations.push(
            "Run `conchy-doctor sleep-wizard --apply` to test/enable `mem_sleep_default=deep`."
                .into(),
        );
    } else if active_is_s2idle && !has_deep && !has_s0ix_residency {
        status = Status::Warn;
        findings.push(
            "System uses s2idle and has zero recorded S0ix/hardware sleep residency so far (or debugfs is unavailable)."
                .into(),
        );
        recommendations.push(
            "Inspect USB/PCI wakeups and test S0ix residency with `conchy-doctor sleep-wizard --test-residency`."
                .into(),
        );
    } else if active_is_deep {
        findings.push("Deep ACPI S3 sleep (`deep`) is active.".into());
    } else if active_is_s2idle && has_s0ix_residency {
        findings.push("s2idle active and S0ix hardware low-power residency confirmed.".into());
    }

    let noisy_wakeups: Vec<&str> = enabled_acpi_wakeups
        .iter()
        .filter(|w| is_noisy_wakeup_name(&w.name))
        .map(|w| w.name.as_str())
        .collect();
    if !noisy_wakeups.is_empty() {
        if status < Status::Warn {
            status = Status::Warn;
        }
        findings.push(format!(
            "Noisy ACPI wakeup sources currently enabled: {}",
            noisy_wakeups.join(", ")
        ));
        recommendations.push(
            "Disable noisy XHC/USB ACPI/PCI wakeups via generated udev rules in `conchy-doctor sleep-wizard --apply`."
                .into(),
        );
    }

    if let Some(fail) = residency.suspend_fail
        && fail > 0
    {
        if status < Status::Warn {
            status = Status::Warn;
        }
        findings.push(format!(
            "Kernel suspend_stats recorded {fail} failed suspend cycle(s){}.",
            residency
                .last_failed_dev
                .as_deref()
                .map(|d| format!(" (last device: {d})"))
                .unwrap_or_default()
        ));
    }

    if nvidia.detected
        && (nvidia.preserve_video_memory_allocations != Some(true)
            || !nvidia.has_elogind_sleep_hook
            || !nvidia.has_modprobe_option)
    {
        if status < Status::Warn {
            status = Status::Warn;
        }
        findings.push(
            "NVIDIA GPU detected without complete PreserveVideoMemoryAllocations=1 / elogind sleep integration."
                .into(),
        );
        recommendations.push(
            "Configure `NVreg_PreserveVideoMemoryAllocations=1` + `/lib/elogind/system-sleep/` script via `conchy-doctor sleep-wizard --apply`."
                .into(),
        );
    }

    if hibernation.disk_supported && (!hibernation.swap_active || !hibernation.cmdline_has_resume) {
        if status == Status::Ok {
            status = Status::Info;
        }
        findings.push(
            "Kernel supports S4 hibernation (`disk`), but swap or `resume=` kernel parameter is incomplete."
                .into(),
        );
        recommendations.push(
            "Verify `/swap/swapfile` (`swapon`) and `resume=`/`resume_offset=` in `/boot/limine.conf`."
                .into(),
        );
    }

    let summary = match status {
        Status::Ok => format!(
            "Deep sleep ready ({})",
            mem_sleep.active.as_deref().unwrap_or("active")
        ),
        Status::Info => format!(
            "Sleep working ({}) with minor notes",
            mem_sleep.active.as_deref().unwrap_or("active")
        ),
        Status::Warn => format!(
            "Sleep battery drain risk detected ({})",
            mem_sleep.active.as_deref().unwrap_or("unknown")
        ),
        Status::Fail => "Sleep broken".into(),
        Status::Skip => "Sleep interfaces unavailable in this environment".into(),
    };

    SleepReport {
        status,
        summary,
        mem_sleep,
        power_states,
        acpi_s_states,
        enabled_acpi_wakeups,
        enabled_sysfs_wakeups,
        residency,
        nvidia,
        hibernation,
        deep_sleep_reachable,
        findings,
        recommendations,
    }
}

fn parse_bracket_modes(raw: &str) -> MemSleepInfo {
    let mut supported = Vec::new();
    let mut active = None;
    for tok in raw.split_whitespace() {
        if let Some(inner) = tok.strip_prefix('[').and_then(|s| s.strip_suffix(']')) {
            active = Some(inner.to_string());
            supported.push(inner.to_string());
        } else {
            supported.push(tok.to_string());
        }
    }
    MemSleepInfo { supported, active }
}

fn parse_acpi_s_states(dmesg: &str) -> Vec<String> {
    for line in dmesg.lines() {
        if line.contains("ACPI:")
            && line.contains("supports")
            && let Some(idx) = line.find("(supports")
        {
            let rest = &line[idx + "(supports".len()..];
            let end = rest.find(')').unwrap_or(rest.len());
            return rest[..end]
                .split_whitespace()
                .filter(|t| t.starts_with('S'))
                .map(String::from)
                .collect();
        }
    }
    Vec::new()
}

fn parse_proc_acpi_wakeup(raw: &str) -> Vec<WakeupSource> {
    let mut out = Vec::new();
    for line in raw.lines().skip(1) {
        let cols: Vec<&str> = line.split_whitespace().collect();
        if cols.len() < 3 {
            continue;
        }
        let name = cols[0];
        let enabled = cols[2].starts_with("*enabled");
        if !enabled {
            continue;
        }
        let sysfs_node = cols.get(3).map(|s| (*s).to_string());
        out.push(WakeupSource {
            name: name.to_string(),
            sysfs_node,
            kind: "acpi".into(),
        });
    }
    out
}

fn scan_sysfs_wakeups(ctx: &Ctx) -> Vec<WakeupSource> {
    let mut out = Vec::new();
    for (bus, kind) in [
        ("sys/bus/pci/devices", "pci"),
        ("sys/bus/usb/devices", "usb"),
    ] {
        let dir = ctx.sys(bus);
        let Ok(entries) = fs::read_dir(&dir) else {
            continue;
        };
        for entry in entries.flatten() {
            let p = entry.path().join("power/wakeup");
            if let Ok(state) = fs::read_to_string(&p)
                && state.trim() == "enabled"
            {
                let name = entry.file_name().to_string_lossy().into_owned();
                out.push(WakeupSource {
                    name: name.clone(),
                    sysfs_node: Some(format!("{kind}:{name}")),
                    kind: kind.into(),
                });
            }
        }
    }
    out.sort_by(|a, b| a.name.cmp(&b.name));
    out
}

fn inspect_nvidia(ctx: &Ctx) -> NvidiaSleepInfo {
    let detected =
        ctx.sys("sys/module/nvidia").exists() || ctx.sys("proc/driver/nvidia/version").exists();
    if !detected {
        return NvidiaSleepInfo::default();
    }
    let preserve_param =
        fs::read_to_string(ctx.sys("sys/module/nvidia/parameters/PreserveVideoMemoryAllocations"))
            .ok()
            .map(|s| matches!(s.trim(), "1" | "Y" | "y"))
            .or_else(|| {
                fs::read_to_string(ctx.sys("proc/driver/nvidia/params"))
                    .ok()
                    .and_then(|txt| {
                        txt.lines()
                            .find(|l| l.starts_with("PreserveVideoMemoryAllocations:"))
                            .map(|l| l.trim_end().ends_with('1'))
                    })
            });

    let has_hook = [
        "lib/elogind/system-sleep",
        "usr/libexec/elogind/system-sleep",
    ]
    .into_iter()
    .any(|dir| {
        fs::read_dir(ctx.sys(dir))
            .ok()
            .into_iter()
            .flatten()
            .flatten()
            .any(|e| {
                e.file_name()
                    .to_string_lossy()
                    .to_ascii_lowercase()
                    .contains("nvidia")
            })
    });

    let has_modprobe = fs::read_dir(ctx.sys("etc/modprobe.d"))
        .ok()
        .into_iter()
        .flatten()
        .flatten()
        .any(|e| {
            fs::read_to_string(e.path())
                .ok()
                .is_some_and(|c| c.contains("NVreg_PreserveVideoMemoryAllocations=1"))
        });

    NvidiaSleepInfo {
        detected: true,
        preserve_video_memory_allocations: preserve_param,
        has_elogind_sleep_hook: has_hook,
        has_modprobe_option: has_modprobe,
    }
}

fn is_noisy_wakeup_name(name: &str) -> bool {
    let up = name.to_ascii_uppercase();
    up.starts_with("XHC") || up.starts_with("EHC") || up.starts_with("USB")
}

fn read_dmesg(ctx: &Ctx) -> String {
    for rel in ["var/log/dmesg.log", "var/log/dmesg"] {
        if let Ok(s) = fs::read_to_string(ctx.sys(rel)) {
            return s;
        }
    }
    Command::new("dmesg")
        .output()
        .ok()
        .filter(|o| o.status.success())
        .map(|o| String::from_utf8_lossy(&o.stdout).into_owned())
        .unwrap_or_default()
}

fn read_u64(path: &Path) -> Option<u64> {
    fs::read_to_string(path).ok()?.trim().parse::<u64>().ok()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn diagnoses_s2idle_with_deep_available_and_noisy_wakeup_and_nvidia() {
        let dir = tempfile::tempdir().unwrap();
        let r = dir.path();
        fs::create_dir_all(r.join("sys/power/suspend_stats")).unwrap();
        fs::create_dir_all(r.join("sys/module/nvidia/parameters")).unwrap();
        fs::create_dir_all(r.join("proc")).unwrap();
        fs::create_dir_all(r.join("proc/acpi")).unwrap();

        fs::write(r.join("sys/power/mem_sleep"), "[s2idle] deep\n").unwrap();
        fs::write(r.join("sys/power/state"), "freeze mem disk\n").unwrap();
        fs::write(r.join("sys/power/disk"), "[platform] shutdown reboot\n").unwrap();
        fs::write(r.join("sys/power/suspend_stats/success"), "4\n").unwrap();
        fs::write(r.join("sys/power/suspend_stats/fail"), "0\n").unwrap();
        fs::write(
            r.join("proc/acpi/wakeup"),
            "Device\tS-state\t  Status   Sysfs node\nLID\t  S4\t*enabled   platform:PNP0C0D:00\nXHC\t  S3\t*enabled   pci:0000:00:14.0\n",
        )
        .unwrap();
        fs::write(
            r.join("sys/module/nvidia/parameters/PreserveVideoMemoryAllocations"),
            "0\n",
        )
        .unwrap();
        fs::write(r.join("proc/swaps"), "Filename\n").unwrap();
        fs::write(r.join("proc/cmdline"), "root=UUID=123 quiet\n").unwrap();

        let ctx = Ctx::fake(r, &[]);
        let report = inspect_sleep(&ctx, Some("ACPI: PM: (supports S0 S3 S4 S5)\n"));

        assert_eq!(report.status, Status::Warn);
        assert_eq!(report.mem_sleep.active.as_deref(), Some("s2idle"));
        assert_eq!(report.acpi_s_states, vec!["S0", "S3", "S4", "S5"]);
        assert_eq!(report.enabled_acpi_wakeups.len(), 2);
        assert!(report.nvidia.detected);
        assert_eq!(report.nvidia.preserve_video_memory_allocations, Some(false));
        assert!(!report.deep_sleep_reachable);
        assert!(report.recommendations.len() >= 3);
    }

    #[test]
    fn diagnoses_healthy_s0ix_when_residency_and_hibernation_present() {
        let dir = tempfile::tempdir().unwrap();
        let r = dir.path();
        fs::create_dir_all(r.join("sys/power/suspend_stats")).unwrap();
        fs::create_dir_all(r.join("sys/kernel/debug/pmc_core")).unwrap();
        fs::create_dir_all(r.join("proc/acpi")).unwrap();

        fs::write(r.join("sys/power/mem_sleep"), "[s2idle]\n").unwrap();
        fs::write(r.join("sys/power/state"), "freeze mem disk\n").unwrap();
        fs::write(r.join("sys/power/disk"), "[platform] shutdown\n").unwrap();
        fs::write(
            r.join("sys/kernel/debug/pmc_core/slp_s0_residency_usec"),
            "8450123\n",
        )
        .unwrap();
        fs::write(r.join("sys/power/suspend_stats/success"), "12\n").unwrap();
        fs::write(r.join("sys/power/suspend_stats/fail"), "0\n").unwrap();
        fs::write(
            r.join("proc/acpi/wakeup"),
            "Device\tS-state\t  Status   Sysfs node\nPWRB\t  S4\t*enabled   platform:PNP0C0C:00\n",
        )
        .unwrap();
        fs::write(
            r.join("proc/swaps"),
            "Filename\tType\n/swap/swapfile\tfile\n",
        )
        .unwrap();
        fs::write(
            r.join("proc/cmdline"),
            "root=UUID=abc resume=UUID=abc resume_offset=61888 rw\n",
        )
        .unwrap();

        let ctx = Ctx::fake(r, &[]);
        let report = inspect_sleep(&ctx, Some("ACPI: PM: (supports S0 S4 S5)\n"));
        assert_eq!(report.status, Status::Ok);
        assert!(report.deep_sleep_reachable);
    }
}
