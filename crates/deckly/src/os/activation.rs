//! Bringing Deckly's window to the front when the program is started again
//! or a link is opened.
//!
//! Desktops do not let a program take the focus just because it wants to.
//! The one that starts Deckly gives the new process a proof that the user
//! asked for it: an activation token on Wayland (`XDG_ACTIVATION_TOKEN`), a
//! startup ID with the time of the click on X11 (`DESKTOP_STARTUP_ID`). That
//! process hands it to the Deckly that runs, and this module shows it to the
//! desktop with the main window. winit reads neither for a window that is
//! there already, and cannot focus a Wayland window at all.
//!
//! On Windows the new process lets the running one take the foreground, and
//! macOS activates the running app itself when it opens a link.

use serde::{Deserialize, Serialize};
use std::sync::{Arc, Mutex, MutexGuard};

#[cfg(target_os = "linux")]
#[path = "activation/linux.rs"]
mod imp;
#[cfg(not(target_os = "linux"))]
#[path = "activation/other.rs"]
mod imp;

/// Longer than any desktop makes them.
const MAX_BYTES: usize = 512;

/// What the desktop gave the process that was started. Empty for a start
/// from a terminal, and on Windows and macOS.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct Activation {
    pub wayland: Option<String>,
    pub x11: Option<String>,
}

impl Activation {
    /// What this process was started with.
    pub fn from_env() -> Self {
        let read = |name| std::env::var(name).ok();
        Self {
            wayland: read("XDG_ACTIVATION_TOKEN"),
            x11: read("DESKTOP_STARTUP_ID"),
        }
        .checked()
    }

    /// Without what cannot be a token.
    pub fn checked(self) -> Self {
        let good =
            |s: &String| (1..=MAX_BYTES).contains(&s.len()) && !s.chars().any(char::is_control);
        Self {
            wayland: self.wayland.filter(good),
            x11: self.x11.filter(good),
        }
    }

    fn is_empty(&self) -> bool {
        self.wayland.is_none() && self.x11.is_none()
    }
}

/// Lets the Deckly that runs already come to the front instead of this
/// process, which the user just started.
pub fn allow_other_process() {
    #[cfg(windows)]
    super::windows::allow_foreground();
}

#[derive(Default)]
struct State {
    window: Option<imp::Window>,
    /// The window has been drawn. Before that it is not on the screen, and
    /// desktops ignore the request.
    shown: bool,
    waiting: Option<Activation>,
}

/// Raises the main window, from any thread: a covered Wayland window gets no
/// frames, so its own thread would never come to it.
#[derive(Clone, Default)]
pub struct Raiser(Arc<Mutex<State>>);

impl Raiser {
    fn state(&self) -> MutexGuard<'_, State> {
        self.0.lock().unwrap_or_else(|p| p.into_inner())
    }

    /// A new main window. [`Self::detach`] must follow before it is gone.
    pub fn attach(&self, cc: &eframe::CreationContext<'_>) {
        let window = imp::Window::new(cc);
        let mut state = self.state();
        state.window = window;
        state.shown = false;
    }

    /// The window is about to go. Waits for a request that is being made.
    pub fn detach(&self) {
        let mut state = self.state();
        state.window = None;
        state.shown = false;
    }

    /// The window has been drawn. Cheap; called with every frame.
    pub fn shown(&self) {
        let mut state = self.state();
        if !state.shown {
            state.shown = true;
            if let Some(activation) = state.waiting.take() {
                raise(&mut state, &activation);
            }
        }
    }

    /// Brings the window to the front, or the next one once it is there.
    pub fn raise(&self, activation: Activation) {
        if activation.is_empty() {
            return;
        }
        let mut state = self.state();
        if state.shown {
            raise(&mut state, &activation);
        } else {
            state.waiting = Some(activation);
        }
    }

    /// Whether the main window is there and is one of Wayland's.
    pub fn is_wayland(&self) -> bool {
        self.state()
            .window
            .as_ref()
            .is_some_and(imp::Window::is_wayland)
    }
}

fn raise(state: &mut State, activation: &Activation) {
    if let Some(window) = &mut state.window
        && let Err(e) = window.raise(activation)
    {
        eprintln!("deckly: cannot bring the window to the front: {e}");
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn tokens_are_limited() {
        let token = |s: &str| Activation {
            wayland: Some(s.into()),
            x11: Some(s.into()),
        };
        let good = token("gnome-shell/Web Browser/12-3-host_TIME456");
        assert_eq!(good.clone().checked(), good);
        for bad in ["", "a\nb", "a\0", &"x".repeat(MAX_BYTES + 1)] {
            assert!(token(bad).checked().is_empty(), "{bad:?}");
        }
    }

    #[test]
    fn a_request_waits_for_the_window() {
        let raiser = Raiser::default();
        raiser.raise(Activation::default());
        assert_eq!(raiser.state().waiting, None);
        let first = Activation {
            wayland: Some("a".into()),
            x11: None,
        };
        raiser.raise(first.clone());
        assert_eq!(raiser.state().waiting, Some(first));
        raiser.shown();
        assert_eq!(raiser.state().waiting, None);
        raiser.detach();
        assert!(!raiser.is_wayland());
    }
}
