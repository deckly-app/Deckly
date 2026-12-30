//! Processes by name: which ones the application is, and asking them to end.
//!
//! A desktop file's name says little about the program behind it (GNOME's
//! `org.gnome.Nautilus` runs `nautilus`). When no process has the name, the
//! systemd unit the desktop started the application in tells: units are named
//! `app[-<launcher>]-<id>-<number>.scope` or `app[-<launcher>]-<id>@<random>.service`,
//! and `dbus-<bus>-<id>@<number>.service` for one started through D-Bus.

use super::super::{How, MAX_ITEMS, command_names, is_interpreter};
use crate::os::active_window::linux::program;
use deckly_core::AppRule;
use rustix::process::{Pid, Signal, kill_process};
use std::collections::HashMap;
use std::io::Read;
use std::path::{Path, PathBuf};

/// The longest command line read; only its start counts.
const MAX_COMMAND_BYTES: u64 = 64 * 1024;
const MAX_STATUS_BYTES: u64 = 16 * 1024;

struct Process {
    pid: u32,
    parent: u32,
    /// When it started, in the system's own ticks.
    started: u64,
    exe: Option<String>,
}

/// Asks the application's processes to end, or ends them. Returns how many
/// took it.
pub fn end(rule: &AppRule, file: Option<&Path>, how: How) -> Result<usize, String> {
    let own = std::process::id();
    let running: Vec<Process> = processes().filter(|p| p.pid != own).collect();
    let named: Vec<&Process> = running
        .iter()
        .filter(|p| is_named(p.pid, rule, file))
        .collect();
    let targets = if named.is_empty() {
        in_units(&running, rule)
    } else if how == How::Force {
        // A leader that is ended at once cannot end its helpers.
        named.iter().map(|p| p.pid).collect()
    } else {
        leaders(&named)
    };
    let signal = match how {
        How::Ask => Signal::TERM,
        How::Force => Signal::KILL,
    };
    let mut ended = 0;
    let mut refused = false;
    for pid in targets {
        let Some(pid) = i32::try_from(pid).ok().and_then(Pid::from_raw) else {
            continue;
        };
        match kill_process(pid, signal) {
            Ok(()) => ended += 1,
            Err(rustix::io::Errno::PERM) => refused = true,
            // Gone in the meantime.
            Err(_) => {}
        }
    }
    if ended == 0 && refused {
        return Err(format!("{} belongs to another user", rule.id));
    }
    Ok(ended)
}

/// Whether the process runs this program or script. A script chosen as a file
/// is that very file: many are called `main.py`.
pub fn is_named(pid: u32, rule: &AppRule, file: Option<&Path>) -> bool {
    let (command, script) = command_names(&read(pid, "cmdline", MAX_COMMAND_BYTES));
    let names: Vec<String> = program(pid).into_iter().chain(command).collect();
    if rule.matches(&names) {
        return true;
    }
    let Some(script) = script else {
        return false;
    };
    match (file, script_file(pid, &script)) {
        (Some(file), Some(running)) => std::fs::canonicalize(file).is_ok_and(|f| f == running),
        _ => rule.matches(&[script]),
    }
}

fn script_file(pid: u32, script: &str) -> Option<PathBuf> {
    let folder = std::fs::read_link(format!("/proc/{pid}/cwd")).ok()?;
    std::fs::canonicalize(folder.join(script)).ok()
}

/// Leaves out helpers of a process that is asked itself: a browser ends its
/// own, and loses its session when they go first. A script does not end what
/// it runs, so that is asked too.
fn leaders(named: &[&Process]) -> Vec<u32> {
    let by_pid: HashMap<u32, &Process> = named.iter().map(|p| (p.pid, *p)).collect();
    named
        .iter()
        .filter(|p| {
            !by_pid.get(&p.parent).is_some_and(|parent| {
                parent.exe.is_some()
                    && parent.exe == p.exe
                    && !parent.exe.as_deref().is_some_and(is_interpreter)
            })
        })
        .map(|p| p.pid)
        .collect()
}

