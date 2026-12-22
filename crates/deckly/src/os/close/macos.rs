//! macOS: a running application is asked to quit, as Quit in its menu would;
//! it may still ask about unsaved work. A program that is no application (a
//! script, a command-line tool) gets a termination signal through `pkill`,
//! which matches the process name the system keeps, at most 16 characters.

use super::literal_pattern;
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

/// `pkill` ends only this user's processes and exits with 0 when one matched.
pub fn end_processes(rule: &AppRule, _: Option<&Path>) -> Result<usize, String> {
    let uid = user_id().ok_or("cannot tell whose programs to look at")?;
    let status = Command::new("/usr/bin/pkill")
        .args(["-TERM", "-x", "-U", &uid, "--", &literal_pattern(&rule.id)])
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
    use objc2::MainThreadMarker;
    use objc2_app_kit::NSApplication;
    use std::os::unix::process::ExitStatusExt;
    use std::path::PathBuf;
    use std::process::{Child, ExitStatus};
    use std::time::{Duration, Instant};

    /// This test program under a name of its own, so that nothing else on the
    /// computer has it. Runs one of the `child_` tests below, on its main
    /// thread.
    struct Program {
        folder: PathBuf,
        child: Child,
    }

    impl Program {
        fn start(folder: PathBuf, program: &str, test: &str) -> Self {
            let path = folder.join(program);
            std::fs::create_dir_all(path.parent().unwrap()).unwrap();
            std::fs::copy(std::env::current_exe().unwrap(), &path).unwrap();
            let child = run(&path, test).spawn().unwrap();
            Self { folder, child }
        }

        fn ended(&mut self) -> ExitStatus {
            let start = Instant::now();
            while start.elapsed() < Duration::from_secs(20) {
                if let Some(status) = self.child.try_wait().unwrap() {
                    return status;
                }
                std::thread::sleep(Duration::from_millis(50));
            }
            panic!("it still runs");
        }
    }

    impl Drop for Program {
        fn drop(&mut self) {
            let _ = self.child.kill();
            let _ = self.child.wait();
            let _ = std::fs::remove_dir_all(&self.folder);
        }
    }

    fn run(program: &Path, test: &str) -> Command {
        let mut command = Command::new(program);
        command
            .args(["--ignored", "--exact", "--test-threads=1"])
            .arg(format!("os::close::macos::tests::{test}"))
            .stdout(Stdio::null());
        command
    }

    fn folder(name: &str) -> PathBuf {
        std::env::temp_dir().join(format!("deckly-close-{name}-{}", std::process::id()))
    }

    #[test]
    #[ignore = "started by the tests below"]
    fn child_waits() {
        std::thread::sleep(Duration::from_secs(60));
    }

    #[test]
    #[ignore = "started by the tests below"]
    fn child_is_an_app() {
        NSApplication::sharedApplication(MainThreadMarker::new().unwrap()).run();
    }

    /// The system's list of applications is only kept up to date on a main
    /// thread that handles events, so a fresh program closes the app.
    #[test]
    #[ignore = "started by the tests below"]
    fn child_closes_the_app() {
        let bundle = std::env::var("DECKLY_CLOSE_TEST_APP").unwrap();
        assert_eq!(close(&bundle), Ok(Closed::Windows(1)));
    }

    #[test]
    fn a_program_that_is_no_app_is_asked_to_end() {
        // The system keeps 16 characters of a name.
        let name = format!("dcl.{}", std::process::id());
        let mut program = Program::start(folder("waits"), &name, "child_waits");
        std::thread::sleep(Duration::from_secs(2));
        assert_eq!(close(&name), Ok(Closed::Processes(1)));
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
        let mut app = Program::start(folder, program.to_str().unwrap(), "child_is_an_app");
        std::thread::sleep(Duration::from_secs(5));
        let closed = run(&std::env::current_exe().unwrap(), "child_closes_the_app")
            .env("DECKLY_CLOSE_TEST_APP", &bundle)
            .status()
            .unwrap();
        assert!(closed.success());
        // It quit by itself, not by a signal.
        assert_eq!(app.ended().signal(), None);
    }
}
