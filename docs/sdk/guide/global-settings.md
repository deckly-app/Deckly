# Global settings and secrets

**Global settings** belong to the whole plugin, not to one key: a server
address, an account, a password. Every key sees the same ones. The user
edits them in the plugin's own form. Deckly puts a button for it, such as
**OBS Settings**, over the settings of every key of the plugin, and a gear
next to the plugin in the Plugins tab.

## The plugin-wide form

Describe it on the `Plugin`, like an action's form:

```rust,no_run
use deckly_sdk::prelude::*;

#[derive(Clone, Serialize, Deserialize)]
struct ObsGlobals {
    address: String,
    password: String,
}

impl Default for ObsGlobals {
    fn default() -> Self {
        Self { address: "ws://localhost:4455".into(), password: String::new() }
    }
}

# #[derive(Default)] struct Scene;
# #[derive(Clone, Default, Serialize, Deserialize)] struct Empty {}
# impl Action for Scene { const ID: &'static str = "scene"; const NAME: &'static str = "Scene"; type Settings = Empty; }
fn main() -> deckly_sdk::Result<()> {
    Plugin::new("com.example.obs", "OBS")
        .action::<Scene>()
        .form(|form| {
            form.text("address", "Address").default("ws://localhost:4455");
            form.secret("password", "Password");
            form.button("test", "Test the connection");
        })
        .on_button(|button, globals| {
            if button == "test" {
                let g = globals.get::<ObsGlobals>();
                eprintln!("testing {}", g.address);
            }
        })
        .on_global_settings(|globals| {
            let g = globals.get::<ObsGlobals>();
            eprintln!("now using {}", g.address);
        })
        .run()
}
```

| On `Plugin` | Does |
| --- | --- |
| `form(\|form\| ...)` | Describes the plugin-wide form. |
| `on_button(\|button, globals\| ...)` | Answers a button of that form. |
| `on_choices(\|field, globals\| ...)` | Lists the options of a dynamic choice in that form. Runs on its own thread. |
| `on_search(\|field, query, globals\| ...)` | Finds the results of a search field in that form. Runs where `on_choices` does. |
| `on_global_settings(\|globals\| ...)` | Hears that the global settings changed, before the keys do. |
| `on_start(\|plugin\| ...)` | Runs once at the start; see [Shared state](shared-state.md). |

### What the plugin cannot do without

Decide this for every plugin: does it work right after it is installed?

- **It needs something only the user knows**, such as the city of a weather
  plugin or the password of OBS: mark that field `.required()` and give it no
  default. Do not make a value up. A weather plugin that starts with London
  looks set up and is wrong for almost everybody.
- **A default is right for most people**, such as the address
  `ws://localhost:4455` or degrees Celsius: use `.default(...)`, without
  `.required()`.
- **There is nothing to set up**, as with dice: mark nothing, and the user is
  never asked.

While a required field is empty, Deckly says on the plugin's keys and over their settings that
the plugin is not set up yet, names what is missing and offers **Set Up…**.
You write nothing for this. Your keys still have to show something short until
then, such as `No city`: a Deckly up to 0.0.7 does not ask.

### The same value for all keys

A key often uses the plugin's value, and now and then one of its own. Offer
that as a choice in the action's form, with `.shared` first:

```rust,ignore
fn form(form: &mut Form) {
    form.choice("connection", "Connection")
        .shared("inherit", &["address"])
        .option("own", "Another computer")
        .default("inherit");
    form.text("own_address", "Address")
        .visible_when("connection", "own");
}
```

`"address"` is the key of the field in the plugin-wide form. Deckly calls the
option **Same for all keys**, shows the plugin's value next to it, and a
**Change…** link that opens the plugin's settings. The key's settings hold
`"inherit"`; your code then reads the value from the global settings. When
the value can be in one of several fields, name them all, as in
`&["city", "coordinates"]`: the one the plugin-wide form shows counts. A
secret's value is never shown.

`.shared` needs an SDK and a `deckly-cli` newer than 0.0.3. A Deckly up to
0.0.7 shows the option without the value and the link.

## Reading and storing

Every handler can reach the global settings through `key.globals()`, which
returns a [`Globals`]:

```rust
# use deckly_sdk::prelude::*;
# #[derive(Clone, Default, Serialize, Deserialize)]
# struct ObsGlobals { address: String, password: String }
# #[derive(Default)] struct Scene;
# #[derive(Clone, Default, Serialize, Deserialize)] struct Empty {}
# impl Action for Scene {
#     const ID: &'static str = "scene"; const NAME: &'static str = "Scene";
#     type Settings = Empty;
fn key_down(&mut self, key: &Key<Self>) {
    let globals = key.globals();
    if !globals.is_loaded() {
        return; // Deckly has not sent them yet.
    }
    let obs = globals.get::<ObsGlobals>();
    eprintln!("switching scene on {}", obs.address);
}

fn global_settings_changed(&mut self, key: &Key<Self>) {
    // The address may have changed: redraw, reconnect.
    key.set_title(key.globals().get::<ObsGlobals>().address);
}
# }
# fn main() {}
```

| On `Globals` | Does |
| --- | --- |
| `get::<G>()` | The settings as your type, read over `G::default()`. |
| `set(&g)` | Stores new settings; they reach every key. |
| `update::<G>(\|g\| ...)` | Changes them in place and stores them. |
| `value()` | The raw JSON. |
| `is_loaded()` | Whether Deckly has sent them yet. |

The SDK asks Deckly for the global settings as soon as the plugin starts.
Until they arrive, `get` returns the defaults and `is_loaded()` is false;
when they arrive, `global_settings_changed` runs on every key.

The same rules as for key settings apply: they are read over `Default`, so
a missing or unfitting field keeps its default; a field for every field of
the form (or a `#[serde(flatten)]` map for the rest), a JSON
object of at most 64 KiB.

## Secrets

A `secret` field, in a key's form or in the plugin-wide form, is for
passwords and tokens:

```rust
# use deckly_sdk::prelude::*;
# fn main() {
# let mut form = Form::default();
form.secret("token", "API token")
    .placeholder("Not set")
    .help("Create one under Settings → API on the service's site.");
# }
```

- Deckly keeps the value in the system's secret store: Credential Manager
  on Windows, the Keychain on macOS, the Secret Service on Linux. Without
  one, it falls back to a file in its data folder, readable only by the
  user.
- Profiles and backups hold only a reference to the secret, never the
  value.
- The plugin sees a plain string in its settings, like any text field. If
  the secret cannot be read (a locked keyring), the string is empty.
- Storing settings that contain the secret, for example to clear it, works
  like any other field.
- Secrets and global settings belong to where your plugin came from. A copy
  from elsewhere (your development link next to an installed copy, for
  example) starts without them; see
  [Troubleshooting](troubleshooting.md).

Never write a secret to the log.

[`Globals`]: https://deckly-app.github.io/Deckly/api/deckly_sdk/struct.Globals.html
