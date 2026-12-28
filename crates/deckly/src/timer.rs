//! The Timer action's settings and in-memory countdowns. Time is measured
//! from a monotonic deadline, never by counting redraws or sleeps.

use crate::audio::Sound;
use deckly_device::Handle;
use serde_json::{Value, json};
use std::collections::HashMap;
use std::time::{Duration, Instant};

pub const MAX_SECONDS: u32 = 99 * 3600 + 59 * 60 + 59;
/// One click in the settings sets these.
pub const PRESETS: [(&str, u32); 7] = [
    ("1m", 60),
    ("3m", 3 * 60),
    ("5m", 5 * 60),
    ("10m", 10 * 60),
    ("15m", 15 * 60),
    ("30m", 30 * 60),
    ("1h", 3600),
];
const MAX_TIMERS: usize = 128;
/// How long a finished timer shows when it does not wait for a press.
const FINISHED_FOR: Duration = Duration::from_secs(3);
/// A flashing key changes this often.
const FLASH: Duration = Duration::from_millis(500);
/// A key nobody pressed stops flashing after this long and stays lit, so a
/// forgotten timer does not keep Deckly awake.
const FLASH_FOR: Duration = Duration::from_secs(5 * 60);
/// Held this long, a started timer goes back to its beginning.
pub const HOLD: Duration = Duration::from_millis(600);

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Config {
    pub seconds: u32,
    pub sound: Sound,
    /// In percent.
    pub volume: u8,
    /// A finished timer flashes until its key is pressed.
    pub flash: bool,
    /// The ring moves several times a second on a short timer.
    pub smooth: bool,
}

impl Default for Config {
    fn default() -> Self {
        Self {
            seconds: 5 * 60,
            sound: Sound::Chime,
            volume: 70,
            flash: true,
            smooth: false,
        }
    }
}

impl Config {
    pub fn read(settings: &Value) -> Self {
        let default = Self::default();
        let number = |name: &str, min: u32, max: u32, or: u32| {
            settings.get(name).and_then(Value::as_i64).map_or(or, |n| {
                n.clamp(i64::from(min), i64::from(max))
                    .try_into()
                    .unwrap_or(or)
            })
        };
        let on = |name: &str, or| settings.get(name).and_then(Value::as_bool).unwrap_or(or);
        let text = |name: &str| settings.get(name).and_then(Value::as_str);
        Self {
            seconds: number("seconds", 1, MAX_SECONDS, default.seconds),
            sound: text("sound")
                .and_then(|id| Sound::read(id, text("file").unwrap_or_default()))
                .unwrap_or(default.sound),
            volume: number("volume", 0, 100, default.volume.into())
                .try_into()
                .unwrap_or(default.volume),
            flash: on("flash", default.flash),
            smooth: on("smooth", default.smooth),
        }
    }

    pub fn settings(&self) -> Value {
        let mut settings = json!({
            "seconds": self.seconds,
            "sound": self.sound.id(),
            "volume": self.volume,
            "flash": self.flash,
            "smooth": self.smooth,
        });
        if let Sound::File(path) = &self.sound {
            settings["file"] = json!(path.to_string_lossy());
        }
        settings
    }
}

/// A whole ring.
pub const RING: u16 = 10_000;
/// Moves of a smooth ring from full to empty: about one per pixel of its
/// length on a 72 px key, so more would not be seen.
const SMOOTH_STEPS: u32 = 240;
const MAX_FRAMES: u32 = 15;

/// How often a second the ring of a timer moves. A long timer's moves less
/// than a pixel a second, so its ring needs nothing extra to be smooth.
fn frames(seconds: u32, smooth: bool) -> u32 {
    if smooth {
        SMOOTH_STEPS.div_ceil(seconds.max(1)).clamp(1, MAX_FRAMES)
    } else {
        1
    }
}

/// How much of the ring is left, moving `frames` times a second.
fn ring(left: Duration, seconds: u32, frames: u32) -> u16 {
    let steps = (left.as_nanos() * u128::from(frames)).div_ceil(1_000_000_000);
    let all = u128::from(seconds.max(1)) * u128::from(frames);
    u16::try_from(steps * u128::from(RING) / all).map_or(RING, |r| r.min(RING))
}

/// What a started timer's key shows.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum Display {
    /// Seconds left, and how much of the ring is, of [`RING`].
    Running {
        left: u32,
        ring: u16,
    },
    Paused {
        left: u32,
        ring: u16,
    },
    /// `lit` turns on and off while the key flashes.
    Finished {
        lit: bool,
    },
}

