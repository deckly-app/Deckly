# Drawing keys

A key can show four things, from simple to free-form:

| Use | When |
| --- | --- |
| **Title** | A word or two of text. |
| **Face** | A value with a label, a detail line, an icon or a progress bar. Deckly draws it in the user's style. Use this for most keys. |
| **Image** | A picture you make yourself: PNG, JPEG, SVG or raw pixels. |
| **State** | A key that is one of a few things, such as on or off. Users can give each state a picture and title of their own. |

A face can come from the action's `face` method, which the SDK asks after
every event. Everything else, and faces from another thread, are methods on
[`Key`](actions.md#what-a-key-can-do). Each update is sent only if it
differs from the last one for that key.

## Titles

```rust
# use deckly_sdk::prelude::*;
# #[derive(Default)] struct Clock;
# #[derive(Clone, Default, Serialize, Deserialize)] struct Empty {}
# impl Action for Clock {
#     const ID: &'static str = "time"; const NAME: &'static str = "Time";
#     type Settings = Empty;
fn key_appear(&mut self, key: &Key<Self>) {
    key.set_title("12:30");
}
# }
# fn main() {}
```

`clear_title` goes back to the title from the manifest. A title the user
typed in Deckly wins over the plugin's.

## Faces

A face is a description, not a picture: Deckly lays it out and draws it
with the key's title font and colour, so plugins look at home on every
user's deck. The icon, the value and the detail line stand together in the
middle of the key; the title's place is the user's choice.

```text
┌──────────────┐
│    [icon]    │  an image from the plugin folder
│    value     │  large text
│    detail    │  small line under the value
│    label     │  the title, where the user has titles
│ ▬▬▬▬▬▬▬───── │  progress bar, 0 to 1
└──────────────┘
```

Return the face from the action's `face` method. The SDK asks for it after
the key appears and after every event and tick, and sends it only when it
changed, so the method just turns the action's state into a face:

```rust
# use deckly_sdk::prelude::*;
# use std::time::Duration;
# #[derive(Clone, Default, Serialize, Deserialize)] struct Empty {}
#[derive(Default)]
struct Cpu {
    load: f32,
}

impl Action for Cpu {
    const ID: &'static str = "cpu";
    const NAME: &'static str = "CPU";
    type Settings = Empty;

    fn key_appear(&mut self, key: &Key<Self>) {
        key.every(Duration::from_secs(1));
    }

    fn tick(&mut self, _key: &Key<Self>) {
        self.load = 0.42; // read the real load here
    }

    fn face(&self, _key: &Key<Self>) -> Option<Face> {
        Some(
            Face::new()
                .label("CPU")
                .value(format!("{:.0}%", self.load * 100.0))
                .detail("8 cores")
                .progress(self.load)
                .accent(Color::rgb(0x4c, 0xc2, 0xff))
                .icon("assets/cpu.svg"),
        )
    }
}
# fn main() {}
```

`face` returns `None` by default, which leaves the key alone. A face made
on another thread goes out with `key.set_face(face)` instead (see
[Timers and threads](timers.md)); use one way or the other for a key,
because the next event asks `face` again.

Every part is optional. Builders on [`Face`]:

| Builder | Shows |
| --- | --- |
| `label(text)` | The key's title while the user has not typed one: the same place, size and font, and hidden with it. |
| `value(text)` | The large text. |
| `detail(text)` | A small line under the value. |
| `progress(f32)` | A bar along the bottom, from 0.0 to 1.0. |
| `icon(path)` | An image file inside the plugin folder (PNG, JPEG or SVG). |
| `color(Color)` | The text colour; the user's title colour if not set. |
| `background(Color)` | Fills the key and hides the wallpaper. Use it only when the colour [says something](look.md) or the user chose it. |
| `accent(Color)` | The progress bar's colour. |

Text is cut to 32 characters and shrunk to fit the key. A title on the key
(the user's or the plugin's) takes the label's place, and the user's own
picture wins over the face's background. `clear_face` goes back to the
plain key.

Colours are `Color::rgb(r, g, b)`, or parsed from `"#rrggbb"` with
`Color::try_from(String)`, which suits a colour from a
[form field](forms.md).

## Images

When a face is not enough, send an image:

```rust
# use deckly_sdk::prelude::*;
# #[derive(Default)] struct Art;
# #[derive(Clone, Default, Serialize, Deserialize)] struct Empty {}
# impl Action for Art {
#     const ID: &'static str = "show"; const NAME: &'static str = "Art";
#     type Settings = Empty;
fn key_appear(&mut self, key: &Key<Self>) {
    // Transparent around the circle, so the wallpaper shows.
    let svg = r##"<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 144 144">
        <circle cx="72" cy="72" r="60" fill="#e84855"/>
    </svg>"##;
    key.set_image(&Image::svg(svg.as_bytes().to_vec()));
}
# }
# fn main() {}
```

| Constructor | Bytes |
| --- | --- |
| `Image::png(bytes)` | A PNG file. |
| `Image::jpeg(bytes)` | A JPEG file. |
| `Image::svg(bytes)` | SVG text. |
| `Image::rgba(width, height, pixels)` | Raw pixels, four bytes each (red, green, blue, alpha), row by row. |

Deckly scales the image to each device's key size (72 pixels on a
Stream Deck MK.2, 120 on a Stream Deck +), so 144 × 144 looks sharp
everywhere. An image is at most 4 MiB, and a raw image at most 1024 pixels
on a side. `clear_image` goes back to the manifest's image.

