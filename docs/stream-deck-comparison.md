# Deckly and the official app: what is missing and what to build next

Compared on 2026-12-28: Deckly `main` at `2dbcd71` (after 0.0.7), read from its
code, and the official app 8.0.0 on Windows with an MK.2, walked through by
hand. The evidence is in the
[audit](clean-room/2026-12-28-app-8-audit.md). The order below is a
proposal; the project owner decides.

## Proposed order

1. **Finish what is already written.** `feature/wallpaper-slideshow` is not in
   `main` and has a merge conflict. Timer and Close are merged.
2. **Stop losing settings on import.** Done on `fix/import-lost-settings`; what
   remains is below.
3. **Soundboard, Hotkey Switch and the richer System actions.** With Timer they
   close the gap in built-in actions for key-only devices.
4. **OBS plugin, then window control.** See the plugins below.
5. **Local control and MCP.** One interface for the CLI and AI apps.
6. **Editor comfort.** Duplicate a page, hide and order actions, export an
   action.

## Built-in actions

| Official action | Deckly | Gap |
| --- | --- | --- |
| Multi Action, Switch, Random, Key Logic, Delay | Yes | None seen |
| Create Folder, Previous, Next, Go to Page, Page Indicator | Yes | None seen |
| Switch Profile | Yes | No choice of a page or another device |
| Sleep | Yes | None seen |
| Brightness | Yes | None seen |
| Multimedia | Yes | None seen |
| Close | Partly | No force quit; more on `fix/finish-close-action` |
| Open | Yes | Deckly also takes commands, monitor and window state |
| Open Application | Yes, as Open | None seen |
| Website | Yes | None seen |
| Text | Yes | Its own hotkey besides the text is left out |
| Hotkey | Partly | No presets, no list of keys to pick from |
| Hotkey Switch | **No** | Whole action |
| Timer | Yes | Import from the official app |
| Play Audio, Stop Audio | **No** | Whole category |
| Toggle Virtual Stream Deck | **No** | Needs a virtual deck |
| Dial and Neo actions | **No** | Needs those devices |

## Settings lost on import

Brightness, Next Profile, pasted text, a website's browser or background
request, and an application's long press and "bring to front" are imported since
2026-12-30 ([evidence](clean-room/2026-12-30-imported-key-settings.md)). The
import result names every setting that cannot come along as it was.

- The brightness levels High, Medium, Low and Min become a percentage Deckly
  chose, since the official ones are not known.
- Switch Profile loses a certain page or device, which Deckly does not have.
- A Close key with force quit stays unsupported.
- Soundboard and Hotkey Switch keys have no action to become yet. Timer has
  one, and the official ID is known now, but not its settings.

## Editor

| Official 8.0 | Deckly | Worth adding |
| --- | --- | --- |
| Duplicate, copy and paste a page | No | **Yes**, cheap and used daily |
| Hide and reorder categories and actions | No | **Yes**, matters with many plugins |
| Move a key into a new folder, Multi Action or Key Logic | No, only create on an empty key | **Yes** |
| Export and import one action | No | Later; copy and paste covers most of it |
| Installable icon packs | No, one built-in library | Later |
| Previous Page key on a new page | No, new pages are empty | Small; decide by taste |
| Ideas: ready-made sets of keys | No | Later, as local templates without a server |
| Notification list | Passing messages only | Later |
| Select several keys | No, planned | Yes: the official app cannot do it either |

## Devices and services

| Official 8.0 | Deckly | Recommendation |
| --- | --- | --- |
| Virtual deck on the desktop | Not planned in `TODO.md` | Reconsider later: people without a device could try Deckly. Wayland does not let a window place itself, so it needs its own design. |
| Dials, touch strip, Neo sensors | No | Wait for hardware to test on |
| Phone as a deck | No | No: a separate app and a network protocol |
| Network Dock | No | No, unless someone has the device |
| Twitch, YouTube and Streamlabs accounts | No | No: leave accounts to plugins |
| Marketplace account and paid plugins | No | No |

## MCP for AI apps

The official app connects AI apps from a new Preferences tab. Its server offers
41 tools to read and edit profiles, but by default none that presses a key. It
also wants a task description with each session, stored for analytics.

Deckly should have this, with a smaller start:

1. A local control interface in the running app, open to the same user only: a
   named pipe on Windows, a Unix socket on Linux and macOS.
2. `deckly-cli` commands on top of it: list devices, profiles and pages, switch
   a profile, read and set a key.
3. `deckly-cli mcp`, the same operations as MCP over standard input and output.
   No HTTP server at first, so no open port.

Rules to settle before building:

- Off until turned on in Preferences.
- Reading, editing and pressing are three separate permissions. Pressing a key
  can run a command, so it is off by default and never passes a key's
  protection.
- Text settings can hold passwords. Do not return them without asking.
- Edits go through the editor's undo history.
- No telemetry.

`deckly-cli` may not depend on the app, so the messages need a crate of their
own or a place in an existing L1 crate. That is a decision for the owner.

## Plugins worth a Deckly version

Copies from the official marketplace are encrypted, and Deckly does not work
around that. A native version helps most where the plugin is encrypted and
used often. Build each from public documentation and visible behavior.

| Order | Plugin | Why |
| --- | --- | --- |
| 1 | **OBS**: scenes, sources, filters, audio, transitions, record, stream, statistics | Encrypted; public obs-websocket protocol; the same on every system |
| 2 | **Window mover and app launcher** | Encrypted; Deckly's Open action already has part of it. Needs separate work for X11, Wayland, Windows and macOS |
| 3 | **Streamer.bot** | Encrypted; public WebSocket API; one main action |
| 4 | **Twitch**: title, category, ads, chat modes, markers | Encrypted; public API, but needs sign-in and a registered client |
| 5 | **Home Assistant** | Encrypted; public API; planned already |
| 6 | **Audio devices**: switch output and input, volume per app | Not encrypted, but useful to everyone and different on each system |
| 7 | **System stats**: CPU, GPU, memory | Not encrypted; planned already; a good SDK example |
| Later | Discord | Encrypted; its local interface limits which apps may control voice |

Leave as they are: plugins that are not encrypted and already run in Deckly's
Stream Deck host, and those for one product or game. Try an unencrypted plugin
in Deckly before planning a replacement for it.

## Where Deckly already does more

- Linux.
- Keys that ask before they run: hold, press twice, or a confirm screen.
- Keys locked while the computer is locked.
- Wallpaper for all profiles, a profile, a page or a folder.
- An offline image creator; the official app opens a web page.
- More than one application per profile.
- An open plugin SDK in Rust, and a Marketplace without an account.

## Not checked

- What actions do when a key is pressed in 8.0, including Timer and Play Audio.
- The official app on macOS.
- Dials, touch strips, the Neo and the Pedal.
- Deckly itself was compared by its code, not run for this comparison.
