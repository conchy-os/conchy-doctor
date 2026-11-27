//! What conchy-session's logs say about crashes.

use crate::ctx::Ctx;
use crate::report::{Check, Status};

/// Only the recent part of a log matters for "what is wrong now".
const TAIL_LINES: usize = 400;

pub fn check(ctx: &Ctx) -> Check {
    let c = Check::new("logs", "Session logs");
    let Some(dir) = ctx.logs_dir() else {
        return c.with(Status::Skip, "HOME is not set");
    };
    let Ok(entries) = std::fs::read_dir(&dir) else {
        return c.with(
            Status::Info,
            format!(
                "No logs in {} (desktop not started by conchy-session?)",
                dir.display()
            ),
        );
    };
    let mut logs: Vec<(String, String)> = entries
        .flatten()
        .filter_map(|e| {
            let name = e.file_name().to_string_lossy().into_owned();
            let service = name.strip_suffix(".log")?.to_string();
            let text = std::fs::read_to_string(e.path()).ok()?;
            Some((service, text))
        })
        .collect();
    logs.sort();
    let mut c = evaluate(&logs);
    c.detail(format!("directory: {}", dir.display()));
    c
}

pub fn evaluate(logs: &[(String, String)]) -> Check {
    let mut c = Check::new("logs", "Session logs");
    let mut looped = Vec::new();
    let mut crashing = Vec::new();
    for (service, text) in logs {
        let lines: Vec<&str> = text.lines().collect();
        let tail = &lines[lines.len().saturating_sub(TAIL_LINES)..];
        for line in tail {
            if let Some(i) = line.find("Crash-loop protection triggered for service '") {
                let rest = &line[i + "Crash-loop protection triggered for service '".len()..];
                if let Some(name) = rest.split('\'').next()
                    && !looped.iter().any(|l: &String| l == name)
                {
                    looped.push(name.to_string());
                }
            }
        }
        let failures = tail
            .iter()
            .filter(|l| l.contains("[conchy-session]") && is_crash(l))
            .count();
        if failures > 0 && service != "session" {
            crashing.push(format!("{service} ({failures}×)"));
        }
    }
    if !looped.is_empty() {
        c.raise(Status::Fail);
        c.detail(format!(
            "stopped after crashing repeatedly: {}",
            looped.join(", ")
        ));
        c.hint(format!(
            "conchy-session gave up restarting {}; see `conchy-session logs <service>` for why.",
            looped.join(", ")
        ));
    }
    if !crashing.is_empty() {
        c.raise(Status::Warn);
        c.detail(format!("recent abnormal exits: {}", crashing.join(", ")));
    }
    c.summary = match c.status {
        Status::Ok => format!("{} log(s), no recent crashes", logs.len()),
        Status::Warn => "Some services exited abnormally".into(),
        _ => format!(
            "{} service(s) stopped by crash-loop protection",
            looped.len()
        ),
    };
    c
}

/// An exit that is a crash. Signals the session itself sends on logout
/// (SIGTERM, then SIGKILL after the grace period) are not.
fn is_crash(line: &str) -> bool {
    if line.contains("exited with non-zero code") || line.contains("exited abnormally") {
        return true;
    }
    line.contains("killed by signal")
        && !["SIGTERM", "SIGKILL", "SIGINT", "SIGHUP"]
            .iter()
            .any(|s| line.contains(s))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn logout_signals_are_not_crashes() {
        assert!(is_crash(
            "[conchy-session] killed by signal 11 (SIGSEGV) (core dumped)"
        ));
        assert!(!is_crash("[conchy-session] killed by signal 15 (SIGTERM)"));
        assert!(!is_crash("[conchy-session] exited cleanly (code 0)"));
    }

    #[test]
    fn crash_loops_and_abnormal_exits_are_found() {
        let session = "x WARN Crash-loop protection triggered for service 'conchy-shell': exited; exceeded 5 restarts within 60s window (total restarts: 6). Disabling service.\n";
        let shell = "2026 [conchy-session] conchy-shell exited with non-zero code 101\n2026 [conchy-session] started\n";
        let c = evaluate(&[
            ("conchy-shell".into(), shell.into()),
            ("session".into(), session.into()),
        ]);
        assert_eq!(c.status, Status::Fail);
        assert!(c.details.iter().any(|d| d.contains("conchy-shell (1×)")));
        assert!(c.hint.unwrap().contains("conchy-shell"));
        assert_eq!(
            evaluate(&[("pipewire".into(), "fine\n".into())]).status,
            Status::Ok
        );
    }
}
