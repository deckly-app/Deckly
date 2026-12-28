# Deckly TODO

Planned features, chosen by the project owner on 2026-11-02.

## First run

- [x] Find the official app on first start and offer a one-click import.
      Done: while Deckly holds nothing of the user's, a welcome window offers
      everything it found. "Import Everything…" in Preferences stays for later.

## Startup

- [x] Add a "Start in tray at login" option alongside "Open automatically at
      login". When enabled, Deckly starts in the system tray without opening
      the main window. Launching Deckly manually still opens the window.
      Done: Preferences > General > Startup. The login entry passes
      `--start-in-tray`; without a tray after 10 seconds the window opens.

## Updates

- [x] Fix overlapping text and buttons in the update banner. **Update Now**
      covers the installed version in the update message. Keep both version
      numbers readable and all controls visible when space is limited.
      Done: the banner fits its content; message and buttons share one row
      when they fit, otherwise the buttons go on their own row below.

## Profiles

- [x] Switch profiles automatically by the active window.
      Done: Preferences > Profiles lists the applications of a profile with
      their logos, and Preferences > General > Active Window turns it off. On
      Wayland it needs the wlr foreign toplevel protocol; tested on Hyprland.
- [x] Export a single profile, so people can share one without a full backup.
      Done: Preferences > Profiles > Export saves a `.decklyProfile`.
- [x] Lock the keys while the computer is locked, so Text and Hotkey cannot
      fire on the lock screen.
      Done: Preferences > General > Lock Screen, with Sleep or Standby Screen
      on the device while locked.

## Actions

- [x] Close
      Done: closes an application's windows as their close button would, or
      ends a program that has none. Official Close keys are imported. GNOME
      on Wayland lets Deckly close only XWayland windows; other programs get
      the request to end there. Force quit, which the official action has
      too, is not built.
- [ ] Hotkey Switch
- [x] Timer
      Done: System > Timer counts down on the key and in the editor, with
      pause, reset and built-in sounds or the user's own file. Exact official parity and import
      still need a sample from the original app.
- [ ] Play Audio
- [ ] Soundboard

## Plugins

- [x] Publish the SDK, protocol, draw and cli crates, then let Weather use the
      SDK from crates.io again.
      Done on 2026-12-27: SDK and CLI 0.0.3, protocol 0.0.2, draw 0.0.1.
- [x] A plugin's banner is cut at the top and bottom on its Marketplace page.
      Done: the page shows the whole banner, up to 320 points high.
- [x] Shorten and restyle the warning that another copy of a plugin may not
      use the saved settings. Chosen by the project owner on 2026-12-27.
      Done: the plugin's settings window asks one question instead, with
      **Allow** and **Not Now**; the details are under **More**.

## Input and editing

Chosen by the project owner on 2026-11-14.

- [x] Protect important keys from accidental presses.
      Done: the shield in the key form, or Protect… in a key's menu: Hold
      to run, Press twice, or a Confirm screen on the device (Yes, No,
      Back, optionally shuffled).
- [ ] Hold layer (Fn): holding one key temporarily shows another set of
      actions on the other keys, with their matching images and titles.
      Releasing it restores the previous set. Release, device disconnect and
      session lock must never leave the temporary layer stuck on.
- [x] Pin keys across profiles: pin a key to its position, then see the same
      action there when switching to another profile. A local action in that
      position overrides the pinned key for that profile without removing
      the pin from other profiles. Page/folder behavior and the scope across
      devices and models are not decided yet.
      Done: as in the official app, pins belong to one profile and show on
      every page and folder of it where the key is empty. Pin Action /
      Unpin Action in a key's menu, the pin chip left of the page numbers
      shows them all; a page's own key wins there
      (docs/clean-room/2026-11-22-pinned-actions.md).
- [ ] Select and edit multiple keys: Ctrl/Shift selection or a selection
      rectangle, shared appearance edits, copying or moving a block to
      another page, and clearing the selection. Each bulk edit is undoable
      as one operation.

## Key look

- [x] Key title fonts: font family, bold, italic, underline.
      Done: the title popup and Preferences > Style choose any installed
      family (type a letter to jump) with bold, italic and underline. A
      missing font draws in the default one; imports list missing fonts.
- [x] Fix the font menu. Its scrollbar stays visible when the list overflows,
      and typing moves to matching families anywhere in the list.
- [x] Animated keys: GIF.
      Done: GIF, animated WebP and APNG key images play with their own
      delays, within frame, size and rate limits; a broken file shows a
      warning on the key.
