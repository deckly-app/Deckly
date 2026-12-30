//! Windows: each visible top-level window of the application gets
//! `WM_CLOSE`, the message its close button sends. Hosted packaged apps are
//! known by the app id of their frame window. A program without such a window
//! (in the tray, or on the command line) has no message to take, so it is
//! ended. Only processes of Deckly's own session count: no services, and no
//! programs of another user who is signed in.
//!
//! Explorer is both the folder windows and the desktop. The desktop and the
//! task bar are never touched: closing them asks to shut Windows down.

use super::{How, MAX_ITEMS, matches_program};
use crate::os::active_window::windows::{app_id, identify};
use deckly_core::AppRule;
use std::path::Path;
use windows::Win32::Foundation::{CloseHandle, HWND, LPARAM, WPARAM};
use windows::Win32::System::Com::{COINIT_APARTMENTTHREADED, CoInitializeEx, CoUninitialize};
use windows::Win32::System::Diagnostics::ToolHelp::{
    CreateToolhelp32Snapshot, PROCESSENTRY32W, Process32FirstW, Process32NextW, TH32CS_SNAPPROCESS,
};
use windows::Win32::System::RemoteDesktop::ProcessIdToSessionId;
use windows::Win32::System::Threading::{OpenProcess, PROCESS_TERMINATE, TerminateProcess};
use windows::Win32::UI::Input::KeyboardAndMouse::{INPUT, INPUT_MOUSE, SendInput};
use windows::Win32::UI::WindowsAndMessaging::{
    EnumWindows, GW_OWNER, GetClassNameW, GetShellWindow, GetWindow, GetWindowTextLengthW,
    GetWindowThreadProcessId, IsIconic, IsWindowVisible, PostMessageW, SW_RESTORE,
    SetForegroundWindow, ShowWindowAsync, WM_CLOSE,
};
use windows::core::BOOL;

/// The desktop and the task bars.
const SHELL_CLASSES: [&str; 4] = [
    "Progman",
    "WorkerW",
    "Shell_TrayWnd",
    "Shell_SecondaryTrayWnd",
];
/// Endings of scripts, which Windows does not tell from their interpreter.
const SCRIPTS: [&str; 8] = ["ahk", "bat", "cmd", "js", "ps1", "py", "pyw", "vbs"];

/// How many windows were asked to close. A window that may not be asked is an
/// error: its program must not be ended in its place.
pub fn close_windows(rule: &AppRule, _: Option<&Path>) -> Result<usize, String> {
    let windows = windows_of(rule);
    let found = windows.len();
    let closed = windows
        .into_iter()
        .filter(|window| {
            // SAFETY: posting carries no pointer; a window gone meanwhile fails.
            unsafe { PostMessageW(Some(*window), WM_CLOSE, WPARAM(0), LPARAM(0)) }.is_ok()
        })
        .count();
    if closed == 0 && found > 0 {
        return Err(refused(rule));
    }
    Ok(closed)
}

/// Raises the application's topmost window, out of the task bar if it is
/// minimized. `false` when it has no window.
pub fn bring_to_front(rule: &AppRule, _: Option<&Path>) -> Result<bool, String> {
    // Windows lists them from the top; a window without a title is a helper.
    let titled = |window: &HWND| {
        // SAFETY: a plain query; a window gone meanwhile has no title.
        unsafe { GetWindowTextLengthW(*window) > 0 }
    };
    let Some(window) = windows_of(rule).into_iter().find(titled) else {
        return Ok(false);
    };
    // SAFETY: plain calls on a window handle, which may have gone meanwhile
    // and then fail. `ShowWindowAsync` does not wait for a program that hangs.
    let raised = unsafe {
        if IsIconic(window).as_bool() {
            let _ = ShowWindowAsync(window, SW_RESTORE);
        }
        SetForegroundWindow(window).as_bool() || {
            // Windows gives the foreground only to a program that took the
            // last input. The key on the device was that input, but Windows
            // does not know; a mouse move by nothing tells it.
            let nothing = INPUT {
                r#type: INPUT_MOUSE,
                ..Default::default()
            };
            SendInput(&[nothing], size_of::<INPUT>() as i32);
            SetForegroundWindow(window).as_bool()
        }
    };
    if raised {
        Ok(true)
    } else {
        Err(format!(
            "Windows did not let {} come to the front; its task bar button blinks instead",
            rule.id
        ))
    }
}

