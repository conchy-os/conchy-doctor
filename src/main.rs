//! `conchy-doctor`: one command that says what is wrong with a Conchy
//! desktop, and collects what a bug report needs.

mod bundle;
mod checks;
mod ctx;
mod device_profile;
mod facts;
mod redact;
mod report;
mod sleep;
mod sleep_wizard;

use std::io::IsTerminal;
use std::path::PathBuf;
use std::process::ExitCode;

use clap::{Parser, Subcommand};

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
    #[command(subcommand)]
    command: Option<Commands>,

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

    /// Write a Markdown hardware knowledge base to
    /// `~/.local/share/conchy/knowledge/device.md` (respects `XDG_DATA_HOME`).
    #[arg(long)]
    facts: bool,

    /// Override output file path for `--facts`.
    #[arg(long, value_name = "FILE")]
    facts_out: Option<PathBuf>,

    /// Override system root directory (default `/`), useful for testing or chroot inspection.
    #[arg(long, value_name = "DIR")]
    root: Option<PathBuf>,
}

#[derive(Subcommand)]
enum Commands {
    /// Inspect hardware sleep states, wakeup sources, S0ix/S3 residency, and hibernation readiness.
    Sleep {
        #[arg(long)]
        json: bool,
        #[arg(long)]
        no_color: bool,
        #[arg(long, default_value = "/")]
        root: PathBuf,
        #[arg(long)]
        dmesg_file: Option<PathBuf>,
    },
    /// Generate (and optionally apply) sleep and wakeup fixes via conchy-system.
    SleepWizard {
        #[arg(long)]
        json: bool,
        #[arg(long)]
        apply: bool,
        #[arg(long)]
        test_residency: bool,
        #[arg(long, default_value = "/")]
        root: PathBuf,
        #[arg(long)]
        dmesg_file: Option<PathBuf>,
    },
    /// Generate a read-only KDL device profile draft from local DMI, sleep, input, and battery sysfs data.
    DeviceProfile {
        #[arg(long)]
        json: bool,
        #[arg(long, default_value = "/")]
        root: PathBuf,
    },
}

fn main() -> ExitCode {
    let cli = Cli::parse();
    let mut ctx = Ctx::from_env();
    if let Some(root) = cli.root {
        ctx = ctx.with_root(root);
    }

    match cli.command {
        Some(Commands::Sleep {
            json,
            no_color,
            root,
            dmesg_file,
        }) => {
            let scoped = ctx.with_root(root);
            let dmesg_ovr = dmesg_file.and_then(|p| std::fs::read_to_string(p).ok());
            let rep = sleep::inspect_sleep(&scoped, dmesg_ovr.as_deref());
            if json {
                println!(
                    "{}",
                    serde_json::to_string_pretty(&rep).unwrap_or_else(|_| "{}".into())
                );
            } else {
                let color = !no_color
                    && std::io::stdout().is_terminal()
                    && std::env::var_os("NO_COLOR").is_none();
                print!("{}", rep.to_text(color));
            }
            return if rep.status == Status::Fail {
                ExitCode::from(1)
            } else {
                ExitCode::SUCCESS
            };
        }
        Some(Commands::SleepWizard {
            json,
            apply,
            test_residency,
            root,
            dmesg_file,
        }) => {
            let scoped = ctx.with_root(root.clone());
            let dmesg_ovr = dmesg_file.and_then(|p| std::fs::read_to_string(p).ok());
            let mut plan = sleep_wizard::build_sleep_wizard_plan(
                &scoped,
                &root,
                dmesg_ovr.as_deref(),
                test_residency,
            );
            if apply && let Err(e) = sleep_wizard::apply_wizard_plan(&mut plan, &root) {
                eprintln!("conchy-doctor sleep-wizard: {e}");
                return ExitCode::from(1);
            }
            if json {
                println!(
                    "{}",
                    serde_json::to_string_pretty(&plan).unwrap_or_else(|_| "{}".into())
                );
            } else {
                print!("{}", plan.report.to_text(false));
                println!(
                    "\nGenerated system config ({}):\n{}",
                    plan.kdl_path.display(),
                    plan.kdl_content
                );
                println!(
                    "Device profile draft ({}):\n{}",
                    plan.device_profile_path.display(),
                    plan.device_profile_kdl
                );
                if !apply {
                    println!("Pass `--apply` to write files and invoke `conchy-system apply`.");
                }
            }
            return ExitCode::SUCCESS;
        }
        Some(Commands::DeviceProfile { json, root }) => {
            let draft = device_profile::generate_draft(&root);
            if json {
                println!(
                    "{}",
                    serde_json::to_string_pretty(&draft).unwrap_or_else(|_| "{}".into())
                );
            } else {
                print!("{}", draft.kdl);
            }
            return ExitCode::SUCCESS;
        }
        None => {}
    }

    let report = Report {
        generated: chrono::Local::now().format("%Y-%m-%d %H:%M").to_string(),
        system: system_info(&ctx),
        checks: checks::run_all(&ctx),
    };

    if cli.facts {
        let out_path = match cli.facts_out {
            Some(path) => path,
            None => match facts::default_output_path(&ctx) {
                Ok(path) => path,
                Err(err) => {
                    eprintln!("conchy-doctor: {err:#}");
                    return ExitCode::from(2);
                }
            },
        };
        let device_facts = facts::collect(&ctx, &report);
        if let Err(err) = facts::write_markdown(&out_path, &device_facts) {
            eprintln!("conchy-doctor: cannot write device facts: {err:#}");
            return ExitCode::from(2);
        }
        if cli.json {
            let payload = serde_json::json!({
                "path": out_path,
                "facts": device_facts,
            });
            println!(
                "{}",
                serde_json::to_string_pretty(&payload).unwrap_or_else(|_| "{}".into())
            );
        } else {
            println!("Facts: {}", out_path.display());
        }
        return ExitCode::SUCCESS;
    }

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
