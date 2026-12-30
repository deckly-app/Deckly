//! Linux: on X11 the window manager closes a window when asked through the
//! root window (EWMH `_NET_CLOSE_WINDOW`), or the window itself is sent
//! `WM_DELETE_WINDOW`. On Wayland only the compositor can close another's
//! window: wlroots desktops (Hyprland, Sway, labwc and others) offer the wlr
//! foreign toplevel protocol, and KDE does it over D-Bus. GNOME offers
//! nothing; there Deckly closes what runs through XWayland, and any other
//! program gets a termination signal, as one without a window does everywhere.

mod kwin;
mod process;

use super::{How, MAX_ITEMS};
use crate::os::active_window::linux::{class_names, gone_is_none, is_wayland};
use deckly_core::AppRule;
use std::error::Error;
use std::path::Path;
use std::sync::OnceLock;

/// What is asked of an application's windows.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Ask {
    /// All of them.
    Close,
    /// One of them; which one is up to the desktop.
    Front,
}

const ONLY_XWAYLAND: &str = "This desktop lets Deckly close only windows that run through \
     XWayland, as their close button would. Other programs are asked to quit instead, \
     so they may not ask about unsaved work.";

const FRONT_ONLY_XWAYLAND: &str = "This desktop lets Deckly bring only windows that run through \
     XWayland to the front. Any other app is opened again, and decides itself what to show.";

/// Deckly's own windows, where a desktop gives no process.
const OWN_IDS: [&str; 2] = ["deckly", "deckly-web"];

pub fn end_processes(rule: &AppRule, file: Option<&Path>, how: How) -> Result<usize, String> {
    process::end(rule, file, how)
}

/// How many windows were asked to close. A desktop that cannot be asked has
/// none, and the program is asked to end.
pub fn close_windows(rule: &AppRule, file: Option<&Path>) -> Result<usize, String> {
    Ok(ask_windows(rule, file, Ask::Close))
}

/// `false` also where the desktop does not let Deckly do it.
pub fn bring_to_front(rule: &AppRule, file: Option<&Path>) -> Result<bool, String> {
    Ok(ask_windows(rule, file, Ask::Front) > 0)
}

/// How many windows were asked.
fn ask_windows(rule: &AppRule, file: Option<&Path>, ask: Ask) -> usize {
    if is_wayland() {
        let wlr = || wayland::ask(rule, file, ask);
        let kwin = || kwin::ask(rule, file, ask).map_err(Into::into);
        if let Some(n) = first_answer([&wlr, &kwin]) {
            return n;
        }
    }
    // On Wayland this is XWayland, if it runs.
    if std::env::var_os("DISPLAY").is_none_or(|display| display.is_empty()) {
        return 0;
    }
    x11::ask(rule, file, ask).unwrap_or_else(|e| {
        eprintln!("deckly: cannot reach the X11 windows: {e}");
        0
    })
}

type Answer<'a> = &'a dyn Fn() -> Result<Option<usize>, Box<dyn Error>>;

/// How many windows the first desktop that can be reached asked. A
/// desktop is asked only when those before it cannot be reached, so that two
/// never close windows while only one is counted.
fn first_answer<const N: usize>(desktops: [Answer<'_>; N]) -> Option<usize> {
    for desktop in desktops {
        match desktop() {
            Ok(Some(n)) => return Some(n),
            Ok(None) => {}
            Err(e) => eprintln!("deckly: cannot reach the windows: {e}"),
        }
    }
    None
}

pub fn limitation() -> Option<&'static str> {
    (!reaches_all_windows()).then_some(ONLY_XWAYLAND)
}

pub fn front_limitation() -> Option<&'static str> {
    (!reaches_all_windows()).then_some(FRONT_ONLY_XWAYLAND)
}

fn reaches_all_windows() -> bool {
    static SUPPORTED: OnceLock<bool> = OnceLock::new();
    *SUPPORTED.get_or_init(|| !is_wayland() || wayland::supported() || kwin::supported())
}

mod x11 {
    use super::*;
    use x11rb::connection::Connection;
    use x11rb::protocol::xproto::{
        Atom, AtomEnum, ClientMessageEvent, ConnectionExt as _, EventMask, Window,
    };

    struct Atoms {
        clients: Atom,
        pid: Atom,
        supported: Atom,
        net_close: Atom,
        net_active: Atom,
        stacking: Atom,
        protocols: Atom,
        delete: Atom,
    }