fn refused(rule: &AppRule) -> String {
    format!(
        "Windows does not let Deckly close {}; it may run as administrator",
        rule.id
    )
}

/// COM for reading a window's app id, for as long as the guard lives.
struct Com(bool);

impl Com {
    fn new() -> Self {
        // SAFETY: balanced by the drop below when it succeeds; a thread in
        // another apartment already refuses and is left as it is.
        Self(unsafe { CoInitializeEx(None, COINIT_APARTMENTTHREADED) }.is_ok())
    }
}

impl Drop for Com {
    fn drop(&mut self) {
        if self.0 {
            // SAFETY: undoes the successful call in `new`, on the same thread.
            unsafe { CoUninitialize() };
        }
    }
}

/// The application's windows, without Deckly's and the desktop's own.
fn windows_of(rule: &AppRule) -> Vec<HWND> {
    let _com = Com::new();
    let mut windows: Vec<HWND> = Vec::new();
    unsafe extern "system" fn add(window: HWND, data: LPARAM) -> BOOL {
        // SAFETY: `data` is the `&mut Vec` passed to EnumWindows below, alive
        // and unaliased for its whole call.
        let windows = unsafe { &mut *(data.0 as *mut Vec<HWND>) };
        // SAFETY: plain queries on a window handle from EnumWindows.
        let shown = unsafe { IsWindowVisible(window) }.as_bool()
            && unsafe { GetWindow(window, GW_OWNER) }.is_err();
        if shown {
            windows.push(window);
        }
        BOOL::from(windows.len() < MAX_ITEMS)
    }
    // SAFETY: the callback only touches `windows`, which outlives the call.
    let _ = unsafe { EnumWindows(Some(add), LPARAM(&raw mut windows as isize)) };
    let own = std::process::id();
    windows.retain(|window| {
        process_of(*window) != own
            && !is_shell(*window)
            && matches_program(rule, &identify(*window))
    });
    windows
}

/// 0 for a window that is gone.
fn process_of(window: HWND) -> u32 {
    let mut pid = 0;
    // SAFETY: `pid` outlives the call; a stale window leaves it at 0.
    unsafe { GetWindowThreadProcessId(window, Some(&raw mut pid)) };
    pid
}

fn is_shell(window: HWND) -> bool {
    let mut class = [0; 64];
    // SAFETY: the buffer outlives the call, which writes within its length.
    let len = unsafe { GetClassNameW(window, &mut class) };
    let class = usize::try_from(len).ok().and_then(|len| class.get(..len));
    class.is_some_and(|class| SHELL_CLASSES.contains(&String::from_utf16_lossy(class).as_str()))
}

fn session(pid: u32) -> Option<u32> {
    let mut session = 0;
    // SAFETY: `session` outlives the call.
    unsafe { ProcessIdToSessionId(pid, &raw mut session) }.ok()?;
    Some(session)
}

/// Ends each process whose program the rule names. Returns how many ended.
/// Windows has only the one way, so asking and forcing are the same.
pub fn end_processes(rule: &AppRule, _: Option<&Path>, _: How) -> Result<usize, String> {
    let matching = processes_of(rule);
    // SAFETY: takes no arguments; no desktop gives a null window, process 0.
    let shell = process_of(unsafe { GetShellWindow() });
    if shell != 0 && matching.contains(&shell) {
        return Err(format!(
            "{} runs the desktop too, so only its windows are closed",
            rule.id
        ));
    }
    let mut ended = 0;
    for pid in &matching {
        // SAFETY: the handle is closed right after use; a process Deckly may
        // not end refuses to open.
        unsafe {
            if let Ok(process) = OpenProcess(PROCESS_TERMINATE, false, *pid) {
                if TerminateProcess(process, 1).is_ok() {
                    ended += 1;
                }
                let _ = CloseHandle(process);
            }
        }
    }
    let ending = rule.id.rsplit('.').next().unwrap_or_default();
    if ended == 0 && !matching.is_empty() {
        Err(refused(rule))
    } else if ended == 0 && SCRIPTS.iter().any(|s| ending.eq_ignore_ascii_case(s)) {
        Err(format!(
            "Windows does not tell which program runs {}; choose that program instead",
            rule.id
        ))
    } else {
        Ok(ended)
    }
}

