---
name: create-deckly-plugin
description: Make a plugin for Deckly, the Rust desktop app for Stream Deck hardware, from nothing to a key the user can press. Use when the user asks for a Deckly plugin, a new Deckly action, or gives the Deckly repository link and says what a key should do.
---

# Create a Deckly plugin

The user says what a key should do; you do everything else. They may not be a
programmer: do not ask them to run commands, edit files or choose technical
options that have a sensible default.

A plugin is its own small Rust project. **Do not clone or build the Deckly
repository, and do not write the plugin inside it.** The tool `deckly-cli`
makes the project, and only the plugin is compiled; the user runs a ready-made
Deckly. The `AGENTS.md` at the root of the Deckly repository is for work on
Deckly itself and does not apply to plugins.

## 1. Know what to build

Ask only what you cannot choose yourself: usually nothing, at most one short
round of questions (which city, which account). Pick the name, layout and
other defaults, and make what may vary a setting on the key.

A plugin **cannot** yet ask Deckly to press hotkeys, type text or tell it the
active window. If the request needs that, say so before building, and offer
what works: Deckly has built-in Hotkey, Text, Open and Multi Action keys that
need no plugin. Do not work around it with `xdotool`, `/dev/uinput` or root
access.

## 2. Prepare the computer

Check first and install only what is missing. Say in one line what you are
installing.

1. **Rust 1.95 or newer**: `cargo --version`. If it is missing, install it
   for the user from <https://rustup.rs>:
   - Linux, macOS: `curl --proto '=https' --tlsv1.2 -sSf https://sh.rustup.rs | sh -s -- -y`,
     then `. "$HOME/.cargo/env"` in the shell you use.
   - Windows: `winget install --id Rustlang.Rustup -e`, then open a new shell.
   - Too old: `rustup update stable`.
2. **A linker**, which Rust needs. If a build says that `cc`, `link.exe` or
   the linker was not found: Linux needs the `gcc` package (`build-essential`
   on Debian and Ubuntu), macOS `xcode-select --install`, Windows the Visual
   Studio Build Tools with "Desktop development with C++". These need the
   user's password or a click, so tell the user what to do and wait.
3. **The plugin tool**: `cargo install deckly-cli --locked`. Run it even when
   the tool is installed: it updates an old one and does nothing otherwise.
4. **Check**: `deckly-cli doctor` lists what is ready and what to do about the
   rest. Version 0.0.2, which step 3 installs, does not have it
   ([what else is missing](https://deckly-app.github.io/Deckly/reference/cli-unreleased.html));
   then check `cargo --version` and `git --version` and go on.
5. **Deckly itself** is needed to press the key, not to build or test. If it
   is not installed, build the plugin first and point the user to
   <https://github.com/deckly-app/Deckly#install> at the end; its device rules
   need the user's password on Linux.

## 3. Make the project

In the folder where the user keeps projects (not inside another repository):

```sh
deckly-cli create "Weather" --yes --description "Shows the weather on a key."
```

`--yes` answers every question with its default, so it never waits for
input. This makes `./weather/`, builds it and links it into Deckly. The first
build can take minutes on a slow computer; give the command a long timeout. `deckly-cli help create`
lists the flags, such as `--example minimal`, `--author` and `--id`.

The plugin id must never change once people use the plugin.

## 4. Write it

1. Read the project's `AGENTS.md`, if there is one, and `src/main.rs`, a
   working example action with tests. Replace the example with the real one.
2. Read the SDK docs before using its API; do not guess from memory:
   <https://deckly-app.github.io/Deckly/llms.txt> is the index,
   <https://deckly-app.github.io/Deckly/llms-full.txt> everything in one file.
3. The rules that break plugins most often:
   - Never write to standard output (`println!`); it carries the protocol. Log
     with `eprintln!`.
   - Never block an event handler: network, files and waiting go on a thread.
   - No `unwrap` or `panic!` on outside data: log the error and call
     `key.show_alert()`.
   - What the user may change is a setting with a form; passwords and tokens
     are secret fields.
   - It must work on Windows, macOS and Linux (X11 and Wayland).
   - Keys are transparent, also for errors and results. Fill the background
     only when the colour says something or the user chose it.
   - What the user looks up by name (a city, a song, a channel) is a search
     field, `form.search`, never a text field with a list and a refresh button.
   - What all keys share (an address, an account, a home city) goes in the
     plugin-wide form. What only the user knows and the plugin cannot do
     without (a city, a password) is `.required()` with no default, never a
     made-up one such as London: Deckly then asks the user to set the plugin
     up. A plugin that works at once, such as dice, marks nothing.
     If the SDK in `Cargo.toml` does not have it yet, say so to the user.
   - Settings few people need go in a closed section, "Advanced".
4. Replace the icons in `assets/`. Take them from
   [Phosphor](https://phosphoricons.com/) (MIT; add its licence file), the set
   Deckly itself uses; draw your own only when it has nothing that fits, and
   then as clean as those. Two files each: for the action list plain white,
   Regular weight, no colours or dark edge, `viewBox` cropped to the drawing;
   for the key Bold or Fill with a thin dark edge, coloured only where the
   colour says something. One object, clear without the plugin's name. Render
   them at 14 and 32 pixels and look: muddy, tiny or uneven is not finished.
   Show the user two or three variants to choose from. No company logos. The
   rules for keys and icons:
   <https://deckly-app.github.io/Deckly/guide/look.html>.
5. Write tests with the SDK's test harness for what the action does.

## 5. Check and load it

In the project folder:

```sh
cargo fmt --all
cargo clippy --all-targets -- -D warnings
cargo test
deckly-cli validate
deckly-cli link
```

Fix what fails. `link` builds the plugin and (re)starts it in Deckly, then
exits; run it again after each change. **Do not run `deckly-cli dev` or
`deckly-cli log -f`** in a shell that waits for the command: they run until
stopped. `deckly-cli log` prints the plugin's log once.

**This skill ends with a plugin on the user's own computer.** Making it is no
permission to create a public repository, push a tag, release or submit
anything. Only if the user asks to publish it, follow
[publish-deckly-plugin](https://raw.githubusercontent.com/deckly-app/Deckly/main/skills/publish-deckly-plugin/SKILL.md),
which stops for their approval before each public step.

## 6. Hand it over

Tell the user, in their language and without jargon:

- what the plugin does, and anything it does not do;
- how to use it: in Deckly's editor, find **<plugin name>** in the action
  list, drag **<action name>** onto a key, and fill in the settings (name
  them);
- where the project folder is, since Deckly runs the plugin from there: it
  must not be deleted. To install it for good or share it, `deckly-cli pack`
  makes one `.decklyPlugin` file, which **Add File…** in the Plugins tab
  installs. A packed file works only on the system it was packed on, until
  files from several systems are merged;
- if they released it on GitHub: the README starts with the button **Download
  for Deckly**, which is ready in a comment there. **Install in Deckly** is only
  for a plugin that is in the Marketplace;
- what you checked and what you did not. You did not see the key on the
  device unless the user told you so.

If they report a problem, read `deckly-cli log` first.
