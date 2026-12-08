//! Where to look: the user's directories, the system root and the buses.
//!
//! Everything a check reads goes through [`Ctx`], so tests can point it at a
//! temporary tree instead of the real system.

use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::OnceLock;
use std::time::Duration;

use zbus::blocking::Connection;

/// How long one D-Bus call may take before the check gives up on it.
const BUS_TIMEOUT: Duration = Duration::from_secs(3);

pub struct Ctx {
    env: HashMap<String, String>,
    /// `/` normally; a temporary directory in tests.
    root: PathBuf,
    session_bus: OnceLock<Option<Connection>>,
    system_bus: OnceLock<Option<Connection>>,
    /// Tests run without touching any bus.
    buses: bool,
}

impl Ctx {
    /// The real system, as seen by this process.
    ///
    /// `CONCHY_DOCTOR_OFFLINE=1` reads files only: no D-Bus, no Vulkan, no
    /// package manager (for tests and for a system whose buses hang).
    pub fn from_env() -> Self {
        let env: HashMap<String, String> = std::env::vars().collect();
        let offline = env.get("CONCHY_DOCTOR_OFFLINE").is_some_and(|v| v == "1");
        Self {
            env,
            root: PathBuf::from("/"),
            session_bus: OnceLock::new(),
            system_bus: OnceLock::new(),
            buses: !offline,
        }
    }

    /// Overrides the virtual root directory (used by `--root` diagnostic flags).
    pub fn with_root(mut self, root: PathBuf) -> Self {
        self.root = root;
        self
    }

    /// A fake system under `root` with the given environment and no buses.
    #[cfg(test)]
    pub fn fake(root: &Path, env: &[(&str, &str)]) -> Self {
        Self {
            env: env
                .iter()
                .map(|(k, v)| (k.to_string(), v.to_string()))
                .collect(),
            root: root.to_path_buf(),
            session_bus: OnceLock::new(),
            system_bus: OnceLock::new(),
            buses: false,
        }
    }

    pub fn var(&self, key: &str) -> Option<&str> {
        self.env
            .get(key)
            .map(String::as_str)
            .filter(|v| !v.is_empty())
    }

    pub fn vars(&self) -> impl Iterator<Item = (&str, &str)> {
        self.env.iter().map(|(k, v)| (k.as_str(), v.as_str()))
    }

    /// A system path (`/sys/...`, `/proc/...`, `/usr/...`) under the root.
    pub fn sys(&self, path: &str) -> PathBuf {
        self.root.join(path.trim_start_matches('/'))
    }

    pub fn home(&self) -> Option<PathBuf> {
        self.var("HOME").map(PathBuf::from)
    }

    fn xdg(&self, key: &str, fallback: &str) -> Option<PathBuf> {
        self.var(key)
            .map(PathBuf::from)
            .filter(|p| p.is_absolute())
            .or_else(|| self.home().map(|h| h.join(fallback)))
    }

    pub fn config_home(&self) -> Option<PathBuf> {
        self.xdg("XDG_CONFIG_HOME", ".config")
    }

    pub fn state_home(&self) -> Option<PathBuf> {
        self.xdg("XDG_STATE_HOME", ".local/state")
    }

    pub fn data_home(&self) -> Option<PathBuf> {
        self.xdg("XDG_DATA_HOME", ".local/share")
    }

    pub fn runtime_dir(&self) -> Option<PathBuf> {
        self.var("XDG_RUNTIME_DIR").map(PathBuf::from)
    }

    /// `~/.config/conchy`.
    pub fn conchy_config(&self) -> Option<PathBuf> {
        self.config_home().map(|c| c.join("conchy"))
    }

    /// Where conchy-session writes service logs.
    pub fn logs_dir(&self) -> Option<PathBuf> {
        self.state_home().map(|s| s.join("conchy").join("logs"))
    }

    /// `XDG_DATA_DIRS` (system part), under the root.
    pub fn data_dirs(&self) -> Vec<PathBuf> {
        let dirs = self
            .var("XDG_DATA_DIRS")
            .unwrap_or("/usr/local/share:/usr/share");
        dirs.split(':')
            .filter(|d| d.starts_with('/'))
            .map(|d| self.sys(d))
            .collect()
    }

    /// `XDG_CONFIG_DIRS`, under the root.
    pub fn config_dirs(&self) -> Vec<PathBuf> {
        let dirs = self.var("XDG_CONFIG_DIRS").unwrap_or("/etc/xdg");
        dirs.split(':')
            .filter(|d| d.starts_with('/'))
            .map(|d| self.sys(d))
            .collect()
    }

    /// A program in `PATH`.
    pub fn which(&self, program: &str) -> Option<PathBuf> {
        self.var("PATH")?
            .split(':')
            .filter(|d| !d.is_empty())
            .map(|d| Path::new(d).join(program))
            .find(|p| is_executable(p))
    }

