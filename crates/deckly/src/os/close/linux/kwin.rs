//! KDE Plasma: KWin answers KRunner's window search on D-Bus, and closing a
//! window from there is the same request as its close button. `Match` lists
//! the windows as `<action>_<window>`, `getWindowInfo` names their
//! application and process, and `Run` does the action.
//!
//! KWin's scripts could do this too, but only in JavaScript, and its Wayland
//! protocol for task bars is documented as not for ordinary applications.
//! The number of the close action is KWin's own (docs/clean-room/
//! 2026-11-22-close-action.md); Wayland and XWayland windows alike have it.

use super::super::MAX_ITEMS;
use super::{Ask, OWN_IDS, process};
use deckly_core::AppRule;
use std::collections::{BTreeSet, HashMap};
use std::path::Path;
use std::time::Duration;
use zbus::blocking::{Connection, Proxy, connection::Builder, fdo::DBusProxy};
use zbus::names::BusName;
use zbus::zvariant::{Array, OwnedValue, Structure, Value};

const KWIN: &str = "org.kde.KWin";
/// KWin answers at once; one that hangs must not hold up the keys.
const ANSWER_TIME: Duration = Duration::from_secs(1);
const CLOSE: &str = "1_";
/// How KWin itself lists a window in a search: choosing that goes to it.
const FRONT: &str = "0_";

/// `None` on another desktop.
fn connect() -> zbus::Result<Option<Connection>> {
    let connection = Builder::session()?.method_timeout(ANSWER_TIME).build()?;
    // Asked of the bus, so that KWin is never started by the question.
    let running = DBusProxy::new(&connection)?.name_has_owner(BusName::try_from(KWIN)?)?;
    Ok(running.then_some(connection))
}

fn search(connection: &Connection) -> zbus::Result<Proxy<'_>> {
    Proxy::new(connection, KWIN, "/WindowsRunner", "org.kde.krunner1")
}

/// Whether KWin is there and lists windows.
pub fn supported() -> bool {
    connect()
        .ok()
        .flatten()
        .is_some_and(|c| search(&c).is_ok_and(|s| s.call_method("Match", &("",)).is_ok()))
}

/// How many windows were asked; `None` without KWin.
pub fn ask(rule: &AppRule, file: Option<&Path>, ask: Ask) -> zbus::Result<Option<usize>> {
    let Some(connection) = connect()? else {
        return Ok(None);
    };
    let search = search(&connection)?;
    let kwin = Proxy::new(&connection, KWIN, "/KWin", "org.kde.KWin")?;
    // Every window has the empty text in its title.
    let reply = search.call_method("Match", &("",))?;
    let body = reply.body();
    let (action, most) = match ask {
        Ask::Close => (CLOSE, usize::MAX),
        Ask::Front => (FRONT, 1),
    };
    ask_each(
        windows(&body.deserialize::<Structure>()?),
        most,
        |window| kwin.call("getWindowInfo", &(window,)),
        |window| {
            search
                .call_method("Run", &(format!("{action}{window}"), ""))
                .map(drop)
        },
        |info| is_application(info, rule, file),
    )
    .map(Some)
}

type Info = HashMap<String, OwnedValue>;

/// How many of the windows were asked, `most` at the most. A window that cannot be
/// asked (it may have closed meanwhile) does not stop the others, and does not
/// undo the count of those asked: that count keeps the program from being
/// ended while it saves. An error only when no window was asked.
fn ask_each(
    windows: impl IntoIterator<Item = String>,
    most: usize,
    info: impl Fn(&str) -> zbus::Result<Info>,
    mut run: impl FnMut(&str) -> zbus::Result<()>,
    is_application: impl Fn(&Info) -> bool,
) -> zbus::Result<usize> {
    let mut count = 0;
    let mut failed = None;
    for window in windows {
        if count >= most {
            break;
        }
        let asked = info(&window).and_then(|info| {
            if is_application(&info) {
                run(&window)?;
                count += 1;
            }
            Ok(())
        });
        if let Err(e) = asked {
            failed.get_or_insert(e);
        }
    }
    match failed {
        Some(e) if count == 0 => Err(e),
        _ => Ok(count),
    }
}

/// The windows of a search result, each once.
fn windows(matches: &Structure<'_>) -> BTreeSet<String> {
    let found = match matches.fields().first() {
        Some(Value::Array(found)) => found,
        _ => &Array::new(&zbus::zvariant::Signature::Str),
    };
    found
        .iter()
        .take(MAX_ITEMS)
        .filter_map(|found| match found {
            Value::Structure(found) => match found.fields().first()? {
                Value::Str(id) => Some(id.split_once('_')?.1.to_owned()),
                _ => None,
            },
            _ => None,
        })
        // A desktop is found by its number, a window by its braced id.
        .filter(|window| window.starts_with('{'))
        .collect()
}

