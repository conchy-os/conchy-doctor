//! `conchy-doctor`: one command that says what is wrong with a Conchy
//! desktop, and collects what a bug report needs.

mod bundle;
mod checks;
mod ctx;
mod redact;
mod report;

use std::io::IsTerminal;
use std::path::PathBuf;
use std::process::ExitCode;

use clap::Parser;

use crate::ctx::Ctx;
use crate::report::{Report, Status, System};

#[derive(Parser)]
#[command(
    name = "conchy-doctor",
    about = "Check a Conchy desktop and tell what is wrong",
    long_about = "Checks the GPU and Vulkan, the Wayland session, portals, PipeWire, the D-Bus \
                  environment, the login session, polkit, configuration files and session logs. \
                  Nothing is changed. Exit status 1 means at least one problem was found."
)]
struct Cli {
    /// Print the report as JSON (for scripts and assistants).
    #[arg(long)]
    json: bool,

    /// Also write a .tar.gz with the report, session logs and configuration,
    /// secrets removed. Without FILE: conchy-doctor-<date>.tar.gz here.
    #[arg(long, value_name = "FILE", num_args = 0..=1, default_missing_value = "")]
    bundle: Option<String>,

    /// No colors in the text report.
    #[arg(long)]
    no_color: bool,
}

fn main() -> ExitCode {
    let cli = Cli::parse();
    let ctx = Ctx::from_env();
    let report = Report {
        generated: chrono::Local::now().format("%Y-%m-%d %H:%M").to_string(),
        system: system_info(&ctx),
        checks: checks::run_all(&ctx),
    };

    if cli.json {
        println!("{}", report.to_json());
    } else {
        let color = !cli.no_color
            && std::io::stdout().is_terminal()
            && std::env::var_os("NO_COLOR").is_none();
        print!("{}", report.to_text(color));
    }

    if let Some(target) = cli.bundle {
        let path = if target.is_empty() {
            PathBuf::from(format!(
                "conchy-doctor-{}.tar.gz",
                chrono::Local::now().format("%Y%m%d-%H%M%S")
            ))
        } else {
            PathBuf::from(target)
        };
        match bundle::write(&ctx, &report, &path) {
            Ok(w) => eprintln!(
                "Bundle: {} ({} files, secrets removed — see MANIFEST.txt inside)",
                w.path.display(),
                w.files
            ),
            Err(err) => {
                eprintln!("conchy-doctor: cannot write the bundle: {err:#}");
                return ExitCode::from(2);
            }
        }
    }

    if report.worst() == Status::Fail {
        ExitCode::from(1)
    } else {
        ExitCode::SUCCESS
    }
}

fn system_info(ctx: &Ctx) -> System {
    let os = ["/etc/os-release", "/usr/lib/os-release"]
        .iter()
        .find_map(|p| std::fs::read_to_string(ctx.sys(p)).ok())
        .and_then(|text| {
            text.lines().find_map(|l| {
                l.strip_prefix("PRETTY_NAME=")
                    .map(|v| v.trim_matches('"').to_string())
            })
        })
        .unwrap_or_else(|| "unknown OS".into());
    let (kernel, _) = uname();
    System {
        os,
        kernel,
        arch: std::env::consts::ARCH.to_string(),
    }
}

/// Kernel release and the full `uname` line.
fn uname() -> (String, String) {
    // SAFETY: `utsname` is plain data; uname fills it.
    let mut u: libc::utsname = unsafe { std::mem::zeroed() };
    if unsafe { libc::uname(&mut u) } != 0 {
        return ("unknown".into(), "unknown".into());
    }
    let field = |f: &[libc::c_char]| {
        // SAFETY: uname NUL-terminates every field.
        unsafe { std::ffi::CStr::from_ptr(f.as_ptr()) }
            .to_string_lossy()
            .into_owned()
    };
    let release = field(&u.release);
    let full = format!(
        "{} {} {} {}",
        field(&u.sysname),
        release,
        field(&u.version),
        field(&u.machine)
    );
    (release, full)
}

/// The machine's host name (uname's nodename), for the bundle to hide.
pub fn hostname() -> Option<String> {
    // SAFETY: as in `uname`.
    let mut u: libc::utsname = unsafe { std::mem::zeroed() };
    if unsafe { libc::uname(&mut u) } != 0 {
        return None;
    }
    // SAFETY: NUL-terminated by uname.
    let name = unsafe { std::ffi::CStr::from_ptr(u.nodename.as_ptr()) }
        .to_string_lossy()
        .into_owned();
    (!name.is_empty()).then_some(name)
}

/// `uname -srvm` for the bundle (the host name is left out on purpose).
pub fn uname_text() -> String {
    uname().1 + "\n"
}
