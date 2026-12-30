//! Built-in actions.
//!
//! Every key behavior is an action with a stable UUID and JSON settings
//! (see AGENTS.md, "Everything is an action"). The set and grouping follow
//! the official app's built-in categories; names and icons are Deckly's own.

use crate::os::{self, Hotkey, MediaKey};
use deckly_core::KeyConfig;
use egui_phosphor::regular as icon;
use serde_json::{Value, json};

pub const HOTKEY: &str = "com.deckly.system.hotkey";
pub const OPEN: &str = "com.deckly.system.open";
pub const CLOSE: &str = "com.deckly.system.close";
pub const WEBSITE: &str = "com.deckly.system.website";
pub const TEXT: &str = "com.deckly.system.text";
pub const MULTIMEDIA: &str = "com.deckly.system.multimedia";
pub const NEXT_PAGE: &str = "com.deckly.navigation.next-page";
pub const PREVIOUS_PAGE: &str = "com.deckly.navigation.previous-page";
pub const GO_TO_PAGE: &str = "com.deckly.navigation.go-to-page";
pub const SWITCH_PROFILE: &str = "com.deckly.navigation.switch-profile";
pub const CREATE_FOLDER: &str = deckly_core::profile::FOLDER_ACTION;
pub const PARENT_FOLDER: &str = deckly_core::profile::PARENT_FOLDER_ACTION;
pub const PAGE_INDICATOR: &str = "com.deckly.navigation.page-indicator";
pub const BRIGHTNESS: &str = "com.deckly.device.brightness";
pub const SLEEP: &str = "com.deckly.device.sleep";
pub const MULTI_ACTION: &str = deckly_core::profile::MULTI_ACTION;
pub const MULTI_ACTION_SWITCH: &str = deckly_core::profile::MULTI_ACTION_SWITCH;
pub const RANDOM_ACTION: &str = deckly_core::profile::RANDOM_ACTION;
pub const KEY_LOGIC: &str = deckly_core::profile::KEY_LOGIC;
pub const DELAY: &str = deckly_core::profile::DELAY_ACTION;
pub const TIMER: &str = deckly_core::profile::TIMER_ACTION;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Category {
    MultiAction,
    System,
    Navigation,
    Device,
}

impl Category {
    pub const ALL: [Category; 4] = [
        Category::MultiAction,
        Category::Navigation,
        Category::Device,
        Category::System,
    ];

    pub fn label(self) -> &'static str {
        match self {
            Category::MultiAction => "Multi Action",
            Category::System => "System",
            Category::Navigation => "Navigation",
            Category::Device => "Device",
        }
    }

    pub fn icon(self) -> &'static str {
        match self {
            Category::MultiAction => icon::STACK,
            Category::System => icon::DESKTOP_TOWER,
            Category::Navigation => icon::ARROWS_OUT_CARDINAL,
            Category::Device => icon::SQUARES_FOUR,
        }
    }
}

pub struct ActionDef {
    pub uuid: &'static str,
    pub name: &'static str,
    pub category: Category,
    pub icon: &'static str,
    pub tooltip: &'static str,
    pub defaults: fn() -> Value,
}