fn is_application(info: &HashMap<String, OwnedValue>, rule: &AppRule, file: Option<&Path>) -> bool {
    let names: Vec<String> = ["resourceClass", "resourceName", "desktopFile"]
        .iter()
        .filter_map(|key| <&str>::try_from(info.get(*key)?).ok())
        .map(str::to_owned)
        .collect();
    let pid = info
        .get("pid")
        .and_then(|pid| i32::try_from(pid).ok())
        .and_then(|pid| u32::try_from(pid).ok())
        .filter(|pid| *pid != 0);
    if pid == Some(std::process::id()) || names.iter().any(|n| OWN_IDS.contains(&n.as_str())) {
        return false;
    }
    rule.matches(&names) || pid.is_some_and(|pid| process::is_named(pid, rule, file))
}

#[cfg(test)]
mod tests {
    use super::*;

    type Match = (
        String,
        String,
        String,
        i32,
        f64,
        HashMap<String, Value<'static>>,
    );

    #[test]
    fn a_window_found_twice_is_closed_once() {
        let found = |id: &str| -> Match {
            let text = String::new;
            (id.into(), text(), text(), 100, 0.8, HashMap::new())
        };
        let matches = vec![
            found("0_{b}"),
            found("0_{a}"),
            found("0_{b}"),
            found("8_1"),
            found("odd"),
        ];
        assert_eq!(
            windows(&Structure::from((matches,))),
            ["{a}", "{b}"].map(str::to_owned).into()
        );
        assert!(windows(&Structure::from(("no list",))).is_empty());
        assert!(windows(&Structure::from((vec!["no match"],))).is_empty());
    }

    /// A window that failed once dropped the count of those already closed,
    /// and the program was then ended while it saved.
    #[test]
    fn windows_closed_before_a_failure_still_count() {
        let fail = || zbus::Error::Failure("gone".into());
        let info = |window: &str| match window {
            "{gone}" => Err(fail()),
            _ => Ok(HashMap::from([(
                "resourceClass".to_owned(),
                OwnedValue::try_from(Value::from(window.to_owned())).unwrap(),
            )])),
        };
        let ran = std::cell::RefCell::new(Vec::new());
        let run = |window: &str| {
            ran.borrow_mut().push(window.to_owned());
            if window == "{refuses}" {
                Err(fail())
            } else {
                Ok(())
            }
        };
        let all = |_: &HashMap<String, OwnedValue>| true;
        let windows = ["{a}", "{gone}", "{refuses}", "{b}"].map(str::to_owned);
        assert_eq!(
            ask_each(windows.clone(), usize::MAX, info, run, all).unwrap(),
            2
        );
        assert_eq!(*ran.borrow(), ["{a}", "{refuses}", "{b}"]);
        // Only one window comes to the front, the first that can.
        ran.borrow_mut().clear();
        assert_eq!(ask_each(windows, 1, info, run, all).unwrap(), 1);
        assert_eq!(*ran.borrow(), ["{a}"]);
        let most = usize::MAX;
        assert!(ask_each(["{gone}".to_owned()], most, info, run, all).is_err());
        assert!(ask_each(["{refuses}".to_owned()], most, info, run, all).is_err());
        assert_eq!(ask_each([], most, info, run, all).unwrap(), 0);
        let none = |_: &HashMap<String, OwnedValue>| false;
        assert_eq!(
            ask_each(["{a}".to_owned()], most, info, run, none).unwrap(),
            0
        );
    }

    #[test]
    fn a_window_is_known_by_its_class_or_its_process() {
        let info = |class: &str, pid: i32| {
            HashMap::from([
                ("resourceClass".to_owned(), text(class)),
                (
                    "pid".to_owned(),
                    OwnedValue::try_from(Value::from(pid)).unwrap(),
                ),
            ])
        };
        fn text(text: &str) -> OwnedValue {
            OwnedValue::try_from(Value::from(text.to_owned())).unwrap()
        }
        let own = i32::try_from(std::process::id()).unwrap();
        let is = |info, id: &str| is_application(&info, &AppRule::new("", id), None);
        assert!(is(info("org.kde.dolphin", 0), "org.kde.dolphin"));
        assert!(!is(info("org.kde.dolphin", 0), "dolphin"));
        assert!(!is(info("org.kde.dolphin", own), "org.kde.dolphin"));
        assert!(!is(info("deckly-web", 0), "deckly-web"));
        assert!(!is(info("x", -1), "y"));
        assert!(!is(HashMap::new(), "y"));

        let mut child = std::process::Command::new("sleep")
            .arg("30")
            .spawn()
            .unwrap();
        let pid = i32::try_from(child.id()).unwrap();
        let start = std::time::Instant::now();
        let mut found = false;
        while !found && start.elapsed() < Duration::from_secs(5) {
            found = is(info("org.example.Clock", pid), "sleep");
        }
        let _ = child.kill();
        let _ = child.wait();
        assert!(found);
    }
}