/// The processes the desktop started as this application.
fn in_units(running: &[Process], rule: &AppRule) -> Vec<u32> {
    let mut units: HashMap<String, (Unit, Vec<&Process>)> = HashMap::new();
    for process in running {
        let text = read(process.pid, "cgroup", MAX_STATUS_BYTES);
        let Some((name, unit)) = unit(&String::from_utf8_lossy(&text)) else {
            continue;
        };
        if rule.matches(std::slice::from_ref(&unit.id)) {
            units
                .entry(name)
                .or_insert((unit, Vec::new()))
                .1
                .push(process);
        }
    }
    let mut pids = Vec::new();
    for (unit, members) in units.into_values() {
        pids.extend(unit.main(&members));
    }
    pids
}

#[derive(Debug, PartialEq, Eq)]
struct Unit {
    id: String,
    kind: Kind,
}

#[derive(Debug, PartialEq, Eq)]
enum Kind {
    /// Lives only as long as its main process.
    Service,
    /// Outlives its first process, whose number it carries. A terminal's
    /// scope also holds every program started in that terminal.
    Scope(u32),
    /// Holds one application and nothing else.
    Flatpak,
}

impl Unit {
    fn main(&self, members: &[&Process]) -> Vec<u32> {
        let first = match self.kind {
            Kind::Service => members.iter().min_by_key(|p| p.started),
            Kind::Scope(pid) => members.iter().find(|p| p.pid == pid),
            Kind::Flatpak => {
                return members
                    .iter()
                    .filter(|p| !runs(p, &["bwrap", "xdg-dbus-proxy"]))
                    .map(|p| p.pid)
                    .collect();
            }
        };
        let Some(first) = first else {
            return Vec::new();
        };
        let mut pids = vec![first.pid];
        // A launcher script waits for the program it runs.
        if runs(first, &["sh", "bash", "dash"]) {
            pids.extend(
                members
                    .iter()
                    .filter(|p| p.parent == first.pid)
                    .map(|p| p.pid),
            );
        }
        pids
    }
}

fn runs(process: &Process, programs: &[&str]) -> bool {
    let exe = process
        .exe
        .as_deref()
        .and_then(|exe| exe.rsplit('/').next());
    exe.is_some_and(|exe| programs.contains(&exe))
}

/// The application unit in a process's control group, with its full name.
fn unit(cgroup: &str) -> Option<(String, Unit)> {
    let path = cgroup.lines().find_map(|line| line.strip_prefix("0::"))?;
    path.rsplit('/')
        .find_map(|name| Some((name.to_owned(), parse_unit(name)?)))
}

fn parse_unit(name: &str) -> Option<Unit> {
    if let Some(service) = name.strip_suffix(".service") {
        let service = service.split('@').next()?;
        let id = match service.strip_prefix("dbus-") {
            Some(rest) => rest.split_once('-')?.1,
            None => service.strip_prefix("app-")?.rsplit('-').next()?,
        };
        return Some(Unit {
            id: unescape(id)?,
            kind: Kind::Service,
        });
    }
    let scope = name.strip_suffix(".scope")?.strip_prefix("app-")?;
    let (app, number) = scope.rsplit_once('-')?;
    let kind = if app.starts_with("flatpak-") {
        Kind::Flatpak
    } else {
        Kind::Scope(number.parse().ok()?)
    };
    Some(Unit {
        id: unescape(app.rsplit('-').next()?)?,
        kind,
    })
}

/// systemd writes a character that has a meaning in unit names as `\x2d`.
fn unescape(id: &str) -> Option<String> {
    let mut bytes = Vec::new();
    let mut rest = id;
    while let Some((before, after)) = rest.split_once("\\x") {
        bytes.extend_from_slice(before.as_bytes());
        bytes.push(u8::from_str_radix(after.get(..2)?, 16).ok()?);
        rest = after.get(2..)?;
    }
    bytes.extend_from_slice(rest.as_bytes());
    String::from_utf8(bytes).ok().filter(|id| !id.is_empty())
}

fn processes() -> impl Iterator<Item = Process> {
    std::fs::read_dir("/proc")
        .into_iter()
        .flatten()
        .take(MAX_ITEMS)
        .flatten()
        .filter_map(|entry| {
            let pid = entry.file_name().to_str()?.parse().ok()?;
            let (parent, started) = status(&read(pid, "stat", MAX_STATUS_BYTES))?;
            Some(Process {
                pid,
                parent,
                started,
                exe: program(pid),
            })
        })
}

