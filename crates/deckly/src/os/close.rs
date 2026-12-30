//! The Close action: asks a running application to close, as its own close
//! button would. Every window of the application is asked; it may still ask
//! about unsaved work, or refuse.
//!
//! An application with no window (a script, a program in the tray) gets the
//! system's request to end instead: a termination signal on Linux and macOS,
//! where a program may still clean up, and an immediate end on Windows, which
//! has no polite request for a program without a window.
//!
//! An application is named the way profiles that follow the active window
//! name it ([`deckly_core::AppRule`]): a program, bundle, package or window
//! class, of which only the last part of a path counts.

use deckly_core::AppRule;
use std::path::Path;
use std::sync::Mutex;
use std::time::{Duration, Instant};

#[cfg(target_os = "linux")]
mod linux;
#[cfg(target_os = "macos")]
mod macos;
#[cfg(windows)]
mod windows;

#[cfg(target_os = "linux")]
use self::linux as platform;
#[cfg(target_os = "macos")]
use self::macos as platform;
#[cfg(windows)]
use self::windows as platform;

/// More windows or processes than this are not looked at; no desktop has as
/// many, and a reply that claims so is not trusted.
#[cfg(any(target_os = "linux", windows))]
const MAX_ITEMS: usize = 65_536;

/// After its windows were asked to close, an application may take this long to
/// save and end before its processes are asked too. A second press must not cut
/// that short, least of all on Windows, where a process ends at once.
const CLOSING_TIME: Duration = Duration::from_secs(5);

/// The applications whose windows were asked to close, and when; each has its
/// own time to close.
static ASKED: Mutex<Vec<(String, Instant)>> = Mutex::new(Vec::new());

/// More applications than this are not asked to close within [`CLOSING_TIME`]
/// by hand; past it, the oldest is forgotten.
const MAX_ASKED: usize = 64;

/// What the action found to close.
#[derive(Debug, PartialEq, Eq)]
pub enum Closed {
    /// So many windows were asked to close.
    Windows(usize),
    /// So many processes without a window were asked to end.
    Processes(usize),
}

/// The application to close, from the action's settings: what the picker or
/// a chosen file gave. `None` when nothing names a running program.
pub fn target(app: &str) -> Option<AppRule> {
    let app = unquoted(app);
    // A chosen desktop file goes by its name, as its windows do.
    let app = app.strip_suffix(".desktop").unwrap_or(app);
    if app.contains("://") {
        return None;
    }
    let rule = AppRule::new("", app);
    (!rule.id.is_empty()).then_some(rule)
}

/// Windows copies a path in quotes.
fn unquoted(app: &str) -> &str {
    app.trim().trim_matches('"').trim()
}

/// How an application is made to end.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum How {
    /// As its close button would; it may save, ask or refuse.
    Ask,
    /// At once: what is not saved is lost.
    Force,
}

/// Asks the application's windows to close, or its processes to end when it
/// has no window. An application that is not running is an error, so the key
/// shows that nothing happened.
pub fn close(app: &str) -> Result<Closed, String> {
    quit(&[app.to_owned()], How::Ask)
}

/// Ends the application that runs under one of these names. The next name is
/// tried only when nothing runs under the one before it.
pub fn quit(names: &[String], how: How) -> Result<Closed, String> {
    let mut missing = None;
    for name in names {
        if let Some(closed) = end(name, how)? {
            return Ok(closed);
        }
        missing.get_or_insert(name);
    }
    Err(match missing.and_then(|name| target(name)) {
        Some(rule) => format!("{} is not running", rule.id),
        None => "this key names no program that could be closed".into(),
    })
}

/// Brings a window of the application that runs under one of these names to
/// the front. `false` when it does not run, or when the desktop does not let
/// Deckly find or raise its windows: opening it is then the next best thing.
pub fn bring_to_front(names: &[String]) -> Result<bool, String> {
    for name in names {
        let Some(rule) = target(name).filter(|rule| !is_deckly(rule)) else {
            continue;
        };
        if platform::bring_to_front(&rule, chosen_file(name))? {
            return Ok(true);
        }
    }
    Ok(false)
}

