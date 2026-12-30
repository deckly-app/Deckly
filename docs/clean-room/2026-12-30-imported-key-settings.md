# Settings of imported keys

What the official app stores for Brightness, Switch Profile, Text, Website and
Open Application, and what Deckly makes of it: `official.rs`, `actions.rs`,
`web_request.rs`, `os/paste.rs`, `os/close.rs`. It completes the import side of
the [audit](2026-12-28-app-8-audit.md).

## Sources and method

2026-12-30, official app 8.x on Windows 10 22H2. All reading was read-only;
only field names, numbers and enum-like values were kept.

- **A. Profile files** of the owner (`ProfilesV3`, 109 manifests), for these
  action UUIDs only.
- **B. The settings descriptions** the app gives AI apps for its own actions
  (its MCP server's list of action types).
- **C. A test profile** made for this on the app's virtual deck, its files read
  after each change, and deleted afterwards. No action was run and no real
  device was touched.

## Observed

- `com.elgato.streamdeck.system.keybrightness`: `actionIdx`. B lists 0
  Increase, 1 Decrease, 2 Max, 3 High, 4 Medium, 5 Low, 6 Min. C stored
  `{"actionIdx":0}` for an untouched key and 4 for Medium. A had one key with
  `{}`.
- `com.elgato.streamdeck.profile.rotate`: `DeviceUUID`, `PageIndex`,
  `ProfileUUID`. An untouched key in C has an empty `ProfileUUID`, an empty
  `DeviceUUID` and `PageIndex` 1. In A (19 keys) `DeviceUUID` was always empty and
  `PageIndex` always 1; one key had no profile. B: an empty device means the
  device the key is on, and `PageIndex` is the page to show.
- `com.elgato.streamdeck.system.text`: `isTypingMode` true types, false pastes
  through the clipboard (B). A had both. `Hotkey` was "no key" in all.
- `com.elgato.streamdeck.system.website`: `openInBrowser` false sends a GET
  request in the background; true, the default, opens a browser. `browser` is
  the whole path of a browser, empty for the default one, and counts only when a
  browser opens. An address without a scheme is taken for `http://` (B). C
  stored `browser` with forward slashes, and `path` as it was typed.
- `com.elgato.streamdeck.system.openapp`: `bring_to_front`, and `long_press`
  with `none`, `quit` or `force_kill` (B). A new key in C has `true` and `quit`;
  all in A had them too.
- The official Timer is `com.elgato.streamdeck.system.timer` (A). Its settings
  were not looked at.

## Inferred

- `none` and `force_kill` are stored as B spells them. `quit` is, but the app
  refused to store the other two for the test key.
- An empty `ProfileUUID` is "Next Profile": B and the untouched key fit, but it
  was not pressed.
- A brightness key with `{}` increases, as the untouched key says.
- A missing `bring_to_front` or `long_press`, from an older app, means neither.
- KWin takes `Run("0_{<uuid>}", "")` for going to a window, since that is how it
  lists windows in a search ([Close action](2026-11-22-close-action.md)). Not run.

## Unknown

- The percentages of High, Medium, Low and Min, and the step of Increase and
  Decrease.
- Whether `PageIndex` counts from 1. Every key seen had 1.
- The order of "Next Profile", and whether it skips profiles of other models.
- How the official app restores the clipboard, and what its background request
  sends besides the address.

## Deckly's own choices

- Nothing is dropped without a word. What cannot come along is counted by
  `official::Lost`, and the import result lists it under "Key settings to
  check": a brightness level Deckly had to guess (75, 50, 25 and 5%), a certain
  page or device of Switch Profile, an unreadable profile or browser, a Text key
  that does not say how it enters its text or has a hotkey too, and an unknown
  long press. An unknown brightness choice keeps the key unchanged and unsupported.
- Next Profile (`next`) goes through the profiles for the same model in the order
  they are listed, and from the last to the first. Alone, a profile stays, which
  is no failure. A key without a profile and without `next` still fails, as
  before.
- A background request (`open`: `get`) runs on a thread of its own through the
  system's `curl`: http and https only, also after a redirect, at most 5
  redirects, 10 s to connect, 30 s in all, 8 at once, and at most 1 MiB of the
  answer, which is thrown away. An HTTP error fails the key. The address goes to
  curl through a pipe, not its command line, and no message repeats it.
- Pasting (`paste`) replaces the clipboard only after all of it was read. On
  Windows and macOS content that cannot be read whole, or over 64 MiB, is left
  alone and the text is typed. The focused program has 400 ms to read the text;
  one that is slower pastes the old content. What was copied meanwhile stays.
- With a long press set, an Open key opens when it is released, and quits after
  500 ms. A protected key only opens, since holding is a gesture of its own.
  In a Multi Action or Key Logic it only opens, too.
- Quit is Deckly's Close. Force quit ends the processes at once, on every system,
  without asking about unsaved work.
- An application that is not running is opened; one that is but refuses to come
  to the front fails the key instead of starting twice.

## Platforms

| | Windows | macOS | Linux X11 | Linux Wayland |
| --- | --- | --- | --- | --- |
| Paste | Ctrl+V, all memory formats and metafiles restored | Cmd+V, all items and types restored | Shift+Insert, clipboard and primary selection; offered again while Deckly runs | the same through wlr data control; GNOME has no such protocol, so the text is typed |
| Chosen browser | program with the address, or a packaged app | `open -a` | the program, or `gio launch` for a desktop entry | as X11 |
| Bring to front | `SetForegroundWindow` | the running app is opened again | `_NET_ACTIVE_WINDOW` | wlr foreign toplevel or KWin; elsewhere only XWayland windows, others are opened again |
| Quit, force quit | window close, `TerminateProcess` | `terminate`, `forceTerminate` | window close or `SIGTERM`, `SIGKILL` | as X11 |

GNOME offers clipboard access to a program without focus only through a portal
session that the user has to allow. Deckly does not use it yet.

## Checked

- By tests: every conversion (`official::tests`), the report
  (`transfer::tests::a_setting_that_did_not_come_along_is_named`), long press and
  Next Profile (`runtime::tests`), requests against a server on the same computer
  (`web_request::tests`), the save and restore order with a made-up clipboard
  (`os::paste::tests`), force quit of a test program on Windows.
- The owner's profiles converted read-only, by a temporary test: 8 profiles, no
  setting lost.
- The inspector rendered off screen on Windows.
- Not run: a paste into a real program on Windows, macOS or X11, a chosen
  browser, bringing a window to the front, and anything on macOS and Linux, which
  were type-checked only.