- [x] Animated keys: import a video through FFmpeg 7+ on PATH. Deckly saves
      up to ten seconds as a looping, silent APNG that plays without FFmpeg.
- [x] Offer video import without requiring a separate FFmpeg installation.
      Done: a "Turn on video import" window opens when FFmpeg 7+ is missing
      (and from Preferences > General > Video Import). It installs through
      apt, dnf, pacman, zypper (with `pkexec`), winget or Homebrew when the
      repository has FFmpeg 7+, copies the command, downloads a pinned LGPL
      FFmpeg-Builds build into Deckly's data folder (Windows and Linux), or
      uses a chosen `ffmpeg`. Sources and pin updates: [FFmpeg downloads](docs/ffmpeg-downloads.md).
      macOS has no pinned download yet.
- [x] Wallpaper across all keys.
      Done: the button beside the page strip spreads one picture over the
      keys of a page or folder, gaps included; drag and zoom to place it.
- [x] Keep wallpaper tiles aligned during a key press. The editor and device
      render the smaller action over the full-size tile. A custom picture
      with its own background shrinks as one layer.
- [x] Profile-wide wallpaper. Pages and folders inherit it, use their own
      image, or opt out. See the [clean-room notes](docs/clean-room/2026-11-05-key-appearance.md)
      for the behavior documented by Elgato and the remaining unknowns.

- [x] Global wallpaper in Preferences > Style: one picture for all profiles,
      pages and folders, like the global key style. Anything below can
      override it: a profile, a page or a folder uses its own image or opts
      out. The order becomes global, profile, page or folder, with the nearest
      setting winning.
      Done: Preferences > Style chooses, places and removes the global
      picture; the Wallpaper window's Profile tab follows it or turns it off.
      Backups carry it, profile exports do not. See the
      [clean-room notes](docs/clean-room/2026-11-07-global-wallpaper.md).
- [x] Style the feedback marks in Preferences > Style: the failure mark, the
      success check after an action ran, and the auto-exit from folders. Let
      people change or hide each one (icon, color, size, duration). Decide
      first whether a profile or a key may override them.
      Done: global only, no profile or key overrides. The Style tab hides each
      mark or picks its icon, colour, size and duration (the ring: colour and
      size), with previews and Reset. Backups carry them, profile exports do
      not. See the [clean-room notes](docs/clean-room/2026-11-07-feedback-marks.md).

## Plugin SDK

For Deckly only, in pure Rust, with its own protocol beside the Stream Deck one
(decided on 2026-11-11). Stream Deck SDK plugins keep running as they do. See
the [design draft](docs/plugin-sdk.md).

- [x] `deckly-plugin-protocol`: messages and framing shared by host and SDK.
- [x] Deckly plugins in the host: pipes instead of a WebSocket.
- [x] `deckly-sdk`: a Rust crate for writing plugins. Done: actions, typed
      settings, titles, states, faces, images, marks, a per-key timer,
      settings forms, typed global settings (`Globals`), plugin-wide shared
      state (`Shared<T>`, redrawn on change from any thread, `on_start` to
      start a listener), `--describe` and a test harness.
- [x] SDK docs for plugin authors: the book in `docs/sdk` (getting started,
      guides, reference), the API reference and `llms.txt`, published on
      GitHub Pages on a release tag (`cargo dev book`). Examples in it are tested.
- [x] A `deckly` CLI with an interactive `create` that writes a ready plugin
      crate, then `dev`, `validate` and `pack`; Getting started then starts
      from it.
      Done: `deckly-cli` (also `cargo deckly`) with `create`, `build`, `link`,
      `unlink`, `list`, `dev`, `validate`, `pack` and `log`.
- [x] Have `deckly-cli create` generate `AGENTS.md` and `CLAUDE.md` in every
      plugin template, with consistent instructions linked to the SDK docs.
      Cover plugin best practices: action lifecycle and settings, error
      handling, non-blocking work, protocol-safe logging and tests. Design
      plugins for Windows, Linux and macOS from the start: portable
      dependencies and paths, no assumptions about shells or system commands,
      isolated platform APIs with clear unsupported errors, and build/test
      checks on all three systems. Test that both files are generated for
      every template and keep their guidance in sync with the SDK.
      Done: `AGENTS.md` (CLAUDE.md imports it) in every project, and a
      `check.yml` workflow (fmt, clippy, tests on all three systems).
      `tests/agents.rs` checks the book pages and SDK calls it names.
