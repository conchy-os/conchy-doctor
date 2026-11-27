//! xdg-desktop-portal: which backend serves each interface, and does it
//! answer. Resolved the way the portal frontend does it: `<desktop>-portals.conf`
//! (else `portals.conf`) picks backends, `*.portal` files say what each
//! backend implements.

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};

use crate::ctx::{Ctx, bus_name_state};
use crate::report::{Check, Status};

/// The interfaces apps of a Conchy desktop rely on.
const INTERFACES: &[&str] = &[
    "FileChooser",
    "Screenshot",
    "ScreenCast",
    "Settings",
    "Access",
    "AppChooser",
    "Notification",
    "Inhibit",
    "Secret",
];

const FRONTEND: &str = "org.freedesktop.portal.Desktop";

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Backend {
    pub name: String,
    pub dbus_name: String,
    pub interfaces: Vec<String>,
}

/// `[preferred]` of a portals.conf: interface (or `default`) → backend names.
pub type Preferred = BTreeMap<String, Vec<String>>;

pub fn check(ctx: &Ctx) -> Check {
    let mut c = Check::new("portals", "Portals");
    let desktop = ctx
        .var("XDG_CURRENT_DESKTOP")
        .unwrap_or("")
        .split(':')
        .next()
        .unwrap_or("")
        .to_lowercase();
    let (conf_path, preferred) = match find_config(ctx, &desktop) {
        Some((path, text)) => (Some(path), parse_conf(&text)),
        None => (None, Preferred::new()),
    };
    match &conf_path {
        Some(p) => c.detail(format!("config: {}", p.display())),
        None => {
            if desktop == "conchy" {
                c.raise(Status::Fail);
                c.hint(
                    "No conchy-portals.conf: portals pick backends at random, so file dialogs, \
                     screenshots and screen sharing may use the wrong program or none. \
                     Install xdg-desktop-portal-conchy.",
                );
            }
            c.detail("config: none found");
        }
    }
    let backends = load_backends(ctx);

    let bus = ctx.session_bus();
    let mut missing = Vec::new();
    let mut silent = Vec::new();
    let mut seen: BTreeMap<String, String> = BTreeMap::new();
    for iface in INTERFACES {
        let full = format!("org.freedesktop.impl.portal.{iface}");
        match resolve(&full, &preferred, &backends) {
            Some(b) => {
                let state = seen
                    .entry(b.dbus_name.clone())
                    .or_insert_with(|| match bus {
                        Some(bus) => match bus_name_state(bus, &b.dbus_name) {
                            (true, _) => "running".into(),
                            (false, true) => "starts on demand".into(),
                            (false, false) => "not installed on the bus".into(),
                        },
                        None => "not checked".into(),
                    });
                if state.as_str() == "not installed on the bus" {
                    silent.push(*iface);
                }
                c.detail(format!("{iface}: {} ({state})", b.name));
            }
            None => {
                missing.push(*iface);
                c.detail(format!("{iface}: no backend"));
            }
        }
    }

    let frontend = match bus {
        Some(bus) => match bus_name_state(bus, FRONTEND) {
            (true, _) => Some("running"),
            (false, true) => Some("starts on demand"),
            (false, false) => None,
        },
        None => Some("not checked"),
    };
    match frontend {
        Some(state) => c.detail(format!("xdg-desktop-portal: {state}")),
        None => {
            c.raise(Status::Fail);
            c.hint("xdg-desktop-portal is not installed: sandboxed apps (Flatpak) and browsers cannot open files or share the screen.");
        }
    }
    if !silent.is_empty() {
        c.raise(Status::Fail);
        c.hint(format!(
            "Backends for {} are configured but not on the session bus.",
            silent.join(", ")
        ));
    }
    let important_missing: Vec<&str> = missing
        .iter()
        .copied()
        .filter(|i| ["FileChooser", "Screenshot", "ScreenCast", "Settings"].contains(i))
        .collect();
    if !important_missing.is_empty() {
        c.raise(Status::Warn);
        c.hint(format!(
            "No portal backend for {}: those features will not work in sandboxed apps.",
            important_missing.join(", ")
        ));
    }
    c.summary = if bus.is_none() && ctx.live() {
        c.raise(Status::Skip);
        "No session bus to ask".into()
    } else {
        format!(
            "{} of {} interfaces have a backend",
            INTERFACES.len() - missing.len(),
            INTERFACES.len()
        )
    };
    c
}

/// The first `<desktop>-portals.conf` (else `portals.conf`) in the search
/// order of xdg-desktop-portal.
fn find_config(ctx: &Ctx, desktop: &str) -> Option<(PathBuf, String)> {
    let mut dirs: Vec<PathBuf> = Vec::new();
    if let Some(c) = ctx.config_home() {
        dirs.push(c.join("xdg-desktop-portal"));
    }
    dirs.extend(
        ctx.config_dirs()
            .into_iter()
            .map(|d| d.join("xdg-desktop-portal")),
    );
    dirs.push(ctx.sys("/etc/xdg-desktop-portal"));
    if let Some(d) = ctx.data_home() {
        dirs.push(d.join("xdg-desktop-portal"));
    }
    dirs.extend(
        ctx.data_dirs()
            .into_iter()
            .map(|d| d.join("xdg-desktop-portal")),
    );

    let mut names = Vec::new();
    if !desktop.is_empty() {
        names.push(format!("{desktop}-portals.conf"));
    }
    names.push("portals.conf".to_string());
    for name in &names {
        for dir in &dirs {
            let path = dir.join(name);
            if let Ok(text) = std::fs::read_to_string(&path) {
                return Some((path, text));
            }
        }
    }
    None
}