/// The time as a key shows it: `04:32`, or `1:20:00` from an hour on.
pub fn label(seconds: u32) -> String {
    if seconds < 3600 {
        format!("{:02}:{:02}", seconds / 60, seconds % 60)
    } else {
        duration(seconds)
    }
}

/// The time as the settings show it: `5:00`, `1:20:00`.
pub fn duration(seconds: u32) -> String {
    let (h, m, s) = (seconds / 3600, seconds / 60 % 60, seconds % 60);
    if h == 0 {
        format!("{m}:{s:02}")
    } else {
        format!("{h}:{m:02}:{s:02}")
    }
}

/// Reads a typed time: `5` (minutes), `1:30`, `1:20:00`, `90s`, `1h 20m`.
/// Nothing for text that is no time, zero, or more than [`MAX_SECONDS`].
pub fn parse(text: &str) -> Option<u32> {
    let text = text.trim().to_lowercase();
    let seconds = if text.contains(':') {
        let parts: Vec<&str> = text.split(':').collect();
        if parts.len() > 3 {
            return None;
        }
        parts.iter().try_fold(0u32, |sum, part| {
            sum.checked_mul(60)?.checked_add(digits(part.trim())?)
        })?
    } else {
        parse_units(&text)?
    };
    (1..=MAX_SECONDS).contains(&seconds).then_some(seconds)
}

fn digits(text: &str) -> Option<u32> {
    let plain = !text.is_empty() && text.bytes().all(|b| b.is_ascii_digit());
    plain.then(|| text.parse().ok()).flatten()
}

fn parse_units(text: &str) -> Option<u32> {
    let mut rest = text;
    let mut sum = 0u32;
    // What a number without a unit counts: minutes, or the unit below the
    // one before it, as in "1h 20".
    let mut next = 60;
    while !rest.is_empty() {
        let end = rest
            .find(|c: char| !c.is_ascii_digit())
            .unwrap_or(rest.len());
        let (number, tail) = rest.split_at(end);
        let tail = tail.trim_start();
        let end = tail
            .find(|c: char| !c.is_alphabetic())
            .unwrap_or(tail.len());
        let (unit, tail) = tail.split_at(end);
        let unit = match unit {
            "" => next,
            "h" | "hr" | "hrs" | "hour" | "hours" => 3600,
            "m" | "min" | "mins" | "minute" | "minutes" => 60,
            "s" | "sec" | "secs" | "second" | "seconds" => 1,
            _ => return None,
        };
        sum = sum.checked_add(digits(number)?.checked_mul(unit)?)?;
        next = (unit / 60).max(1);
        rest = tail.trim_start();
    }
    Some(sum)
}

#[derive(Clone, Copy)]
enum Phase {
    Running { deadline: Instant },
    Paused { left: Duration },
    Finished { since: Instant, flash: bool },
}

struct Timer {
    /// The length it was started with; a key edited to another one no
    /// longer shows this countdown.
    seconds: u32,
    smooth: bool,
    phase: Phase,
}

/// Whole seconds left, counted up so that 0 means the end.
fn whole(left: Duration) -> u32 {
    (left.as_secs() + u64::from(left.subsec_nanos() != 0)) as u32
}

/// When something that changes every `step` since `since` changes next.
fn next_step(since: Instant, step: Duration, now: Instant) -> Instant {
    let steps = now.saturating_duration_since(since).as_millis() / step.as_millis().max(1);
    since + step * u32::try_from(steps + 1).unwrap_or(u32::MAX)
}

/// A pinned key uses the same context on every page where it appears.
/// Different devices showing that context still have independent timers.
#[derive(Default)]
pub struct Timers {
    timers: HashMap<(Handle, String), Timer>,
    /// Keys held down, and when their timers go back to the beginning.
    holds: HashMap<(Handle, String), Instant>,
}

impl Timers {
    /// The key went down: starts the timer, pauses it, lets it go on, or
    /// puts a finished one back to its beginning.
    pub fn press(
        &mut self,
        handle: Handle,
        context: &str,
        seconds: u32,
        smooth: bool,
        now: Instant,
    ) -> Result<(), String> {
        let id = (handle, context.to_owned());
        if let Some(timer) = self.timers.get_mut(&id)
            && timer.seconds == seconds
        {
            timer.phase = match timer.phase {
                Phase::Running { deadline } if deadline > now => Phase::Paused {
                    left: deadline - now,
                },
                // Over, only not noticed yet.
                Phase::Running { .. } => return Ok(()),
                Phase::Paused { left } => Phase::Running {
                    deadline: now + left,
                },
                Phase::Finished { .. } => {
                    self.timers.remove(&id);
                    return Ok(());
                }
            };
            self.holds.insert(id, now + HOLD);
            return Ok(());
        }
        if self.timers.len() >= MAX_TIMERS && !self.timers.contains_key(&id) {
            return Err("Timer: too many active countdowns".into());
        }
        let deadline = now + Duration::from_secs(u64::from(seconds));
        let phase = Phase::Running { deadline };
        let timer = Timer {
            seconds,
            smooth,
            phase,
        };
        self.timers.insert(id, timer);
        Ok(())
    }

