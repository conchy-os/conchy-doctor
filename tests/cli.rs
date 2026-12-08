//! The binary end to end, offline (no D-Bus, no Vulkan) and on a fake home.

use std::io::Read;
use std::path::Path;
use std::process::Command;

const SUB_URL: &str = "https://sub.example.net/api/v1/client/subscribe?token=Zk9aSECRETSUB123";
const PROXY: &str = "vless://3f1c9a2e-1111-2222-3333-444455556666@203.0.113.7:443?security=reality&sni=cdn.example#Home";
const GH_TOKEN: &str = "ghp_abcdefghijklmnopqrstuvwxyz0123456789";

fn fake_home(home: &Path) {
    let conchy = home.join(".config/conchy");
    std::fs::create_dir_all(conchy.join("vpnx")).unwrap();
    std::fs::write(conchy.join("vpnx/subscription.url"), format!("{SUB_URL}\n")).unwrap();
    std::fs::write(
        conchy.join("shell.kdl"),
        format!("bar {{\n    height 32\n}}\nwifi {{\n    password \"hunter2wifi\"\n}}\nvpn {{\n    subscription \"{SUB_URL}\"\n}}\n"),
    )
    .unwrap();
    std::fs::write(conchy.join("wm.kdl"), "layout {\n    gaps 16\n").unwrap();

    let logs = home.join(".local/state/conchy/logs");
    std::fs::create_dir_all(&logs).unwrap();
    std::fs::write(
        logs.join("conchy-vpnx.log"),
        format!(
            "2026-11-28 10:00:00.000 updating subscription from {SUB_URL}\n\
             2026-11-28 10:00:01.000 imported {PROXY}\n\
             2026-11-28 10:00:02.000 [conchy-session] exited with non-zero code 1\n"
        ),
    )
    .unwrap();
    std::fs::write(
        logs.join("session.log"),
        format!(
            "2026-11-28 10:00:00.000 INFO token {GH_TOKEN} loaded from {}/.netrc for alicedoe\n",
            home.display()
        ),
    )
    .unwrap();
    std::fs::write(logs.join("conchy-shell.log.1.gz"), [0x1f, 0x8b, 0, 0]).unwrap();
}

fn doctor(home: &Path, args: &[&str]) -> std::process::Output {
    Command::new(env!("CARGO_BIN_EXE_conchy-doctor"))
        .args(args)
        .env_clear()
        .env("CONCHY_DOCTOR_OFFLINE", "1")
        .env("HOME", home)
        .env("USER", "alicedoe")
        .env("PATH", "/nonexistent")
        .env("XDG_CURRENT_DESKTOP", "conchy")
        .env("XDG_RUNTIME_DIR", home.join("run"))
        .current_dir(home)
        .output()
        .unwrap()
}

#[test]
fn json_lists_every_check_and_the_exit_status_tells_a_problem() {
    let dir = tempfile::tempdir().unwrap();
    fake_home(dir.path());
    let out = doctor(dir.path(), &["--json"]);
    // wm.kdl does not parse: a problem, so exit status 1.
    assert_eq!(
        out.status.code(),
        Some(1),
        "{}",
        String::from_utf8_lossy(&out.stderr)
    );
    let json: serde_json::Value = serde_json::from_slice(&out.stdout).unwrap();
    let ids: Vec<&str> = json["checks"]
        .as_array()
        .unwrap()
        .iter()
        .map(|c| c["id"].as_str().unwrap())
        .collect();
    assert_eq!(
        ids,
        [
            "gpu",
            "wayland",
            "portals",
            "audio",
            "dbus",
            "login",
            "polkit",
            "config",
            "logs",
            "components"
        ]
    );
    let config = json["checks"]
        .as_array()
        .unwrap()
        .iter()
        .find(|c| c["id"] == "config")
        .unwrap();
    assert_eq!(config["status"], "fail");
}

