//! Turns profiles of the official Stream Deck app into Deckly profiles.
//!
//! The format is described in docs/clean-room/2026-10-31-official-profiles.md.
//! Everything read here comes from a file and is untrusted: fields of the
//! wrong type read as missing, and [`Profile::sanitize`] has the last word.
//! Plugin actions keep their UUID and settings, so they start working once
//! their plugin is installed. Official built-in actions without a Deckly
//! counterpart stay on their key the same way and are listed in the report,
//! and so is every setting of a translated action that could not come along.

use crate::actions::{self, LongPress, WebsiteMode};
use crate::os::{Hotkey, MediaKey};
use deckly_core::profile::{self, MAX_FOLDERS, MAX_GROUP_ACTIONS, MAX_PAGES, group_count};
use deckly_core::{
    ActionDelays, AutoExit, DeviceKind, DeviceModel, ELGATO_VENDOR_ID, KeyConfig, Page, Profile,
    TitleAlign, TitleStyle,
};
use serde_json::{Value, json};
use std::collections::{BTreeMap, HashSet};
use std::path::PathBuf;

/// The official app's own actions start with this.
pub const BUILT_IN: &str = "com.elgato.streamdeck.";
/// The key code Qt uses for "no key"; it fills unused hotkey slots.
const QT_NO_KEY: i64 = 0x01FF_FFFF;
/// Letters of the 5-bit alphabet of folder names; the name ends in `Z`.
const FOLDER_ALPHABET: &[u8; 32] = b"0123456789ABCDEFGHIJKLMNOPQRSTVW";

/// One official profile as found on disk or in an archive.
pub struct RawProfile {
    /// Lowercase UUID, from the `<uuid>.sdProfile` folder name.
    pub id: String,
    pub manifest: Value,
    /// Page manifests by lowercase page UUID.
    pub pages: BTreeMap<String, Value>,
}

pub struct Converted {
    pub profile: Profile,
    pub report: Report,
}

/// What the conversion could not carry over exactly.
#[derive(Default)]
pub struct Report {
    pub keys: usize,
    /// Official built-in action -> keys. Deckly has no such action yet.
    pub unsupported: BTreeMap<String, usize>,
    /// Plugin UUID -> its name and the keys using it.
    pub plugins: BTreeMap<String, (String, usize)>,
    /// Actions on dials and touch strips, which Deckly does not show.
    pub dials: usize,
    /// Hotkey keys with no Deckly name, or more than one hotkey in a row.
    pub hotkeys_changed: usize,
    /// Pictures a key names but the source does not hold.
    pub missing_images: usize,
    /// Font family -> keys whose title uses it.
    pub fonts: BTreeMap<String, usize>,
    /// Keys whose title sets an outline thickness. Deckly draws its own
    /// outline and keeps none.
    pub outlines: usize,
    /// Settings that did not come along, and the keys that had them.
    pub lost: BTreeMap<Lost, usize>,
}

/// A setting of a translated key that Deckly could not carry over as it was.
/// The key works without it, and the report says so.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub enum Lost {
    BrightnessLevel,
    ProfileName,
    ProfilePage,
    ProfileDevice,
    Browser,
    TextMode,
    TextHotkey,
    LongPress,
}

impl Lost {
    /// The kind of key, and what happened to it.
    pub fn words(self) -> (&'static str, &'static str) {
        match self {
            Self::BrightnessLevel => (
                "Brightness key",
                "set to High, Medium, Low or Minimum: the exact level is not known, so Deckly \
                 uses 75, 50, 25 or 5%.",
            ),
            Self::ProfileName => (
                "Switch Profile key",
                "without a readable profile: choose the profile again.",
            ),
            Self::ProfilePage => (
                "Switch Profile key",
                "for a certain page: Deckly opens the page the profile showed last.",
            ),
            Self::ProfileDevice => (
                "Switch Profile key",
                "for a certain device: in Deckly a key switches the device it is on.",
            ),
            Self::Browser => (
                "Website key",
                "without a readable browser: the default browser is used.",
            ),
            Self::TextMode => (
                "Text key",
                "without a choice between typing and pasting: the text is typed.",
            ),
            Self::TextHotkey => (
                "Text key",
                "with a hotkey besides the text: it was left out.",
            ),
            Self::LongPress => (
                "Open key",
                "with an unknown long press: holding the key does nothing now.",
            ),
        }
    }
}

/// The page or profile UUID a folder is named after: the plain UUID, or the
/// shorter form used inside `.streamDeckProfile` files.
pub fn folder_id(name: &str) -> Option<String> {
    if let Ok(id) = uuid::Uuid::parse_str(name) {
        return Some(id.hyphenated().to_string());
    }
    let text = name.strip_suffix('Z').filter(|t| t.len() == 26)?;
    let mut bits = 0u128;
    for (i, c) in text.bytes().enumerate() {
        let digit = FOLDER_ALPHABET.iter().position(|&a| a == c)? as u128;
        // 26 digits hold 130 bits; a UUID uses the first 128.
        bits = if i < 25 {
            bits << 5 | digit
        } else {
            bits << 3 | digit >> 2
        };
    }
    Some(uuid::Uuid::from_u128(bits).hyphenated().to_string())
}

/// Bytes between a key in the `Devices` setting and the text it holds.
const VARIANT_TYPE: usize = 4;

/// The data stream in the official app's `Devices` setting: Qt's `@Variant(`
/// form as UTF-16, one unit per byte of a stream with a map for each device.
fn devices_stream(value: &[u8]) -> Vec<u8> {
    value
        .as_chunks::<2>()
        .0
        .iter()
        .map(|[low, _]| *low)
        .collect()
}

/// A text as it stands in the stream, without its length.
fn stream_bytes(text: &str) -> Vec<u8> {
    text.encode_utf16().flat_map(u16::to_be_bytes).collect()
}

fn find(stream: &[u8], bytes: &[u8]) -> Option<usize> {
    stream.windows(bytes.len()).position(|w| w == bytes)
}

/// Profile ids in the order the official app lists them. `value` is its
/// `Devices` setting. After a device's sorting key come the value's type,
/// then the ids as one text.
pub fn profile_order(value: &[u8]) -> Vec<String> {
    let stream = devices_stream(value);
    let key = stream_bytes("ESDProfilesSorting");
    let mut seen = HashSet::new();
    let mut order = Vec::new();
    let mut rest = stream.as_slice();
    while let Some(at) = find(rest, &key) {
        rest = rest.get(at + key.len()..).unwrap_or_default();
        if let Some(ids) = rest.get(VARIANT_TYPE..).and_then(stream_text) {
            order.extend(
                ids.split(',')
                    .filter_map(folder_id)
                    .filter(|id| seen.insert(id.clone())),
            );
        }
    }
    order
}

/// A real device and the profile the official app keeps for it.
pub struct Preferred {
    pub serial: String,
    pub kind: DeviceKind,
    pub profile: String,
}

/// The profile of each real device, from the same `Devices` setting. A map
/// follows the device's id and holds the profile as `ESDProfilesPreferred`.
/// The id comes again as the value of `PreferredDevice`, behind the maps of
/// all real devices, so a device's first map counts.
pub fn preferred_profiles(value: &[u8]) -> Vec<Preferred> {
    const MAX_SERIAL_BYTES: usize = 64;
    let stream = devices_stream(value);
    let device = stream_bytes("@(1)[");
    let key = stream_bytes("ESDProfilesPreferred");
    let mut seen = HashSet::new();
    let mut found = Vec::new();
    let mut rest = stream.as_slice();
    while let Some(at) = find(rest, &device) {
        // The length of the id comes right before it.
        let id = at
            .checked_sub(4)
            .and_then(|start| rest.get(start..))
            .and_then(stream_text);
        rest = rest.get(at + device.len()..).unwrap_or_default();
        let map = find(rest, &device).map_or(Some(rest), |end| rest.get(..end));
        let profile = map
            .and_then(|map| map.get(find(map, &key)? + key.len() + VARIANT_TYPE..))
            .and_then(stream_text)
            .and_then(|text| folder_id(&text));
        let (Some(id), Some(profile)) = (id, profile) else {
            continue;
        };
        if let Some((kind, serial)) = device_from_id(&id)
            && !serial.is_empty()
            && serial.len() <= MAX_SERIAL_BYTES
            && seen.insert(serial.to_owned())
        {
            let serial = serial.to_owned();
            found.push(Preferred {
                serial,
                kind,
                profile,
            });
        }
    }
    found
}