    /// A program in `PATH` or standard system helper directories (`libexec` / `lib`).
    pub fn which_or_libexec(&self, program: &str) -> Option<PathBuf> {
        if let Some(found) = self.which(program) {
            return Some(found);
        }
        ["usr/libexec", "usr/lib", "usr/local/libexec"]
            .into_iter()
            .map(|dir| self.sys(dir).join(program))
            .find(|p| is_executable(p))
    }

    pub fn session_bus(&self) -> Option<&Connection> {
        self.session_bus
            .get_or_init(|| {
                if !self.buses || self.var("DBUS_SESSION_BUS_ADDRESS").is_none() {
                    return None;
                }
                zbus::blocking::connection::Builder::session()
                    .and_then(|b| b.method_timeout(BUS_TIMEOUT).build())
                    .ok()
            })
            .as_ref()
    }

    pub fn system_bus(&self) -> Option<&Connection> {
        self.system_bus
            .get_or_init(|| {
                if !self.buses {
                    return None;
                }
                zbus::blocking::connection::Builder::system()
                    .and_then(|b| b.method_timeout(BUS_TIMEOUT).build())
                    .ok()
            })
            .as_ref()
    }

    /// Whether this process may talk to the buses and to the GPU (false in
    /// unit tests, which must not depend on the machine).
    pub fn live(&self) -> bool {
        self.buses
    }
}

fn is_executable(path: &Path) -> bool {
    use std::os::unix::fs::PermissionsExt;
    path.metadata()
        .is_ok_and(|m| m.is_file() && m.permissions().mode() & 0o111 != 0)
}

/// Is `name` owned on `bus` right now, and can it be started on demand?
pub fn bus_name_state(bus: &Connection, name: &str) -> (bool, bool) {
    let Ok(proxy) = zbus::blocking::fdo::DBusProxy::new(bus) else {
        return (false, false);
    };
    let Ok(bus_name) = zbus::names::BusName::try_from(name) else {
        return (false, false);
    };
    let owned = proxy.name_has_owner(bus_name).unwrap_or(false);
    let activatable = proxy
        .list_activatable_names()
        .map(|names| names.iter().any(|n| n.as_str() == name))
        .unwrap_or(false);
    (owned, activatable)
}

/// Processes of this user: `(pid, executable name)`, from `/proc`.
pub fn user_processes(ctx: &Ctx) -> Vec<(u32, String)> {
    use std::os::unix::fs::MetadataExt;
    // SAFETY: getuid cannot fail.
    let me = unsafe { libc::getuid() };
    let Ok(entries) = std::fs::read_dir(ctx.sys("/proc")) else {
        return Vec::new();
    };
    let mut out = Vec::new();
    for entry in entries.flatten() {
        let Some(pid) = entry
            .file_name()
            .to_str()
            .and_then(|n| n.parse::<u32>().ok())
        else {
            continue;
        };
        let dir = entry.path();
        if dir.metadata().map(|m| m.uid()).ok() != Some(me) {
            continue;
        }
        // The name it was started as (`pipewire-pulse` is a link to
        // `pipewire`), and the executable's own; not `comm`, which is cut at
        // 15 characters.
        let argv0 = std::fs::read(dir.join("cmdline")).ok().and_then(|c| {
            let first = c.split(|b| *b == 0).next()?;
            let first = String::from_utf8_lossy(first);
            let base = first.rsplit('/').next()?.to_string();
            (!base.is_empty()).then_some(base)
        });
        let exe = std::fs::read_link(dir.join("exe"))
            .ok()
            .and_then(|p| p.file_name().map(|n| n.to_string_lossy().into_owned()))
            .map(|n| n.trim_end_matches(" (deleted)").to_string());
        match (argv0, exe) {
            (Some(a), Some(e)) if a != e => {
                out.push((pid, a));
                out.push((pid, e));
            }
            (Some(name), _) | (None, Some(name)) => out.push((pid, name)),
            (None, None) => {
                if let Ok(comm) = std::fs::read_to_string(dir.join("comm")) {
                    out.push((pid, comm.trim().to_string()));
                }
            }
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn xdg_dirs_fall_back_to_home() {
        let ctx = Ctx::fake(Path::new("/"), &[("HOME", "/home/u")]);
        assert_eq!(ctx.config_home(), Some(PathBuf::from("/home/u/.config")));
        assert_eq!(
            ctx.logs_dir(),
            Some(PathBuf::from("/home/u/.local/state/conchy/logs"))
        );
        let ctx = Ctx::fake(
            Path::new("/"),
            &[("HOME", "/home/u"), ("XDG_STATE_HOME", "/s")],
        );
        assert_eq!(ctx.logs_dir(), Some(PathBuf::from("/s/conchy/logs")));
    }

    #[test]
    fn system_paths_live_under_the_root() {
        let ctx = Ctx::fake(Path::new("/tmp/root"), &[]);
        assert_eq!(
            ctx.sys("/sys/class/drm"),
            PathBuf::from("/tmp/root/sys/class/drm")
        );
        assert_eq!(
            ctx.data_dirs(),
            vec![
                PathBuf::from("/tmp/root/usr/local/share"),
                PathBuf::from("/tmp/root/usr/share")
            ]
        );
    }
}