pub const ACTIONS: &[ActionDef] = &[
    ActionDef {
        uuid: MULTI_ACTION,
        name: "Multi Action",
        category: Category::MultiAction,
        icon: icon::STACK,
        tooltip: "Run several actions in a row",
        defaults: || json!({}),
    },
    ActionDef {
        uuid: MULTI_ACTION_SWITCH,
        name: "Multi Action Switch",
        category: Category::MultiAction,
        icon: icon::SWAP,
        tooltip: "Alternate between two Multi Actions",
        defaults: || json!({}),
    },
    ActionDef {
        uuid: RANDOM_ACTION,
        name: "Random Action",
        category: Category::MultiAction,
        icon: icon::SHUFFLE,
        tooltip: "Run one action, picked at random",
        defaults: || json!({}),
    },
    ActionDef {
        uuid: KEY_LOGIC,
        name: "Key Logic",
        category: Category::MultiAction,
        icon: icon::HAND_TAP,
        tooltip: "Different actions for a press, a double press and a hold",
        defaults: || json!({}),
    },
    ActionDef {
        uuid: DELAY,
        name: "Delay",
        category: Category::MultiAction,
        icon: icon::TIMER,
        tooltip: "Pause the sequence of actions",
        defaults: || json!({ "delay": 1000 }),
    },
    ActionDef {
        uuid: WEBSITE,
        name: "Website",
        category: Category::System,
        icon: icon::GLOBE,
        tooltip: "Open a URL in a browser, or request it in the background",
        defaults: || json!({ "url": "https://" }),
    },
    ActionDef {
        uuid: HOTKEY,
        name: "Hotkey",
        category: Category::System,
        icon: icon::KEYBOARD,
        tooltip: "Press a key combination",
        defaults: || json!({}),
    },
    ActionDef {
        uuid: OPEN,
        name: "Open",
        category: Category::System,
        icon: icon::ROCKET_LAUNCH,
        tooltip: "Open an application or file, or run a command",
        defaults: || json!({ "path": "" }),
    },
    ActionDef {
        uuid: CLOSE,
        name: "Close",
        category: Category::System,
        icon: icon::X_SQUARE,
        tooltip: "Close an application",
        defaults: || json!({ "app": "" }),
    },
    ActionDef {
        uuid: TEXT,
        name: "Text",
        category: Category::System,
        icon: icon::TEXT_T,
        tooltip: "Type or paste a piece of text",
        defaults: || json!({ "text": "", "enter": false }),
    },
    ActionDef {
        uuid: MULTIMEDIA,
        name: "Multimedia",
        category: Category::System,
        icon: icon::PLAY_PAUSE,
        tooltip: "Media playback and volume keys",
        defaults: || json!({ "media": "play_pause" }),
    },
    ActionDef {
        uuid: TIMER,
        name: "Timer",
        category: Category::System,
        icon: icon::TIMER,
        tooltip: "Count down on a key and play a sound at the end",
        defaults: || crate::timer::Config::default().settings(),
    },
    // Navigation, in the official list's order.
    ActionDef {
        uuid: CREATE_FOLDER,
        name: "Create Folder",
        category: Category::Navigation,
        icon: icon::FOLDER_SIMPLE_PLUS,
        tooltip: "Group keys in a folder",
        defaults: || json!({ "folder": "" }),
    },
    ActionDef {
        uuid: SWITCH_PROFILE,
        name: "Switch Profile",
        category: Category::Navigation,
        icon: icon::DOTS_NINE,
        tooltip: "Switch this device to another profile",
        defaults: || json!({ "profile": "", "next": true }),
    },
    ActionDef {
        uuid: PREVIOUS_PAGE,
        name: "Previous Page",
        category: Category::Navigation,
        icon: icon::ARROW_SQUARE_LEFT,
        tooltip: "Go to the previous page",
        defaults: || json!({}),
    },
    ActionDef {
        uuid: NEXT_PAGE,
        name: "Next Page",
        category: Category::Navigation,
        icon: icon::ARROW_SQUARE_RIGHT,
        tooltip: "Go to the next page",
        defaults: || json!({}),
    },
    ActionDef {
        uuid: GO_TO_PAGE,
        name: "Go to Page",
        category: Category::Navigation,
        icon: icon::HASH,
        tooltip: "Jump to a page",
        defaults: || json!({ "page": 1 }),
    },
    ActionDef {
        uuid: PAGE_INDICATOR,
        name: "Page Indicator",
        category: Category::Navigation,
        icon: icon::NUMBER_SQUARE_ONE,
        tooltip: "Show the number of the current page",
        defaults: || json!({}),
    },
    ActionDef {
        uuid: BRIGHTNESS,
        name: "Brightness",
        category: Category::Device,
        icon: icon::SUN,
        tooltip: "Change the key brightness",
        defaults: || json!({ "mode": "up", "value": 10 }),
    },
    ActionDef {
        uuid: SLEEP,
        name: "Sleep",
        category: Category::Device,
        icon: icon::MOON_STARS,
        tooltip: "Put this device to sleep now",
        defaults: || json!({}),
    },
];