/// A text in a Qt data stream: its length in bytes, then UTF-16 big-endian.
fn stream_text(stream: &[u8]) -> Option<String> {
    let (length, rest) = stream.split_first_chunk::<4>()?;
    let bytes = rest.get(..u32::from_be_bytes(*length) as usize)?;
    let units: Vec<u16> = bytes
        .as_chunks::<2>()
        .0
        .iter()
        .map(|unit| u16::from_be_bytes(*unit))
        .collect();
    Some(String::from_utf16_lossy(&units))
}

/// The model a product code in a manifest stands for.
pub fn model_kind(code: &str) -> Option<DeviceKind> {
    Some(match code {
        "20GAA9901" | "20GAA9902" => DeviceKind::OriginalV2,
        "20GBA9901" => DeviceKind::Mk2,
        "20GAT9901" => DeviceKind::Xl,
        "20GAT9902" => DeviceKind::XlV2,
        "20GAI9901" => DeviceKind::Mini,
        "20GAI9902" => DeviceKind::MiniV2,
        "20GBJ9901" => DeviceKind::Neo,
        "20GBD9901" => DeviceKind::Plus,
        "20GBX9901" => DeviceKind::PlusXl,
        _ => return None,
    })
}

/// A real device's id reads `@(1)[vendor/product/serial]`, which names the
/// exact model; files for any device of a kind have a UUID or nothing.
fn device_from_id(id: &str) -> Option<(DeviceKind, &str)> {
    let inner = id.split_once('[')?.1.strip_suffix(']')?;
    let mut parts = inner.split('/');
    let vendor: u16 = parts.next()?.parse().ok()?;
    let product: u16 = parts.next()?.parse().ok()?;
    let model = (vendor == ELGATO_VENDOR_ID)
        .then(|| DeviceModel::from_product_id(product))
        .flatten()?;
    Some((model.kind, parts.next().unwrap_or_default()))
}

fn text<'a>(v: &'a Value, field: &str) -> &'a str {
    v.get(field).and_then(Value::as_str).unwrap_or("")
}

fn list<'a>(v: &'a Value, field: &str) -> &'a [Value] {
    v.get(field)
        .and_then(Value::as_array)
        .map_or(&[], Vec::as_slice)
}

fn number(v: &Value, field: &str) -> Option<i64> {
    let value = v.get(field)?;
    value
        .as_i64()
        .or_else(|| value.as_str().and_then(|s| s.trim().parse().ok()))
}

/// Converts a profile. `image` is asked for each picture, with the page and
/// the path written on the key, and returns where Deckly will keep it.
pub fn convert(
    raw: &RawProfile,
    image: &mut dyn FnMut(&str, &str) -> Option<PathBuf>,
) -> Result<Converted, String> {
    let device = raw.manifest.get("Device").unwrap_or(&Value::Null);
    let code = text(device, "Model");
    let kind = device_from_id(text(device, "UUID"))
        .map(|(kind, _)| kind)
        .or_else(|| model_kind(code))
        .ok_or_else(|| format!("device model \"{code}\" is not supported"))?;
    let page_list = raw.manifest.get("Pages").unwrap_or(&Value::Null);
    let mut listed: Vec<String> = list(page_list, "Pages")
        .iter()
        .filter_map(Value::as_str)
        .filter_map(folder_id)
        .filter(|id| raw.pages.contains_key(id))
        .take(MAX_PAGES)
        .collect();
    if listed.is_empty() {
        listed.extend(
            ["Current", "Default"]
                .iter()
                .filter_map(|f| folder_id(text(page_list, f)))
                .find(|id| raw.pages.contains_key(id)),
        );
    }

    let mut run = Run {
        model: DeviceModel::of(kind),
        image,
        report: Report::default(),
    };
    let mut pages = Vec::new();
    let mut waiting = Vec::new();
    for id in &listed {
        if let Some(page) = raw.pages.get(id) {
            let page = run.page(id, page);
            waiting.extend(folder_targets(&page));
            pages.push(page);
        }
    }
    // Folders are pages no list names; only those a key leads to are kept.
    let mut folders = Vec::new();
    let mut seen: HashSet<String> = listed.iter().cloned().collect();
    while let Some(id) = waiting.pop() {
        if folders.len() >= MAX_FOLDERS {
            break;
        }
        if !seen.insert(id.clone()) {
            continue;
        }
        if let Some(page) = raw.pages.get(&id) {
            let page = run.page(&id, page);
            waiting.extend(folder_targets(&page));
            folders.push(page);
        }
    }

    let name = text(&raw.manifest, "Name").trim();
    let mut profile = Profile {
        version: profile::FORMAT_VERSION,
        id: raw.id.clone(),
        name: if name.is_empty() {
            "Imported Profile".to_owned()
        } else {
            name.chars().take(profile::MAX_TITLE_CHARS).collect()
        },
        device: kind,
        wallpaper: None,
        wallpaper_disabled: false,
        pages,
        folders,
        // Where the official format keeps pinned actions is not known yet.
        pinned: None,
        applications: Vec::new(),
    };
    profile.sanitize();
    Ok(Converted {
        profile,
        report: run.report,
    })
}

fn folder_targets(page: &Page) -> Vec<String> {
    page.keys
        .values()
        .filter_map(KeyConfig::folder)
        .map(str::to_owned)
        .collect()
}

/// The conversion of one profile.
struct Run<'a> {
    model: &'static DeviceModel,
    image: &'a mut dyn FnMut(&str, &str) -> Option<PathBuf>,
    report: Report,
}