/// The parent and start time in `/proc/<pid>/stat`. The program's name comes
/// before them, in parentheses, and may hold anything.
fn status(stat: &[u8]) -> Option<(u32, u64)> {
    let end = stat.iter().rposition(|byte| *byte == b')')?;
    let rest = std::str::from_utf8(stat.get(end + 1..)?).ok()?;
    let mut fields = rest.split_ascii_whitespace();
    let parent = fields.nth(1)?.parse().ok()?;
    Some((parent, fields.nth(17)?.parse().ok()?))
}

fn read(pid: u32, file: &str, limit: u64) -> Vec<u8> {
    let mut bytes = Vec::new();
    if let Ok(file) = std::fs::File::open(format!("/proc/{pid}/{file}")) {
        let _ = file.take(limit).read_to_end(&mut bytes);
    }
    bytes
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::os::unix::process::ExitStatusExt;
    use std::process::{Child, Command};
    use std::time::{Duration, Instant};

    fn rule(id: &str) -> AppRule {
        AppRule::new("", id)
    }

    /// A folder of programs and scripts only this test has.
    struct Folder(PathBuf);

    impl Folder {
        fn new() -> Self {
            let dir = std::env::temp_dir().join(format!("deckly-close-{}", uuid::Uuid::new_v4()));
            std::fs::create_dir_all(&dir).unwrap();
            Self(std::fs::canonicalize(dir).unwrap())
        }

        /// A copy of `sleep` under another name.
        fn sleeper(&self, name: &str) -> PathBuf {
            let path = self.0.join(name);
            std::fs::copy("/bin/sleep", &path).unwrap();
            path
        }

        fn script(&self, folder: &str, text: &str) -> PathBuf {
            let dir = self.0.join(folder);
            std::fs::create_dir_all(&dir).unwrap();
            // Unique, as another test's script must not be found by name.
            let name = self.0.file_name().unwrap().to_str().unwrap();
            let path = dir.join(format!("{name}.sh"));
            std::fs::write(&path, text).unwrap();
            path
        }
    }

    impl Drop for Folder {
        fn drop(&mut self) {
            let _ = std::fs::remove_dir_all(&self.0);
        }
    }

    /// Ends with the test, also with a failed one.
    struct Running(Child);

    impl Running {
        /// Starts it and waits until it is that program, not yet the test.
        fn start(command: &mut Command, name: &str) -> Self {
            let child = Self(command.spawn().unwrap());
            let start = Instant::now();
            while !is_named(child.0.id(), &rule(name), None) {
                assert!(start.elapsed() < Duration::from_secs(5), "{name}");
                std::thread::sleep(Duration::from_millis(10));
            }
            child
        }

        fn signal(&mut self) -> Option<i32> {
            let start = Instant::now();
            while start.elapsed() < Duration::from_secs(5) {
                if let Some(status) = self.0.try_wait().unwrap() {
                    return status.signal();
                }
                std::thread::sleep(Duration::from_millis(20));
            }
            panic!("it still runs");
        }

        fn runs(&mut self) -> bool {
            std::thread::sleep(Duration::from_millis(100));
            self.0.try_wait().unwrap().is_none()
        }
    }

    impl Drop for Running {
        fn drop(&mut self) {
            let _ = self.0.kill();
            let _ = self.0.wait();
        }
    }

    const TERM: Option<i32> = Some(Signal::TERM.as_raw());

    /// `trap` lets the shell ignore the polite request.
    #[test]
    fn a_program_that_ignores_the_request_is_forced() {
        use std::os::unix::process::ExitStatusExt;
        let name = format!("deckly-close-stubborn-{}", std::process::id());
        let script = std::env::temp_dir().join(&name);
        std::fs::write(&script, "trap '' TERM\nwhile :; do sleep 0.1; done\n").unwrap();
        let mut child = std::process::Command::new("sh")
            .arg(&script)
            .spawn()
            .unwrap();
        std::thread::sleep(std::time::Duration::from_millis(500));
        assert_eq!(end(&rule(&name), Some(&script), How::Ask), Ok(1));
        std::thread::sleep(std::time::Duration::from_millis(300));
        assert!(child.try_wait().unwrap().is_none());
        assert_eq!(end(&rule(&name), Some(&script), How::Force), Ok(1));
        assert_eq!(child.wait().unwrap().signal(), Some(9));
        let _ = std::fs::remove_file(script);
    }

    #[test]
    fn a_program_without_a_window_is_asked_to_end() {
        let folder = Folder::new();
        let program = folder.sleeper("deckly-close-sleeper");
        let start = || Running::start(Command::new(&program).arg("30"), "deckly-close-sleeper");
        let (mut one, mut two) = (start(), start());
        assert_eq!(end(&rule("deckly-close-sleeper"), None, How::Ask), Ok(2));
        assert_eq!((one.signal(), two.signal()), (TERM, TERM));
        assert_eq!(end(&rule("deckly-close-sleeper"), None, How::Ask), Ok(0));
    }

    #[test]
    fn a_program_replaced_by_an_update_is_still_found() {
        let folder = Folder::new();
        let program = folder.sleeper("deckly-close-updated");
        // Started under another name, so only its file tells.
        let mut child = Command::new(&program);
        std::os::unix::process::CommandExt::arg0(&mut child, "other");
        let mut child = Running::start(child.arg("30"), "deckly-close-updated");
        std::fs::remove_file(&program).unwrap();
        assert_eq!(end(&rule("deckly-close-updated"), None, How::Ask), Ok(1));
        assert_eq!(child.signal(), TERM);
    }

    #[test]
    fn only_the_chosen_script_ends_not_its_namesake() {
        let folder = Folder::new();
        let text = "read line";
        let (mine, other) = (folder.script("a", text), folder.script("b", text));
        let name = mine.file_name().unwrap().to_str().unwrap();
        let start = |command: &mut Command| {
            Running::start(command.stdin(std::process::Stdio::piped()), name)
        };
        // One by its full path, one from its own folder.
        let mut one = start(Command::new("sh").arg(&mine));
        let mut two = start(
            Command::new("sh")
                .arg(name)
                .current_dir(mine.parent().unwrap()),
        );
        let mut namesake = start(Command::new("sh").arg(&other));
        assert_eq!(end(&rule(name), Some(&mine), How::Ask), Ok(2));
        assert_eq!((one.signal(), two.signal()), (TERM, TERM));
        assert!(namesake.runs());
        // By the name alone, any script that has it.
        assert_eq!(end(&rule(name), None, How::Ask), Ok(1));
        assert_eq!(namesake.signal(), TERM);
    }

    #[test]
    fn a_program_that_only_opened_the_file_is_left_alone() {
        let folder = Folder::new();
        let text = folder.script("a", "text");
        let name = text.file_name().unwrap().to_str().unwrap();
        let mut reader = Running::start(Command::new("tail").arg("-f").arg(&text), "tail");
        assert_eq!(end(&rule(name), Some(&text), How::Ask), Ok(0));
        assert_eq!(end(&rule(name), None, How::Ask), Ok(0));
        assert!(reader.runs());
    }

    fn process(pid: u32, parent: u32, exe: &str) -> Process {
        Process {
            pid,
            parent,
            started: u64::from(pid),
            exe: Some(exe.to_owned()),
        }
    }

    #[test]
    fn helpers_are_left_to_their_program() {
        let browser = [
            process(10, 1, "/opt/b/b"),
            process(11, 10, "/opt/b/b"),
            process(12, 11, "/opt/b/b"),
            process(20, 1, "/opt/b/b"),
        ];
        assert_eq!(leaders(&browser.iter().collect::<Vec<_>>()), [10, 20]);
        // A launcher script and the program of the same name it runs.
        let launched = [process(10, 1, "/usr/bin/bash"), process(11, 10, "/opt/b/b")];
        assert_eq!(leaders(&launched.iter().collect::<Vec<_>>()), [10, 11]);
        let workers = [
            process(10, 1, "/usr/bin/python3.13"),
            process(11, 10, "/usr/bin/python3.13"),
        ];
        assert_eq!(leaders(&workers.iter().collect::<Vec<_>>()), [10, 11]);
    }

    #[test]
    fn units_name_the_application_they_were_started_for() {
        let parsed = |name: &str| parse_unit(name).map(|unit| (unit.id, unit.kind));
        let is = |id: &str, kind| Some((id.to_owned(), kind));
        assert_eq!(
            parsed("app-gnome-org.gnome.Nautilus-4321.scope"),
            is("org.gnome.Nautilus", Kind::Scope(4321))
        );
        assert_eq!(
            parsed(r"app-gnome-google\x2dchrome-77.scope"),
            is("google-chrome", Kind::Scope(77))
        );
        assert_eq!(
            parsed("app-flatpak-com.spotify.Client-2871936410.scope"),
            is("com.spotify.Client", Kind::Flatpak)
        );
        assert_eq!(
            parsed("app-org.kde.dolphin@43dca31b93c2475e.service"),
            is("org.kde.dolphin", Kind::Service)
        );
        assert_eq!(
            parsed("dbus-:1.26-org.gnome.Nautilus@0.service"),
            is("org.gnome.Nautilus", Kind::Service)
        );
        for other in [
            "session.slice",
            "pipewire.service",
            "app-foo.slice",
            "app-foo.scope",
            "app-gnome-foo-bar.scope",
            r"app-bad\x2-5.scope",
            r"app-bad\xzz-5.scope",
            r"app-bad\xé-5.scope",
            "dbus-broker.service",
            "",
        ] {
            assert_eq!(parsed(other), None, "{other}");
        }
        let group = "0::/user.slice/user@1000.service/app.slice/app-gnome-kitty-9.scope/sub\n";
        assert_eq!(unit(group).unwrap().0, "app-gnome-kitty-9.scope");
        assert!(unit("1:name=systemd:/app-gnome-kitty-9.scope").is_none());
    }

    #[test]
    fn a_unit_ends_by_its_application_not_by_what_ran_in_it() {
        let main = |kind, members: &[Process]| {
            let id = String::new();
            Unit { id, kind }.main(&members.iter().collect::<Vec<_>>())
        };
        let terminal = [
            process(11, 10, "/usr/bin/zsh"),
            process(10, 1, "/usr/bin/kitty"),
            process(12, 1, "/usr/bin/firefox"),
        ];
        assert_eq!(main(Kind::Scope(10), &terminal), [10]);
        // The terminal is gone, what it started runs on.
        assert!(main(Kind::Scope(9), &terminal).is_empty());
        assert_eq!(main(Kind::Service, &terminal), [10]);
        let launcher = [
            process(10, 1, "/usr/bin/bash"),
            process(11, 10, "/opt/app/app"),
            process(12, 11, "/opt/app/helper"),
        ];
        assert_eq!(main(Kind::Scope(10), &launcher), [10, 11]);
        let sandbox = [
            process(10, 1, "/usr/bin/bwrap"),
            process(11, 10, "/usr/bin/xdg-dbus-proxy"),
            process(12, 10, "/app/bin/app"),
        ];
        assert_eq!(main(Kind::Flatpak, &sandbox), [12]);
    }

    #[test]
    fn a_status_is_read_past_any_name() {
        let stat = b"42 (odd) name) S 7 1 2 3 4 5 6 7 8 9 10 11 12 13 14 15 16 17 9001 0";
        assert_eq!(status(stat), Some((7, 9001)));
        assert_eq!(status(b"42 (cut"), None);
        assert_eq!(status(b"42 (cut) S 7"), None);
        assert_eq!(status(b""), None);
    }

    /// The way GNOME and Flatpak start an application, with real units.
    #[test]
    #[ignore = "needs a systemd user session"]
    fn an_application_is_found_by_its_unit() {
        let folder = Folder::new();
        let program = folder.sleeper("deckly-close-unit");
        let id = format!("test.deckly.Close{}", std::process::id());
        let unit = format!("app-flatpak-{id}-1.scope");
        let mut command = Command::new("systemd-run");
        command
            .args(["--user", "--scope", "--quiet", "--collect", "--unit", &unit])
            .arg(&program)
            .arg("30");
        let mut child = Running::start(&mut command, "deckly-close-unit");
        assert_eq!(end(&rule(&id), None, How::Ask), Ok(1));
        assert_eq!(child.signal(), TERM);
    }
}
