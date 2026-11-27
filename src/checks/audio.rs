//! PipeWire, its session manager WirePlumber, and the PulseAudio bridge.

use crate::ctx::{Ctx, user_processes};
use crate::report::{Check, Status};

pub fn check(ctx: &Ctx) -> Check {
    let procs = user_processes(ctx);
    let running = |name: &str| procs.iter().any(|(_, n)| n == name);
    let rt = ctx.runtime_dir();
    let socket = |name: &str| rt.as_ref().is_some_and(|d| d.join(name).exists());
    evaluate(
        running("pipewire") || socket("pipewire-0"),
        running("wireplumber"),
        running("pipewire-pulse") || socket("pulse/native"),
    )
}

pub fn evaluate(pipewire: bool, wireplumber: bool, pulse: bool) -> Check {
    let mut c = Check::new("audio", "Audio");
    let yes = |b: bool| if b { "running" } else { "not running" };
    c.detail(format!("pipewire: {}", yes(pipewire)));
    c.detail(format!("wireplumber: {}", yes(wireplumber)));
    c.detail(format!("pipewire-pulse: {}", yes(pulse)));
    if !pipewire {
        c.raise(Status::Fail);
        c.summary = "PipeWire is not running".into();
        c.hint("No sound and no screen sharing without PipeWire. conchy-session starts it; check `conchy-session logs pipewire`.");
        return c;
    }
    if !wireplumber {
        c.raise(Status::Fail);
        c.summary = "WirePlumber is not running".into();
        c.hint("PipeWire runs without its session manager: no devices are connected, so there is no sound. Check `conchy-session logs wireplumber`.");
        return c;
    }
    if !pulse {
        c.raise(Status::Warn);
        c.summary = "PipeWire runs, but without the PulseAudio bridge".into();
        c.hint("Most apps (browsers, games) speak PulseAudio and will be silent; install and start pipewire-pulse.");
        return c;
    }
    c.summary = "PipeWire, WirePlumber and pipewire-pulse are running".into();
    c
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn each_missing_piece_is_named() {
        assert_eq!(evaluate(true, true, true).status, Status::Ok);
        assert_eq!(evaluate(false, true, true).status, Status::Fail);
        let c = evaluate(true, false, true);
        assert_eq!(c.status, Status::Fail);
        assert!(c.summary.contains("WirePlumber"));
        assert_eq!(evaluate(true, true, false).status, Status::Warn);
    }
}