/// Actions the app places itself; they are not in the action list.
pub const PLACED: &[ActionDef] = &[ActionDef {
    uuid: PARENT_FOLDER,
    name: "Parent Folder",
    category: Category::Navigation,
    icon: icon::ARROW_BEND_LEFT_UP,
    tooltip: "Go back to where this folder was opened",
    defaults: || json!({}),
}];

/// The longest pause a Delay action takes.
pub const MAX_DELAY_MS: i64 = 3_600_000;

/// Whether the action list shows a built-in action: `holder` is the action
/// of the open Multi Action or Key Logic key. Page actions work in Key Logic
/// but not in a sequence, and Delay exists only inside a sequence.
pub fn listed(uuid: &str, holder: Option<&str>) -> bool {
    match holder {
        None => uuid != DELAY,
        Some(holder) => {
            let paged = matches!(
                uuid,
                NEXT_PAGE | PREVIOUS_PAGE | GO_TO_PAGE | PAGE_INDICATOR
            );
            KeyConfig::new(holder, json!({})).can_hold(uuid) && (holder == KEY_LOGIC || !paged)
        }
    }
}

/// Whether an action may run while the computer is locked: what stays inside
/// Deckly and the device, and sequences, whose steps each answer for
/// themselves. Anything else, plugin actions and unknown ones included, could
/// act on the machine. Brightness would light a device the lock put to sleep.
pub fn runs_while_locked(uuid: &str) -> bool {
    matches!(
        uuid,
        NEXT_PAGE
            | PREVIOUS_PAGE
            | GO_TO_PAGE
            | SWITCH_PROFILE
            | CREATE_FOLDER
            | PARENT_FOLDER
            | PAGE_INDICATOR
            | SLEEP
            | DELAY
            | MULTI_ACTION
            | MULTI_ACTION_SWITCH
            | RANDOM_ACTION
            | KEY_LOGIC
    )
}

pub fn find(uuid: &str) -> Option<&'static ActionDef> {
    ACTIONS.iter().chain(PLACED).find(|a| a.uuid == uuid)
}

pub fn new_key(def: &ActionDef) -> KeyConfig {
    KeyConfig::new(def.uuid, (def.defaults)())
}

/// The side a Multi Action Switch is on, 0 or 1.
pub fn switch_side(key: &KeyConfig) -> usize {
    usize::from(int_setting(&key.settings, "side", 0) == 1)
}

pub fn set_switch_side(key: &mut KeyConfig, side: usize) {
    set_setting(&mut key.settings, "side", json!(side));
}

/// The icon drawn on a key that has no custom image.
pub fn key_icon(key: &KeyConfig) -> &'static str {
    if key.action == MULTI_ACTION_SWITCH {
        return match switch_side(key) {
            0 => icon::TOGGLE_LEFT,
            _ => icon::TOGGLE_RIGHT,
        };
    }
    if key.action == MULTIMEDIA {
        return match media_setting(&key.settings) {
            Some(MediaKey::Next) => icon::SKIP_FORWARD,
            Some(MediaKey::Previous) => icon::SKIP_BACK,
            Some(MediaKey::VolumeUp) => icon::SPEAKER_HIGH,
            Some(MediaKey::VolumeDown) => icon::SPEAKER_LOW,
            Some(MediaKey::Mute) => icon::SPEAKER_X,
            _ => icon::PLAY_PAUSE,
        };
    }
    if key.action == CREATE_FOLDER {
        return icon::FOLDER_SIMPLE;
    }
    find(&key.action).map_or(icon::PUZZLE_PIECE, |a| a.icon)
}

// Settings accessors. Missing or mistyped fields read as defaults.

pub fn str_setting<'a>(settings: &'a Value, field: &str) -> &'a str {
    settings.get(field).and_then(Value::as_str).unwrap_or("")
}

