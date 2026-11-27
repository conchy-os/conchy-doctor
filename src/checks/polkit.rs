//! polkit: the daemon, the password helper, and the shell's agent.

use std::os::unix::fs::PermissionsExt;

use crate::ctx::{Ctx, bus_name_state, user_processes};
use crate::report::{Check, Status};

const HELPERS: &[&str] = &[
    "/usr/lib/polkit-1/polkit-agent-helper-1",
    "/usr/libexec/polkit-agent-helper-1",
    "/usr/libexec/polkit-1/polkit-agent-helper-1",
    "/usr/lib/policykit-1/polkit-agent-helper-1",
];

/// What conchy-shell last said about its agent.
#[derive(Debug, PartialEq, Eq)]
pub enum AgentLog {
    Registered(String),
    Refused(String),
}

pub fn check(ctx: &Ctx) -> Check {
    let mut c = Check::new("polkit", "Polkit");
    if ctx.live() {
        match ctx.system_bus() {
            Some(bus) => match bus_name_state(bus, "org.freedesktop.PolicyKit1") {
                (true, _) => c.detail("polkitd: running"),
                (false, true) => c.detail("polkitd: starts on demand"),
                (false, false) => {
                    c.raise(Status::Fail);
                    c.detail("polkitd: not available");
                    c.hint("Install and enable polkit: without it pkexec, mounting disks and system settings ask nobody and fail.");
                }
            },
            None => c.detail("polkitd: no system bus"),
        }
    }

    let socket = ctx.sys("/run/polkit/agent-helper.socket");
    let setuid = HELPERS.iter().map(|p| ctx.sys(p)).find(|p| {
        p.metadata()
            .is_ok_and(|m| m.permissions().mode() & 0o4000 != 0)
    });
    if socket.exists() {
        c.detail("password helper: /run/polkit/agent-helper.socket");
    } else if let Some(h) = setuid {
        c.detail(format!("password helper: {} (setuid)", h.display()));
    } else {
        c.raise(Status::Fail);
        c.detail("password helper: none usable");
        c.hint("polkit-agent-helper-1 is neither setuid nor socket-activated: no password can be checked.");
    }

    let shell_running = user_processes(ctx).iter().any(|(_, n)| n == "conchy-shell");
    match agent_from_log(ctx) {
        Some(AgentLog::Registered(subject)) => {
            c.summary = format!("conchy-shell is the authentication agent ({subject})");
            if subject.starts_with("unix-process") {
                c.raise(Status::Info);
                c.detail(
                    "registered for one process only (CONCHY_POLKIT_PROCESS), not the session",
                );
            }
        }
        Some(AgentLog::Refused(why)) => {
            c.raise(Status::Warn);
            c.summary = "conchy-shell could not become the authentication agent".into();
            c.detail(why.clone());
            if why.contains("already exists") {
                c.hint("Another polkit agent holds this session; remove it from the session's services so password prompts use the shell's dialog.");
            } else {
                c.hint("Password prompts (pkexec, system settings) will fail or fall back to a terminal.");
            }
        }
        None if shell_running => {
            c.raise(Status::Info);
            c.summary = "conchy-shell runs; its log says nothing about the agent".into();
        }
        None => {
            c.raise(Status::Warn);
            c.summary = "No authentication agent known".into();
            c.hint("conchy-shell is the session's polkit agent; without it pkexec and privileged actions cannot ask for a password.");
        }
    }
    c
}

fn agent_from_log(ctx: &Ctx) -> Option<AgentLog> {
    let log = std::fs::read_to_string(ctx.logs_dir()?.join("conchy-shell.log")).ok()?;
    parse_agent_log(&log)
}

pub fn parse_agent_log(log: &str) -> Option<AgentLog> {
    log.lines().rev().find_map(|l| {
        if let Some(i) = l.find("Polkit authentication agent registered for ") {
            let rest = &l[i + "Polkit authentication agent registered for ".len()..];
            Some(AgentLog::Registered(rest.trim().to_string()))
        } else {
            l.find("Polkit agent not available: ").map(|i| {
                AgentLog::Refused(
                    l[i + "Polkit agent not available: ".len()..]
                        .trim()
                        .to_string(),
                )
            })
        }
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_latest_agent_line_wins() {
        let log = "a WARN conchy_shell::polkit_agent: Polkit agent not available: polkitd refused the agent for unix-session 2: An authentication agent already exists for the given subject\n\
                   b INFO services::polkit: Polkit authentication agent registered for unix-session 3\n";
        assert_eq!(
            parse_agent_log(log),
            Some(AgentLog::Registered("unix-session 3".into()))
        );
        let refused = parse_agent_log(log.lines().next().unwrap()).unwrap();
        assert!(matches!(refused, AgentLog::Refused(ref s) if s.contains("already exists")));
        assert_eq!(parse_agent_log("nothing here"), None);
    }

    #[test]
    fn a_refused_agent_is_a_warning_with_the_reason() {
        let dir = tempfile::tempdir().unwrap();
        let logs = dir.path().join("conchy/logs");
        std::fs::create_dir_all(&logs).unwrap();
        std::fs::write(
            logs.join("conchy-shell.log"),
            "x WARN conchy_shell::polkit_agent: Polkit agent not available: An authentication agent already exists for the given subject\n",
        )
        .unwrap();
        let socket = dir.path().join("run/polkit");
        std::fs::create_dir_all(&socket).unwrap();
        std::fs::write(socket.join("agent-helper.socket"), "").unwrap();
        let ctx = Ctx::fake(
            dir.path(),
            &[("XDG_STATE_HOME", dir.path().to_str().unwrap())],
        );
        let c = check(&ctx);
        assert_eq!(c.status, Status::Warn, "{c:?}");
        assert!(c.hint.unwrap().contains("Another polkit agent"));
    }
}
