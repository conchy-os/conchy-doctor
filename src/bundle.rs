//! `--bundle`: one `.tar.gz` with the report, session logs and Conchy
//! configuration, for a bug report. Every text file passes through
//! [`Redactor`]; files that only hold secrets are never read.

use std::io::Write;
use std::os::unix::fs::OpenOptionsExt;
use std::path::{Path, PathBuf};
use std::process::Command;

use anyhow::Context as _;

use crate::ctx::Ctx;
use crate::redact::Redactor;
use crate::report::Report;

/// A log longer than this keeps only its end (where the problem is).
const MAX_LOG_BYTES: usize = 1024 * 1024;

/// Environment variables worth seeing in a report; everything else stays out.
const ENV_PREFIXES: &[&str] = &[
    "XDG_",
    "WAYLAND_",
    "DISPLAY",
    "DESKTOP_SESSION",
    "LANG",
    "LC_",
    "QT_",
    "GDK_",
    "GTK_",
    "SDL_",
    "CLUTTER_",
    "MOZ_",
    "ELECTRON_",
    "_JAVA_",
    "CONCHY_",
    "NIRI_",
    "XCURSOR_",
    "DBUS_SESSION_BUS_ADDRESS",
    "SHELL",
    "TERM",
    "PATH",
    "VK_",
    "MESA_",
    "LIBGL_",
    "WGPU_",
];

pub struct Written {
    pub path: PathBuf,
    pub files: usize,
}

pub fn write(ctx: &Ctx, report: &Report, out: &Path) -> anyhow::Result<Written> {
    let home = ctx.var("HOME").map(str::to_string);
    let user = ctx
        .var("USER")
        .or_else(|| ctx.var("LOGNAME"))
        .map(str::to_string)
        .or_else(|| {
            home.as_deref()
                .and_then(|h| h.rsplit('/').next())
                .map(str::to_string)
        });
    let host = std::fs::read_to_string(ctx.sys("/etc/hostname"))
        .ok()
        .map(|h| h.trim().to_string())
        .filter(|h| !h.is_empty())
        .or_else(|| ctx.live().then(crate::hostname).flatten());
    let redactor = Redactor::new(home.as_deref(), user.as_deref(), host.as_deref());
    let mut entries: Vec<(String, String)> = Vec::new();
    let mut skipped: Vec<String> = Vec::new();

    entries.push(("report.txt".into(), report.to_text(false)));
    entries.push(("report.json".into(), report.to_json()));
    collect_system(ctx, &mut entries);
    collect_logs(ctx, &mut entries, &mut skipped);
    collect_config(ctx, &mut entries, &mut skipped);

    let mut manifest = String::from(
        "conchy-doctor bundle\n\
         Secrets were removed: VPN subscription and proxy links, web addresses \
         (all but the host), tokens, passwords and keys; the home directory is shown as ~.\n\
         Never included: ~/.config/conchy/vpnx (subscription link and profile), \
         NetworkManager connections, keyrings.\n\nIncluded:\n",
    );
    for (name, _) in &entries {
        manifest.push_str(&format!("  {name}\n"));
    }
    if !skipped.is_empty() {
        manifest.push_str("\nLeft out:\n");
        for s in &skipped {
            manifest.push_str(&format!("  {s}\n"));
        }
    }
    entries.push(("MANIFEST.txt".into(), manifest));

    // The bundle holds logs: readable by the user only.
    let file = std::fs::OpenOptions::new()
        .write(true)
        .create(true)
        .truncate(true)
        .mode(0o600)
        .open(out)
        .with_context(|| format!("cannot create {}", out.display()))?;
    let gz = flate2::write::GzEncoder::new(file, flate2::Compression::default());
    let mut tar = tar::Builder::new(gz);
    let now = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map_or(0, |d| d.as_secs());
    let root = out
        .file_name()
        .and_then(|n| n.to_str())
        .and_then(|n| n.strip_suffix(".tar.gz"))
        .unwrap_or("conchy-doctor")
        .to_string();
    for (name, text) in &entries {
        let clean = redactor.text(text);
        let mut header = tar::Header::new_gnu();
        header.set_size(clean.len() as u64);
        header.set_mode(0o644);
        header.set_mtime(now);
        header.set_cksum();
        tar.append_data(&mut header, format!("{root}/{name}"), clean.as_bytes())?;
    }
    tar.into_inner()?.finish()?.flush()?;
    Ok(Written {
        path: out.to_path_buf(),
        files: entries.len(),
    })
}