impl Run<'_> {
    fn page(&mut self, id: &str, source: &Value) -> Page {
        let picture = text(source, "Icon");
        let mut page = Page {
            id: id.to_owned(),
            name: text(source, "Name").to_owned(),
            icon: (!picture.is_empty())
                .then(|| (self.image)(id, picture))
                .flatten(),
            wallpaper: None,
            wallpaper_disabled: false,
            keys: BTreeMap::new(),
        };
        for controller in list(source, "Controllers") {
            let Some(actions) = controller.get("Actions").and_then(Value::as_object) else {
                continue;
            };
            if !matches!(text(controller, "Type"), "" | "Keypad") {
                self.report.dials += actions.len();
                continue;
            }
            for (position, action) in actions {
                if let Some(index) = self.key_index(position) {
                    self.report.keys += 1;
                    page.keys.insert(index, self.key(action, id, false));
                }
            }
        }
        page
    }

    /// Positions read `column,row`.
    fn key_index(&self, position: &str) -> Option<u8> {
        let (column, row) = position.split_once(',')?;
        let (column, row): (u8, u8) = (column.parse().ok()?, row.parse().ok()?);
        (column < self.model.columns && row < self.model.rows)
            .then(|| row * self.model.columns + column)
    }

    fn key(&mut self, source: &Value, page: &str, in_group: bool) -> KeyConfig {
        let empty = json!({});
        let settings = source.get("Settings").filter(|s| s.is_object());
        let settings = settings.unwrap_or(&empty);
        let (action, settings) = self.action(text(source, "UUID"), settings);
        let mut key = KeyConfig::new(action, settings);
        key.auto_exit = source.get("AutoExit").and_then(auto_exit);
        if !in_group {
            self.fill_groups(&mut key, source, page);
        }
        self.appearance(&mut key, source, page);
        self.note_plugin(&key, source);
        if key.action == actions::MULTI_ACTION_SWITCH {
            let side = number(source, "State").unwrap_or(0);
            actions::set_switch_side(&mut key, usize::from(side == 1));
        }
        if let Some(delays) = source.get("MultiActionDelays") {
            let time = |field| number(delays, field).and_then(|n| u32::try_from(n).ok());
            if let (Some(press), Some(next)) = (time("Delay1"), time("Delay2")) {
                let delays = ActionDelays { press, next };
                key.delays = (delays != ActionDelays::default()).then_some(delays);
            }
        }
        if list(source, "States").len() > 1 {
            key.desired_state = number(source, "OverrideState").and_then(|n| u8::try_from(n).ok());
        }
        key
    }

    /// Multi Actions hold lists of actions under `Actions`; Key Logic holds
    /// one action per press there.
    fn fill_groups(&mut self, key: &mut KeyConfig, source: &Value, page: &str) {
        let lists = group_count(&key.action);
        if lists == 0 {
            return;
        }
        for (i, item) in list(source, "Actions").iter().enumerate() {
            let slot = i.min(lists - 1);
            let members: &[Value] = if item.get("UUID").is_some() {
                std::slice::from_ref(item)
            } else {
                list(item, "Actions")
            };
            for member in members.iter().take(MAX_GROUP_ACTIONS) {
                let member = self.key(member, page, true);
                if let Some(group) = key.groups.get_mut(slot) {
                    group.push(member);
                }
            }
        }
    }

    /// Titles and pictures that differ between the states of a plugin's key
    /// stay with their state. Else the current state's are used, or those of
    /// the first state that has any.
    fn appearance(&mut self, key: &mut KeyConfig, source: &Value, page: &str) {
        let states = list(source, "States");
        let current = number(source, "State")
            .and_then(|n| usize::try_from(n).ok())
            .and_then(|n| states.get(n));
        let pick = |field: &str| {
            current
                .map(|s| text(s, field))
                .filter(|v| !v.is_empty())
                .or_else(|| {
                    states
                        .iter()
                        .map(|s| text(s, field))
                        .find(|v| !v.is_empty())
                })
                .unwrap_or("")
        };
        key.title = pick("Title").to_owned();
        let picture = pick("Image");
        if !picture.is_empty() {
            key.image = (self.image)(page, picture);
            if key.image.is_none() {
                self.report.missing_images += 1;
            }
        }
        let styled = current
            .filter(|s| s.get("FontSize").is_some())
            .or_else(|| states.iter().find(|s| s.get("FontSize").is_some()));
        key.title_style = styled.map(title_style);
        if let Some(style) = &key.title_style
            && !style.font.trim().is_empty()
        {
            *self
                .report
                .fonts
                .entry(style.font.trim().to_owned())
                .or_default() += 1;
        }
        if styled.is_some_and(|s| s.get("OutlineThickness").is_some()) {
            self.report.outlines += 1;
        }
        // Deckly's own actions have one state.
        if states.len() < 2 || actions::find(&key.action).is_some() {
            return;
        }
        let values = |field: &str| {
            states
                .iter()
                .map(|s| text(s, field))
                .collect::<HashSet<_>>()
        };
        if values("Image").len() > 1 {
            for (i, state) in states.iter().enumerate() {
                let picture = text(state, "Image");
                let image = match picture {
                    "" => None,
                    picture => (self.image)(page, picture),
                };
                // The one picked above was counted there.
                if !picture.is_empty() && image.is_none() && picture != pick("Image") {
                    self.report.missing_images += 1;
                }
                key.set_image(i, states.len(), image);
            }
        }
        if values("Title").iter().filter(|t| !t.is_empty()).count() > 1 {
            key.unlink_titles(states.len());
            for (i, state) in states.iter().enumerate() {
                let (title, style) = key.title_mut(i);
                text(state, "Title").clone_into(title);
                if state.get("FontSize").is_some() {
                    *style = Some(title_style(state));
                }
            }
        }
    }

    fn note_plugin(&mut self, key: &KeyConfig, source: &Value) {
        if key.action.starts_with("com.deckly.") || key.action.starts_with(BUILT_IN) {
            return;
        }
        let plugin = source.get("Plugin").unwrap_or(&Value::Null);
        let id = match text(plugin, "UUID") {
            "" => key.action.clone(),
            id => id.to_owned(),
        };
        let entry = self.report.plugins.entry(id).or_default();
        if entry.0.is_empty() {
            text(plugin, "Name").clone_into(&mut entry.0);
        }
        entry.1 += 1;
    }

    /// The Deckly action and settings for an official action.
    fn action(&mut self, uuid: &str, s: &Value) -> (String, Value) {
        let (action, settings) = match uuid {
            "com.elgato.streamdeck.multiactions.routine" => (actions::MULTI_ACTION, json!({})),
            "com.elgato.streamdeck.multiactions.routine2" => {
                (actions::MULTI_ACTION_SWITCH, json!({}))
            }
            "com.elgato.streamdeck.multiactions.random" => (actions::RANDOM_ACTION, json!({})),
            "com.elgato.streamdeck.keys.logic" => (actions::KEY_LOGIC, json!({})),
            "com.elgato.streamdeck.multiactions.delay" => (
                actions::DELAY,
                json!({ "delay": number(s, "delay").unwrap_or(1000) }),
            ),
            "com.elgato.streamdeck.profile.openchild" => {
                let id = folder_id(text(s, "ProfileUUID")).unwrap_or_default();
                (actions::CREATE_FOLDER, json!({ "folder": id }))
            }
            "com.elgato.streamdeck.profile.backtoparent" => (actions::PARENT_FOLDER, json!({})),
            "com.elgato.streamdeck.profile.rotate" => {
                (actions::SWITCH_PROFILE, self.switch_profile(s))
            }
            "com.elgato.streamdeck.page.previous" => (actions::PREVIOUS_PAGE, json!({})),
            "com.elgato.streamdeck.page.next" => (actions::NEXT_PAGE, json!({})),
            "com.elgato.streamdeck.page.goto" => (
                actions::GO_TO_PAGE,
                json!({ "page": number(s, "PageIndex").unwrap_or(1) }),
            ),
            "com.elgato.streamdeck.page.indicator" | "com.elgato.streamdeck.system.pagination" => {
                (actions::PAGE_INDICATOR, json!({}))
            }
            "com.elgato.streamdeck.system.hotkey" => (actions::HOTKEY, self.hotkey(s)),
            "com.elgato.streamdeck.system.open" => {
                (actions::OPEN, json!({ "path": text(s, "path") }))
            }
            "com.elgato.streamdeck.system.openapp" => (actions::OPEN, self.open_app(s)),
            // Deckly only asks politely; a key that forces stays as it is
            // rather than doing less than it says.
            "com.elgato.streamdeck.system.close" if !actions::bool_setting(s, "forceQuit") => {
                (actions::CLOSE, json!({ "app": text(s, "path") }))
            }
            "com.elgato.streamdeck.system.website" => (actions::WEBSITE, self.website(s)),
            "com.elgato.streamdeck.system.text" => (actions::TEXT, self.text(s)),
            "com.elgato.streamdeck.system.keybrightness" => match self.brightness(s) {
                Some(settings) => (actions::BRIGHTNESS, settings),
                None => return self.unsupported(uuid, s),
            },
            "com.elgato.streamdeck.system.sleep" => (actions::SLEEP, json!({})),
            "com.elgato.streamdeck.system.multimedia" => match media_key(s) {
                Some(media) => (actions::MULTIMEDIA, json!({ "media": media.id() })),
                None => return self.unsupported(uuid, s),
            },
            other if other.starts_with(BUILT_IN) => return self.unsupported(uuid, s),
            other => return (other.to_owned(), s.clone()),
        };
        (action.to_owned(), settings)
    }

    fn lose(&mut self, what: Lost) {
        *self.report.lost.entry(what).or_default() += 1;
    }

    /// `actionIdx` follows the official list: Increase, Decrease, Max, High,
    /// Medium, Low, Min. A key nobody changed may lack it and increases.
    fn brightness(&mut self, s: &Value) -> Option<Value> {
        let (mode, value) = match s.get("actionIdx") {
            None => ("up", 10),
            Some(index) => match index.as_i64()? {
                0 => ("up", 10),
                1 => ("down", 10),
                2 => ("set", 100),
                level @ 3..=6 => {
                    self.lose(Lost::BrightnessLevel);
                    let percent = match level {
                        3 => 75,
                        4 => 50,
                        5 => 25,
                        // Keys at 0 are dark and cannot be read.
                        _ => 5,
                    };
                    ("set", percent)
                }
                _ => return None,
            },
        };
        Some(json!({ "mode": mode, "value": value }))
    }

    /// Without a profile the key goes to the next one.
    fn switch_profile(&mut self, s: &Value) -> Value {
        if !text(s, "DeviceUUID").is_empty() {
            self.lose(Lost::ProfileDevice);
        }
        let name = text(s, "ProfileUUID");
        if name.is_empty() {
            return json!({ "profile": "", "next": true });
        }
        if number(s, "PageIndex").is_some_and(|page| page > 1) {
            self.lose(Lost::ProfilePage);
        }
        let id = folder_id(name).unwrap_or_else(|| {
            self.lose(Lost::ProfileName);
            String::new()
        });
        json!({ "profile": id })
    }

    fn website(&mut self, s: &Value) -> Value {
        let mut settings = json!({ "url": web_address(s) });
        // The browser counts only when a browser opens the address.
        if s.get("openInBrowser").and_then(Value::as_bool) == Some(false) {
            actions::set_setting(&mut settings, "open", json!(WebsiteMode::Request.id()));
            return settings;
        }
        let browser = text(s, "browser").trim();
        if is_whole_path(browser) {
            actions::set_setting(&mut settings, "open", json!(WebsiteMode::Browser.id()));
            actions::set_setting(&mut settings, "browser", json!(browser));
        } else if !browser.is_empty() {
            self.lose(Lost::Browser);
        }
        settings
    }

    fn text(&mut self, s: &Value) -> Value {
        let typed = s.get("isTypingMode").and_then(Value::as_bool);
        let content = text(s, "pastedText");
        // A key nobody set up yet has no fields, and nothing to lose.
        if typed.is_none() && !content.is_empty() {
            self.lose(Lost::TextMode);
        }
        let hotkey = s.get("Hotkey").unwrap_or(&Value::Null);
        if number(hotkey, "QTKeyCode").unwrap_or(QT_NO_KEY) != QT_NO_KEY {
            self.lose(Lost::TextHotkey);
        }
        let mut settings = json!({
            "text": content,
            "enter": actions::bool_setting(s, "isSendingEnter"),
        });
        if typed == Some(false) {
            actions::set_setting(&mut settings, "paste", json!(true));
        }
        settings
    }

    /// Open Application stores a program, its arguments and two choices.
    fn open_app(&mut self, s: &Value) -> Value {
        let program = match text(s, "exec") {
            "" => text(s, "bundle_path"),
            exec => exec,
        };
        let args = text(s, "args").trim();
        let quoted = if program.contains(char::is_whitespace) {
            format!("\"{program}\"")
        } else {
            program.to_owned()
        };
        let path = if args.is_empty() {
            quoted
        } else {
            format!("{quoted} {args}")
        };
        let mut settings = json!({ "path": path });
        if actions::bool_setting(s, "bring_to_front") {
            actions::set_setting(&mut settings, "front", json!(true));
        }
        let press = match text(s, "long_press") {
            "" | "none" => LongPress::Nothing,
            "quit" => LongPress::Quit,
            "force_kill" => LongPress::ForceQuit,
            _ => {
                self.lose(Lost::LongPress);
                LongPress::Nothing
            }
        };
        if press != LongPress::Nothing {
            actions::set_setting(&mut settings, "long_press", json!(press.id()));
        }
        settings
    }

    fn unsupported(&mut self, uuid: &str, settings: &Value) -> (String, Value) {
        *self.report.unsupported.entry(uuid.to_owned()).or_default() += 1;
        (uuid.to_owned(), settings.clone())
    }

    /// A key holds up to four hotkeys in a row, unused ones blank. Deckly
    /// presses one combination per action.
    fn hotkey(&mut self, s: &Value) -> Value {
        let keys: Vec<&Value> = list(s, "Hotkeys")
            .iter()
            .filter(|h| number(h, "QTKeyCode").unwrap_or(QT_NO_KEY) != QT_NO_KEY)
            .collect();
        let mut settings = json!({});
        if let Some(first) = keys.first() {
            let key = key_name(first);
            if key.is_none() || keys.len() > 1 {
                self.report.hotkeys_changed += 1;
            }
            let flag = |field| actions::bool_setting(first, field);
            actions::set_hotkey(
                &mut settings,
                &Hotkey {
                    ctrl: flag("KeyCtrl"),
                    shift: flag("KeyShift"),
                    alt: flag("KeyOption"),
                    meta: flag("KeyCmd"),
                    key: key.unwrap_or_default(),
                },
            );
        }
        settings
    }
}