    /// How many windows were asked.
    pub fn ask(rule: &AppRule, file: Option<&Path>, ask: Ask) -> Result<usize, Box<dyn Error>> {
        let (connection, screen) = x11rb::connect(None)?;
        let root = connection
            .setup()
            .roots
            .get(screen)
            .ok_or("no X11 screen")?
            .root;
        let atom = |name: &[u8]| -> Result<Atom, Box<dyn Error>> {
            Ok(connection.intern_atom(false, name)?.reply()?.atom)
        };
        let atoms = Atoms {
            clients: atom(b"_NET_CLIENT_LIST")?,
            pid: atom(b"_NET_WM_PID")?,
            supported: atom(b"_NET_SUPPORTED")?,
            net_close: atom(b"_NET_CLOSE_WINDOW")?,
            net_active: atom(b"_NET_ACTIVE_WINDOW")?,
            stacking: atom(b"_NET_CLIENT_LIST_STACKING")?,
            protocols: atom(b"WM_PROTOCOLS")?,
            delete: atom(b"WM_DELETE_WINDOW")?,
        };
        let limit = MAX_ITEMS as u32;
        let list = |window: Window, property: Atom, kind: AtomEnum| {
            connection
                .get_property(false, window, property, kind, 0, limit)
                .map_err(Box::<dyn Error>::from)
                .and_then(|cookie| gone_is_none(cookie.reply()))
                .map(|reply| {
                    reply
                        .and_then(|r| r.value32().map(Iterator::collect::<Vec<u32>>))
                        .unwrap_or_default()
                })
        };
        let supported = list(root, atoms.supported, AtomEnum::ATOM)?;
        let by_manager = supported.contains(&atoms.net_close);
        let mut windows = Vec::new();
        if ask == Ask::Front {
            // Only the window manager can bring a window out of an icon.
            if !supported.contains(&atoms.net_active) {
                return Ok(0);
            }
            // From the bottom up; the topmost is the one used last.
            windows = list(root, atoms.stacking, AtomEnum::WINDOW)?;
            windows.reverse();
        }
        if windows.is_empty() {
            windows = list(root, atoms.clients, AtomEnum::WINDOW)?;
        }
        let own = std::process::id();
        let mut asked = 0;
        for window in windows {
            let class = connection.get_property(
                false,
                window,
                AtomEnum::WM_CLASS,
                AtomEnum::STRING,
                0,
                64,
            )?;
            let names = gone_is_none(class.reply())?
                .map(|reply| class_names(&reply.value))
                .unwrap_or_default();
            let pid = list(window, atoms.pid, AtomEnum::CARDINAL)?
                .first()
                .copied();
            if pid == Some(own) {
                continue;
            }
            if !rule.matches(&names) && !pid.is_some_and(|pid| process::is_named(pid, rule, file)) {
                continue;
            }
            let event = if ask == Ask::Front {
                ClientMessageEvent::new(32, window, atoms.net_active, [2, 0, 0, 0, 0])
            } else if by_manager {
                // Source 2: a pager or task bar, acting for the user.
                ClientMessageEvent::new(32, window, atoms.net_close, [0, 2, 0, 0, 0])
            } else if list(window, atoms.protocols, AtomEnum::ATOM)?.contains(&atoms.delete) {
                ClientMessageEvent::new(32, window, atoms.protocols, [atoms.delete, 0, 0, 0, 0])
            } else {
                continue;
            };
            let (target, mask) = if by_manager || ask == Ask::Front {
                (
                    root,
                    EventMask::SUBSTRUCTURE_REDIRECT | EventMask::SUBSTRUCTURE_NOTIFY,
                )
            } else {
                (window, EventMask::NO_EVENT)
            };
            connection.send_event(false, target, mask, event)?;
            asked += 1;
            if ask == Ask::Front {
                break;
            }
        }
        // Waits until the server has every request.
        connection.get_input_focus()?.reply()?;
        Ok(asked)
    }
}

mod wayland {
    use super::*;
    use crate::os::linux::hyprland;
    use std::collections::HashMap;
    use wayland_client::backend::ObjectId;
    use wayland_client::globals::{GlobalListContents, registry_queue_init};
    use wayland_client::protocol::{wl_registry, wl_seat::WlSeat};
    use wayland_client::{
        Connection, Dispatch, Proxy, QueueHandle, delegate_noop, event_created_child,
    };
    use wayland_protocols_wlr::foreign_toplevel::v1::client::zwlr_foreign_toplevel_handle_v1::{
        self, ZwlrForeignToplevelHandleV1,
    };
    use wayland_protocols_wlr::foreign_toplevel::v1::client::zwlr_foreign_toplevel_manager_v1::{
        self, ZwlrForeignToplevelManagerV1,
    };