- [x] Key faces: the plugin describes a key and Deckly draws it.
- [x] Deckly plugin packages (`.decklyPlugin` archives) through the install
      path; plain Deckly plugin folders install already.
      Done: Plugins tab > Add File… or dropping the file on the window.
- [ ] Faces in the editor without a device: like Stream Deck plugins, a
      Deckly plugin hears of a key only while a device shows it, so the
      editor alone shows the action's icon.
- [x] Declarative plugin settings: the plugin describes its fields and Deckly
      draws the form in egui, with no HTML or web view. One form per action in
      the key editor, one per plugin from the Plugins tab; dynamic choices and
      buttons answered by the plugin.
- [x] Plugin secrets in the system's secret store (Credential Manager, the
      Keychain, the Secret Service), with a private file as the fallback;
      never in a profile, an export or a backup. Only the Secret Service and
      the file were run; Windows and macOS are compile-checked only.
- [ ] Tell a Deckly plugin about settings that undo or redo changed; today
      it hears of them when the key appears again.
- [ ] Host services: a plugin asks Deckly for hotkeys, text, the active window
      and similar, so one plugin works on X11, Wayland, Windows and macOS.
- [ ] `deckly-cli publish`, once the marketplace registry exists. `create`,
      `dev`, `validate` and `pack` are done.
- [ ] First plugins: Timer, System stats, OBS.

## Marketplace

A static registry, with no server or accounts. Built together with the SDK
(decided on 2026-11-11), as its last step.

- [ ] Registry repository: one JSON file per plugin with version, release link,
      SHA-256 per system and license. Plugins are added by pull request and
      checked by CI; a signed index is published on GitHub Pages.
- [ ] Browse, search, install and update from the Plugins tab, using the
      existing install path.
- [x] `deckly://install/<id>` links: a README's "Install in Deckly" button leads
      to the plugin's web page, which opens it in Deckly. Install is pressed
      there, never by the link.
- [ ] Take files dropped on the window on Wayland. winit 0.30 does not, and
      compositors such as Hyprland tell only a program's first data device about
      them, which is the clipboard's (smithay-clipboard). So both have to come
      from one place, or from a newer winit.
- [ ] An install dialog showing the plugin's author and source. Plugins run with
      the user's rights, so "verified" means reviewed, not safe.
- [ ] Deckly's own plugins in Rust, so the catalog does not start empty: audio
      devices and mixer, microphone, OBS, Discord, now playing, timer, system
      stats, Home Assistant, soundboard.
- [ ] List only what the license or the author allows. Take nothing from
      Elgato's marketplace.

## Repositories and organization

Decided by the project owner on 2026-11-11. The steps are in the
[design draft](docs/plugin-sdk.md).

- [x] Where `deckly-sdk` lives: in this repository, next to the plugin host.
- [x] Create the GitHub organization `deckly-app` (the name `deckly` is taken).
- [ ] Publish Deckly's own plugins there, one repository per plugin.
- [x] Move Deckly into that organization, then change the repository path in
      the updater, the install scripts, the Homebrew formula, the AUR package
      and the Windows installer.

## Branches and releases

Decided on 2026-11-15: drop `dev` and keep only `main`.

- [x] CI: run on push to `main` and on pull requests only; remove `dev` from
      `ci.yml` and `docs.yml`.
- [x] Docs: publish the SDK book on a release tag (or by hand), not on every
      push to `main`, so the site never describes unreleased API. Pushes keep
      building it as a check.
- [ ] Separate tags: `v0.0.x` builds the app release, `sdk-v0.0.x` releases
      `deckly-sdk`, `deckly-plugin-protocol` and `deckly-cli`, so one does
      not trigger the other. Not decided yet.
- [x] Rewrite section 6 of `AGENTS.md`, `CONTRIBUTING.md` and
      `docs/releasing.md`: task branches merged into `main`; agents merge
      only after the owner approves.
- [x] Delete `dev` locally and on GitHub.

## Lower priority

- [ ] Conditions in Multi Actions: if window X is open, do Y.

### Translations

- [ ] Move the UI strings (about 270) out of the code.
- [ ] Add a language choice, and tell plugins the language instead of the fixed
      `en`.

## Undecided

- Local API and command-line control (`deckly press`, `deckly profile`), plus an
  MCP server.
- Several key combinations in a row on one Hotkey key (Ctrl+A, then Ctrl+C).
  The official profile stores four hotkey slots, but what they are for is
  unknown and its app shows one combination per key. Multi Action already
  does this (Hotkey, Delay, Hotkey), so think about it before building it.

## Not planned for now

- Virtual Deck.