/// This belongs to the action itself, outside plugin-specific `Settings`.
fn auto_exit(source: &Value) -> Option<AutoExit> {
    let enabled = source.get("Enabled")?.as_bool()?;
    let delay = source
        .get("Delay")
        .and_then(Value::as_u64)
        .unwrap_or(u64::from(AutoExit::default().delay))
        .min(u64::from(AutoExit::MAX_DELAY)) as u8;
    Some(AutoExit { enabled, delay })
}

fn title_style(state: &Value) -> TitleStyle {
    let mut style = TitleStyle::default();
    if let Some(size) = number(state, "FontSize").and_then(|n| u8::try_from(n).ok()) {
        style.size = size;
    }
    if let Some(show) = state.get("ShowTitle").and_then(Value::as_bool) {
        style.show = show;
    }
    if let Some(color) = hex_color(text(state, "TitleColor")) {
        style.color = color;
    }
    style.align = match text(state, "TitleAlignment") {
        "top" => TitleAlign::Top,
        "middle" => TitleAlign::Middle,
        _ => TitleAlign::Bottom,
    };
    style.font = text(state, "FontFamily").to_owned();
    // `Regular`, `Bold`, `Italic` or `Bold Italic`; empty keeps the default.
    let font_style = text(state, "FontStyle").to_lowercase();
    if !font_style.trim().is_empty() {
        style.bold = font_style.contains("bold");
        style.italic = font_style.contains("italic");
    }
    if let Some(underline) = state.get("FontUnderline").and_then(Value::as_bool) {
        style.underline = underline;
    }
    style.sanitize();
    style
}

fn hex_color(text: &str) -> Option<[u8; 3]> {
    let digits = text.strip_prefix('#')?;
    if digits.len() != 6 || !digits.is_ascii() {
        return None;
    }
    let part = |at| u8::from_str_radix(digits.get(at..at + 2)?, 16).ok();
    Some([part(0)?, part(2)?, part(4)?])
}

/// Whether this is a whole path on Windows or macOS, where the official app
/// runs, and so names a program without a guess.
fn is_whole_path(text: &str) -> bool {
    let drive =
        matches!(text.as_bytes(), [d, b':', b'\\' | b'/', _, ..] if d.is_ascii_alphabetic());
    drive || (text.starts_with('/') && text.len() > 1)
}

/// The official app takes an address without a scheme for `http://`.
fn web_address(s: &Value) -> String {
    let url = text(s, "path").trim();
    if url.is_empty() || url.contains("://") {
        url.to_owned()
    } else {
        format!("http://{url}")
    }
}

/// `actionIdx` follows the order of the official list and defaults to
/// Play / Pause. Later entries are display and keyboard brightness controls.
fn media_key(s: &Value) -> Option<MediaKey> {
    const ORDER: [MediaKey; 7] = [
        MediaKey::Previous,
        MediaKey::PlayPause,
        MediaKey::Next,
        MediaKey::Stop,
        MediaKey::Mute,
        MediaKey::VolumeUp,
        MediaKey::VolumeDown,
    ];
    let index = usize::try_from(number(s, "actionIdx").unwrap_or(1)).ok()?;
    ORDER.get(index).copied()
}

/// The name Deckly gives a recorded key. Key codes are Qt's public values;
/// the Windows key code covers letters typed on other keyboard layouts.
fn key_name(hotkey: &Value) -> Option<String> {
    let code = number(hotkey, "QTKeyCode")?;
    qt_key_name(code).or_else(|| {
        let vk = number(hotkey, "VKeyCode")?;
        matches!(vk, 0x30..=0x39 | 0x41..=0x5A)
            .then(|| u8::try_from(vk).ok().map(|c| char::from(c).to_string()))
            .flatten()
    })
}

fn qt_key_name(code: i64) -> Option<String> {
    const F1: i64 = 0x0100_0030;
    if let Ok(c) = u8::try_from(code)
        && (c.is_ascii_uppercase() || c.is_ascii_digit())
    {
        return Some(char::from(c).to_string());
    }
    if (F1..F1 + 24).contains(&code) {
        return Some(format!("F{}", code - F1 + 1));
    }
    let name = match code {
        0x20 => "Space",
        0x27 => "Quote",
        0x2B => "Plus",
        0x2C => "Comma",
        0x2D => "Minus",
        0x2E => "Period",
        0x2F => "Slash",
        0x3B => "Semicolon",
        0x3D => "Equals",
        0x5B => "OpenBracket",
        0x5C => "Backslash",
        0x5D => "CloseBracket",
        0x60 => "Backtick",
        0x0100_0000 => "Escape",
        0x0100_0001 => "Tab",
        0x0100_0003 => "Backspace",
        0x0100_0004 | 0x0100_0005 => "Enter",
        0x0100_0006 => "Insert",
        0x0100_0007 => "Delete",
        0x0100_0010 => "Home",
        0x0100_0011 => "End",
        0x0100_0012 => "Left",
        0x0100_0013 => "Up",
        0x0100_0014 => "Right",
        0x0100_0015 => "Down",
        0x0100_0016 => "PageUp",
        0x0100_0017 => "PageDown",
        _ => return None,
    };
    Some(name.to_owned())
}

