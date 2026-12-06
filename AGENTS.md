# AGENTS.md — `conchy-doctor`

Guidance for AI coding agents and contributors working in `conchy-doctor`.

`conchy-doctor` is the read-only diagnostics CLI of **Conchy OS**: it checks the GPU/Vulkan, Wayland, portals, PipeWire, the D-Bus environment, the login session, polkit, Conchy configuration and session logs, prints a report (`--json` for machines) and writes a redacted bug-report bundle (`--bundle`).

---

## 1. Shared Conchy OS Rules

- **Rolling release**: no version numbers or versioned release tags; packages are date-built from `main`. (`Cargo.toml` keeps `version = "0.1.0"` only because Cargo requires one.)
- **Rust-only for our own code**: pure Rust; never add GTK, Qt or other-language reimplementations.
- **One utility = one task**: `conchy-doctor` only **reads** and reports. It never changes system state, configuration or services — fixes belong to the component that owns them (`conchy-session`, `conchy-config`, `conchy-portal`, …).
- **Target distributions**: **Void Linux (`glibc` / `runit` / `xbps`)** first, **Arch Linux** second. Never assume systemd; logind may be elogind.
- **Git workflow**: single long-lived branch `main`; short-lived PR branches, deleted after merge. Do not run `git commit` or `git push` unless explicitly instructed.
- **Roadmap workflow**: tasks live in `../conchy-os/roadmap.json` (`2.5.2`, later `2.4.1`, `2.4.2`, `8.1.2`). Claim a task there before starting, check `depends`, `decisions` and `done_when`, and follow [`../conchy-os/.agents/skills/conchy-dev/SKILL.md`](../conchy-os/.agents/skills/conchy-dev/SKILL.md).
- **Mandatory Rust verification gate** (zero warnings):
  ```sh
  cargo fmt --all -- --check
  cargo clippy --workspace --all-targets -- -D warnings
  cargo test --workspace
  ```

---

## 2. Safety Rules

- **Read-only, always.** A check may read files and ask D-Bus (`NameHasOwner`, `ListActivatableNames`, properties, `GetSessionByPID`); it must not start, stop, restart or reconfigure anything.
- **Secrets never leave the machine unredacted.** Everything that goes into a bundle passes through `redact::Redactor`. Never collect `~/.config/conchy/vpnx/` (subscription link, profile), NetworkManager connections or keyrings. A new file type in the bundle needs a test that its secrets are removed (`tests/cli.rs`).
- **Tests do not touch the machine.** Unit tests use `Ctx::fake` (a temporary root, no buses, no Vulkan); integration tests run the binary with `CONCHY_DOCTOR_OFFLINE=1` and a fake `HOME`. Run them with `env -u DBUS_SESSION_BUS_ADDRESS`.
- **Manual runs**: prefer a nested Conchy session's environment (its own session bus and `XDG_RUNTIME_DIR`) over the live desktop.

---

## 3. Repository Layout

- `src/main.rs` — CLI (`--json`, `--bundle [FILE]`, `--no-color`), exit status (1 when a check fails).
- `src/ctx.rs` — `Ctx`: environment, XDG directories, system root, lazily connected session/system buses, process list. `CONCHY_DOCTOR_OFFLINE=1` disables buses, Vulkan and package queries.
- `src/report.rs` — `Status` (`ok`, `info`, `warn`, `fail`, `skip`), `Check`, `Report`, text and JSON rendering.
- `src/checks/` — one module per area: `gpu`, `wayland`, `portals`, `audio`, `session` (D-Bus environment and login session), `polkit`, `config`, `logs`, `components`. Keep the decision logic in pure functions (`evaluate`) and test them.
- `src/redact.rs` — secret removal rules.
- `src/bundle.rs` — the `.tar.gz` bundle.
- `tests/cli.rs` — end-to-end: JSON shape and a bundle without secrets.

### Conventions

- **Comment language: English.** User-facing report text: English, plain words, and a hint that says what it means and what to do.
- Each check reports what it looked at in `details` and sets `hint` only when something is wrong.
- Strings that other components write and this tool parses (log lines of `conchy-session` and `conchy-shell`) are part of their interface: when matching a new one, quote it in a test.
