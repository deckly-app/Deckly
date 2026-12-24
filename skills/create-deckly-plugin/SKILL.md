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
   rest. If your version has no `doctor` command, go on without it.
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
4. Replace the icons in `assets/` with simple SVGs of your own that fit.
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

Only if the user requests a Marketplace listing, check
`deckly-cli help validate` for `--marketplace` (development builds). If available, run
`deckly-cli marketplace init` in the project. Preserve existing edits in
`marketplace/listing.json`. If init reports a damaged draft, help the user
repair it in place. Confirm declared access, costs, tested release targets
and image redistribution rights with the user. List only intended targets;
the development machine need not be one. Run
`deckly-cli validate --marketplace` and report errors, warnings and deferred
checks (including package coverage and final record size) separately.
Creating a plugin or preparing a listing does not authorize
creating a public repository, releasing or submitting it.

Only if the user asks to release the plugin on GitHub, check
`deckly-cli help release` (development builds; without it, the project's
README says how to release with a tag). Everything must be committed and `gh`
logged in by the user; never ask for a token. Run
`deckly-cli release patch --dry-run` and show the user the version, the
repository, and the files, history and e-mail addresses that become public.
A public repository and a release cannot be taken back. Ask about creating the
repository and about releasing separately, and pass `--approve-repository`
and `--approve-release` only for what the user approved after seeing that
preview. If it reports likely secrets, stop and tell the user which files;
do not work around it. Afterwards `deckly-cli release current` says whether
GitHub has finished. A release does not submit the plugin to the Marketplace.

Only if the user asks to submit the plugin to the Marketplace, check
`deckly-cli help publish` (development builds; the Marketplace may not be open
yet, and the command then says so). Making a plugin, preparing a listing or
approving a release never authorizes submitting it. The release must be
finished and its commit must contain the listing. Run
`deckly-cli publish --dry-run` and show the user the record, the images, the
GitHub account and where it goes: a public pull request that stays readable.
Pass `--approve-submission <version>` only after the user approved that
preview. If it says that the publisher is not confirmed, give the user the text
to send; do not open the issue yourself unless they ask. After an
interruption run the same command again; never push to the registry or open a
pull request there by hand.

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
- what you checked and what you did not. You did not see the key on the
  device unless the user told you so.

If they report a problem, read `deckly-cli log` first.