/// A profile's name, for messages about it.
pub fn name_of(manifest: &Value) -> &str {
    text(manifest, "Name")
}

/// Parses a manifest; an error names no content of the file.
pub fn parse(bytes: &[u8]) -> Result<Value, String> {
    let bytes = bytes.strip_prefix(b"\xEF\xBB\xBF").unwrap_or(bytes);
    let value: Value = serde_json::from_slice(bytes).map_err(|e| e.to_string())?;
    value
        .is_object()
        .then_some(value)
        .ok_or_else(|| "not an object".to_owned())
}

#[cfg(test)]
mod tests {
    use super::*;

    const PROFILE: &str = "11111111-1111-4111-8111-111111111111";
    const PAGE_A: &str = "aaaaaaaa-aaaa-4aaa-8aaa-aaaaaaaaaaaa";
    const PAGE_B: &str = "bbbbbbbb-bbbb-4bbb-8bbb-bbbbbbbbbbbb";
    const FOLDER: &str = "cccccccc-cccc-4ccc-8ccc-cccccccccccc";
    const EMPTY: &str = "dddddddd-dddd-4ddd-8ddd-dddddddddddd";

    fn raw(actions_a: Value) -> RawProfile {
        let keypad =
            |actions: Value| json!({"Controllers": [{"Type": "Keypad", "Actions": actions}]});
        RawProfile {
            id: PROFILE.to_owned(),
            manifest: json!({
                "Device": {"Model": "20GBA9901", "UUID": "@(1)[4057/128/SERIAL]"},
                "Name": "Stream",
                "Pages": {"Current": PAGE_A, "Default": EMPTY, "Pages": [PAGE_A, PAGE_B]},
            }),
            pages: BTreeMap::from([
                (PAGE_A.to_owned(), keypad(actions_a)),
                (PAGE_B.to_owned(), keypad(json!({}))),
                (
                    FOLDER.to_owned(),
                    keypad(json!({
                        "0,0": {"UUID": "com.elgato.streamdeck.profile.backtoparent"},
                        "4,2": {"UUID": "com.example.plugin.action", "Settings": {"a": 1},
                                "Plugin": {"UUID": "com.example.plugin", "Name": "Example"}},
                    })),
                ),
                (
                    EMPTY.to_owned(),
                    json!({"Controllers": [{"Type": "Keypad", "Actions": null}]}),
                ),
            ]),
        }
    }

    fn run(actions: Value) -> Converted {
        convert(&raw(actions), &mut |page, path| {
            (path != "Images/missing.png").then(|| format!("{page}/{path}").into())
        })
        .unwrap()
    }

    fn one(action: Value) -> KeyConfig {
        run(json!({ "0,0": action })).profile.pages[0].keys[&0].clone()
    }

    #[test]
    fn folder_names_decode_to_uuids() {
        // A pair seen inside a profile file of the official app.
        assert_eq!(
            folder_id("5HSEH1BMVL7QF42H7OFTOW7MQ8Z").as_deref(),
            Some("2c78e885-76f5-4fa7-9051-3e1fdc7cf6d2")
        );
        assert_eq!(
            folder_id("86AAFEB9-0DB7-4BFE-B73E-BBEED57EDABF").as_deref(),
            Some("86aafeb9-0db7-4bfe-b73e-bbeed57edabf")
        );
        assert_eq!(folder_id("../evil"), None);
        assert_eq!(folder_id("UUUUUUUUUUUUUUUUUUUUUUUUUUZ"), None);
        assert_eq!(folder_id(""), None);
    }

    #[test]
    fn the_device_id_wins_over_the_model_code() {
        let mut profile = raw(json!({}));
        profile.manifest["Device"] = json!({"Model": "20GAA9902", "UUID": "@(1)[4057/128/S]"});
        let c = convert(&profile, &mut |_, _| None).unwrap();
        assert_eq!(c.profile.device, DeviceKind::Mk2);
        profile.manifest["Device"] = json!({"Model": "20GBJ9901", "UUID": "some-uuid"});
        let c = convert(&profile, &mut |_, _| None).unwrap();
        assert_eq!(c.profile.device, DeviceKind::Neo);
        profile.manifest["Device"] = json!({"Model": "AI Stream Deck", "UUID": "x"});
        assert!(convert(&profile, &mut |_, _| None).is_err());
    }

    /// `Devices` as the registry holds it, with these sorting texts in it.
    fn devices_setting(sortings: &[&str]) -> Vec<u8> {
        let text = |s: &str| {
            let bytes: Vec<u8> = s.encode_utf16().flat_map(u16::to_be_bytes).collect();
            [(bytes.len() as u32).to_be_bytes().to_vec(), bytes].concat()
        };
        let mut stream = b"@Variant(\0\0\0\x08".to_vec();
        for sorting in sortings {
            stream.extend(text("ESDProfilesPreferred"));
            stream.extend([0, 0, 0, 10]);
            stream.extend(text(PAGE_A));
            stream.extend(text("ESDProfilesSorting"));
            stream.extend([0, 0, 0, 10]);
            stream.extend(text(sorting));
        }
        stream.into_iter().flat_map(|b| [b, 0]).collect()
    }

    #[test]
    fn the_profile_order_is_read_for_every_device() {
        let one = "b9433aac-8ce9-47ad-aa83-9bce812883f0";
        let two = "E5A67A77-94C9-40B8-A913-0399E1C9E40A";
        let three = "10b1491f-6147-4d97-b782-3eb82311afe6";
        let value = devices_setting(&[&format!("{one},{two},nonsense"), &format!("{three},{one}")]);
        assert_eq!(
            profile_order(&value),
            [one, &two.to_lowercase(), three].map(str::to_owned)
        );
    }

    #[test]
    fn a_damaged_devices_setting_gives_no_order() {
        assert!(profile_order(b"").is_empty());
        let mut value = devices_setting(&["b9433aac-8ce9-47ad-aa83-9bce812883f0"]);
        // Cut inside the ids, past the length that announces them.
        value.truncate(value.len() - 20);
        assert!(profile_order(&value).is_empty());
    }

    #[test]
    fn each_real_device_keeps_its_profile() {
        let one = "b9433aac-8ce9-47ad-aa83-9bce812883f0";
        let two = "e5a67a77-94c9-40b8-a913-0399e1c9e40a";
        let virtual_deck = "10b1491f-6147-4d97-b782-3eb82311afe6";
        let text = |s: &str| {
            let bytes = stream_bytes(s);
            [(bytes.len() as u32).to_be_bytes().to_vec(), bytes].concat()
        };
        let preferred = |id: &str| {
            let variant = [0, 0, 0, 10];
            [
                text("ESDProfilesPreferred"),
                variant.to_vec(),
                text(id),
                vec![0; 8],
            ]
            .concat()
        };
        let stream = [
            text("@(0)[]"),
            preferred(one),
            text("@(1)[4057/128/SERIALONE]"),
            preferred(one),
            // A model Deckly does not know, and a device with no profile.
            text("@(1)[4057/1/SERIALOLD]"),
            preferred(one),
            text("@(1)[4057/128/NOPROFILE]"),
            text("@(1)[4057/108/SERIALTWO]"),
            preferred(two),
            // The value of `PreferredDevice`, then a virtual device.
            text("PreferredDevice"),
            text("@(1)[4057/128/SERIALONE]"),
            text("a96f2ce6-92b8-4281-aa07-8853f2df5c40"),
            preferred(virtual_deck),
        ]
        .concat();
        let value: Vec<u8> = stream.into_iter().flat_map(|b| [b, 0]).collect();
        let found = preferred_profiles(&value);
        let found: Vec<_> = found
            .iter()
            .map(|p| (p.serial.as_str(), p.kind, p.profile.as_str()))
            .collect();
        assert_eq!(
            found,
            [
                ("SERIALONE", DeviceKind::Mk2, one),
                ("SERIALTWO", DeviceKind::Xl, two)
            ]
        );
    }