fn chosen_file(app: &str) -> Option<&Path> {
    let file = Path::new(unquoted(app));
    (file.is_absolute() && file.is_file()).then_some(file)
}

/// `None` when the application is not running.
fn end(app: &str, how: How) -> Result<Option<Closed>, String> {
    if unquoted(app).is_empty() {
        return Err("no application chosen".into());
    }
    let rule = target(app).ok_or_else(|| {
        format!(
            "\"{}\" does not name a running program; choose its file instead",
            unquoted(app)
        )
    })?;
    if is_deckly(&rule) {
        return Err("Deckly does not close itself".into());
    }
    let file = chosen_file(app);
    let processes = || match platform::end_processes(&rule, file, how)? {
        0 => Ok(None),
        n => Ok(Some(Closed::Processes(n))),
    };
    if how == How::Force {
        return processes();
    }
    let windows = platform::close_windows(&rule, file)?;
    let mut asked = ASKED.lock().unwrap_or_else(|e| e.into_inner());
    if windows > 0 {
        remember(&mut asked, &rule.id, Instant::now());
        return Ok(Some(Closed::Windows(windows)));
    }
    if still_closing(&asked, &rule.id, Instant::now()) {
        return Err(format!("{} was just asked to close", rule.id));
    }
    drop(asked);
    processes()
}

fn remember(asked: &mut Vec<(String, Instant)>, id: &str, now: Instant) {
    let id = same_program(id);
    asked.retain(|(asked, at)| *asked != id && closing(*at, now));
    if asked.len() >= MAX_ASKED {
        asked.remove(0);
    }
    asked.push((id, now));
}

fn still_closing(asked: &[(String, Instant)], id: &str, now: Instant) -> bool {
    let id = same_program(id);
    asked
        .iter()
        .any(|(asked, at)| *asked == id && closing(*at, now))
}

fn closing(at: Instant, now: Instant) -> bool {
    now.saturating_duration_since(at) < CLOSING_TIME
}

/// One name for every way a key may name the same program: without case,
/// and without the `.exe` Windows lets people leave out. Meant only for the
/// time to close, where taking two programs for one waits a little longer.
fn same_program(id: &str) -> String {
    let id = id.to_lowercase();
    match id.strip_suffix(".exe") {
        Some(bare) if !bare.is_empty() => bare.to_owned(),
        _ => id,
    }
}

/// Deckly and its helper, by every name a system gives them.
fn is_deckly(rule: &AppRule) -> bool {
    let exe = std::env::current_exe()
        .ok()
        .and_then(|exe| exe.to_str().map(str::to_owned));
    let mut names: Vec<String> = [
        "deckly",
        "deckly.exe",
        "deckly-web",
        "deckly-web.exe",
        "Deckly.app",
        "io.github.auuruum.deckly",
    ]
    .map(str::to_owned)
    .into();
    names.extend(exe);
    rule.matches(&names)
}

/// What really happens to the application here, for the inspector to say.
pub fn note() -> &'static str {
    #[cfg(target_os = "linux")]
    if let Some(note) = linux::limitation() {
        return note;
    }
    if cfg!(windows) {
        "Its windows are asked to close, as their close button would. \
         A program without a window is ended at once."
    } else if cfg!(target_os = "macos") {
        "The app is asked to quit, as Quit in its menu would. \
         A program that is no app is asked to end."
    } else {
        "Its windows are asked to close, as their close button would. \
         Without a window of that name, the program is asked to quit."
    }
}

/// Why bringing an application to the front may only open it here.
pub fn front_note() -> Option<&'static str> {
    #[cfg(target_os = "linux")]
    return linux::front_limitation();
    #[cfg(not(target_os = "linux"))]
    None
}

#[cfg(not(any(target_os = "linux", target_os = "macos", windows)))]
mod platform {
    use super::{AppRule, How, Path};

    const UNSUPPORTED: &str = "Closing applications is not supported on this system.";

    pub fn close_windows(_: &AppRule, _: Option<&Path>) -> Result<usize, String> {
        Err(UNSUPPORTED.into())
    }

    pub fn end_processes(_: &AppRule, _: Option<&Path>, _: How) -> Result<usize, String> {
        Err(UNSUPPORTED.into())
    }