    /// The key went up.
    pub fn release(&mut self, handle: Handle, context: &str) {
        self.holds.remove(&(handle, context.to_owned()));
    }

    pub fn display(
        &self,
        handle: Handle,
        context: &str,
        seconds: u32,
        now: Instant,
    ) -> Option<Display> {
        let timer = self
            .timers
            .get(&(handle, context.to_owned()))
            .filter(|t| t.seconds == seconds)?;
        let frames = frames(seconds, timer.smooth);
        Some(match timer.phase {
            Phase::Running { deadline } => {
                let left = deadline.saturating_duration_since(now);
                if left.is_zero() {
                    Display::Finished { lit: true }
                } else {
                    Display::Running {
                        left: whole(left),
                        ring: ring(left, seconds, frames),
                    }
                }
            }
            Phase::Paused { left } => Display::Paused {
                left: whole(left),
                ring: ring(left, seconds, frames),
            },
            Phase::Finished { since, flash } => {
                let shown = now.saturating_duration_since(since);
                let steps = shown.as_millis() / FLASH.as_millis();
                Display::Finished {
                    lit: !flash || shown >= FLASH_FOR || steps.is_multiple_of(2),
                }
            }
        })
    }

    pub fn remove_device(&mut self, handle: Handle) {
        self.timers.retain(|(h, _), _| *h != handle);
        self.holds.retain(|(h, _), _| *h != handle);
    }

    /// Keeps the timers whose key is still there. `smooth` says, by context
    /// and length, whether the key's ring is smooth, or nothing when the key
    /// is gone.
    pub fn retain(&mut self, mut smooth: impl FnMut(&str, u32) -> Option<bool>) {
        self.timers.retain(|(_, context), t| {
            let now = smooth(context, t.seconds);
            t.smooth = now.unwrap_or(t.smooth);
            now.is_some()
        });
    }

    /// Moves timers on. `expired` hears of each end once and says whether
    /// the key flashes, or nothing when the key is gone. Returns whether
    /// what keys show may have changed.
    pub fn update(
        &mut self,
        now: Instant,
        mut expired: impl FnMut(Handle, &str, u32) -> Option<bool>,
    ) -> bool {
        let mut changed = false;
        let timers = &mut self.timers;
        self.holds.retain(|id, at| {
            if *at > now {
                return true;
            }
            changed |= timers.remove(id).is_some();
            false
        });
        timers.retain(|(handle, context), t| match t.phase {
            Phase::Running { deadline } if deadline <= now => {
                changed = true;
                let Some(flash) = expired(*handle, context, t.seconds) else {
                    return false;
                };
                t.phase = Phase::Finished { since: now, flash };
                true
            }
            Phase::Finished {
                since,
                flash: false,
            } if since + FINISHED_FOR <= now => {
                changed = true;
                false
            }
            _ => true,
        });
        changed
    }