/// The application's processes in this session, without Deckly's.
fn processes_of(rule: &AppRule) -> Vec<u32> {
    // SAFETY: a snapshot of all processes; the handle is closed below.
    let Ok(snapshot) = (unsafe { CreateToolhelp32Snapshot(TH32CS_SNAPPROCESS, 0) }) else {
        return Vec::new();
    };
    // Only a packaged app's id has this mark.
    let packaged = rule.id.contains('!');
    let mut matching = Vec::new();
    let mut entry = PROCESSENTRY32W {
        dwSize: size_of::<PROCESSENTRY32W>() as u32,
        ..Default::default()
    };
    let own = std::process::id();
    let own_session = session(own);
    let mut seen = 0;
    // SAFETY: `entry` has its size set; the snapshot handle is valid.
    let mut more = unsafe { Process32FirstW(snapshot, &raw mut entry) }.is_ok();
    while more && seen < MAX_ITEMS {
        seen += 1;
        let len = entry
            .szExeFile
            .iter()
            .position(|c| *c == 0)
            .unwrap_or(entry.szExeFile.len());
        let name = String::from_utf16_lossy(entry.szExeFile.get(..len).unwrap_or_default());
        let pid = entry.th32ProcessID;
        let named = matches_program(rule, &[name])
            || packaged && app_id(pid).is_some_and(|id| rule.matches(&[id]));
        if named && pid != own && pid != 0 && session(pid) == own_session {
            matching.push(pid);
        }
        // SAFETY: as above.
        more = unsafe { Process32NextW(snapshot, &raw mut entry) }.is_ok();
    }
    // SAFETY: the snapshot is closed once, here.
    let _ = unsafe { CloseHandle(snapshot) };
    matching
}

#[cfg(test)]
mod tests {
    use super::super::{Closed, How, bring_to_front, close, quit};
    use super::*;
    use std::path::PathBuf;
    use std::process::{Child, Command, Stdio};
    use std::time::{Duration, Instant};
    use windows::Win32::UI::WindowsAndMessaging::{
        CreateWindowExW, DefWindowProcW, DispatchMessageW, FindWindowW, GetMessageW, MSG,
        PostQuitMessage, RegisterClassW, SW_SHOWNOACTIVATE, ShowWindow, WINDOW_EX_STYLE,
        WM_DESTROY, WNDCLASSW, WS_OVERLAPPEDWINDOW,
    };
    use windows::core::w;

    fn rule(id: &str) -> AppRule {
        AppRule::new("", id)
    }

    /// This test program under a name of its own, so that nothing else on the
    /// computer has it. Runs one of the `child_` tests below.
    struct Program {
        path: PathBuf,
        child: Child,
    }

    impl Program {
        fn start(name: &str, test: &str) -> Self {
            let name = format!("deckly-close-{name}-{}.exe", std::process::id());
            let path = std::env::temp_dir().join(name);
            std::fs::copy(std::env::current_exe().unwrap(), &path).unwrap();
            let child = Command::new(&path)
                .args(["--ignored", "--exact"])
                .arg(format!("os::close::windows::tests::{test}"))
                .stdout(Stdio::null())
                .spawn()
                .unwrap();
            Self { path, child }
        }

        fn again(&self) -> Self {
            let child = Command::new(&self.path)
                .args(["--ignored", "--exact"])
                .arg("os::close::windows::tests::child_waits")
                .stdout(Stdio::null())
                .spawn()
                .unwrap();
            Self {
                path: self.path.clone(),
                child,
            }
        }

        fn name(&self) -> &str {
            self.path.to_str().unwrap()
        }