pub fn parse_conf(text: &str) -> Preferred {
    let mut out = Preferred::new();
    let mut in_preferred = false;
    for line in text.lines().map(str::trim) {
        if line.starts_with('[') {
            in_preferred = line == "[preferred]";
            continue;
        }
        if !in_preferred || line.starts_with('#') {
            continue;
        }
        if let Some((k, v)) = line.split_once('=') {
            let list = v
                .split(';')
                .map(str::trim)
                .filter(|s| !s.is_empty())
                .map(str::to_string)
                .collect();
            out.insert(k.trim().to_string(), list);
        }
    }
    out
}

fn load_backends(ctx: &Ctx) -> Vec<Backend> {
    let mut out: Vec<Backend> = Vec::new();
    for dir in ctx.data_dirs() {
        let Ok(entries) = std::fs::read_dir(dir.join("xdg-desktop-portal/portals")) else {
            continue;
        };
        for entry in entries.flatten() {
            let path = entry.path();
            if path.extension().and_then(|e| e.to_str()) != Some("portal") {
                continue;
            }
            if let Some(b) = parse_portal(&path)
                && !out.iter().any(|o| o.name == b.name)
            {
                out.push(b);
            }
        }
    }
    out
}

fn parse_portal(path: &Path) -> Option<Backend> {
    let text = std::fs::read_to_string(path).ok()?;
    let name = path.file_stem()?.to_string_lossy().into_owned();
    let mut dbus_name = None;
    let mut interfaces = Vec::new();
    for line in text.lines().map(str::trim) {
        if let Some(v) = line.strip_prefix("DBusName=") {
            dbus_name = Some(v.trim().to_string());
        } else if let Some(v) = line.strip_prefix("Interfaces=") {
            interfaces = v
                .split(';')
                .map(str::trim)
                .filter(|s| !s.is_empty())
                .map(str::to_string)
                .collect();
        }
    }
    Some(Backend {
        name,
        dbus_name: dbus_name?,
        interfaces,
    })
}

/// The backend serving `iface`: the interface's own list, else `default`;
/// `*` means any backend that implements it.
pub fn resolve<'a>(
    iface: &str,
    preferred: &Preferred,
    backends: &'a [Backend],
) -> Option<&'a Backend> {
    let list = preferred.get(iface).or_else(|| preferred.get("default"))?;
    for wanted in list {
        if wanted == "none" {
            return None;
        }
        let found = backends.iter().find(|b| {
            (wanted == "*" || &b.name == wanted) && b.interfaces.iter().any(|i| i == iface)
        });
        if found.is_some() {
            return found;
        }
    }
    None
}

#[cfg(test)]
mod tests {
    use super::*;

    const CONF: &str = "[preferred]\ndefault=gnome;gtk;\norg.freedesktop.impl.portal.FileChooser=conchy;\norg.freedesktop.impl.portal.Secret=oo7-portal;gnome-keyring;\n";

    fn backend(name: &str, ifaces: &[&str]) -> Backend {
        Backend {
            name: name.into(),
            dbus_name: format!("org.freedesktop.impl.portal.desktop.{name}"),
            interfaces: ifaces
                .iter()
                .map(|i| format!("org.freedesktop.impl.portal.{i}"))
                .collect(),
        }
    }

    #[test]
    fn interfaces_resolve_like_the_frontend() {
        let pref = parse_conf(CONF);
        let backends = vec![
            backend("conchy", &["FileChooser", "Screenshot"]),
            backend("gtk", &["FileChooser", "Notification"]),
            backend("gnome-keyring", &["Secret"]),
        ];
        let r = |i: &str| {
            resolve(
                &format!("org.freedesktop.impl.portal.{i}"),
                &pref,
                &backends,
            )
            .map(|b| b.name.as_str())
        };
        assert_eq!(r("FileChooser"), Some("conchy"));
        // Not in its own list: `default` (gnome missing, gtk has it).
        assert_eq!(r("Notification"), Some("gtk"));
        // oo7-portal is not installed, gnome-keyring is.
        assert_eq!(r("Secret"), Some("gnome-keyring"));
        // Nobody implements it.
        assert_eq!(r("ScreenCast"), None);
    }

    #[test]
    fn files_on_disk_are_found() {
        let root = tempfile::tempdir().unwrap();
        let share = root.path().join("usr/share/xdg-desktop-portal");
        std::fs::create_dir_all(share.join("portals")).unwrap();
        std::fs::write(share.join("conchy-portals.conf"), CONF).unwrap();
        std::fs::write(
            share.join("portals/conchy.portal"),
            "[portal]\nDBusName=org.freedesktop.impl.portal.desktop.conchy\nInterfaces=org.freedesktop.impl.portal.FileChooser;org.freedesktop.impl.portal.Screenshot;\nUseIn=conchy\n",
        )
        .unwrap();
        let ctx = Ctx::fake(root.path(), &[("XDG_CURRENT_DESKTOP", "conchy")]);
        let c = check(&ctx);
        assert!(
            c.details.iter().any(|d| d.contains("conchy-portals.conf")),
            "{c:?}"
        );
        assert!(
            c.details
                .iter()
                .any(|d| d.starts_with("FileChooser: conchy"))
        );
        // ScreenCast and Settings have no backend here.
        assert_eq!(c.status, Status::Warn, "{c:?}");
    }

    #[test]
    fn a_conchy_desktop_without_its_config_is_a_problem() {
        let root = tempfile::tempdir().unwrap();
        let ctx = Ctx::fake(root.path(), &[("XDG_CURRENT_DESKTOP", "conchy")]);
        assert_eq!(check(&ctx).status, Status::Fail);
    }
}