    pub fn bring_to_front(_: &AppRule, _: Option<&Path>) -> Result<bool, String> {
        Ok(false)
    }
}

/// Programs that run a script named on their command line.
#[cfg(any(target_os = "linux", test))]
const INTERPRETERS: [&str; 18] = [
    "bash", "bun", "dash", "deno", "fish", "gjs", "java", "ksh", "lua", "luajit", "mono", "node",
    "perl", "php", "python", "ruby", "sh", "zsh",
];

/// The names of a process from its raw, null-separated command line: what it
/// was started as and, for an interpreter alone, its script. The arguments of
/// other programs name what they work on: `less firefox` is not Firefox.
#[cfg(any(target_os = "linux", test))]
fn command_names(args: &[u8]) -> (Option<String>, Option<String>) {
    let mut args = args
        .split(|byte| *byte == 0)
        .filter(|arg| !arg.is_empty())
        .map(|arg| String::from_utf8_lossy(arg).into_owned());
    let program = args.next();
    let script = program
        .as_deref()
        .and_then(interpreter)
        .and_then(|name| script(options(name), args));
    (program, script)
}

#[cfg(target_os = "linux")]
fn is_interpreter(program: &str) -> bool {
    interpreter(program).is_some()
}

/// The interpreter's name, also with a version at the end, as `python3.13`.
#[cfg(any(target_os = "linux", test))]
fn interpreter(program: &str) -> Option<&'static str> {
    let name = program.rsplit('/').next().unwrap_or(program);
    let name = name.trim_end_matches(|c: char| c.is_ascii_digit() || c == '.');
    INTERPRETERS.into_iter().find(|known| *known == name)
}

/// The options of an interpreter that decide which argument is its script.
/// An option missing here is taken to stand alone; one that takes a value
/// and is missing could make that value look like the script.
#[cfg(any(target_os = "linux", test))]
#[derive(Clone, Copy, Default)]
struct Options {
    /// Take the next argument as their value.
    value: &'static [&'static str],
    /// Run code or a module from the command line: there is no script.
    code: &'static [&'static str],
    /// Name the script in the next argument.
    script: &'static [&'static str],
    /// Single letters may be written together, as `-ec`, and a value may
    /// follow its letter, as `-Wignore`.
    clusters: bool,
}

#[cfg(any(target_os = "linux", test))]
fn options(interpreter: &str) -> Options {
    match interpreter {
        "bash" | "dash" | "fish" | "ksh" | "sh" | "zsh" => Options {
            value: &[
                "-o",
                "+o",
                "-O",
                "+O",
                "--rcfile",
                "--init-file",
                "-C",
                "--init-command",
            ],
            code: &["-c", "--command"],
            clusters: true,
            ..Options::default()
        },
        "python" => Options {
            value: &["-W", "-X", "--check-hash-based-pycs"],
            code: &["-c", "-m"],
            clusters: true,
            ..Options::default()
        },
        "node" | "bun" | "deno" => Options {
            value: &[
                "-r",
                "--require",
                "--import",
                "--loader",
                "--experimental-loader",
                "-C",
                "--conditions",
                "--env-file",
                "--title",
                "--input-type",
                "--preload",
            ],
            code: &["-e", "--eval", "-p", "--print"],
            ..Options::default()
        },
        "perl" => Options {
            value: &["-I"],
            code: &["-e", "-E"],
            clusters: true,
            ..Options::default()
        },
        "ruby" => Options {
            value: &["-I", "-r", "-C", "-E"],
            code: &["-e"],
            clusters: true,
            ..Options::default()
        },
        "php" => Options {
            value: &["-c", "-d", "-z"],
            code: &["-r", "-a"],
            script: &["-f"],
            clusters: true,
        },
        "lua" | "luajit" => Options {
            value: &["-l"],
            code: &["-e"],
            clusters: true,
            ..Options::default()
        },
        "java" => Options {
            value: &[
                "-cp",
                "-classpath",
                "--class-path",
                "-p",
                "--module-path",
                "--upgrade-module-path",
                "--add-modules",
                "--add-opens",
                "--add-exports",
                "--add-reads",
                "--limit-modules",
            ],
            code: &["-m", "--module"],
            script: &["-jar"],
            ..Options::default()
        },
        "gjs" => Options {
            value: &["-I", "--include-path"],
            code: &["-c", "--command"],
            ..Options::default()
        },
        _ => Options::default(),
    }
}

