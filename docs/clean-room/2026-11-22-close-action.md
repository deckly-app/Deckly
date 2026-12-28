# Close action

Input to the Close action (`com.deckly.system.close`): `actions.rs`,
`os/close.rs` and its platform modules, and the inspector in `app.rs`.

- Date: 2026-11-22; official settings, KDE, GNOME and the tests of real
  windows added 2026-12-22.
- Sources and method:
  - Web searches over Elgato's public pages: the 6.2 release notes on
    edge.elgato.com (read as a web page), the help center articles on System
    actions and on the 6.2, 6.9 and 7.0 release notes (help.elgato.com refused
    our fetcher, so only the search engine's summaries were read), and two
    third-party reviews of 6.9 and 7.0.
  - Two profiles written by the official app and published by their users on
    GitHub, found by searching for the UUID that was guessed before. Only the
    Close entries were used; no file is stored here:
    - `ppow1/Riverview` at `de03d866`,
      `docs/operations/stream_deck/STREAM_DECK_CURRENT_INVENTORY.json`: an
      inventory of an installed app 7.5.1.22901 on Windows, 2026-08-24.
    - `bro69noscope/streamdeck-version-control` at `f552cdec`, page manifest
      `31456839-6C7B-46C6-A684-947F3232EECF` of a Windows profile, app version
      not stated, 2026-09-07.
    The same search lists source code of other Stream Deck programs; none of it
    was opened.
  - Not used: the official app itself (not run), its files or any asset. No
    official profile with a Close key was on the owner's computer.
  - KWin 6.8.4, GNOME Shell 51.2, Sway 1.12, and Xvfb with Openbox 3.6.1, each
    run without a screen in a sandbox of its own. KWin's D-Bus interface was
    read by introspection and by calling it, not from its source.
  - Public OS documentation: EWMH and ICCCM (X11), the wlr foreign toplevel
    management protocol (Wayland), Win32 `WM_CLOSE`, `EnumWindows` and
    `TerminateProcess`, AppKit `NSRunningApplication.terminate`.
- Device: none needed; the action acts on the computer. Official app: not run.
- System for the runs below: CachyOS, kitty windows.
- Checked by: `os::close::tests::*`, `os::close::linux::*` (some ignored by
  default, see below), `os::close::windows::tests::*`,
  `os::close::macos::tests::*`, `official::tests::close_keys_become_close_keys`,
  `official::tests::a_close_key_that_forces_is_kept_and_reported`,
  `actions::tests::close_needs_an_application`,
  `actions::tests::only_device_actions_run_while_locked` and
  `app_picker::tests::a_close_key_goes_by_the_running_name`.

## Observed (from the sources above)

- Close is a System action added in Stream Deck 6.2 (May 2023), for Windows
  and macOS. Elgato describes it as closing any application with one press,
  for example to end the work day or stop a running script.
- The application is chosen with a file button or by dropping it on the
  field. No other setting was described.
- The help center warns that for some apps (Discord and Microsoft Store apps
  are named) Close can stop working after the app updates, until the app is
  chosen again.
- Open Application (6.9) closes its app on a long press; 7.0 lets that long
  press be nothing, close or force quit, and marks a running app with a dot.
  These belong to Open Application, not to Close.

- In profile files Close is `com.elgato.streamdeck.system.close`. Its
  `Settings` hold `path`, the full path of the program without quotes. The
  second profile also has `forceQuit`, there `false`; the first has no such
  field. Both are from Windows.
- KWin answers `org.kde.krunner1` at `/WindowsRunner` on the session bus.
  `Match("")` lists every ordinary window, Wayland and XWayland, as
  `0_{<uuid>}`, some twice. `getWindowInfo` at `/KWin` gives a window's class
  and process. `Run("1_{<uuid>}", "")` closed kitty windows as their close
  button does: kitty exited by itself with 0.
- GNOME Shell refuses `Introspect.GetWindows` and `Eval` to other programs and
  offers no call that closes a window. Its XWayland offers `_NET_CLOSE_WINDOW`.
- GNOME's library names the unit of a started program
  `app-gnome-<id>-<pid>.scope`; Flatpak uses `app-flatpak-<id>-<number>.scope`
  and dbus-broker `dbus-<bus>-<id>@<number>.service` (names in their files).

## Inferred

- Close is the polite close unless `forceQuit` is `true`, from the field's name.
  No source says how Close itself ends an application.
- A missing `forceQuit` is an older form that means `false`.
- On macOS `path` holds the app bundle, as in the official Open action.
- `1` is KWin's number for closing in other versions too. If it is not, the
  window gets another of KWin's window actions, such as minimize.

## Unknown

- Whether the official Close closes one window or all, every instance, or
  ends processes; what it does when the app is not running.
- What the official app does with `forceQuit` set, and its settings on macOS.
- Its key icon.

## Deckly's own choices

- An official Close key is imported as Deckly's, with `path` as `app`. One with
  `forceQuit` set stays unchanged and is listed, since Deckly has no force quit
  and must not do less than the key says without a word.
- Settings: `app`, what the application is called while it runs (a program,
  app bundle, package id or window class; a path counts by its last part, as
  in profiles that follow the active window), and `application_name` for the
  inspector. The picker stores the running name it knows, so an update that
  moves the program does not break the key; File… stores the program's path.
- Every window of the application is asked to close as its close button
  would, so it may still ask about unsaved work. Deckly and its helper are
  never closed, by whatever name.
- Only when the application has no window (a script, a program in the tray)
  is its process asked to end: `SIGTERM` on Linux, `pkill -TERM` on macOS (for
  this user only), and `TerminateProcess` on Windows, which has no polite
  request for a program without a window.
- For five seconds after its windows were asked, an application's processes
  are left alone, so a second press cannot cut its saving short. Each
  application keeps its own five seconds, whatever was closed meanwhile, and
  `notepad` and `notepad.exe` count as one program.
- When one window cannot be asked (on KDE a window may close between the list
  and the request), the others still are, and those already asked count.
- On Linux a script is found by its name when an interpreter runs it
  (`python3 run.py`), and one chosen as a file only when it is that file. What
  other programs have on their command line does not count: `vim run.py` is not
  the script. Nor is the value of an interpreter's option
  (`node --require preload.js main.js` runs `main.js`), and code given on the
  command line (`sh -c`, `python -m`, `perl -ne`) is no script at all. Options
  are known for the interpreters Deckly lists, from their manuals; an unknown
  option that takes a value can still make its value look like the script.
- On Linux a program's own helper processes are left to it. When no process has
  the name, the systemd unit the desktop started the application in is used,
  so that `org.gnome.Nautilus` finds `nautilus`. A scope counts only by the
  process it is named after, since a terminal's scope holds all it started.
- On Windows only processes of the same session count. A script is not told
  from its interpreter, and the key's error says to choose that program.
- A key whose application is not running shows the failure mark.
- Close does not run while the computer is locked, like the other System
  actions.

## Platforms

- Linux X11: `_NET_CLOSE_WINDOW` through the window manager, or the window's
  own `WM_DELETE_WINDOW` when the manager does not offer it. Run:
  `closes_x11_windows` under Xvfb with Openbox and under GNOME's XWayland; an
  earlier form of the test under Hyprland's XWayland. It closes two windows of
  one application, which exits by itself, and leaves another's window alone.
  Without `_NET_CLOSE_WINDOW` it was not run.
- Linux Wayland, wlroots: the wlr foreign toplevel protocol. Run:
  `closes_wayland_windows` and, for XWayland windows, `closes_x11_windows` on
  Hyprland and Sway. The protocol names a window by
  its application id only; Hyprland also tells the process, so there a program
  is found by its file too.
- Linux Wayland, KDE: KRunner's window search in KWin over D-Bus, for Wayland
  and XWayland windows. Run: the same two tests on KWin 6.8.4 alone, not in a
  full Plasma session and not on Plasma 5. Not chosen: KWin's scripts, which
  must be JavaScript, and `org_kde_plasma_window_management`, whose own
  description says that regular clients must not use it.
- Linux Wayland, GNOME: windows under XWayland are closed as on X11. A native
  Wayland window cannot be closed by another application, so its program gets
  `SIGTERM`, and the inspector says so. Finding a program by its unit was run
  with a real Flatpak-style scope (`an_application_is_found_by_its_unit`) on
  Hyprland, not with an app started by GNOME.
- Windows: `WM_CLOSE` to each visible top-level window, Microsoft Store apps
  by the app id of their frame window; never the desktop or a task bar. The
  tests start a program of their own with and without a window.
- macOS: `NSRunningApplication.terminate`, the same request as Quit in the
  menu. The tests start an app bundle and a plain program of their own. The
  app is `examples/close_test_app.rs`: AppKit needs the main thread, and
  libtest runs every test on a thread of its own, also with
  `--test-threads=1` (seen with Rust 1.99.1 on Linux: the test's thread id is
  not the process id). Started as a test, the app ended at once and the first
  CI run failed (observed 2026-12-22, job 157971813297; inferred cause, not
  yet confirmed on a Mac).
- Windows and macOS were compile-checked here; the tests run in CI.