Build an `Image` once and keep it, rather than encoding the same picture on
every update: the SDK compares images by their bytes and skips repeats, but
the encoding is your cost.

## States

Give an action states when its key is one of a few things: off or on,
stopped, recording or paused. Name them all, up to 16, and say which one the
key is in:

```rust
# use deckly_sdk::prelude::*;
# #[derive(Clone, Default, Serialize, Deserialize)] struct Empty {}
#[derive(Default)]
struct Record {
    running: bool,
    paused: bool,
}

impl Action for Record {
    const ID: &'static str = "record";
    const NAME: &'static str = "Record";
    type Settings = Empty;

    fn states() -> Vec<State> {
        vec![
            State::new("Stopped").icon("assets/record.svg"),
            State::new("Recording")
                .icon("assets/recording.svg")
                .background(Color::rgb(0xe5, 0x39, 0x35)),
            State::new("Paused").icon("assets/paused.svg"),
        ]
    }

    fn state(&self, _key: &Key<Self>) -> Option<u8> {
        Some(match (self.running, self.paused) {
            (false, _) => 0,
            (true, false) => 1,
            (true, true) => 2,
        })
    }

    fn key_down(&mut self, _key: &Key<Self>) {
        self.running = !self.running;
    }
}
# fn main() {}
```

The editor shows a dot for each state under the key's picture. There the
user can look at every state, not only the current one, and give each its own
picture and title. You get this for free, so use states rather than drawing
on and off yourself.

- `State::new` takes the name, which is the tip of the dot. Say what is true
  in the state, such as "Recording", not what a press does.
- `icon` is drawn as the icon of a face. A [face](#faces) you show gets the
  icon and `background` of its state where it has none of its own, so a face
  only needs what changes, such as the time.
- `title` is the title in that state, and `image` a picture for the whole key
  in place of an icon.
- `state` is asked after every event, like `face`. From elsewhere, such as
  another thread, use `key.set_state(1)`.

A picture from the user takes the place of the icon and the background.
Do not add, remove or reorder states after a release without need: profiles
remember the user's pictures by the number of the state.

## Feedback marks

`key.show_ok()` and `key.show_alert()` flash a short success or failure
mark on the key. Use `show_alert` when an action failed, such as when OBS
is not reachable, so the user sees it on the device.

[`Face`]: https://deckly-app.github.io/Deckly/api/deckly_sdk/struct.Face.html
