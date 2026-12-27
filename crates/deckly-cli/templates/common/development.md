# Development

Plugin id: `%%id_text%%`. Written with the
[Deckly plugin SDK](https://deckly-app.github.io/Deckly/).

## Develop

```sh
deckly-cli dev
```

Builds the plugin, links it into the Deckly running on this computer and
restarts it there on every save. The plugin's log is printed as it grows.
In Deckly, find **%%name_text%%** in the action list and drag an action onto a key.
Ctrl+C stops; `deckly-cli unlink` removes the link.

## Test

```sh
cargo test
deckly-cli validate
```

`cargo test` runs the tests in `src/main.rs` against the SDK's test harness,
without Deckly or a device. `deckly-cli validate` checks the plugin folder
and starts the plugin once, as Deckly does.

## Pack

```sh
deckly-cli pack
```

Makes one `.decklyPlugin` file in `target/deckly` for this system. Install
it in Deckly with **Add File…** in the Plugins tab, or drop it on the
window (not on Linux with Wayland).

## Writing it with an AI agent

`AGENTS.md` tells coding agents how to write this plugin: for Windows,
macOS and Linux (X11 and Wayland) from the start, with the SDK's rules and
the checks to run. `CLAUDE.md` points to it. Edit it to add your own rules.

## Pictures

`deckly-cli screenshot` makes pictures of the keys for the README and the
Marketplace; `deckly-cli help screenshot` shows the file it needs.

## Release

`.github/workflows/check.yml` lints and tests the plugin on Linux, Windows
and macOS on every push. When you push a tag such as `v0.0.1`, the workflow in
`.github/workflows/release.yml` packs the plugin on Linux, Windows and macOS
and attaches one file for all of them to a GitHub release. **That is public.**

Read [Publish a plugin](https://deckly-app.github.io/Deckly/publish/overview.html)
first: what becomes public, versions, and the Deckly Marketplace. A plugin
that you keep for yourself needs none of it.