    #[test]
    fn a_damaged_devices_setting_keeps_no_profile() {
        assert!(preferred_profiles(b"").is_empty());
        assert!(preferred_profiles(&devices_setting(&["x"])).is_empty());
    }

    #[test]
    fn pages_keep_their_name_and_icon() {
        let mut profile = raw(json!({}));
        let page = profile.pages.get_mut(PAGE_A).unwrap();
        page["Name"] = json!("Scenes");
        page["Icon"] = json!("Images/ICON.svg");
        let mut asked = Vec::new();
        let mut image = |page: &str, picture: &str| {
            asked.push((page.to_owned(), picture.to_owned()));
            Some(PathBuf::from("kept.svg"))
        };
        let c = convert(&profile, &mut image).unwrap();
        assert_eq!(c.profile.pages[0].name, "Scenes");
        assert_eq!(c.profile.pages[0].icon, Some(PathBuf::from("kept.svg")));
        assert_eq!(asked, [(PAGE_A.to_owned(), "Images/ICON.svg".to_owned())]);
        // Pages without them stay as they are.
        assert_eq!(c.profile.pages[1].name, "");
        assert_eq!(c.profile.pages[1].icon, None);
    }

    #[test]
    fn pages_and_folders_become_pages_and_folders() {
        let c = run(json!({
            "4,2": {"UUID": "com.elgato.streamdeck.profile.openchild",
                    "Settings": {"ProfileUUID": FOLDER.to_uppercase()},
                    "States": [{"Title": "More"}]},
            "9,9": {"UUID": "com.example.off.the.grid"},
        }));
        let p = &c.profile;
        assert_eq!(p.id, PROFILE);
        assert_eq!(p.name, "Stream");
        assert_eq!(p.device, DeviceKind::Mk2);
        assert_eq!(p.pages.len(), 2);
        assert_eq!(p.pages[0].id, PAGE_A);
        let key = &p.pages[0].keys[&14];
        assert_eq!(key.action, actions::CREATE_FOLDER);
        assert_eq!(key.title, "More");
        assert_eq!(key.folder(), Some(FOLDER));
        let folder = p.folder(FOLDER).unwrap();
        assert_eq!(folder.keys[&0].action, actions::PARENT_FOLDER);
        assert_eq!(folder.keys[&14].action, "com.example.plugin.action");
        assert_eq!(folder.keys[&14].settings, json!({"a": 1}));
        // The empty default page leads nowhere and is left out.
        assert_eq!(p.folders.len(), 1);
        assert_eq!(
            c.report.plugins["com.example.plugin"],
            ("Example".into(), 1)
        );
    }

    #[test]
    fn folder_exit_and_action_overrides_are_imported_and_survive_saving() {
        let mut raw = raw(json!({
            "0,0": {"UUID": "com.elgato.streamdeck.profile.openchild",
                "Settings": {"ProfileUUID": FOLDER}}
        }));
        let actions = &mut raw.pages.get_mut(FOLDER).unwrap()["Controllers"][0]["Actions"];
        actions["0,0"]["AutoExit"] = json!({"Enabled": true, "Delay": 3});
        actions["4,2"]["AutoExit"] = json!({"Enabled": false, "Delay": 10});
        let converted = convert(&raw, &mut |_, _| None).unwrap();
        let folder = converted.profile.folder(FOLDER).unwrap();
        assert_eq!(
            folder.keys[&0].auto_exit,
            Some(AutoExit {
                enabled: true,
                delay: 3
            })
        );
        assert_eq!(
            folder.keys[&14].auto_exit,
            Some(AutoExit {
                enabled: false,
                delay: 10
            })
        );
        assert_eq!(folder.keys[&14].settings, json!({"a": 1}));
        assert_eq!(
            Profile::from_json(&converted.profile.to_json().unwrap()).unwrap(),
            converted.profile
        );
    }

    #[test]
    fn auto_exit_import_keeps_zero_and_bounds_excessive_delays() {
        for delay in [0, 1, 2, 3, 5, 10, 60, 255, u64::MAX] {
            let key = one(json!({"UUID": "com.example.plugin.action",
                "AutoExit": {"Enabled": true, "Delay": delay},
                "Settings": {"AutoExit": {"Enabled": false, "Delay": 50}}}));
            assert_eq!(
                key.auto_exit,
                Some(AutoExit {
                    enabled: true,
                    delay: delay.min(u64::from(AutoExit::MAX_DELAY)) as u8,
                })
            );
            assert_eq!(key.settings["AutoExit"]["Enabled"], false);
        }
    }

    #[test]
    fn absent_or_malformed_auto_exit_does_not_enable_exit() {
        let legacy = one(json!({"UUID": "com.elgato.streamdeck.profile.backtoparent"}));
        assert_eq!(legacy.auto_exit, None);
        for value in [
            Value::Null,
            json!(true),
            json!([]),
            json!({}),
            json!({"Enabled": "true", "Delay": 3}),
            json!({"Delay": 3}),
        ] {
            let key = one(json!({"UUID": "com.example.plugin.action", "AutoExit": value}));
            assert_eq!(key.auto_exit, None);
        }
        for delay in [Value::Null, json!(-1), json!("3"), json!(2.5), json!({})] {
            let key = one(json!({"UUID": "com.example.plugin.action",
                "AutoExit": {"Enabled": false, "Delay": delay}}));
            assert_eq!(key.auto_exit, Some(AutoExit::default()));
        }
        let key = one(json!({"UUID": "com.example.plugin.action",
            "AutoExit": {"Enabled": false, "Delay": 5}}));
        assert_eq!(
            key.auto_exit,
            Some(AutoExit {
                enabled: false,
                delay: 5
            })
        );
        let key = one(json!({"UUID": "com.example.plugin.action", "AutoExit": {"Enabled": true}}));
        assert_eq!(
            key.auto_exit,
            Some(AutoExit {
                enabled: true,
                delay: 1
            })
        );
    }

    #[test]
    fn folder_cycles_do_not_hang() {
        let mut profile = raw(json!({
            "0,0": {"UUID": "com.elgato.streamdeck.profile.openchild",
                    "Settings": {"ProfileUUID": FOLDER}}}));
        profile.pages.insert(
            FOLDER.to_owned(),
            json!({"Controllers": [{"Actions": {"1,0": {
                "UUID": "com.elgato.streamdeck.profile.openchild",
                "Settings": {"ProfileUUID": FOLDER}}}}]}),
        );
        let c = convert(&profile, &mut |_, _| None).unwrap();
        assert!(c.profile.folder(FOLDER).is_some());
    }

    #[test]
    fn system_actions_are_translated() {
        let key = one(
            json!({"UUID": "com.elgato.streamdeck.system.hotkey", "Settings": {
            "Hotkeys": [
                {"KeyCtrl": true, "KeyShift": true, "KeyOption": true, "KeyCmd": false,
                 "QTKeyCode": 88, "VKeyCode": 88},
                {"QTKeyCode": QT_NO_KEY, "VKeyCode": -1}]}}),
        );
        assert_eq!(key.action, actions::HOTKEY);
        let hotkey = actions::hotkey_setting(&key.settings);
        assert!(hotkey.ctrl && hotkey.shift && hotkey.alt && !hotkey.meta);
        assert_eq!(hotkey.key, "X");

        let key = one(
            json!({"UUID": "com.elgato.streamdeck.system.hotkey", "Settings": {
            "Hotkeys": [{"QTKeyCode": 0x0100_003E, "VKeyCode": -1}]}}),
        );
        assert_eq!(actions::hotkey_setting(&key.settings).key, "F15");

        let key = one(json!({"UUID": "com.elgato.streamdeck.system.website",
            "Settings": {"path": "example.com/a", "openInBrowser": true}}));
        assert_eq!(
            actions::str_setting(&key.settings, "url"),
            "http://example.com/a"
        );

        let key = one(json!({"UUID": "com.elgato.streamdeck.system.text",
            "Settings": {"pastedText": "hi", "isSendingEnter": true}}));
        assert_eq!(key.settings, json!({"text": "hi", "enter": true}));

        let key = one(json!({"UUID": "com.elgato.streamdeck.system.open",
            "Settings": {"path": "\"C:\\a b\\c.exe\" -x"}}));
        assert_eq!(
            actions::str_setting(&key.settings, "path"),
            "\"C:\\a b\\c.exe\" -x"
        );

        let key = one(json!({"UUID": "com.elgato.streamdeck.system.openapp",
            "Settings": {"exec": "C:/Program Files/a.exe", "args": "--go"}}));
        assert_eq!(key.action, actions::OPEN);
        assert_eq!(
            actions::str_setting(&key.settings, "path"),
            "\"C:/Program Files/a.exe\" --go"
        );

        let key = one(json!({"UUID": "com.elgato.streamdeck.page.goto",
            "Settings": {"PageIndex": 2}}));
        assert_eq!(key.settings, json!({"page": 2}));

        let key = one(json!({"UUID": "com.elgato.streamdeck.profile.rotate",
            "Settings": {"ProfileUUID": PROFILE.to_uppercase(), "PageIndex": 1}}));
        assert_eq!(actions::str_setting(&key.settings, "profile"), PROFILE);
    }