/// The script an interpreter runs, from the arguments after its name.
#[cfg(any(target_os = "linux", test))]
fn script(options: Options, mut args: impl Iterator<Item = String>) -> Option<String> {
    while let Some(arg) = args.next() {
        let arg = arg.as_str();
        if arg == "--" || options.script.contains(&arg) {
            return args.next();
        }
        if arg == "-" || options.code.contains(&arg) {
            return None;
        }
        if options.value.contains(&arg) {
            args.next();
            continue;
        }
        let Some(letters) = arg.strip_prefix('-') else {
            return Some(arg.to_owned());
        };
        if !options.clusters || letters.starts_with('-') {
            continue;
        }
        let mut letters = letters.chars();
        while let Some(letter) = letters.next() {
            let is = |list: &[&str]| {
                list.iter()
                    .any(|o| o.strip_prefix('-') == Some(&*letter.to_string()))
            };
            if is(options.code) {
                return None;
            }
            let last = letters.as_str().is_empty();
            if is(options.script) {
                return if last {
                    args.next()
                } else {
                    Some(letters.as_str().to_owned())
                };
            }
            if is(options.value) {
                if last {
                    args.next();
                }
                break;
            }
        }
    }
    None
}

/// Windows names a program with its `.exe`; people often leave it out.
#[cfg(any(windows, test))]
fn matches_program(rule: &AppRule, names: &[String]) -> bool {
    let bare = |name: &String| {
        let at = name.len().checked_sub(4)?;
        name.get(at..)?
            .eq_ignore_ascii_case(".exe")
            .then(|| name.get(..at).map(str::to_owned))?
    };
    rule.matches(names) || rule.matches(&names.iter().filter_map(bare).collect::<Vec<_>>())
}