fn collect_system(ctx: &Ctx, entries: &mut Vec<(String, String)>) {
    for p in ["/etc/os-release", "/usr/lib/os-release"] {
        if let Ok(text) = std::fs::read_to_string(ctx.sys(p)) {
            entries.push(("system/os-release".into(), text));
            break;
        }
    }
    entries.push(("system/uname.txt".into(), crate::uname_text()));
    let mut env: Vec<String> = ctx
        .vars()
        .filter(|(k, _)| ENV_PREFIXES.iter().any(|p| k.starts_with(p)))
        .map(|(k, v)| format!("{k}={v}"))
        .collect();
    env.sort();
    entries.push(("system/env.txt".into(), env.join("\n") + "\n"));
    if ctx.live()
        && let Some(lspci) = ctx.which("lspci")
        && let Ok(out) = Command::new(lspci).arg("-nnk").output()
        && out.status.success()
    {
        entries.push((
            "system/lspci.txt".into(),
            String::from_utf8_lossy(&out.stdout).into_owned(),
        ));
    }
}

fn collect_logs(ctx: &Ctx, entries: &mut Vec<(String, String)>, skipped: &mut Vec<String>) {
    let Some(dir) = ctx.logs_dir() else { return };
    let Ok(read) = std::fs::read_dir(&dir) else {
        skipped.push(format!("logs: {} does not exist", dir.display()));
        return;
    };
    let mut files: Vec<_> = read.flatten().map(|e| e.path()).collect();
    files.sort();
    for path in files {
        let Some(name) = path
            .file_name()
            .and_then(|n| n.to_str())
            .map(str::to_string)
        else {
            continue;
        };
        if !path.is_file() || !name.contains(".log") {
            continue;
        }
        if name.ends_with(".gz") || name.ends_with(".zst") || name.ends_with(".xz") {
            skipped.push(format!(
                "logs/{name}: compressed (cannot be checked for secrets)"
            ));
            continue;
        }
        match std::fs::read(&path) {
            Ok(bytes) => entries.push((format!("logs/{name}"), tail(&bytes))),
            Err(err) => skipped.push(format!("logs/{name}: {err}")),
        }
    }
}

fn collect_config(ctx: &Ctx, entries: &mut Vec<(String, String)>, skipped: &mut Vec<String>) {
    if let Some(dir) = ctx.conchy_config()
        && let Ok(read) = std::fs::read_dir(&dir)
    {
        let mut files: Vec<_> = read.flatten().map(|e| e.path()).collect();
        files.sort();
        for path in files {
            let Some(name) = path.file_name().and_then(|n| n.to_str()) else {
                continue;
            };
            // Directories (vpnx and its subscription among them) stay out:
            // only the top-level .kdl files describe the desktop.
            if path.is_dir() {
                skipped.push(format!("config/conchy/{name}/: not collected"));
                continue;
            }
            if !name.ends_with(".kdl") {
                continue;
            }
            if let Ok(text) = std::fs::read_to_string(&path) {
                entries.push((format!("config/conchy/{name}"), text));
            }
        }
    }
    if let Some(dir) = ctx.config_home().map(|c| c.join("xdg-desktop-portal"))
        && let Ok(read) = std::fs::read_dir(&dir)
    {
        for path in read.flatten().map(|e| e.path()) {
            if let Some(name) = path.file_name().and_then(|n| n.to_str())
                && name.ends_with(".conf")
                && let Ok(text) = std::fs::read_to_string(&path)
            {
                entries.push((format!("config/xdg-desktop-portal/{name}"), text));
            }
        }
    }
}

/// The last [`MAX_LOG_BYTES`] of a log, starting at a line.
fn tail(bytes: &[u8]) -> String {
    if bytes.len() <= MAX_LOG_BYTES {
        return String::from_utf8_lossy(bytes).into_owned();
    }
    let cut = &bytes[bytes.len() - MAX_LOG_BYTES..];
    let start = cut.iter().position(|b| *b == b'\n').map_or(0, |i| i + 1);
    format!(
        "[… {} earlier bytes left out …]\n{}",
        bytes.len() - cut.len() + start,
        String::from_utf8_lossy(&cut[start..])
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn long_logs_keep_their_end_from_a_line_start() {
        let mut log = Vec::new();
        for i in 0..200_000 {
            log.extend_from_slice(format!("line {i}\n").as_bytes());
        }
        let t = tail(&log);
        assert!(t.starts_with("[… "));
        assert!(t.ends_with("line 199999\n"));
        assert!(t.lines().nth(1).unwrap().starts_with("line "));
    }
}