    #[derive(Default)]
    struct Windows {
        handles: HashMap<ObjectId, (ZwlrForeignToplevelHandleV1, String)>,
    }

    delegate_noop!(Windows: ignore WlSeat);

    impl Dispatch<wl_registry::WlRegistry, GlobalListContents> for Windows {
        fn event(
            _: &mut Self,
            _: &wl_registry::WlRegistry,
            _: wl_registry::Event,
            _: &GlobalListContents,
            _: &Connection,
            _: &QueueHandle<Self>,
        ) {
        }
    }

    impl Dispatch<ZwlrForeignToplevelManagerV1, ()> for Windows {
        fn event(
            _: &mut Self,
            _: &ZwlrForeignToplevelManagerV1,
            _: zwlr_foreign_toplevel_manager_v1::Event,
            _: &(),
            _: &Connection,
            _: &QueueHandle<Self>,
        ) {
        }

        event_created_child!(Windows, ZwlrForeignToplevelManagerV1, [
            zwlr_foreign_toplevel_manager_v1::EVT_TOPLEVEL_OPCODE => (ZwlrForeignToplevelHandleV1, ()),
        ]);
    }

    impl Dispatch<ZwlrForeignToplevelHandleV1, ()> for Windows {
        fn event(
            windows: &mut Self,
            handle: &ZwlrForeignToplevelHandleV1,
            event: zwlr_foreign_toplevel_handle_v1::Event,
            _: &(),
            _: &Connection,
            _: &QueueHandle<Self>,
        ) {
            use zwlr_foreign_toplevel_handle_v1::Event;
            match event {
                Event::AppId { app_id } if windows.handles.len() < MAX_ITEMS => {
                    windows
                        .handles
                        .insert(handle.id(), (handle.clone(), app_id));
                }
                Event::Closed => {
                    windows.handles.remove(&handle.id());
                }
                _ => {}
            }
        }
    }

    /// Whether the compositor offers the protocol.
    pub fn supported() -> bool {
        Connection::connect_to_env()
            .ok()
            .and_then(|c| registry_queue_init::<Windows>(&c).ok())
            .is_some_and(|(globals, queue)| {
                globals
                    .bind::<ZwlrForeignToplevelManagerV1, _, _>(&queue.handle(), 1..=3, ())
                    .is_ok()
            })
    }

    /// The window names of a program that does not go by its own. The protocol
    /// does not tell a window's process, but Hyprland does. A name that other
    /// programs' windows have too tells nothing.
    pub(super) fn classes(
        windows: &[(String, u32)],
        is_named: impl Fn(u32) -> bool,
    ) -> Vec<String> {
        let mut classes = HashMap::new();
        for (class, pid) in windows {
            *classes.entry(class).or_insert(true) &= is_named(*pid);
        }
        classes
            .into_iter()
            .filter(|(class, all)| *all && !class.is_empty())
            .map(|(class, _)| class.clone())
            .collect()
    }