    /// One key's action, its settings and what the report says was lost.
    fn import(uuid: &str, settings: Value) -> (String, Value, Vec<Lost>) {
        let c = run(json!({ "0,0": {"UUID": uuid, "Settings": settings} }));
        let key = c.profile.pages[0].keys[&0].clone();
        assert!(c.report.lost.values().all(|n| *n == 1));
        (
            key.action,
            key.settings,
            c.report.lost.into_keys().collect(),
        )
    }

    #[test]
    fn brightness_keys_follow_the_official_list() {
        let import = |s| import("com.elgato.streamdeck.system.keybrightness", s);
        let level = [Lost::BrightnessLevel];
        for (settings, mode, value, lost) in [
            (json!({}), "up", 10, &[][..]),
            (json!({"actionIdx": 0}), "up", 10, &[]),
            (json!({"actionIdx": 1}), "down", 10, &[]),
            (json!({"actionIdx": 2}), "set", 100, &[]),
            (json!({"actionIdx": 3}), "set", 75, &level),
            (json!({"actionIdx": 4}), "set", 50, &level),
            (json!({"actionIdx": 5}), "set", 25, &level),
            (json!({"actionIdx": 6}), "set", 5, &level),
        ] {
            let (action, converted, reported) = import(settings.clone());
            assert_eq!(action, actions::BRIGHTNESS, "{settings}");
            assert_eq!(converted, json!({"mode": mode, "value": value}));
            assert_eq!(reported, lost, "{settings}");
            // Deckly can run it as it is.
            assert!(actions::run(&KeyConfig::new(actions::BRIGHTNESS, converted)).is_ok());
        }
        for unknown in [json!({"actionIdx": 7}), json!({"actionIdx": "x"})] {
            let (action, kept, _) = import(unknown.clone());
            assert_eq!(action, "com.elgato.streamdeck.system.keybrightness");
            assert_eq!(kept, unknown);
        }
    }

    #[test]
    fn next_profile_is_told_from_a_named_profile() {
        let import = |device: &str, page: i32, profile: &str| {
            let settings = json!({"DeviceUUID": device, "PageIndex": page, "ProfileUUID": profile});
            let (action, settings, lost) = import("com.elgato.streamdeck.profile.rotate", settings);
            assert_eq!(action, actions::SWITCH_PROFILE);
            (settings, lost)
        };
        let next = json!({"profile": "", "next": true});
        assert_eq!(import("", 1, ""), (next.clone(), vec![]));
        assert_eq!(
            import("@(1)[1/2/3]", 1, ""),
            (next, vec![Lost::ProfileDevice])
        );
        assert_eq!(
            import("", 1, PROFILE),
            (json!({"profile": PROFILE}), vec![])
        );
        assert_eq!(
            import("", 3, PROFILE),
            (json!({"profile": PROFILE}), vec![Lost::ProfilePage])
        );
        // Not taken for Next Profile: that would switch to a wrong one.
        assert_eq!(
            import("", 1, "?"),
            (json!({"profile": ""}), vec![Lost::ProfileName])
        );
    }

    #[test]
    fn a_website_keeps_its_browser_or_its_background_request() {
        let import = |browser: &str, open: bool| {
            let settings =
                json!({"browser": browser, "openInBrowser": open, "path": "example.com"});
            let (_, settings, lost) = import("com.elgato.streamdeck.system.website", settings);
            (settings, lost)
        };
        let url = "http://example.com";
        assert_eq!(import("", true), (json!({"url": url}), vec![]));
        for browser in ["C:/Windows/notepad.exe", "/Applications/Firefox.app"] {
            assert_eq!(
                import(browser, true),
                (
                    json!({"url": url, "open": "browser", "browser": browser}),
                    vec![]
                )
            );
            // The official app ignores the browser for a background request.
            assert_eq!(
                import(browser, false),
                (json!({"url": url, "open": "get"}), vec![])
            );
        }
        assert_eq!(
            import("firefox", true),
            (json!({"url": url}), vec![Lost::Browser])
        );
    }

    #[test]
    fn text_keeps_whether_it_is_typed_or_pasted() {
        let import = |typing: Value, key: i64| {
            let settings = json!({
                "Hotkey": {"KeyModifiers": 0, "QTKeyCode": key, "VKeyCode": -1},
                "isSendingEnter": true, "isTypingMode": typing, "pastedText": "test"});
            let (_, settings, lost) = import("com.elgato.streamdeck.system.text", settings);
            (settings, lost)
        };
        let typed = json!({"text": "test", "enter": true});
        let pasted = json!({"text": "test", "enter": true, "paste": true});
        assert_eq!(import(json!(true), QT_NO_KEY), (typed.clone(), vec![]));
        assert_eq!(import(json!(false), QT_NO_KEY), (pasted.clone(), vec![]));
        assert_eq!(
            import(Value::Null, QT_NO_KEY),
            (typed, vec![Lost::TextMode])
        );
        assert_eq!(import(json!(false), 88), (pasted, vec![Lost::TextHotkey]));
    }

    #[test]
    fn an_application_keeps_its_long_press_and_comes_to_the_front() {
        let import = |settings: Value| {
            let (_, settings, lost) = import("com.elgato.streamdeck.system.openapp", settings);
            (settings, lost)
        };
        let app =
            |press: &str| json!({"exec": "C:/a.exe", "bring_to_front": true, "long_press": press});
        let front = json!({"path": "C:/a.exe", "front": true});
        assert_eq!(import(app("none")), (front.clone(), vec![]));
        assert_eq!(import(app("other")), (front, vec![Lost::LongPress]));
        for (official, ours) in [("quit", "quit"), ("force_kill", "force_quit")] {
            assert_eq!(
                import(app(official)),
                (
                    json!({"path": "C:/a.exe", "front": true, "long_press": ours}),
                    vec![]
                )
            );
        }
        assert_eq!(
            import(json!({"exec": "C:/a.exe", "bring_to_front": false})),
            (json!({"path": "C:/a.exe"}), vec![])
        );
    }

    #[test]
    fn media_keys_follow_the_official_order() {
        let media = |settings| {
            let key = one(json!({"UUID": "com.elgato.streamdeck.system.multimedia",
                "Settings": settings}));
            (key.action.clone(), actions::media_setting(&key.settings))
        };
        assert_eq!(
            media(json!({})),
            (actions::MULTIMEDIA.to_owned(), Some(MediaKey::PlayPause))
        );
        assert_eq!(media(json!({"actionIdx": 0})).1, Some(MediaKey::Previous));
        assert_eq!(media(json!({"actionIdx": 2})).1, Some(MediaKey::Next));
        assert_eq!(
            media(json!({"actionIdx": 3})),
            (actions::MULTIMEDIA.to_owned(), Some(MediaKey::Stop))
        );
        assert_eq!(media(json!({"actionIdx": 6})).1, Some(MediaKey::VolumeDown));
        assert_eq!(
            media(json!({"actionIdx": 9})).0,
            "com.elgato.streamdeck.system.multimedia"
        );
    }