        fn exit_code(&mut self) -> Option<i32> {
            let start = Instant::now();
            while start.elapsed() < Duration::from_secs(20) {
                if let Some(status) = self.child.try_wait().unwrap() {
                    return status.code();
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
            let _ = std::fs::remove_file(&self.path);
        }
    }

    fn wait_until(what: &str, done: impl Fn() -> bool) {
        let start = Instant::now();
        while !done() {
            assert!(start.elapsed() < Duration::from_secs(20), "{what}");
            std::thread::sleep(Duration::from_millis(50));
        }
    }

    #[test]
    #[ignore = "started by the tests below"]
    fn child_waits() {
        std::thread::sleep(Duration::from_secs(60));
    }

    #[test]
    #[ignore = "started by the tests below"]
    fn child_shows_windows() {
        unsafe extern "system" fn handle(
            window: HWND,
            message: u32,
            w: WPARAM,
            l: LPARAM,
        ) -> windows::Win32::Foundation::LRESULT {
            // SAFETY: passes on what the system gave; WM_CLOSE destroys the
            // window there, as in most programs.
            unsafe {
                if message == WM_DESTROY {
                    PostQuitMessage(0);
                }
                DefWindowProcW(window, message, w, l)
            }
        }
        let class = WNDCLASSW {
            lpfnWndProc: Some(handle),
            lpszClassName: w!("DecklyCloseTest"),
            ..Default::default()
        };
        // SAFETY: the class and its name are alive for the calls, and the
        // window belongs to this thread, which handles its messages.
        unsafe {
            assert_ne!(RegisterClassW(&raw const class), 0);
            let window = CreateWindowExW(
                WINDOW_EX_STYLE::default(),
                class.lpszClassName,
                w!("Deckly close test"),
                WS_OVERLAPPEDWINDOW,
                0,
                0,
                200,
                100,
                None,
                None,
                None,
                None,
            )
            .unwrap();
            let _ = ShowWindow(window, SW_SHOWNOACTIVATE);
            let mut message = MSG::default();
            while GetMessageW(&raw mut message, None, 0, 0).0 > 0 {
                DispatchMessageW(&raw const message);
            }
        }
    }

    #[test]
    fn a_window_is_asked_to_close_and_its_program_gets_time_to_end() {
        let mut program = Program::start("window", "child_shows_windows");
        // Runs on after the window has gone, like a program that still saves.
        let mut rest = program.again();
        let own = rule(program.name());
        wait_until("no window", || {
            windows_of(&own).len() == 1 && processes_of(&own).len() == 2
        });
        assert_eq!(close(program.name()), Ok(Closed::Windows(1)));
        // The program ended by itself; `TerminateProcess` would give 1.
        assert_eq!(program.exit_code(), Some(0));
        // A second press does not cut the rest short.
        let error = close(program.name()).unwrap_err();
        assert!(error.contains("just asked"), "{error}");
        assert!(rest.child.try_wait().unwrap().is_none());
    }

    #[test]
    fn a_program_without_a_window_is_ended() {
        let mut program = Program::start("waits", "child_waits");
        let mut second = program.again();
        let own = rule(program.name());
        wait_until("no process", || processes_of(&own).len() == 2);
        assert!(windows_of(&own).is_empty());
        // Without its ending, as a person would write it.
        let name = own.id.strip_suffix(".exe").unwrap();
        assert_eq!(close(name), Ok(Closed::Processes(2)));
        assert_eq!(program.exit_code(), Some(1));
        assert_eq!(second.exit_code(), Some(1));
        let error = close(name).unwrap_err();
        assert!(error.contains("is not running"), "{error}");
    }

    /// The first name is nothing that runs, as a window class of another
    /// system would be.
    #[test]
    fn a_long_press_ends_the_program_under_any_of_its_names() {
        let mut program = Program::start("forced", "child_waits");
        let own = rule(program.name());
        wait_until("no process", || processes_of(&own).len() == 1);
        let names = [
            "deckly-no-such-program".to_owned(),
            program.name().to_owned(),
        ];
        // Without a window there is nothing to raise, and nothing is touched.
        assert_eq!(bring_to_front(&names), Ok(false));
        assert_eq!(quit(&names, How::Force), Ok(Closed::Processes(1)));
        assert_eq!(program.exit_code(), Some(1));
        let error = quit(&names, How::Force).unwrap_err();
        assert!(error.contains("is not running"), "{error}");
        assert!(quit(&[], How::Ask).is_err());
    }

    /// Looks only: a failed test must not end the desktop.
    #[test]
    fn the_desktop_and_the_task_bar_are_no_windows_of_explorer() {
        // SAFETY: the class name is static.
        let bar = unsafe { FindWindowW(w!("Shell_TrayWnd"), None) }.unwrap();
        assert!(is_shell(bar));
        assert!(!is_shell(HWND(std::ptr::null_mut())));
        assert!(!windows_of(&rule("explorer.exe")).contains(&bar));
        // SAFETY: takes no arguments.
        let desktop = unsafe { GetShellWindow() };
        if !desktop.is_invalid() {
            assert!(is_shell(desktop));
            assert!(!windows_of(&rule("explorer")).contains(&desktop));
        }
    }

    #[test]
    fn a_script_says_what_to_choose_instead() {
        let error = close(r"C:\scripts\deckly-close-no-such.PS1").unwrap_err();
        assert!(error.contains("choose that program"), "{error}");
    }
}
