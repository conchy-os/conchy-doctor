//! The Wayland session and the compositor.

use std::io::{BufRead, BufReader, Write};
use std::os::unix::fs::FileTypeExt;
use std::os::unix::net::UnixStream;
use std::path::PathBuf;
use std::time::Duration;

use crate::ctx::Ctx;
use crate::report::{Check, Status};

pub fn check(ctx: &Ctx) -> Check {
    let mut c = Check::new("wayland", "Wayland");
    let Some(display) = ctx.var("WAYLAND_DISPLAY") else {
        let mut c = c.with(Status::Skip, "Not in a Wayland session");
        c.hint("Run conchy-doctor from a terminal inside the desktop for the full picture.");
        return c;
    };
    let socket = if display.starts_with('/') {
        PathBuf::from(display)
    } else {
        match ctx.runtime_dir() {
            Some(dir) => dir.join(display),
            None => {
                c.raise(Status::Fail);
                c.summary = "XDG_RUNTIME_DIR is not set".into();
                c.hint("The Wayland socket lives in XDG_RUNTIME_DIR; log in again so the session sets it.");
                return c;
            }
        }
    };
    let is_socket = socket.metadata().is_ok_and(|m| m.file_type().is_socket());
    c.detail(format!("WAYLAND_DISPLAY={display} → {}", socket.display()));
    if !is_socket {
        c.raise(Status::Fail);
        c.summary = format!("No Wayland socket at {}", socket.display());
        c.hint("WAYLAND_DISPLAY points to a compositor that is not running.");
        return c;
    }

    let desktop = ctx.var("XDG_CURRENT_DESKTOP").unwrap_or("(unset)");
    c.detail(format!(
        "XDG_CURRENT_DESKTOP={desktop}, XDG_SESSION_TYPE={}",
        ctx.var("XDG_SESSION_TYPE").unwrap_or("(unset)")
    ));
    let conchy = desktop.split(':').any(|d| d.eq_ignore_ascii_case("conchy"));

    let ipc = ctx.var("CONCHY_SOCKET").or_else(|| ctx.var("NIRI_SOCKET"));
    match ipc {
        Some(path) => {
            let version = if ctx.live() {
                compositor_version(path)
            } else {
                Err("not probed".into())
            };
            match version {
                Ok(v) => {
                    c.summary = format!("{display}, compositor {v}");
                }
                Err(err) => {
                    c.detail(format!("compositor IPC {path}: {err}"));
                    c.summary = display.to_string();
                    if err != "not probed" {
                        c.raise(Status::Warn);
                        c.hint("conchy-wm's IPC does not answer: the shell cannot show workspaces or windows.");
                    }
                }
            }
        }
        None => {
            c.summary = display.to_string();
            if conchy {
                c.raise(Status::Warn);
                c.detail("CONCHY_SOCKET is not set");
                c.hint(
                    "Programs of this session do not know conchy-wm's IPC socket; start the \
                     desktop with conchy-session, which exports it.",
                );
            }
        }
    }
    if !conchy {
        c.raise(Status::Info);
        c.detail("not a Conchy session: Conchy-specific checks may not apply");
    }
    c
}

/// `conchy-wm msg version`, spoken directly: the niri IPC is one JSON request
/// per line and one JSON reply.
fn compositor_version(path: &str) -> Result<String, String> {
    let stream = UnixStream::connect(path).map_err(|e| e.to_string())?;
    let timeout = Some(Duration::from_secs(2));
    stream
        .set_read_timeout(timeout)
        .and_then(|_| stream.set_write_timeout(timeout))
        .map_err(|e| e.to_string())?;
    (&stream)
        .write_all(b"\"Version\"\n")
        .map_err(|e| e.to_string())?;
    let mut line = String::new();
    BufReader::new(&stream)
        .read_line(&mut line)
        .map_err(|e| e.to_string())?;
    parse_version(&line).ok_or_else(|| format!("unexpected reply {:?}", line.trim()))
}

fn parse_version(reply: &str) -> Option<String> {
    let v: serde_json::Value = serde_json::from_str(reply).ok()?;
    v.pointer("/Ok/Version")?.as_str().map(str::to_string)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_version_reply_is_read() {
        assert_eq!(
            parse_version(r#"{"Ok":{"Version":"26.04 (0c4e331d)"}}"#).as_deref(),
            Some("26.04 (0c4e331d)")
        );
        assert_eq!(parse_version(r#"{"Err":"nope"}"#), None);
    }

    #[test]
    fn a_missing_socket_is_a_problem_and_no_session_is_skipped() {
        let dir = tempfile::tempdir().unwrap();
        let rt = dir.path().to_str().unwrap();
        let ctx = Ctx::fake(dir.path(), &[("XDG_RUNTIME_DIR", rt)]);
        assert_eq!(check(&ctx).status, Status::Skip);
        let ctx = Ctx::fake(
            dir.path(),
            &[("XDG_RUNTIME_DIR", rt), ("WAYLAND_DISPLAY", "wayland-9")],
        );
        assert_eq!(check(&ctx).status, Status::Fail);
    }

    #[test]
    fn a_conchy_session_without_the_ipc_socket_is_a_warning() {
        let dir = tempfile::tempdir().unwrap();
        let _listener =
            std::os::unix::net::UnixListener::bind(dir.path().join("wayland-1")).unwrap();
        let rt = dir.path().to_str().unwrap();
        let ctx = Ctx::fake(
            dir.path(),
            &[
                ("XDG_RUNTIME_DIR", rt),
                ("WAYLAND_DISPLAY", "wayland-1"),
                ("XDG_CURRENT_DESKTOP", "conchy"),
            ],
        );
        let c = check(&ctx);
        assert_eq!(c.status, Status::Warn, "{c:?}");
    }
}