    #[test]
    fn multi_actions_keep_their_lists_delays_and_state() {
        let member = |uuid: &str| json!({"UUID": uuid, "Settings": {"x": 1}});
        let mut timed = member("com.example.b");
        timed["MultiActionDelays"] = json!({"Delay1": 5, "Delay2": 50});
        timed["States"] = json!([{}, {}]);
        timed["OverrideState"] = json!(1);
        let key = one(json!({
            "UUID": "com.elgato.streamdeck.multiactions.routine2",
            "State": 1,
            "Actions": [
                {"Actions": [member("com.example.a"),
                             {"UUID": "com.elgato.streamdeck.multiactions.delay",
                              "Settings": {"delay": 3000}}]},
                {"Actions": [timed]},
            ],
        }));
        assert_eq!(key.action, actions::MULTI_ACTION_SWITCH);
        assert_eq!(actions::switch_side(&key), 1);
        assert_eq!(key.groups[0].len(), 2);
        assert_eq!(key.groups[0][1].action, actions::DELAY);
        assert_eq!(key.groups[0][1].settings, json!({"delay": 3000}));
        let timed = &key.groups[1][0];
        assert_eq!(timed.delays, Some(ActionDelays { press: 5, next: 50 }));
        assert_eq!(timed.desired_state, Some(1));
    }

    #[test]
    fn nested_multi_actions_stop_at_one_level() {
        let inner = json!({"UUID": "com.elgato.streamdeck.multiactions.routine",
            "Actions": [{"Actions": [{"UUID": "com.example.deep"}]}]});
        let key = one(json!({"UUID": "com.elgato.streamdeck.multiactions.routine",
            "Actions": [{"Actions": [inner, {"UUID": "com.example.a"}]}]}));
        assert_eq!(key.groups[0].len(), 1);
        assert_eq!(key.groups[0][0].action, "com.example.a");
    }

    #[test]
    fn key_logic_holds_one_action_per_press() {
        let key = one(
            json!({"UUID": "com.elgato.streamdeck.keys.logic", "Actions": [
                {"UUID": "com.example.single"},
                {},
                {"UUID": "com.example.hold"},
            ]}),
        );
        assert_eq!(key.action, actions::KEY_LOGIC);
        assert_eq!(key.groups[0][0].action, "com.example.single");
        assert!(key.groups[1].is_empty());
        assert_eq!(key.groups[2][0].action, "com.example.hold");
    }

    #[test]
    fn titles_pictures_and_styles_come_from_the_states() {
        let key = one(json!({
            "UUID": "com.example.toggle",
            "State": 1,
            "States": [
                {"Title": "Off", "Image": "Images/off.png"},
                {"Image": "Images/on.png", "FontSize": 18, "TitleColor": "#ff8000",
                 "TitleAlignment": "middle", "ShowTitle": true},
            ],
        }));
        // The current state has no title of its own.
        assert_eq!(key.title, "Off");
        // Each state keeps its picture.
        let picture = |name: &str| Some(format!("{PAGE_A}/Images/{name}.png").into());
        assert_eq!(key.image, picture("off"));
        assert_eq!(key.in_state(1).image, picture("on"));
        assert_eq!(key.in_state(1).title, "Off");
        let style = key.title_style.unwrap();
        assert_eq!(style.size, 18);
        assert_eq!(style.color, [0xFF, 0x80, 0x00]);
        assert_eq!(style.align, TitleAlign::Middle);
        // No font fields: the default font, bold, as before.
        assert_eq!(style.font, "");
        assert!(style.bold && !style.italic && !style.underline);

        let c = run(json!({"0,0": {"UUID": "com.example.a",
            "States": [{"Image": "Images/missing.png"}, {"Image": "Images/b.png"}]}}));
        assert_eq!(c.report.missing_images, 1);

        let key = one(json!({
            "UUID": "com.example.toggle",
            "States": [
                {"Title": "Off", "FontSize": 10},
                {"Title": "On", "FontSize": 20, "Image": "Images/on.png"},
            ],
        }));
        assert_eq!((key.title.as_str(), &key.image), ("Off", &None));
        let on = key.in_state(1);
        assert_eq!((on.title.as_str(), &on.image), ("On", &picture("on")));
        assert_eq!(on.title_style.as_ref().unwrap().size, 20);
        assert_eq!(key.title_style.as_ref().unwrap().size, 10);
    }

    #[test]
    fn title_fonts_come_from_the_states() {
        let c = run(json!({
            "0,0": {"UUID": "com.example.a", "States": [{"Title": "A", "FontSize": 12,
                "FontFamily": "Verdana", "FontStyle": "Italic", "FontUnderline": true,
                "OutlineThickness": 2}]},
            "1,0": {"UUID": "com.example.b", "States": [{"Title": "B", "FontSize": 12,
                "FontFamily": "Verdana", "FontStyle": "Bold Italic"}]},
            "2,0": {"UUID": "com.example.c", "States": [{"Title": "C", "FontSize": 12,
                "FontStyle": "Regular", "FontUnderline": "yes"}]},
        }));
        let keys = &c.profile.pages[0].keys;
        let a = keys[&0].title_style.as_ref().unwrap();
        assert_eq!(a.font, "Verdana");
        assert!(!a.bold && a.italic && a.underline);
        let b = keys[&1].title_style.as_ref().unwrap();
        assert!(b.bold && b.italic && !b.underline);
        let plain = keys[&2].title_style.as_ref().unwrap();
        assert_eq!(plain.font, "");
        assert!(!plain.bold && !plain.italic && !plain.underline);
        assert_eq!(c.report.fonts["Verdana"], 2);
        assert_eq!(c.report.fonts.len(), 1);
        assert_eq!(c.report.outlines, 1);
    }

    /// Both forms seen in the profiles of app 7.5 and later; the older one has
    /// no `forceQuit`.
    #[test]
    fn close_keys_become_close_keys() {
        for settings in [
            json!({"path": r"C:\Program Files\App\app.exe"}),
            json!({"forceQuit": false, "path": r"C:\Program Files\App\app.exe"}),
        ] {
            let c = run(json!({"0,0": {"UUID": "com.elgato.streamdeck.system.close",
                "Settings": settings}}));
            let key = &c.profile.pages[0].keys[&0];
            assert_eq!(key.action, actions::CLOSE);
            let app = actions::str_setting(&key.settings, "app");
            assert_eq!(crate::os::close::target(app).unwrap().id, "app.exe");
            assert!(c.report.unsupported.is_empty());
        }
    }

    #[test]
    fn a_close_key_that_forces_is_kept_and_reported() {
        let settings = json!({"forceQuit": true, "path": "x.exe"});
        let c = run(json!({"0,0": {"UUID": "com.elgato.streamdeck.system.close",
            "Settings": settings}}));
        let key = &c.profile.pages[0].keys[&0];
        assert_eq!(key.action, "com.elgato.streamdeck.system.close");
        assert_eq!(key.settings, settings);
        assert_eq!(
            c.report.unsupported["com.elgato.streamdeck.system.close"],
            1
        );
    }

    #[test]
    fn built_in_actions_without_a_counterpart_are_kept_and_reported() {
        let c = run(
            json!({"0,0": {"UUID": "com.elgato.streamdeck.soundboard.playaudio",
            "Settings": {"path": "x.mp3"}}}),
        );
        let key = &c.profile.pages[0].keys[&0];
        assert_eq!(key.action, "com.elgato.streamdeck.soundboard.playaudio");
        assert_eq!(key.settings, json!({"path": "x.mp3"}));
        assert_eq!(
            c.report.unsupported["com.elgato.streamdeck.soundboard.playaudio"],
            1
        );
    }

    #[test]
    fn dials_are_counted_and_left_out() {
        let mut profile = raw(json!({}));
        profile.pages.insert(
            PAGE_B.to_owned(),
            json!({"Controllers": [
                {"Type": "Encoder", "Actions": {"0,0": {"UUID": "com.example.dial"}}},
                {"Type": "{Invalid}", "Actions": null}]}),
        );
        let c = convert(&profile, &mut |_, _| None).unwrap();
        assert_eq!(c.report.dials, 1);
        assert!(c.profile.pages[1].keys.is_empty());
    }

    #[test]
    fn wrongly_typed_fields_read_as_missing() {
        let mut profile = raw(json!({
            "0,0": {"UUID": 5, "Settings": "x", "States": "y", "Actions": 7, "State": "z"},
            "a,b": {"UUID": "com.example.a"},
            "1": {"UUID": "com.example.b"},
        }));
        profile.manifest["Pages"] = json!("nope");
        assert!(convert(&profile, &mut |_, _| None).is_ok());
        let c = convert(&raw(json!([1, 2])), &mut |_, _| None).unwrap();
        assert!(c.profile.pages[0].keys.is_empty());
        assert!(parse(b"[1]").is_err());
        assert!(parse(b"\xEF\xBB\xBF{}").is_ok());
    }
}