pub fn bool_setting(settings: &Value, field: &str) -> bool {
    settings
        .get(field)
        .and_then(Value::as_bool)
        .unwrap_or(false)
}

pub fn int_setting(settings: &Value, field: &str, default: i64) -> i64 {
    settings
        .get(field)
        .and_then(Value::as_i64)
        .unwrap_or(default)
}

pub fn set_setting(settings: &mut Value, field: &str, value: Value) {
    if !settings.is_object() {
        *settings = json!({});
    }
    if let Some(map) = settings.as_object_mut() {
        map.insert(field.to_owned(), value);
    }
}

pub fn media_setting(settings: &Value) -> Option<MediaKey> {
    MediaKey::from_id(str_setting(settings, "media"))
}

pub fn hotkey_setting(settings: &Value) -> Hotkey {
    Hotkey {
        ctrl: bool_setting(settings, "ctrl"),
        shift: bool_setting(settings, "shift"),
        alt: bool_setting(settings, "alt"),
        meta: bool_setting(settings, "meta"),
        key: str_setting(settings, "key").to_owned(),
    }
}

pub fn set_hotkey(settings: &mut Value, hotkey: &Hotkey) {
    set_setting(settings, "ctrl", json!(hotkey.ctrl));
    set_setting(settings, "shift", json!(hotkey.shift));
    set_setting(settings, "alt", json!(hotkey.alt));
    set_setting(settings, "meta", json!(hotkey.meta));
    set_setting(settings, "key", json!(hotkey.key));
}

/// The key `Hotkey::meta` stands for here.
pub fn meta_key_name() -> &'static str {
    if cfg!(target_os = "macos") {
        "Cmd"
    } else if cfg!(windows) {
        "Win"
    } else {
        "Super"
    }
}

pub fn hotkey_label(hotkey: &Hotkey) -> String {
    let meta = meta_key_name();
    let parts: Vec<&str> = [
        (hotkey.ctrl, "Ctrl"),
        (hotkey.shift, "Shift"),
        (hotkey.alt, "Alt"),
        (hotkey.meta, meta),
    ]
    .into_iter()
    .filter_map(|(on, name)| on.then_some(name))
    .chain((!hotkey.key.is_empty()).then_some(hotkey.key.as_str()))
    .collect();
    parts.join(" + ")
}

/// Changes what a Brightness key does. Its number is a step for Increase and
/// Decrease but a level for Set to; a level of 100% taken over as a step
/// would turn the keys fully dark or bright with one press.
pub fn set_brightness_mode(settings: &mut Value, mode: &str) {
    let level = |mode: &str| mode == "set";
    if level(str_setting(settings, "mode")) != level(mode) {
        let value = if level(mode) { 70 } else { 10 };
        set_setting(settings, "value", json!(value));
    }
    set_setting(settings, "mode", json!(mode));
}

/// Where a Website key takes its address.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum WebsiteMode {
    #[default]
    DefaultBrowser,
    /// The program in the `browser` setting.
    Browser,
    /// No browser: a GET request whose answer is thrown away.
    Request,
}

impl WebsiteMode {
    pub const ALL: [WebsiteMode; 3] = [
        WebsiteMode::DefaultBrowser,
        WebsiteMode::Browser,
        WebsiteMode::Request,
    ];

    pub fn id(self) -> &'static str {
        match self {
            WebsiteMode::DefaultBrowser => "",
            WebsiteMode::Browser => "browser",
            WebsiteMode::Request => "get",
        }
    }

    pub fn label(self) -> &'static str {
        match self {
            WebsiteMode::DefaultBrowser => "Default browser",
            WebsiteMode::Browser => "Chosen browser",
            WebsiteMode::Request => "Background request (GET)",
        }
    }

    pub fn of(settings: &Value) -> Self {
        let id = str_setting(settings, "open");
        Self::ALL
            .into_iter()
            .find(|mode| mode.id() == id)
            .unwrap_or_default()
    }
}

