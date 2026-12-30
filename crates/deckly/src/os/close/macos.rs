//! macOS: a running application is asked to quit, as Quit in its menu would;
//! it may still ask about unsaved work. A program that is no application (a
//! script, a command-line tool) gets a termination signal through `pkill`,
//! which matches the process name the system keeps, at most 16 characters.

use super::{How, literal_pattern};
use crate::os::active_window::macos::names;
use deckly_core::AppRule;
use objc2_app_kit::NSWorkspace;
use std::path::Path;
use std::process::{Command, Stdio};

/// How many running applications were asked to quit; one closes all its
/// windows.
pub fn close_windows(rule: &AppRule, _: Option<&Path>) -> Result<usize, String> {
    let own = std::env::current_exe()
        .ok()
        .and_then(|exe| exe.to_str().map(str::to_owned));
    let mut asked = 0;
    for app in NSWorkspace::sharedWorkspace().runningApplications().iter() {
        let names = names(&app);
        let own_app = own.as_ref().is_some_and(|exe| names.contains(exe));
        if !own_app && rule.matches(&names) && app.terminate() {
            asked += 1;
        }
    }
    Ok(asked)
}

/// Opens the running application's own bundle again, as a click on its Dock
/// icon does: the system brings it to the front and starts no second one. An
/// application may not activate another by itself since macOS 14.
pub fn bring_to_front(rule: &AppRule, _: Option<&Path>) -> Result<bool, String> {
    for app in NSWorkspace::sharedWorkspace().runningApplications().iter() {
        if !rule.matches(&names(&app)) {
            continue;
        }
        let bundle = app.bundleURL().and_then(|url| url.path());
        if let Some(bundle) = bundle.filter(|path| path.to_string().ends_with(".app")) {
            return crate::os::open_url(&bundle.to_string()).map(|()| true);
        }
    }
    Ok(false)
}

/// Applications are forced through the workspace, which knows them by more
/// names; any other program by `pkill`, which ends only this user's processes
/// and exits with 0 when one matched.
pub fn end_processes(rule: &AppRule, _: Option<&Path>, how: How) -> Result<usize, String> {
    if how == How::Force {
        let forced = NSWorkspace::sharedWorkspace()
            .runningApplications()
            .iter()
            .filter(|app| rule.matches(&names(app)) && app.forceTerminate())
            .count();
        if forced > 0 {
            return Ok(forced);
        }
    }
    let signal = match how {
        How::Ask => "-TERM",
        How::Force => "-KILL",
    };
    let uid = user_id().ok_or("cannot tell whose programs to look at")?;
    let status = Command::new("/usr/bin/pkill")
        .args([signal, "-x", "-U", &uid, "--", &literal_pattern(&rule.id)])
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .status();
    let status = status.map_err(|e| format!("cannot look for {}: {e}", rule.id))?;
    Ok(usize::from(status.success()))
}

/// This user's id, from the system rather than the environment.
fn user_id() -> Option<String> {
    Command::new("/usr/bin/id")
        .arg("-u")
        .output()
        .ok()
        .and_then(|out| String::from_utf8(out.stdout).ok())
        .map(|uid| uid.trim().to_owned())
        .filter(|uid| !uid.is_empty() && uid.bytes().all(|b| b.is_ascii_digit()))
}

#[cfg(test)]
mod tests {
    use super::super::{Closed, close};
    use super::*;
    use std::os::unix::process::ExitStatusExt;
    use std::path::PathBuf;
    use std::process::{Child, ExitStatus};
    use std::time::{Duration, Instant};

    /// A program under a name of its own, so that nothing else on the
    /// computer has it. What it writes goes to `output.txt` in its folder,
    /// for a failed test to show.
    struct Program {
        folder: PathBuf,
        child: Child,
    }

    impl Program {
        /// A copy of `from`, at `program` in `folder`.
        fn start(folder: PathBuf, from: &Path, program: &Path, args: &[String]) -> Self {
            std::fs::create_dir_all(program.parent().unwrap()).unwrap();
            std::fs::copy(from, program).unwrap();
            let output = std::fs::File::create(folder.join("output.txt")).unwrap();
            let child = Command::new(program)
                .args(args)
                .stdin(Stdio::null())
                .stdout(output.try_clone().unwrap())
                .stderr(output)
                .spawn()
                .unwrap();
            Self { folder, child }
        }

        /// How it ended, or that it still runs, and what it wrote.
        fn report(&mut self) -> String {
            let state = match self.child.try_wait() {
                Ok(Some(status)) => format!("it ended: {status}"),
                Ok(None) => "it still runs".to_owned(),
                Err(e) => format!("cannot tell whether it runs: {e}"),
            };
            let output = std::fs::read_to_string(self.folder.join("output.txt"))
                .unwrap_or_else(|e| format!("no output: {e}"));
            format!("{state}; it wrote:\n{output}")
        }

        fn ended(&mut self) -> ExitStatus {
            let start = Instant::now();
            while start.elapsed() < Duration::from_secs(20) {
                if let Some(status) = self.child.try_wait().unwrap() {
                    return status;
                }
                std::thread::sleep(Duration::from_millis(50));
            }
            panic!("{}", self.report());
        }
    }

