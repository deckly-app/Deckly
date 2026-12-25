# Move an existing plugin

You already share a plugin, and people have it on their keys. This page
brings it to the release workflow and the Marketplace without breaking those
keys.

## What must not change

| Keep | Because |
| --- | --- |
| The plugin ID | Keys and saved settings belong to it. With another ID it is another plugin |
| Every action's `ID` | A key names its action by it |
| The names of settings fields | Saved settings are read by name |

You may change the plugin's name, icons, texts and the way it works.

Do not make a new project with `create` and copy your code into it without
looking: it suggests a new ID. Keep the project you have, or give the old ID
with `--id`.

## Settings that people saved

- **Add** a field: nothing to do. Old keys get its default.
- **Rename** a field: rename it in Rust only, and keep the saved name.
- **Change what a field means**, or its type: add a new field instead. A
  saved value that does not fit is replaced by the default.

```rust
use deckly_sdk::prelude::*;
use deckly_sdk::testing::Harness;
use std::time::Duration;

#[derive(Clone, Default, Serialize, Deserialize)]
struct ClockSettings {
    /// Version 0.0.1 saved it as `tz`, so it stays `tz` there.
    #[serde(rename = "tz")]
    time_zone: String,
    /// New in 0.0.2.
    show_seconds: bool,
}

#[derive(Default)]
struct Clock;

impl Action for Clock {
    const ID: &'static str = "time";
    const NAME: &'static str = "Time";
    type Settings = ClockSettings;

    fn form(form: &mut Form) {
        form.text("tz", "Time zone");
        form.checkbox("show_seconds", "Show seconds");
    }

    fn face(&self, key: &Key<Self>) -> Option<Face> {
        Some(Face::new().label(key.settings().time_zone))
    }
}

# fn main() {
// In a test: a key as version 0.0.1 saved it.
let plugin = Plugin::new("com.example.clock", "Clock").action::<Clock>();
let mut deck = Harness::start(plugin);
deck.appear("key-1", Clock::ID, serde_json::json!({ "tz": "Europe/Oslo" }));
let face = deck.face("key-1", Duration::from_secs(5)).unwrap();
assert_eq!(face.label.as_deref(), Some("Europe/Oslo"));
# deck.finish().unwrap();
# }
```

Write such a test for every version that people have. Copy the settings from
a real key of that version.

## Steps

1. Go on from the version people have. If the last one was 0.3.1, the next is
   0.3.2, not 0.0.1.
2. In `Cargo.toml`, check `authors`, `license` and `description`. Add a licence file
   if there is none. Commit `Cargo.lock`.
3. Test old settings as above, then install the new file over the old one on
   your own computer and press your keys.
4. [Prepare a listing](listing.md). `marketplace init` changes nothing else in
   the project.
5. [Make a release](release.md). `deckly-cli release`
   ([not in 0.0.2](../reference/cli-unreleased.md)) replaces
   `.github/workflows/release.yml`. If you added steps of your own to that
   file, move them to another workflow first.
6. [Submit it](submit.md).

## People who installed your file by hand

Deckly cannot know that their copy came from you, so the Marketplace does not
replace it. Put this in your release notes:

1. Remove the plugin, **without** deleting its saved settings. The keys stay.
2. Install it from the Marketplace.
3. If the keys are without their settings, choose **Let This Copy Use the
   Keys' Settings**.
4. Enter passwords and the plugin's own global settings again. They are not
   passed from one copy to the other.

After that, updates come from the Marketplace. Who does nothing keeps the
old copy, and it goes on working.

## A Stream Deck plugin

A plugin written with the Stream Deck SDK keeps running in Deckly as it is;
see [Stream Deck plugins in Deckly](../stream-deck-plugins.md). The
Marketplace does not list it.

A version for the Marketplace is a new program in Rust. Treat it as a new
plugin with an ID of its own: Deckly does not convert the settings of the old
keys. Take over only code and pictures that you have the right to use.