/// What an Open key does when it is held instead of pressed.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum LongPress {
    #[default]
    Nothing,
    Quit,
    ForceQuit,
}

impl LongPress {
    pub const ALL: [LongPress; 3] = [LongPress::Nothing, LongPress::Quit, LongPress::ForceQuit];

    pub fn id(self) -> &'static str {
        match self {
            LongPress::Nothing => "",
            LongPress::Quit => "quit",
            LongPress::ForceQuit => "force_quit",
        }
    }

    pub fn label(self) -> &'static str {
        match self {
            LongPress::Nothing => "Do nothing",
            LongPress::Quit => "Quit",
            LongPress::ForceQuit => "Force quit",
        }
    }

    pub fn of(settings: &Value) -> Self {
        let id = str_setting(settings, "long_press");
        Self::ALL
            .into_iter()
            .find(|press| press.id() == id)
            .unwrap_or_default()
    }
}

/// Whether a key waits to see how long it is held. All others run as soon as
/// they are pressed.
pub fn has_long_press(key: &KeyConfig) -> bool {
    key.action == OPEN && LongPress::of(&key.settings) != LongPress::Nothing
}

/// The names under which an Open key's application may run, best first: what
/// the picker or an import stored, and the program in its path. Empty for a
/// link or a folder.
pub fn running_names(settings: &Value) -> Vec<String> {
    let app = str_setting(settings, "app").trim();
    let program = os::program_of(str_setting(settings, "path"));
    let mut names: Vec<String> = Vec::new();
    for name in [Some(app.to_owned()), program].into_iter().flatten() {
        if !name.is_empty() && !names.contains(&name) {
            names.push(name);
        }
    }
    names
}

/// Runs what holding a key does.
pub fn run_held(key: &KeyConfig) -> Result<Outcome, String> {
    let how = match LongPress::of(&key.settings) {
        _ if key.action != OPEN => return Ok(Outcome::Done),
        LongPress::Nothing => return Ok(Outcome::Done),
        LongPress::Quit => os::close::How::Ask,
        LongPress::ForceQuit => os::close::How::Force,
    };
    os::close::quit(&running_names(&key.settings), how).map(|_| Outcome::Done)
}

/// Brings a running application to the front if the key asks for that, or
/// opens it.
fn open(s: &Value) -> Result<Outcome, String> {
    let path = str_setting(s, "path");
    if bool_setting(s, "front") && os::close::bring_to_front(&running_names(s))? {
        return Ok(Outcome::Done);
    }
    os::placement::open(path, &os::placement::Placement::from_settings(s)).map(|_| Outcome::Done)
}

fn website(s: &Value) -> Result<Outcome, String> {
    let url = str_setting(s, "url").trim();
    let known = url.starts_with("http://") || url.starts_with("https://");
    if !known || url.len() < 10 || url.contains(char::is_control) {
        return Err(format!("not a web address: \"{url}\""));
    }
    match WebsiteMode::of(s) {
        WebsiteMode::DefaultBrowser => os::open_url(url)?,
        WebsiteMode::Browser => {
            let browser = str_setting(s, "browser").trim();
            if browser.is_empty() {
                return Err("no browser chosen".into());
            }
            os::open_url_with(browser, url)?;
        }
        WebsiteMode::Request => return Ok(Outcome::Request(url.to_owned())),
    }
    Ok(Outcome::Done)
}

fn text(s: &Value) -> Result<Outcome, String> {
    let mut text = str_setting(s, "text").to_owned();
    let enter = bool_setting(s, "enter");
    if text.is_empty() && !enter {
        return Err("no text entered".into());
    }
    if bool_setting(s, "paste") && !text.is_empty() {
        os::paste_text(&text)?;
        // A line break in pasted text is no Enter key in many programs.
        text.clear();
    }
    if enter {
        text.push('\n');
    }
    if !text.is_empty() {
        os::type_text(&text)?;
    }
    Ok(Outcome::Done)
}