#[test]
fn the_bundle_has_logs_and_config_but_no_secrets() {
    let dir = tempfile::tempdir().unwrap();
    fake_home(dir.path());
    let out = doctor(dir.path(), &["--bundle", "report.tar.gz"]);
    assert!(
        String::from_utf8_lossy(&out.stderr).contains("Bundle: report.tar.gz"),
        "{}",
        String::from_utf8_lossy(&out.stderr)
    );

    let file = std::fs::File::open(dir.path().join("report.tar.gz")).unwrap();
    let mut archive = tar::Archive::new(flate2::read::GzDecoder::new(file));
    let mut names = Vec::new();
    let mut all = String::new();
    for entry in archive.entries().unwrap() {
        let mut entry = entry.unwrap();
        names.push(entry.path().unwrap().to_string_lossy().into_owned());
        let mut text = String::new();
        entry.read_to_string(&mut text).unwrap();
        all.push_str(&text);
    }

    for expected in [
        "report/report.txt",
        "report/report.json",
        "report/MANIFEST.txt",
        "report/logs/conchy-vpnx.log",
        "report/logs/session.log",
        "report/config/conchy/shell.kdl",
        "report/config/conchy/wm.kdl",
    ] {
        assert!(
            names.iter().any(|n| n == expected),
            "{expected} missing from {names:?}"
        );
    }
    assert!(
        !names
            .iter()
            .any(|n| n.contains("vpnx/") || n.contains("subscription"))
    );
    assert!(
        !names.iter().any(|n| n.ends_with(".gz")),
        "compressed logs stay out"
    );

    // done_when: no vpnx subscription link anywhere in the bundle.
    for secret in [
        "Zk9aSECRETSUB123",
        "subscribe?token",
        "api/v1/client",
        "vless://",
        "203.0.113.7",
        "hunter2wifi",
        GH_TOKEN,
    ] {
        assert!(!all.contains(secret), "{secret} leaked into the bundle");
    }
    // What a developer needs is still there.
    assert!(all.contains("sub.example.net/<redacted>"));
    assert!(all.contains("height 32"));
    assert!(all.contains("exited with non-zero code 1"));
    assert!(all.contains("~/.netrc"), "the home directory is shown as ~");
    assert!(!all.contains(&dir.path().display().to_string()));
    assert!(!all.contains("alicedoe") && all.contains("for <user>"));

    let mode = std::os::unix::fs::PermissionsExt::mode(
        &std::fs::metadata(dir.path().join("report.tar.gz"))
            .unwrap()
            .permissions(),
    );
    assert_eq!(mode & 0o777, 0o600);
}

#[test]
fn sleep_and_sleep_wizard_subcommands_run_on_fake_sysfs() {
    let dir = tempfile::tempdir().unwrap();
    let r = dir.path();
    std::fs::create_dir_all(r.join("sys/power/suspend_stats")).unwrap();
    std::fs::create_dir_all(r.join("proc/acpi")).unwrap();
    std::fs::write(r.join("sys/power/mem_sleep"), "[s2idle] deep\n").unwrap();
    std::fs::write(r.join("sys/power/state"), "freeze mem disk\n").unwrap();
    std::fs::write(
        r.join("proc/acpi/wakeup"),
        "Device\tS-state\tStatus\tSysfs node\nXHC\tS3\t*enabled\tpci:0000:00:14.0\n",
    )
    .unwrap();
    let dmesg = r.join("dmesg.log");
    std::fs::write(&dmesg, "ACPI: PM: (supports S0 S3 S4 S5)\n").unwrap();

    let out = doctor(
        r,
        &[
            "sleep",
            "--json",
            "--root",
            r.to_str().unwrap(),
            "--dmesg-file",
            dmesg.to_str().unwrap(),
        ],
    );
    assert!(out.status.success());
    let json: serde_json::Value = serde_json::from_slice(&out.stdout).unwrap();
    assert_eq!(json["status"], "warn");
    assert_eq!(json["mem_sleep"]["active"], "s2idle");

    let wiz = doctor(
        r,
        &[
            "sleep-wizard",
            "--apply",
            "--json",
            "--root",
            r.to_str().unwrap(),
            "--dmesg-file",
            dmesg.to_str().unwrap(),
        ],
    );
    assert!(wiz.status.success());
    let wjson: serde_json::Value = serde_json::from_slice(&wiz.stdout).unwrap();
    assert_eq!(wjson["applied"], true);
    assert!(r.join("etc/conchy/system.d/90-sleep.kdl").exists());
}