/// `pkill` reads a pattern; a name is meant as it is written.
#[cfg(any(target_os = "macos", test))]
fn literal_pattern(name: &str) -> String {
    let mut pattern = String::new();
    for c in name.chars() {
        if r"\.^$*+?()[]{}|".contains(c) {
            pattern.push('\\');
        }
        pattern.push(c);
    }
    pattern
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_target_is_the_last_part_of_what_was_chosen() {
        assert_eq!(target("spotify").unwrap().id, "spotify");
        assert_eq!(target("  /usr/bin/kitty ").unwrap().id, "kitty");
        assert_eq!(
            target(r"C:\Program Files\App\app.exe").unwrap().id,
            "app.exe"
        );
        assert_eq!(
            target("/usr/share/applications/org.gnome.Nautilus.desktop")
                .unwrap()
                .id,
            "org.gnome.Nautilus"
        );
        assert_eq!(
            target("/Applications/Safari.app/").unwrap().id,
            "Safari.app"
        );
        assert_eq!(
            target("Microsoft.WindowsCalculator_8wekyb3d8bbwe!App")
                .unwrap()
                .id,
            "Microsoft.WindowsCalculator_8wekyb3d8bbwe!App"
        );
    }

    #[test]
    fn nothing_or_a_link_is_no_target() {
        assert!(target("").is_none());
        assert!(target("   ").is_none());
        assert!(target("/").is_none());
        assert!(target(".desktop").is_none());
        assert!(target("steam://rungameid/240").is_none());
        assert_eq!(close("").unwrap_err(), "no application chosen");
    }

    #[test]
    fn names_match_without_case_or_folders() {
        let rule = target("Firefox").unwrap();
        assert!(rule.matches(&["/usr/lib/firefox/firefox".into()]));
        assert!(!rule.matches(&["/usr/lib/firefox/firefox-bin".into()]));
    }

    #[test]
    fn a_link_says_what_to_do_instead() {
        // The Windows picker gives this for a game started by a link.
        let error = close(r"shell:AppsFolder\steam://rungameid/240").unwrap_err();
        assert!(error.contains("choose its file"), "{error}");
    }

    #[test]
    fn a_path_copied_with_its_quotes_is_the_same_path() {
        assert_eq!(
            target("\"C:\\Program Files\\App\\app.exe\"").unwrap().id,
            "app.exe"
        );
        assert!(target("\"\"").is_none());
        assert_eq!(close(" \"\" ").unwrap_err(), "no application chosen");
    }

    #[test]
    fn deckly_never_closes_itself() {
        let own = std::env::current_exe().unwrap();
        for name in [
            "deckly",
            "/usr/bin/Deckly",
            r"C:\Apps\deckly.exe",
            "deckly-web",
            "/Applications/Deckly.app",
            "io.github.auuruum.deckly",
            "/usr/share/applications/deckly.desktop",
            own.to_str().unwrap(),
        ] {
            assert_eq!(close(name).unwrap_err(), "Deckly does not close itself");
        }
        assert!(!is_deckly(&target("deckly-tools").unwrap()));
    }

    #[test]
    fn an_application_gets_time_to_close_before_its_process_is_ended() {
        let now = Instant::now();
        let mut asked = Vec::new();
        assert!(!still_closing(&asked, "firefox", now));
        remember(&mut asked, "Firefox", now);
        assert!(still_closing(&asked, "firefox", now));
        assert!(!still_closing(&asked, "kitty", now));
        assert!(!still_closing(&asked, "firefox", now + CLOSING_TIME));
    }

    /// Asking a second application once cut short the time of the first.
    #[test]
    fn each_application_keeps_its_own_time_to_close() {
        let now = Instant::now();
        let mut asked = Vec::new();
        remember(&mut asked, "firefox", now);
        remember(&mut asked, "kitty", now + Duration::from_secs(2));
        let later = now + Duration::from_secs(4);
        assert!(still_closing(&asked, "firefox", later));
        assert!(still_closing(&asked, "kitty", later));
        let after = now + CLOSING_TIME;
        assert!(!still_closing(&asked, "firefox", after));
        assert!(still_closing(&asked, "kitty", after));
        // Asked again, an application gets its full time again.
        remember(&mut asked, "firefox", after);
        assert!(still_closing(
            &asked,
            "firefox",
            after + Duration::from_secs(4)
        ));
        assert_eq!(asked.len(), 2);
    }

    /// `notepad` and `notepad.exe` are the same program on Windows.
    #[test]
    fn a_program_has_its_time_to_close_by_either_name() {
        let now = Instant::now();
        let mut asked = Vec::new();
        remember(&mut asked, "Notepad.EXE", now);
        assert!(still_closing(&asked, "notepad", now));
        remember(&mut asked, "calc", now);
        assert!(still_closing(&asked, "calc.exe", now));
        assert!(!still_closing(&asked, "note", now));
    }

    #[test]
    fn the_list_of_closing_applications_stays_small() {
        let now = Instant::now();
        let mut asked = Vec::new();
        for n in 0..1000 {
            remember(&mut asked, &format!("app{n}"), now);
        }
        assert!(asked.len() <= MAX_ASKED);
        assert!(still_closing(&asked, "app999", now));
        // Those whose time is up are forgotten.
        remember(&mut asked, "late", now + CLOSING_TIME);
        assert_eq!(asked.len(), 1);
    }

    #[test]
    fn a_command_line_names_its_program_and_script() {
        let names = |args: &[u8]| {
            let (program, script) = command_names(args);
            (program.unwrap_or_default(), script.unwrap_or_default())
        };
        let pair = |a: &str, b: &str| (a.to_owned(), b.to_owned());
        assert_eq!(
            names(b"/usr/bin/python3.13\0/home/me/run.py\0--fast\0"),
            pair("/usr/bin/python3.13", "/home/me/run.py")
        );
        assert_eq!(names(b"bash\0-e\0./run.sh\0"), pair("bash", "./run.sh"));
        assert_eq!(names(b"top\0"), pair("top", ""));
        assert_eq!(names(b"sh\0"), pair("sh", ""));
        assert_eq!(names(b""), pair("", ""));
        assert_eq!(names(b"\0\0"), pair("", ""));
        assert_eq!(names(b"odd\xff\0"), pair("odd\u{fffd}", ""));
    }

    /// `vim run.py` and `man firefox` were once ended along with the program.
    #[test]
    fn what_a_program_works_on_is_not_its_name() {
        for args in [
            b"vim\0run.py\0".as_slice(),
            b"/usr/bin/less\0/usr/bin/firefox\0",
            b"tail\0-f\0run.py\0",
        ] {
            assert_eq!(command_names(args).1, None);
        }
    }

    /// `node --require preload.js main.js` was once taken for `preload.js`,
    /// so closing `preload.js` would have ended `main.js`.
    #[test]
    fn the_value_of_an_option_is_not_the_script() {
        let script = |args: &[u8]| command_names(args).1;
        let is = |name: &str| Some(name.to_owned());
        for (args, expected) in [
            (
                b"node\0--require\0/tmp/preload.js\0/tmp/main.js\0".as_slice(),
                is("/tmp/main.js"),
            ),
            (
                b"node\0-r\0pre.js\0--import\0x.mjs\0main.js\0",
                is("main.js"),
            ),
            (b"node\0--require=pre.js\0main.js\0", is("main.js")),
            (b"node\0--\0-odd.js\0", is("-odd.js")),
            (b"bash\0-e\0script.sh\0", is("script.sh")),
            (b"bash\0-o\0pipefail\0script.sh\0", is("script.sh")),
            (b"bash\0-eo\0pipefail\0script.sh\0", is("script.sh")),
            (b"python3\0-W\0ignore\0-u\0run.py\0", is("run.py")),
            (b"python3\0-Wignore\0run.py\0", is("run.py")),
            (b"java\0-cp\0lib.jar\0Main\0", is("Main")),
            (b"java\0-jar\0app.jar\0", is("app.jar")),
            (b"ruby\0-I\0lib\0-r\0json\0app.rb\0", is("app.rb")),
            (b"php\0-c\0php.ini\0index.php\0", is("index.php")),
            (b"php\0-f\0index.php\0", is("index.php")),
            (b"lua\0-l\0socket\0main.lua\0", is("main.lua")),
            // Code on the command line is no script.
            (b"sh\0-c\0exec run.sh\0", None),
            (b"bash\0-ec\0run.sh\0", None),
            (b"python3\0-c\0import run\0", None),
            (b"python3\0-m\0http.server\0", None),
            (b"node\0-e\0main.js\0", None),
            (b"node\0--eval\0main.js\0", None),
            (b"perl\0-ne\0print\0file.txt\0", None),
            (b"ruby\0-e\0puts 1\0", None),
            (b"php\0-r\0echo 1;\0", None),
            (b"java\0-m\0app/Main\0", None),
            (b"node\0--require\0", None),
        ] {
            assert_eq!(script(args), expected, "{}", String::from_utf8_lossy(args));
        }
    }

    #[test]
    fn a_windows_program_may_leave_out_its_ending() {
        let names = [r"C:\Windows\Notepad.EXE".to_owned()];
        assert!(matches_program(&target("notepad").unwrap(), &names));
        assert!(matches_program(&target("notepad.exe").unwrap(), &names));
        assert!(!matches_program(&target("note").unwrap(), &names));
        for odd in ["", "exe", ".exe", "\u{e9}\u{e9}xe"] {
            assert!(!matches_program(
                &target("note").unwrap(),
                &[odd.to_owned()]
            ));
        }
    }

    #[test]
    fn a_name_is_no_pattern() {
        assert_eq!(literal_pattern("run.py"), r"run\.py");
        assert_eq!(literal_pattern("a+b (2)"), r"a\+b \(2\)");
        assert_eq!(literal_pattern("plain-name"), "plain-name");
    }

    /// A program that is surely not running.
    #[test]
    fn an_application_that_is_not_running_is_an_error() {
        let name = "deckly-close-test-no-such-program-4f1c";
        let error = close(name).unwrap_err();
        assert!(
            error == format!("{name} is not running") || error.contains("not supported"),
            "{error}"
        );
    }
}