/// What the runtime must do after an action ran.
#[derive(Debug, PartialEq)]
pub enum Outcome {
    Done,
    NextPage,
    PreviousPage,
    /// Zero-based page index.
    GoToPage(usize),
    SwitchProfile(String),
    /// The profile after the one shown, among those for the same model.
    NextProfile,
    /// A web address to ask for without a browser; the runtime does it on a
    /// thread of its own, so that no key waits for a server.
    Request(String),
    OpenFolder(String),
    ParentFolder,
    Brightness(BrightnessChange),
    /// Sleep now, as if Sleep After had run out.
    Sleep,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum BrightnessChange {
    Up(u8),
    Down(u8),
    Set(u8),
}

impl BrightnessChange {
    pub fn apply(self, current: u8) -> u8 {
        match self {
            BrightnessChange::Up(n) => current.saturating_add(n).min(100),
            BrightnessChange::Down(n) => current.saturating_sub(n),
            BrightnessChange::Set(n) => n.min(100),
        }
    }
}

/// Runs a key's action when it is pressed.
pub fn run(key: &KeyConfig) -> Result<Outcome, String> {
    let s = &key.settings;
    match key.action.as_str() {
        HOTKEY => {
            let hotkey = hotkey_setting(s);
            if hotkey.key.is_empty() {
                return Err("no hotkey recorded".into());
            }
            os::send_hotkey(&hotkey).map(|_| Outcome::Done)
        }
        OPEN => open(s),
        CLOSE => os::close::close(str_setting(s, "app")).map(|_| Outcome::Done),
        WEBSITE => website(s),
        TEXT => text(s),
        MULTIMEDIA => {
            let media = media_setting(s).ok_or("no media key chosen")?;
            os::media_key(media).map(|_| Outcome::Done)
        }
        NEXT_PAGE => Ok(Outcome::NextPage),
        PREVIOUS_PAGE => Ok(Outcome::PreviousPage),
        GO_TO_PAGE => {
            let page = int_setting(s, "page", 1).clamp(1, deckly_core::profile::MAX_PAGES as i64);
            Ok(Outcome::GoToPage(page as usize - 1))
        }
        SWITCH_PROFILE => {
            if bool_setting(s, "next") {
                return Ok(Outcome::NextProfile);
            }
            let id = str_setting(s, "profile");
            if id.is_empty() {
                return Err("no profile chosen".into());
            }
            Ok(Outcome::SwitchProfile(id.to_owned()))
        }
        CREATE_FOLDER => match key.folder() {
            Some(id) if !id.is_empty() => Ok(Outcome::OpenFolder(id.to_owned())),
            _ => Err("this folder cannot be opened".into()),
        },
        PARENT_FOLDER => Ok(Outcome::ParentFolder),
        // Only shows the page number; Delay is waited for by the sequence,
        // and the runtime itself keeps timers.
        PAGE_INDICATOR | DELAY | TIMER => Ok(Outcome::Done),
        BRIGHTNESS => {
            let value = int_setting(s, "value", 10).clamp(0, 100) as u8;
            let change = match str_setting(s, "mode") {
                "down" => BrightnessChange::Down(value),
                "set" => BrightnessChange::Set(value),
                _ => BrightnessChange::Up(value),
            };
            Ok(Outcome::Brightness(change))
        }
        SLEEP => Ok(Outcome::Sleep),
        other => Err(format!("unknown action {other}")),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn uuids_are_unique() {
        let all: Vec<&ActionDef> = ACTIONS.iter().chain(PLACED).collect();
        for a in &all {
            assert_eq!(all.iter().filter(|b| b.uuid == a.uuid).count(), 1);
        }
    }

    #[test]
    fn navigation_list_follows_the_official_order() {
        let names: Vec<&str> = ACTIONS
            .iter()
            .filter(|a| a.category == Category::Navigation)
            .map(|a| a.name)
            .collect();
        assert_eq!(
            names,
            [
                "Create Folder",
                "Switch Profile",
                "Previous Page",
                "Next Page",
                "Go to Page",
                "Page Indicator"
            ]
        );
    }

    #[test]
    fn navigation_outcomes() {
        let key = |uuid: &str, settings| KeyConfig::new(uuid, settings);
        assert_eq!(run(&key(NEXT_PAGE, json!({}))), Ok(Outcome::NextPage));
        assert_eq!(
            run(&key(GO_TO_PAGE, json!({"page": 3}))),
            Ok(Outcome::GoToPage(2))
        );
        assert_eq!(
            run(&key(GO_TO_PAGE, json!({"page": -5}))),
            Ok(Outcome::GoToPage(0))
        );
        assert_eq!(
            run(&key(GO_TO_PAGE, json!("garbage"))),
            Ok(Outcome::GoToPage(0))
        );
        // Keys saved before Next Profile existed keep asking for a profile.
        assert!(run(&key(SWITCH_PROFILE, json!({"profile": ""}))).is_err());
        assert!(run(&key(SWITCH_PROFILE, json!({}))).is_err());
        assert_eq!(
            run(&key(SWITCH_PROFILE, json!({"profile": "p"}))),
            Ok(Outcome::SwitchProfile("p".into()))
        );
        assert_eq!(
            run(&key(SWITCH_PROFILE, json!({"profile": "", "next": true}))),
            Ok(Outcome::NextProfile)
        );
        assert_eq!(run(&key(SLEEP, json!({}))), Ok(Outcome::Sleep));
        assert_eq!(
            run(&key(CREATE_FOLDER, json!({"folder": "f"}))),
            Ok(Outcome::OpenFolder("f".into()))
        );
        assert!(run(&key(CREATE_FOLDER, json!({"folder": ""}))).is_err());
        assert!(run(&key(CREATE_FOLDER, json!(null))).is_err());
        assert_eq!(
            run(&key(PARENT_FOLDER, json!({}))),
            Ok(Outcome::ParentFolder)
        );
        assert_eq!(run(&key(PAGE_INDICATOR, json!({}))), Ok(Outcome::Done));
        assert!(run(&key("com.example.nope", json!({}))).is_err());
    }

    #[test]
    fn lists_follow_the_official_support_flags() {
        let names = |holder| -> Vec<&str> {
            ACTIONS
                .iter()
                .filter(|a| a.category != Category::System && listed(a.uuid, holder))
                .map(|a| a.name)
                .collect()
        };
        assert_eq!(
            names(Some(MULTI_ACTION)),
            ["Delay", "Switch Profile", "Brightness", "Sleep"]
        );
        assert_eq!(
            names(Some(KEY_LOGIC)),
            [
                "Switch Profile",
                "Previous Page",
                "Next Page",
                "Go to Page",
                "Page Indicator",
                "Brightness",
                "Sleep"
            ]
        );
        assert!(names(None).contains(&"Multi Action"));
        assert!(!names(None).contains(&"Delay"));
        assert!(listed(TIMER, None));
        assert!(!listed(TIMER, Some(MULTI_ACTION)));
        assert!(!listed(TIMER, Some(KEY_LOGIC)));
    }

    #[test]
    fn only_device_actions_run_while_locked() {
        let blocked: Vec<&str> = ACTIONS
            .iter()
            .chain(PLACED)
            .filter(|a| !runs_while_locked(a.uuid))
            .map(|a| a.name)
            .collect();
        assert_eq!(
            blocked,
            [
                "Website",
                "Hotkey",
                "Open",
                "Close",
                "Text",
                "Multimedia",
                "Timer",
                "Brightness"
            ]
        );
        assert!(!runs_while_locked("com.example.plugin"));
    }

    #[test]
    fn a_brightness_level_never_becomes_a_step() {
        let mut s = json!({"mode": "set", "value": 100});
        set_brightness_mode(&mut s, "down");
        assert_eq!(s, json!({"mode": "down", "value": 10}));
        set_setting(&mut s, "value", json!(25));
        set_brightness_mode(&mut s, "up");
        assert_eq!(s, json!({"mode": "up", "value": 25}));
        set_brightness_mode(&mut s, "set");
        assert_eq!(s, json!({"mode": "set", "value": 70}));
        // Choosing what is chosen changes nothing.
        set_setting(&mut s, "value", json!(40));
        set_brightness_mode(&mut s, "set");
        assert_eq!(s, json!({"mode": "set", "value": 40}));
    }

    #[test]
    fn brightness_changes_stay_in_range() {
        assert_eq!(BrightnessChange::Up(30).apply(90), 100);
        assert_eq!(BrightnessChange::Down(30).apply(10), 0);
        assert_eq!(BrightnessChange::Set(250).apply(10), 100);
    }

    #[test]
    fn close_needs_an_application() {
        assert!(run(&KeyConfig::new(CLOSE, json!({}))).is_err());
        assert!(run(&KeyConfig::new(CLOSE, json!({"app": "  "}))).is_err());
    }

    #[test]
    fn website_requires_http_url() {
        let key = KeyConfig::new(WEBSITE, json!({"url": "file:///etc/passwd"}));
        assert!(run(&key).is_err());
    }

    #[test]
    fn a_background_request_opens_no_browser() {
        let run = |settings| run(&KeyConfig::new(WEBSITE, settings));
        assert_eq!(
            run(json!({"url": " https://example.com/x ", "open": "get"})),
            Ok(Outcome::Request("https://example.com/x".into()))
        );
        for url in ["file:///etc/passwd", "ftp://example.com", "https://a.b/\nx"] {
            assert!(run(json!({"url": url, "open": "get"})).is_err(), "{url}");
        }
        // A chosen browser that is not there never falls back silently.
        assert!(run(json!({"url": "https://example.com", "open": "browser"})).is_err());
    }

    #[test]
    fn settings_saved_before_the_new_choices_read_as_before() {
        let old = json!({"url": "https://example.com"});
        assert_eq!(WebsiteMode::of(&old), WebsiteMode::DefaultBrowser);
        assert_eq!(WebsiteMode::of(&json!({"open": 3})), Default::default());
        let old = json!({"path": "notepad"});
        assert_eq!(LongPress::of(&old), LongPress::Nothing);
        assert!(!has_long_press(&KeyConfig::new(OPEN, old)));
        assert!(!bool_setting(
            &json!({"text": "x", "enter": false}),
            "paste"
        ));
        for mode in WebsiteMode::ALL {
            assert_eq!(WebsiteMode::of(&json!({"open": mode.id()})), mode);
        }
        for press in LongPress::ALL {
            assert_eq!(LongPress::of(&json!({"long_press": press.id()})), press);
        }
    }

    #[test]
    fn only_an_open_key_can_wait_for_a_long_press() {
        let key = |action| KeyConfig::new(action, json!({"path": "x", "long_press": "quit"}));
        assert!(has_long_press(&key(OPEN)));
        assert!(!has_long_press(&key(WEBSITE)));
        assert_eq!(run_held(&key(WEBSITE)), Ok(Outcome::Done));
        let link = json!({"path": "https://example.com", "long_press": "quit"});
        assert!(run_held(&KeyConfig::new(OPEN, link)).is_err());
    }

    #[test]
    fn an_application_goes_by_its_running_name_then_by_its_program() {
        let names = |s| running_names(&s);
        assert_eq!(
            names(json!({"path": "\"/opt/my app/tool\" --flag", "app": "Tool"})),
            ["Tool", "/opt/my app/tool"]
        );
        assert_eq!(names(json!({"path": "spotify"})), ["spotify"]);
        assert!(names(json!({"path": "https://example.com/x"})).is_empty());
        assert!(names(json!({"path": ""})).is_empty());
    }

    #[test]
    fn hotkey_round_trip_and_label() {
        let hk = Hotkey {
            ctrl: true,
            shift: true,
            alt: false,
            meta: false,
            key: "S".into(),
        };
        let mut s = json!(null);
        set_hotkey(&mut s, &hk);
        assert_eq!(hotkey_setting(&s), hk);
        assert_eq!(hotkey_label(&hk), "Ctrl + Shift + S");
    }
}