    /// How many windows were asked; `None` when the compositor cannot do it.
    pub fn ask(
        rule: &AppRule,
        file: Option<&Path>,
        ask: Ask,
    ) -> Result<Option<usize>, Box<dyn Error>> {
        let connection = Connection::connect_to_env()?;
        let (globals, mut queue) = registry_queue_init::<Windows>(&connection)?;
        let manager: Result<ZwlrForeignToplevelManagerV1, _> =
            globals.bind(&queue.handle(), 1..=3, ());
        let Ok(manager) = manager else {
            return Ok(None);
        };
        // Whose focus moves to the window.
        let seat: Option<WlSeat> = globals.bind(&queue.handle(), 1..=1, ()).ok();
        let mut windows = Windows::default();
        // The first lists the windows, the second their details.
        queue.roundtrip(&mut windows)?;
        queue.roundtrip(&mut windows)?;
        let named = classes(&hyprland::windows(), |pid| {
            process::is_named(pid, rule, file)
        });
        let mut asked = 0;
        for (handle, app_id) in windows.handles.values() {
            if OWN_IDS.contains(&app_id.as_str())
                || !(rule.matches(std::slice::from_ref(app_id)) || named.contains(app_id))
            {
                continue;
            }
            match (ask, &seat) {
                (Ask::Close, _) => handle.close(),
                (Ask::Front, Some(seat)) => {
                    handle.unset_minimized();
                    handle.activate(seat);
                }
                (Ask::Front, None) => return Ok(None),
            }
            asked += 1;
            if ask == Ask::Front {
                break;
            }
        }
        manager.stop();
        queue.roundtrip(&mut windows)?;
        Ok(Some(asked))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::process::{Child, Command, ExitStatus};
    use std::time::{Duration, Instant};

    /// Ends with the test, also with a failed one.
    struct Window(Child);

    impl Drop for Window {
        fn drop(&mut self) {
            let _ = self.0.kill();
            let _ = self.0.wait();
        }
    }

    impl Window {
        fn open(class: &str, x11: bool) -> Self {
            let mut command = Command::new("kitty");
            command.args(["--class", class, "-o", "confirm_os_window_close=0"]);
            if x11 {
                command
                    .env_remove("WAYLAND_DISPLAY")
                    .args(["-o", "linux_display_server=x11"]);
            }
            Self(command.args(["sleep", "60"]).spawn().unwrap())
        }

        fn ended(&mut self) -> ExitStatus {
            let start = Instant::now();
            while start.elapsed() < Duration::from_secs(5) {
                if let Some(status) = self.0.try_wait().unwrap() {
                    return status;
                }
                std::thread::sleep(Duration::from_millis(50));
            }
            panic!("the window did not close");
        }
    }

    /// Opens two windows of one application and one of another, closes the
    /// first two the way a key does on this desktop, and waits for them to
    /// end. The other stays open.
    fn closes_its_windows_only(x11: bool) {
        use std::os::unix::process::ExitStatusExt;
        let class = format!("deckly-close-test-{}", std::process::id());
        let mut windows = [Window::open(&class, x11), Window::open(&class, x11)];
        let mut other = Window::open(&format!("{class}-other"), x11);
        std::thread::sleep(Duration::from_secs(3));
        let closed = crate::os::close::close(&class);
        assert_eq!(closed, Ok(crate::os::close::Closed::Windows(2)));
        for window in &mut windows {
            // Closed as by its button, not by a signal.
            assert_eq!(window.ended().signal(), None);
        }
        assert!(other.0.try_wait().unwrap().is_none());
        // By then the application is gone, and no process is touched.
        let error = crate::os::close::close(&class).unwrap_err();
        assert!(error.contains("just asked"), "{error}");
    }

    #[test]
    #[ignore = "opens kitty windows on a wlr or KDE Wayland desktop"]
    fn closes_wayland_windows() {
        closes_its_windows_only(false);
    }

    #[test]
    #[ignore = "opens kitty windows on X11 or XWayland"]
    fn closes_x11_windows() {
        closes_its_windows_only(true);
    }

    #[test]
    #[ignore = "prints what the inspector says on this desktop"]
    fn says_what_this_desktop_cannot_do() {
        println!("limitation: {:?}", limitation());
    }

    /// KWin was once asked too when the wlr protocol had already answered,
    /// and the windows it closed were not counted.
    #[test]
    fn only_the_first_desktop_that_answers_is_asked() {
        use std::cell::Cell;
        let asked = Cell::new(0);
        let count = &asked;
        let answer = |result: Result<Option<usize>, &'static str>| {
            move || -> Result<Option<usize>, Box<dyn Error>> {
                count.set(count.get() + 1);
                result.map_err(Into::into)
            }
        };
        let none = answer(Ok(None));
        let failed = answer(Err("no bus"));
        let zero = answer(Ok(Some(0)));
        let two = answer(Ok(Some(2)));
        assert_eq!(first_answer([&zero, &two]), Some(0));
        assert_eq!(asked.replace(0), 1);
        assert_eq!(first_answer([&none, &failed, &two, &zero]), Some(2));
        assert_eq!(asked.replace(0), 3);
        assert_eq!(first_answer([&none, &failed]), None);
        assert_eq!(asked.replace(0), 2);
    }

    #[test]
    fn a_window_name_shared_with_other_programs_tells_nothing() {
        let windows = [("app", 1), ("app", 1), ("term", 1), ("term", 2), ("", 1)]
            .map(|(class, pid)| (class.to_owned(), pid));
        assert_eq!(wayland::classes(&windows, |pid| pid == 1), ["app"]);
        assert!(wayland::classes(&windows, |_| false).is_empty());
        assert!(wayland::classes(&[], |_| true).is_empty());
    }
}