    impl Drop for Program {
        fn drop(&mut self) {
            let _ = self.child.kill();
            let _ = self.child.wait();
            let _ = std::fs::remove_dir_all(&self.folder);
        }
    }

    /// The arguments that run one of the `child_` tests below.
    fn child_test(test: &str) -> Vec<String> {
        ["--ignored", "--exact", "--nocapture", "--test-threads=1"]
            .map(str::to_owned)
            .into_iter()
            .chain([format!("os::close::macos::tests::{test}")])
            .collect()
    }

    fn folder(name: &str) -> PathBuf {
        std::env::temp_dir().join(format!("deckly-close-{name}-{}", std::process::id()))
    }

    /// The app of `examples/close_test_app.rs`, which `cargo test` builds into
    /// `target/<profile>/examples`. This test program is somewhere below
    /// `target/<profile>`: in `deps`, or with a newer Cargo in
    /// `build/<package>/<hash>`.
    fn test_app() -> PathBuf {
        let exe = std::env::current_exe().unwrap();
        exe.ancestors()
            .skip(1)
            .map(|folder| folder.join("examples/close_test_app"))
            .find(|app| app.is_file())
            .unwrap_or_else(|| {
                panic!(
                    "no examples/close_test_app in the folders above {}; build it with \
                     `cargo build -p deckly --example close_test_app`, or run `cargo test`, \
                     which builds it",
                    exe.display()
                )
            })
    }

    #[test]
    #[ignore = "started by the tests below"]
    fn child_waits() {
        std::thread::sleep(Duration::from_secs(60));
    }

    /// The system's list of applications is only kept up to date on a main
    /// thread that handles events, so a fresh program closes the app.
    #[test]
    #[ignore = "started by the tests below"]
    fn child_closes_the_app() {
        let bundle = std::env::var("DECKLY_CLOSE_TEST_APP").unwrap();
        let closed = close(&bundle);
        if closed != Ok(Closed::Windows(1)) {
            // What the system lists that looks like the test app.
            let listed: Vec<Vec<String>> = NSWorkspace::sharedWorkspace()
                .runningApplications()
                .iter()
                .map(|app| names(&app))
                .filter(|names| names.iter().any(|name| name.contains("DecklyClose")))
                .collect();
            panic!("Close gave {closed:?} for {bundle}; running apps like it: {listed:?}");
        }
    }

    #[test]
    fn a_program_that_is_no_app_is_asked_to_end() {
        // The system keeps 16 characters of a name.
        let name = format!("dcl.{}", std::process::id());
        let folder = folder("waits");
        let exe = std::env::current_exe().unwrap();
        let mut program = Program::start(
            folder.clone(),
            &exe,
            &folder.join(&name),
            &child_test("child_waits"),
        );
        std::thread::sleep(Duration::from_secs(2));
        assert_eq!(
            close(&name),
            Ok(Closed::Processes(1)),
            "{}",
            program.report()
        );
        assert_eq!(program.ended().signal(), Some(15));
        let error = close(&name).unwrap_err();
        assert!(error.contains("is not running"), "{error}");
    }

    #[test]
    fn an_app_is_asked_to_quit() {
        let folder = folder("app");
        let bundle = folder.join(format!("DecklyClose{}.app", std::process::id()));
        std::fs::create_dir_all(bundle.join("Contents")).unwrap();
        std::fs::write(
            bundle.join("Contents/Info.plist"),
            format!(
                "<?xml version=\"1.0\" encoding=\"UTF-8\"?><plist version=\"1.0\"><dict>\
                 <key>CFBundleExecutable</key><string>app</string>\
                 <key>CFBundleIdentifier</key><string>test.deckly.close{}</string>\
                 <key>CFBundlePackageType</key><string>APPL</string>\
                 <key>LSUIElement</key><true/></dict></plist>",
                std::process::id()
            ),
        )
        .unwrap();
        let program = bundle.join("Contents/MacOS/app");
        let mut app = Program::start(folder, &test_app(), &program, &[]);
        std::thread::sleep(Duration::from_secs(5));
        assert!(
            app.child.try_wait().unwrap().is_none(),
            "the app ended before it was asked to quit; {}",
            app.report()
        );
        let closer = Command::new(std::env::current_exe().unwrap())
            .args(child_test("child_closes_the_app"))
            .env("DECKLY_CLOSE_TEST_APP", &bundle)
            .stdin(Stdio::null())
            .output()
            .unwrap();
        assert!(
            closer.status.success(),
            "the program that closes the app failed: {}\n\
             it wrote:\n{}{}\nthe app: {}",
            closer.status,
            String::from_utf8_lossy(&closer.stdout),
            String::from_utf8_lossy(&closer.stderr),
            app.report()
        );
        // It quit by itself, not by a signal.
        let status = app.ended();
        assert_eq!(status.signal(), None, "{}", app.report());
        assert!(status.success(), "{}", app.report());
    }
}
