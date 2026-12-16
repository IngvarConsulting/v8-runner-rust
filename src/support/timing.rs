//! Opt-in diagnostics for one CLI invocation. No command lines or platform output.
use std::io::Write;
use std::sync::{Mutex, OnceLock};
use std::time::{Duration, Instant};

use super::time::millis;

static ACTIVE: OnceLock<(Instant, Mutex<Clock>)> = OnceLock::new();

#[derive(Clone, Copy)]
enum Kind {
    Platform,
    Client,
    Detail,
}

#[derive(Default)]
struct Clock {
    last: Duration,
    platform: Duration,
    client: Duration,
    calls: usize,
    waits: usize,
}

impl Clock {
    // Charge each interval once, including nested or concurrent platform calls.
    fn advance(&mut self, now: Duration) {
        let delta = now - self.last;
        if self.calls != 0 {
            self.platform += delta;
        } else if self.waits != 0 {
            self.client += delta;
        }
        self.last = now;
    }

    fn change(&mut self, kind: Kind, opening: bool) {
        let count = match kind {
            Kind::Platform => &mut self.calls,
            Kind::Client => &mut self.waits,
            Kind::Detail => return,
        };
        if opening {
            *count += 1;
        } else {
            *count -= 1;
        }
    }
}

pub(crate) struct CommandTimer;

pub(crate) fn start(command: &'static str) -> CommandTimer {
    ACTIVE.get_or_init(|| (Instant::now(), Mutex::default()));
    let _ = writeln!(std::io::stderr(), "[verbose] command={command}");
    CommandTimer
}

impl Drop for CommandTimer {
    fn drop(&mut self) {
        if let Some((total, platform, client)) = update(Kind::Detail, false) {
            let runner = total - platform - client;
            let _ = writeln!(std::io::stderr(),
                "[verbose] total_ms={total} platform_ms={platform} client_wait_ms={client} runner_other_ms={runner} scope=ibcmd,designer,agent");
        }
    }
}

fn update(kind: Kind, opening: bool) -> Option<(u64, u64, u64)> {
    let (started, state) = ACTIVE.get()?;
    let mut clock = state.lock().ok()?;
    clock.advance(started.elapsed());
    clock.change(kind, opening);
    Some((
        millis(clock.last),
        millis(clock.platform),
        millis(clock.client),
    ))
}

#[must_use]
pub(crate) struct Step {
    kind: Kind,
    name: &'static str,
    started: u64,
}

fn begin(kind: Kind, name: &'static str) -> Option<Step> {
    let at = millis(ACTIVE.get()?.0.elapsed());
    let _ = writeln!(std::io::stderr(), "[verbose] start={name} at_ms={at}");
    // A slow diagnostic sink is not time spent in the platform.
    let (started, _, _) = update(kind, true)?;
    Some(Step {
        kind,
        name,
        started,
    })
}

impl Drop for Step {
    fn drop(&mut self) {
        if let Some((end, _, _)) = update(self.kind, false) {
            let _ = writeln!(
                std::io::stderr(),
                "[verbose] end={} elapsed_ms={}",
                self.name,
                end - self.started
            );
        }
    }
}

pub(crate) fn detail(name: &'static str) -> Option<Step> {
    begin(Kind::Detail, name)
}

pub(crate) fn client(name: &'static str) -> Option<Step> {
    begin(Kind::Client, name)
}

pub(crate) fn platform(label: impl FnOnce() -> &'static str) -> Option<Step> {
    ACTIVE.get()?;
    begin(Kind::Platform, label())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parallel_calls_are_counted_once_and_platform_takes_priority() {
        let mut clock = Clock::default();
        for (ms, kind, open) in [
            (5, Kind::Client, true),
            (10, Kind::Platform, true),
            (15, Kind::Platform, true),
            (20, Kind::Client, false),
            (25, Kind::Platform, false),
            (30, Kind::Platform, false),
            (40, Kind::Detail, false),
        ] {
            clock.advance(Duration::from_millis(ms));
            clock.change(kind, open);
        }
        assert_eq!(millis(clock.platform), 20);
        assert_eq!(millis(clock.client), 5);
        assert_eq!(millis(clock.last - clock.platform - clock.client), 15);
    }
}
