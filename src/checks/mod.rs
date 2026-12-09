//! One module per area. Each check only reads; none changes the system.

pub mod audio;
pub mod components;
pub mod config;
pub mod gaming;
pub mod gpu;
pub mod logs;
pub mod polkit;
pub mod portals;
pub mod session;
pub mod wayland;

use crate::ctx::Ctx;
use crate::report::Check;

/// Every check, in the order the report shows them.
pub fn run_all(ctx: &Ctx) -> Vec<Check> {
    vec![
        gpu::check(ctx),
        wayland::check(ctx),
        portals::check(ctx),
        audio::check(ctx),
        session::dbus(ctx),
        session::login(ctx),
        polkit::check(ctx),
        config::check(ctx),
        logs::check(ctx),
        components::check(ctx),
        gaming::check(ctx),
    ]
}
