//! The session around the desktop: the D-Bus session bus and its activation
//! environment, `XDG_RUNTIME_DIR`, and the elogind/logind login session.

use std::os::unix::fs::{MetadataExt, PermissionsExt};

use crate::ctx::Ctx;
use crate::report::{Check, Status};

/// What programs started by D-Bus need to find the desktop.
const SESSION_VARS: &[&str] = &[
    "XDG_RUNTIME_DIR",
    "WAYLAND_DISPLAY",
    "XDG_CURRENT_DESKTOP",
    "XDG_SESSION_TYPE",
    "DBUS_SESSION_BUS_ADDRESS",
];

pub fn dbus(ctx: &Ctx) -> Check {
    let mut c = Check::new("dbus", "D-Bus & environment");
    let missing: Vec<&str> = SESSION_VARS
        .iter()
        .copied()
        .filter(|v| ctx.var(v).is_none())
        .collect();
    if !missing.is_empty() {
        c.raise(Status::Warn);
        c.detail(format!("unset: {}", missing.join(", ")));
        c.hint("Programs of this session miss desktop variables; they may open on the wrong display or not at all.");
    }

    match ctx.runtime_dir() {
        Some(rt) => match rt.metadata() {
            Ok(m) => {
                // SAFETY: getuid cannot fail.
                let me = unsafe { libc::getuid() };
                let mode = m.permissions().mode() & 0o777;
                c.detail(format!("XDG_RUNTIME_DIR {} (mode {mode:o})", rt.display()));
                if m.uid() != me || mode & 0o077 != 0 {
                    c.raise(Status::Warn);
                    c.hint("XDG_RUNTIME_DIR must belong to you with mode 700; sockets in it are not private otherwise.");
                }
            }
            Err(_) => {
                c.raise(Status::Fail);
                c.detail(format!("XDG_RUNTIME_DIR {} does not exist", rt.display()));
                c.hint("The login (elogind/pam_rundir) did not create XDG_RUNTIME_DIR; Wayland, PipeWire and D-Bus need it.");
            }
        },
        None => c.raise(Status::Fail),
    }

    if ctx.live() {
        if ctx.session_bus().is_some() {
            c.detail("session bus: connected");
        } else {
            c.raise(Status::Fail);
            c.detail("session bus: cannot connect");
            c.hint(
                "No D-Bus session bus: notifications, portals, the tray and settings do not work.",
            );
        }
    }

    // conchy-session says in its own log whether D-Bus-activated programs got
    // the desktop variables; there is no D-Bus call to read them back.
    match activation_from_log(ctx) {
        Some(true) => c.detail("activation environment: updated by conchy-session"),
        Some(false) => {
            c.raise(Status::Warn);
            c.detail("activation environment: conchy-session failed to update it");
            c.hint(
                "Programs D-Bus starts on demand (portals, notifications) do not get \
                 WAYLAND_DISPLAY and the like; see `conchy-session logs session`.",
            );
        }
        None => c.detail("activation environment: unknown (no conchy-session log)"),
    }

    c.summary = match c.status {
        Status::Ok => "Session bus and environment are in place".into(),
        Status::Warn => "Session environment is incomplete".into(),
        _ => "Session environment is broken".into(),
    };
    c
}

fn activation_from_log(ctx: &Ctx) -> Option<bool> {
    let log = std::fs::read_to_string(ctx.logs_dir()?.join("session.log")).ok()?;
    log.lines().rev().find_map(|l| {
        if l.contains("Successfully updated D-Bus activation environment") {
            Some(true)
        } else if l.contains("Failed to update D-Bus activation environment")
            || l.contains("Cannot connect to D-Bus session bus to update activation environment")
        {
            Some(false)
        } else {
            None
        }
    })
}

