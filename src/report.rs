//! The result of a run: one [`Check`] per area, rendered as text or JSON.

use std::fmt::Write as _;

use serde::Serialize;

/// How an area looks.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Serialize)]
#[serde(rename_all = "lowercase")]
pub enum Status {
    Ok,
    /// Worth knowing, nothing to fix.
    Info,
    /// Works, but not as it should (e.g. software rendering).
    Warn,
    /// Broken: something the user will notice.
    Fail,
    /// Could not be checked here (e.g. not in a Wayland session).
    Skip,
}

impl Status {
    fn mark(self) -> &'static str {
        match self {
            Self::Ok => "✓",
            Self::Info => "ℹ",
            Self::Warn => "⚠",
            Self::Fail => "✗",
            Self::Skip => "–",
        }
    }

    fn color(self) -> &'static str {
        match self {
            Self::Ok => "\x1b[32m",
            Self::Info => "\x1b[36m",
            Self::Warn => "\x1b[33m",
            Self::Fail => "\x1b[31m",
            Self::Skip => "\x1b[2m",
        }
    }
}

/// One area of the system.
#[derive(Debug, Clone, Serialize)]
pub struct Check {
    /// Stable machine name (`gpu`, `portals`, …).
    pub id: &'static str,
    pub title: &'static str,
    pub status: Status,
    /// One line: what was found.
    pub summary: String,
    /// What was looked at, line by line.
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub details: Vec<String>,
    /// What it means and what to do, when not OK.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub hint: Option<String>,
}

impl Check {
    pub fn new(id: &'static str, title: &'static str) -> Self {
        Self {
            id,
            title,
            status: Status::Ok,
            summary: String::new(),
            details: Vec::new(),
            hint: None,
        }
    }

    /// Raise the status to `status` if it is worse than the current one.
    /// `Skip` only replaces `Ok` (nothing found yet), never a real finding.
    pub fn raise(&mut self, status: Status) {
        let replace = match (self.status, status) {
            (Status::Skip, _) => status != Status::Skip,
            (current, Status::Skip) => current == Status::Ok,
            (current, new) => new > current,
        };
        if replace {
            self.status = status;
        }
    }

    pub fn detail(&mut self, line: impl Into<String>) {
        self.details.push(line.into());
    }

    /// Add a hint paragraph (several findings may each add one).
    pub fn hint(&mut self, text: impl Into<String>) {
        let text = text.into();
        match &mut self.hint {
            Some(h) => {
                h.push('\n');
                h.push_str(&text);
            }
            None => self.hint = Some(text),
        }
    }

    pub fn with(mut self, status: Status, summary: impl Into<String>) -> Self {
        self.status = status;
        self.summary = summary.into();
        self
    }
}

/// The machine the report is about.
#[derive(Debug, Clone, Serialize)]
pub struct System {
    pub os: String,
    pub kernel: String,
    pub arch: String,
}

#[derive(Debug, Clone, Serialize)]
pub struct Report {
    pub generated: String,
    pub system: System,
    pub checks: Vec<Check>,
}

impl Report {
    /// The worst status among the checks (skips ignored).
    pub fn worst(&self) -> Status {
        self.checks
            .iter()
            .map(|c| c.status)
            .filter(|s| *s != Status::Skip)
            .max()
            .unwrap_or(Status::Ok)
    }

    pub fn to_json(&self) -> String {
        serde_json::to_string_pretty(self).expect("the report always serializes")
    }

    /// Human-readable text; `color` adds ANSI colors.
    pub fn to_text(&self, color: bool) -> String {
        let (bold, dim, reset) = if color {
            ("\x1b[1m", "\x1b[2m", "\x1b[0m")
        } else {
            ("", "", "")
        };
        let mut out = String::new();
        let _ = writeln!(
            out,
            "{bold}conchy-doctor{reset} {dim}· {} · kernel {} · {}{reset}\n",
            self.system.os, self.system.kernel, self.generated
        );
        let width = self.checks.iter().map(|c| c.title.len()).max().unwrap_or(0);
        for check in &self.checks {
            let (on, off) = if color {
                (check.status.color(), reset)
            } else {
                ("", "")
            };
            let _ = writeln!(
                out,
                "{on}{}{off} {bold}{:width$}{reset}  {}",
                check.status.mark(),
                check.title,
                check.summary,
            );
            for line in &check.details {
                let _ = writeln!(out, "    {dim}{line}{reset}");
            }
            if let Some(hint) = &check.hint {
                for line in hint.lines() {
                    let _ = writeln!(out, "    → {line}");
                }
            }
        }
        let count = |s: Status| self.checks.iter().filter(|c| c.status == s).count();
        let _ = writeln!(
            out,
            "\n{} ok · {} warning(s) · {} problem(s)",
            count(Status::Ok) + count(Status::Info),
            count(Status::Warn),
            count(Status::Fail)
        );
        out
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn raise_keeps_the_worst_and_skip_yields() {
        let mut c = Check::new("x", "X");
        c.raise(Status::Warn);
        c.raise(Status::Info);
        assert_eq!(c.status, Status::Warn);
        c.raise(Status::Skip);
        assert_eq!(c.status, Status::Warn);
        let mut s = Check::new("y", "Y").with(Status::Skip, "");
        s.raise(Status::Info);
        assert_eq!(s.status, Status::Info);
        let mut o = Check::new("z", "Z");
        o.raise(Status::Skip);
        assert_eq!(o.status, Status::Skip);
    }

    #[test]
    fn text_and_json_carry_every_check() {
        let mut gpu = Check::new("gpu", "GPU").with(Status::Warn, "llvmpipe");
        gpu.detail("Vulkan: llvmpipe (CPU)");
        gpu.hint("Rendering is done by the CPU.");
        let report = Report {
            generated: "2026-01-01 00:00".into(),
            system: System {
                os: "Void".into(),
                kernel: "6.12".into(),
                arch: "x86_64".into(),
            },
            checks: vec![
                gpu,
                Check::new("audio", "Audio").with(Status::Fail, "no PipeWire"),
            ],
        };
        assert_eq!(report.worst(), Status::Fail);
        let text = report.to_text(false);
        assert!(text.contains("⚠ GPU    llvmpipe"), "{text}");
        assert!(text.contains("→ Rendering is done by the CPU."));
        assert!(text.contains("1 warning(s) · 1 problem(s)"));
        let json: serde_json::Value = serde_json::from_str(&report.to_json()).unwrap();
        assert_eq!(json["checks"][0]["status"], "warn");
        assert_eq!(json["checks"][1]["id"], "audio");
    }
}