    /// When a key's picture changes next. A paused timer has nothing to do,
    /// and a ring nobody sees, as `seen` says, moves only with the seconds.
    pub fn next_wake(&self, now: Instant, seen: impl Fn(Handle, &str) -> bool) -> Option<Instant> {
        self.timers
            .iter()
            .filter_map(|((handle, context), t)| match t.phase {
                Phase::Running { deadline } => {
                    let frames = match frames(t.seconds, t.smooth) {
                        1 => 1,
                        frames if seen(*handle, context) => frames,
                        _ => 1,
                    };
                    let left = deadline.saturating_duration_since(now).as_nanos();
                    let steps = (left * u128::from(frames)).div_ceil(1_000_000_000);
                    let after = steps.saturating_sub(1) * 1_000_000_000 / u128::from(frames);
                    let after = Duration::from_nanos(u64::try_from(after).unwrap_or(0));
                    Some(deadline.checked_sub(after).unwrap_or(deadline))
                }
                Phase::Paused { .. } => None,
                Phase::Finished {
                    since,
                    flash: false,
                } => Some(since + FINISHED_FOR),
                Phase::Finished { since, .. } => {
                    (now < since + FLASH_FOR).then(|| next_step(since, FLASH, now))
                }
            })
            .chain(self.holds.values().copied())
            .min()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const KEY: &str = "page.0";

    fn ms(ms: u64) -> Duration {
        Duration::from_millis(ms)
    }

    fn running(left: u32, total: u32) -> Option<Display> {
        Some(Display::Running {
            left,
            ring: (left * u32::from(RING) / total) as u16,
        })
    }

    #[test]
    fn untrusted_settings_are_bounded_and_round_trip() {
        let read = |v| Config::read(&v);
        assert_eq!(read(json!({"seconds": -500})).seconds, 1);
        assert_eq!(read(json!({"seconds": i64::MAX})).seconds, MAX_SECONDS);
        assert_eq!(read(json!({"volume": 900})).volume, 100);
        assert_eq!(
            read(json!({"seconds": "60", "sound": 1, "volume": "x", "flash": 0})),
            Config::default()
        );
        assert_eq!(read(json!({"sound": "no such"})).sound, Sound::Chime);
        for sound in [
            Sound::None,
            Sound::Gentle,
            Sound::File("/music/tea is ready.ogg".into()),
        ] {
            let config = Config {
                seconds: 3601,
                sound,
                volume: 15,
                flash: false,
                smooth: true,
            };
            assert_eq!(read(config.settings()), config);
        }
    }

    #[test]
    fn typed_times_are_read_as_people_write_them() {
        for (text, seconds) in [
            ("5", 300),
            (" 1:30 ", 90),
            ("0:05", 5),
            ("1:20:00", 4800),
            ("90s", 90),
            ("90 sec", 90),
            ("1h 20m", 4800),
            ("1h20", 4800),
            ("2m 5", 125),
            ("2 Hours", 7200),
            ("99:59:59", MAX_SECONDS),
        ] {
            assert_eq!(parse(text), Some(seconds), "{text}");
        }
        for text in [
            "",
            "0",
            "0:00",
            "-5",
            "+5",
            "abc",
            "5x",
            "h",
            "1:",
            ":",
            "1:2:3:4",
            "1.5h",
            "100h",
            "99999999999",
            "99999999h",
            "4294967295:59",
        ] {
            assert_eq!(parse(text), None, "{text}");
        }
        for seconds in [1, 59, 60, 3599, 3600, MAX_SECONDS] {
            assert_eq!(parse(&duration(seconds)), Some(seconds));
            assert_eq!(parse(&label(seconds)), Some(seconds));
        }
    }

    #[test]
    fn deadlines_do_not_drift_and_expiration_only_fires_once() {
        let mut timers = Timers::default();
        let now = Instant::now();
        let show = |t: &Timers, at| t.display(1, KEY, 3, now + ms(at));
        timers.press(1, KEY, 3, false, now).unwrap();
        timers.release(1, KEY);
        assert_eq!(show(&timers, 999), running(3, 3));
        assert_eq!(show(&timers, 1000), running(2, 3));
        assert_eq!(
            timers.next_wake(now + ms(1400), |_, _| true),
            Some(now + ms(2000))
        );
        assert_eq!(
            timers.next_wake(now + ms(2500), |_, _| true),
            Some(now + ms(3000))
        );
        let mut expired = Vec::new();
        assert!(timers.update(now + ms(3000), |h, context, seconds| {
            expired.push((h, context.to_owned(), seconds));
            Some(false)
        }));
        assert_eq!(expired, [(1, KEY.to_owned(), 3)]);
        assert_eq!(show(&timers, 3500), Some(Display::Finished { lit: true }));
        assert!(!timers.update(now + ms(4000), |_, _, _| panic!("already expired")));
        assert!(timers.update(now + ms(6000), |_, _, _| panic!("already expired")));
        assert_eq!(show(&timers, 6000), None);
        assert_eq!(timers.next_wake(now + ms(6000), |_, _| true), None);
    }

    #[test]
    fn a_press_pauses_and_goes_on_and_a_hold_resets() {
        let mut timers = Timers::default();
        let now = Instant::now();
        let show = |t: &Timers, at| t.display(1, KEY, 60, now + ms(at));
        let tap = |t: &mut Timers, at| {
            t.press(1, KEY, 60, false, now + ms(at)).unwrap();
            t.release(1, KEY);
        };
        tap(&mut timers, 0);
        tap(&mut timers, 10_000);
        let paused = Some(Display::Paused {
            left: 50,
            ring: 8333,
        });
        assert_eq!(show(&timers, 500_000), paused);
        // A paused timer wakes nobody and never ends.
        assert_eq!(timers.next_wake(now + ms(500_000), |_, _| true), None);
        assert!(!timers.update(now + ms(500_000), |_, _, _| panic!("paused")));
        tap(&mut timers, 600_000);
        assert_eq!(show(&timers, 605_000), running(45, 60));

        timers.press(1, KEY, 60, false, now + ms(605_000)).unwrap();
        assert_eq!(
            timers.next_wake(now + ms(605_000), |_, _| true),
            Some(now + ms(605_000) + HOLD)
        );
        assert!(timers.update(now + ms(605_000) + HOLD, |_, _, _| panic!("reset")));
        assert_eq!(show(&timers, 606_000), None);
        // Holding the press that starts a timer does not reset it.
        timers.release(1, KEY);
        timers.press(1, KEY, 60, false, now).unwrap();
        assert!(!timers.update(now + ms(5_000), |_, _, _| panic!("just started")));
        assert_eq!(show(&timers, 5_000), running(55, 60));
    }

    #[test]
    fn a_finished_timer_flashes_until_pressed_but_not_forever() {
        let mut timers = Timers::default();
        let now = Instant::now();
        timers.press(1, KEY, 1, false, now).unwrap();
        timers.release(1, KEY);
        let end = now + ms(1000);
        timers.update(end, |_, _, _| Some(true));
        let lit = |t: &Timers, at| t.display(1, KEY, 1, end + at);
        assert_eq!(lit(&timers, ms(100)), Some(Display::Finished { lit: true }));
        assert_eq!(
            timers.next_wake(end + ms(100), |_, _| true),
            Some(end + ms(500))
        );
        assert_eq!(
            lit(&timers, ms(500)),
            Some(Display::Finished { lit: false })
        );
        assert_eq!(
            timers.next_wake(end + ms(500), |_, _| true),
            Some(end + ms(1000))
        );
        let late = FLASH_FOR + ms(500);
        assert_eq!(lit(&timers, late), Some(Display::Finished { lit: true }));
        assert_eq!(timers.next_wake(end + late, |_, _| true), None);
        // The press only puts it back; the next one starts it.
        timers.press(1, KEY, 1, false, end + late).unwrap();
        assert_eq!(lit(&timers, late), None);
    }

    #[test]
    fn devices_and_edited_keys_have_their_own_timers() {
        let mut timers = Timers::default();
        let now = Instant::now();
        timers.press(1, KEY, 60, false, now).unwrap();
        timers.press(2, KEY, 60, false, now).unwrap();
        timers.press(1, KEY, 60, false, now).unwrap();
        assert!(matches!(
            timers.display(1, KEY, 60, now),
            Some(Display::Paused { .. })
        ));
        assert_eq!(timers.display(2, KEY, 60, now), running(60, 60));
        assert_eq!(timers.display(2, KEY, 90, now), None);
        timers.remove_device(1);
        assert_eq!(timers.display(1, KEY, 60, now), None);
        timers.retain(|_, seconds| (seconds == 90).then_some(false));
        assert_eq!(timers.next_wake(now, |_, _| true), None);
    }

    #[test]
    fn a_smooth_ring_moves_only_as_often_as_it_shows() {
        assert_eq!(
            [5, 15, 60, 120, 240, 3600].map(|s| frames(s, true)),
            [15, 15, 4, 2, 1, 1]
        );
        assert_eq!(frames(5, false), 1);

        let mut timers = Timers::default();
        let start = Instant::now();
        timers.press(1, KEY, 60, true, start).unwrap();
        // Each wake shows a new picture, four times a second, to the end.
        let (mut now, mut shown, mut wakes) = (start, None, 0);
        while let Some(Display::Running { left, ring }) = timers.display(1, KEY, 60, now) {
            assert_ne!(shown, Some((left, ring)));
            shown = Some((left, ring));
            wakes += 1;
            let next = timers.next_wake(now, |_, _| true).unwrap();
            assert!(next > now);
            now = next;
        }
        assert_eq!((now, wakes), (start + ms(60_000), 240));
        // Out of sight, or switched off meanwhile, it moves with the seconds.
        assert_eq!(
            timers.next_wake(start, |_, _| false),
            Some(start + ms(1000))
        );
        timers.retain(|_, _| Some(false));
        assert_eq!(timers.next_wake(start, |_, _| true), Some(start + ms(1000)));
    }
}