pub fn login(ctx: &Ctx) -> Check {
    let c = Check::new("login", "Login session");
    if !ctx.live() {
        return c.with(Status::Skip, "not probed");
    }
    let Some(bus) = ctx.system_bus() else {
        let mut c = c.with(Status::Fail, "No system bus");
        c.hint("Without the system D-Bus there is no logind, polkit, NetworkManager or Bluetooth.");
        return c;
    };
    let provider = if ctx.sys("/run/systemd/system").exists() {
        "systemd-logind"
    } else {
        "elogind"
    };
    match session_properties(bus) {
        Ok(p) => {
            let mut c = c.with(
                Status::Ok,
                format!(
                    "{provider}: session {} on {}, {}",
                    p.id,
                    if p.seat.is_empty() {
                        "no seat"
                    } else {
                        &p.seat
                    },
                    if p.active { "active" } else { "inactive" }
                ),
            );
            c.detail(format!(
                "type {}, class {}, state {}",
                p.kind, p.class, p.state
            ));
            if p.remote {
                c.detail("remote session");
            }
            if !p.active {
                c.raise(Status::Warn);
                c.hint("The session is not the active one on its seat: devices (GPU, input, sound) may be taken away.");
            }
            if p.seat.is_empty() {
                c.raise(Status::Warn);
                c.hint(
                    "The session has no seat, so it cannot use the GPU or input devices directly.",
                );
            }
            c
        }
        Err(err) => {
            let mut c = c.with(
                Status::Warn,
                format!("This program is not in a {provider} login session"),
            );
            c.detail(err);
            if let Some(id) = ctx.var("XDG_SESSION_ID") {
                c.detail(format!("XDG_SESSION_ID={id}"));
            }
            c.hint(
                "Started outside a login session (e.g. from a service): polkit prompts, \
                 suspend and device access may be refused. Log in on a tty or a greeter and start \
                 conchy-session from there.",
            );
            c
        }
    }
}

struct SessionProps {
    id: String,
    seat: String,
    active: bool,
    remote: bool,
    kind: String,
    class: String,
    state: String,
}

fn session_properties(bus: &zbus::blocking::Connection) -> Result<SessionProps, String> {
    use zbus::zvariant::{OwnedObjectPath, OwnedValue};

    let reply = bus
        .call_method(
            Some("org.freedesktop.login1"),
            "/org/freedesktop/login1",
            Some("org.freedesktop.login1.Manager"),
            "GetSessionByPID",
            &(std::process::id()),
        )
        .map_err(|e| e.to_string())?;
    let path: OwnedObjectPath = reply.body().deserialize().map_err(|e| e.to_string())?;
    let props = zbus::blocking::fdo::PropertiesProxy::builder(bus)
        .destination("org.freedesktop.login1")
        .and_then(|b| b.path(path))
        .and_then(|b| b.build())
        .map_err(|e| e.to_string())?;
    let iface = zbus::names::InterfaceName::try_from("org.freedesktop.login1.Session")
        .map_err(|e| e.to_string())?;
    let all = props.get_all(iface).map_err(|e| e.to_string())?;
    let s = |k: &str| {
        all.get(k)
            .and_then(|v| String::try_from(v.try_clone().ok()?).ok())
            .unwrap_or_default()
    };
    let b = |k: &str| {
        all.get(k)
            .and_then(|v| bool::try_from(v).ok())
            .unwrap_or(false)
    };
    let seat = all
        .get("Seat")
        .and_then(|v: &OwnedValue| <(String, OwnedObjectPath)>::try_from(v.try_clone().ok()?).ok())
        .map(|(id, _)| id)
        .unwrap_or_default();
    Ok(SessionProps {
        id: s("Id"),
        seat,
        active: b("Active"),
        remote: b("Remote"),
        kind: s("Type"),
        class: s("Class"),
        state: s("State"),
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_activation_result_comes_from_the_session_log() {
        let dir = tempfile::tempdir().unwrap();
        let logs = dir.path().join("conchy/logs");
        std::fs::create_dir_all(&logs).unwrap();
        let state = dir.path().to_str().unwrap();
        let ctx = Ctx::fake(dir.path(), &[("XDG_STATE_HOME", state)]);
        assert_eq!(activation_from_log(&ctx), None);
        std::fs::write(
            logs.join("session.log"),
            "x INFO Successfully updated D-Bus activation environment\ny WARN Failed to update D-Bus activation environment: no bus\n",
        )
        .unwrap();
        assert_eq!(activation_from_log(&ctx), Some(false));
    }

    #[test]
    fn a_runtime_dir_open_to_others_is_flagged() {
        let dir = tempfile::tempdir().unwrap();
        let rt = dir.path().join("rt");
        std::fs::create_dir(&rt).unwrap();
        std::fs::set_permissions(&rt, std::fs::Permissions::from_mode(0o755)).unwrap();
        let mut env = vec![("XDG_RUNTIME_DIR", rt.to_str().unwrap())];
        for v in &SESSION_VARS[1..] {
            env.push((v, "x"));
        }
        let ctx = Ctx::fake(dir.path(), &env);
        let c = dbus(&ctx);
        assert_eq!(c.status, Status::Warn, "{c:?}");
        std::fs::set_permissions(&rt, std::fs::Permissions::from_mode(0o700)).unwrap();
        assert_eq!(dbus(&ctx).status, Status::Ok);
    }
}
