//! Made-up catalog and installation. Nothing here is a real release: Weather
//! and Dice follow their specs, everything else is a synthetic sample.

use crate::model::{
    Access, Action, Badge, Category, Installed, Notes, Plugin, Review, Source, Systems,
};
use egui_phosphor::regular as icon;

pub const WEATHER: &str = "com.deckly.weather";
pub const DICE: &str = "com.auuruum.dice";
pub const FOCUS_TIMER: &str = "com.example.focus-timer";
pub const SCOREBOARD: &str = "com.example.scoreboard";
pub const DESK_LIGHTS: &str = "com.example.desk-lights";
pub const STREAM_MARKERS: &str = "com.example.stream-markers";
pub const KEY_NOTES: &str = "com.example.key-notes";
pub const CLIP_RELAY: &str = "com.example.clip-relay";
pub const CAPTIONS: &str = "com.example.studio-captions";
pub const PIXEL_CLOCK: &str = "com.example.pixel-clock";
pub const SOUNDBOARD: &str = "com.example.soundboard";
pub const LONG: &str = "com.example.long-text";

const EVERYWHERE: Systems = Systems {
    wayland: true,
    x11: true,
    windows: true,
    macos: true,
    arm64: true,
    why: "",
};

const fn action(name: &'static str, about: &'static str, glyph: &'static str) -> Action {
    Action { name, about, glyph }
}

const fn access(glyph: &'static str, what: &'static str, why: &'static str) -> Access {
    Access { glyph, what, why }
}

/// The parts most samples share.
const SAMPLE: Plugin = Plugin {
    id: "",
    name: "",
    publisher: "Sample Studio",
    badge: Badge::Community,
    category: Category::Utilities,
    tags: &[],
    tagline: "",
    about: "",
    disclosure: None,
    paid: None,
    version: "0.0.1",
    kilobytes: 1200,
    license: "MIT",
    source: "https://example.com/sample-studio",
    credits: None,
    glyph: icon::PUZZLE_PIECE,
    color: [0x60, 0x70, 0x90],
    actions: &[],
    access: &[],
    notes: &[],
    systems: EVERYWHERE,
    min_deckly: "0.0.6",
    protocol: 1,
    revoked: None,
    review: &[],
    flaky: false,
    listed: true,
};

pub static PLUGINS: &[Plugin] = &[
    Plugin {
        id: WEATHER,
        name: "Weather",
        publisher: "Deckly",
        badge: Badge::Deckly,
        tags: &["forecast", "temperature", "rain", "city"],
        tagline: "Current conditions and the week ahead, right on your keys.",
        about: "Pick a city once and every weather key follows it, or give a key its own city. \
                Press Current Weather to look through the coming days. Keys show how old a \
                reading is when you're offline.",
        disclosure: Some("Made by the Deckly project"),
        kilobytes: 2100,
        source: "https://github.com/deckly-app/weather",
        credits: Some("Weather data by Open-Meteo.com"),
        glyph: icon::CLOUD_SUN,
        color: [0x4A, 0x8F, 0xE8],
        actions: &[
            action(
                "Current Weather",
                "Conditions and temperature now. Press to look ahead.",
                icon::CLOUD_SUN,
            ),
            action(
                "Forecast",
                "High, low and conditions for one of the next seven days.",
                icon::CALENDAR_BLANK,
            ),
            action(
                "Temperature",
                "The temperature or what it feels like.",
                icon::THERMOMETER_SIMPLE,
            ),
            action(
                "Rain Probability",
                "The chance of rain in the current hour.",
                icon::DROP,
            ),
            action("Wind", "Wind speed and direction.", icon::WIND),
            action("Humidity", "Relative humidity outside.", icon::DROP_HALF),
            action(
                "Sunrise & Sunset",
                "When the sun next rises or sets in that city.",
                icon::SUN_HORIZON,
            ),
        ],
        access: &[
            access(
                icon::GLOBE_SIMPLE,
                "Internet: open-meteo.com",
                "Searches for the city you type and loads its forecast.",
            ),
            access(
                icon::LOCK_KEY,
                "Stored credential, optional",
                "Your own Open-Meteo key, if you add one. It stays in your system's keychain.",
            ),
        ],
        notes: &[Notes {
            version: "0.0.1",
            date: "21 December 2026",
            lines: &["First release with seven actions."],
        }],
        ..SAMPLE
    },
    Plugin {
        id: DICE,
        name: "Dice",
        publisher: "auuruum",
        category: Category::Fun,
        tags: &["tabletop", "random", "d20", "games"],
        tagline: "Roll dice, flip a coin or draw a number with one key.",
        about: "From a D4 to a D100, or as many sides as you like. Roll several at once, add a \
                modifier and read the total on the key. Turn the animation off for an instant \
                result. Works without an internet connection.",
        disclosure: Some(
            "auuruum also maintains Deckly. Dice is a personal project and went through the usual Community review.",
        ),
        kilobytes: 900,
        source: "https://github.com/auuruum/dice",
        glyph: icon::DICE_FIVE,
        color: [0x9A, 0x5C, 0xF0],
        actions: &[
            action(
                "Roll Dice",
                "One or more dice with a modifier and a total.",
                icon::DICE_FIVE,
            ),
            action("Coin Flip", "Heads or tails.", icon::COIN),
            action(
                "Random Number",
                "A whole number from a range you choose.",
                icon::HASH,
            ),
        ],
        notes: &[Notes {
            version: "0.0.1",
            date: "20 December 2026",
            lines: &["First release with Roll Dice, Coin Flip and Random Number."],
        }],
        ..SAMPLE
    },
    Plugin {
        id: FOCUS_TIMER,
        name: "Focus Timer",
        category: Category::Productivity,
        tags: &["pomodoro", "countdown", "break"],
        tagline: "Work and break timers that count down on the key.",
        about: "Start a session with a press and see the time left without opening another window.",
        version: "0.0.3",
        glyph: icon::TIMER,
        color: [0xE8, 0x6A, 0x4A],
        actions: &[
            action(
                "Start Session",
                "Starts or pauses a work session.",
                icon::PLAY,
            ),
            action("Time Left", "Counts down to the next break.", icon::TIMER),
            action(
                "Skip Break",
                "Goes straight to the next session.",
                icon::ARROW_RIGHT,
            ),
        ],
        notes: &[
            Notes {
                version: "0.0.3",
                date: "18 December 2026",
                lines: &[
                    "Pausing keeps the seconds you had left.",
                    "The key turns green during a break.",
                ],
            },
            Notes {
                version: "0.0.2",
                date: "2 December 2026",
                lines: &["Session length can be set per key."],
            },
        ],
        ..SAMPLE
    },
    Plugin {
        id: SCOREBOARD,
        name: "Scoreboard",
        publisher: "Sample Arcade",
        category: Category::Fun,
        tags: &["points", "games", "counter"],
        tagline: "Keep score for two teams from your keys.",
        about: "Add or take away points with a press or a long press. Both teams stay in view.",
        version: "0.0.5",
        kilobytes: 800,
        source: "https://example.com/sample-arcade/scoreboard",
        glyph: icon::TROPHY,
        color: [0x3E, 0xA8, 0x74],
        actions: &[
            action("Home Score", "Points for the first team.", icon::PLUS),
            action("Away Score", "Points for the second team.", icon::PLUS),
            action(
                "Reset Score",
                "Back to zero after a long press.",
                icon::ARROW_COUNTER_CLOCKWISE,
            ),
        ],
        notes: &[
            Notes {
                version: "0.0.5",
                date: "19 December 2026",
                lines: &["Long press takes a point away."],
            },
            Notes {
                version: "0.0.4",
                date: "30 November 2026",
                lines: &["Team colours."],
            },
        ],
        flaky: true,
        ..SAMPLE
    },
    Plugin {
        id: DESK_LIGHTS,
        name: "Desk Lights",
        tags: &["lamp", "brightness", "home"],
        tagline: "Brightness and scenes for lamps on your network.",
        about: "Finds lamps in your home network and controls them directly, without a cloud account.",
        version: "0.0.3",
        kilobytes: 1500,
        glyph: icon::LAMP,
        color: [0xE0, 0xA0, 0x3C],
        actions: &[
            action("Toggle Lamp", "Turns a lamp on or off.", icon::POWER),
            action(
                "Brightness",
                "Steps the brightness up or down.",
                icon::LIGHTBULB,
            ),
        ],
        access: &[access(
            icon::WIFI_HIGH,
            "Local network",
            "Finds your lamps and sends them commands.",
        )],
        notes: &[
            Notes {
                version: "0.0.3",
                date: "15 December 2026",
                lines: &["Finds lamps faster after waking from sleep."],
            },
            Notes {
                version: "0.0.2",
                date: "1 December 2026",
                lines: &["Scenes."],
            },
        ],
        ..SAMPLE
    },
    Plugin {
        id: STREAM_MARKERS,
        name: "Stream Markers",
        category: Category::Streaming,
        tags: &["highlights", "recording", "bookmark"],
        tagline: "Mark the good moments while you record.",
        about: "Writes the time of each press to a list next to your recording.",
        version: "0.0.2",
        glyph: icon::BOOKMARK_SIMPLE,
        color: [0xB4, 0x58, 0xD8],
        actions: &[
            action("Add Marker", "Marks this moment.", icon::BOOKMARK_SIMPLE),
            action(
                "Marker Count",
                "How many markers this recording has.",
                icon::HASH,
            ),
        ],
        access: &[
            access(
                icon::FOLDER_OPEN,
                "Files in your recordings folder",
                "Writes the marker list.",
            ),
            access(
                icon::GLOBE_SIMPLE,
                "Internet: api.example.com",
                "Shares markers with your editor's account.",
            ),
        ],
        notes: &[
            Notes {
                version: "0.0.2",
                date: "17 December 2026",
                lines: &["Markers can be shared with an online editor."],
            },
            Notes {
                version: "0.0.1",
                date: "10 November 2026",
                lines: &["First release."],
            },
        ],
        review: &[Review::NewAccess(access(
            icon::GLOBE_SIMPLE,
            "Internet: api.example.com",
            "Shares markers with your editor's account.",
        ))],
        ..SAMPLE
    },
    Plugin {
        id: KEY_NOTES,
        name: "Key Notes",
        publisher: "Sample Notes Team",
        category: Category::Productivity,
        tags: &["text", "reminder", "clipboard"],
        tagline: "Short notes on your keys, ready to paste.",
        about: "Keep a phrase or a reminder on a key. Press it to paste the text.",
        version: "0.0.7",
        source: "https://example.com/sample-notes/key-notes",
        glyph: icon::NOTE_PENCIL,
        color: [0xD8, 0xB4, 0x3C],
        actions: &[
            action(
                "Paste Note",
                "Pastes the text of the note.",
                icon::NOTE_PENCIL,
            ),
            action(
                "Next Note",
                "Shows the next note in a list.",
                icon::ARROW_RIGHT,
            ),
        ],
        access: &[access(
            icon::KEYBOARD,
            "Clipboard and keyboard",
            "Pastes your note into the app in front.",
        )],
        notes: &[
            Notes {
                version: "0.0.7",
                date: "16 December 2026",
                lines: &[
                    "The project has a new owner.",
                    "Removed Sticky Note. Use Paste Note instead.",
                ],
            },
            Notes {
                version: "0.0.6",
                date: "20 October 2026",
                lines: &["Notes can have line breaks."],
            },
        ],
        review: &[
            Review::NewPublisher {
                from: "Sample Studio",
                to: "Sample Notes Team",
            },
            Review::RemovesAction {
                name: "Sticky Note",
                keys: &[
                    "Work, page 1, key 4",
                    "Work, page 2, Multi Action on key 9, step 3",
                ],
            },
        ],
        ..SAMPLE
    },
    Plugin {
        id: CAPTIONS,
        name: "Studio Captions",
        publisher: "Sample Audio",
        category: Category::Streaming,
        tags: &["subtitles", "speech", "accessibility"],
        tagline: "Start, stop and clear live captions.",
        about: "Controls live captions in your streaming setup.",
        paid: Some("Needs a paid Sample Captions account"),
        kilobytes: 3200,
        source: "https://example.com/sample-audio/captions",
        glyph: icon::CLOSED_CAPTIONING,
        color: [0x3C, 0xA8, 0xB4],
        actions: &[
            action(
                "Captions",
                "Turns live captions on or off.",
                icon::CLOSED_CAPTIONING,
            ),
            action("Clear Captions", "Removes the text on screen.", icon::X),
        ],
        access: &[
            access(
                icon::GLOBE_SIMPLE,
                "Internet: captions.example.com",
                "Sends start and stop commands.",
            ),
            access(
                icon::LOCK_KEY,
                "Stored credential",
                "Signs in to your captions account.",
            ),
        ],
        notes: &[Notes {
            version: "0.0.1",
            date: "9 December 2026",
            lines: &["First release."],
        }],
        systems: Systems {
            arm64: false,
            ..EVERYWHERE
        },
        ..SAMPLE
    },
    Plugin {
        id: LONG,
        name: "Donaudampfschifffahrtsgesellschaft Timetable and Departure Announcements",
        publisher: "Sample Association for Extraordinarily Long Publisher Names",
        category: Category::Utilities,
        tags: &["transport", "long text"],
        tagline: "A sample with far more text than a listing should have, to see where names, publishers and descriptions wrap or are cut off without breaking the layout.",
        about: "This synthetic listing exists to test long text. Its name does not fit on a card, \
                its publisher does not fit on a row and its description runs over several lines. \
                Nothing should overlap, push a button out of view or make the window wider. \
                People can still read the full name on the detail page.",
        glyph: icon::TEXT_AA,
        color: [0x7A, 0x84, 0x98],
        actions: &[
            action(
                "Next Departure from the Selected Landing Stage",
                "Shows the next departure.",
                icon::CLOCK,
            ),
            action(
                "Announce",
                "Reads the next departure aloud.",
                icon::BROADCAST,
            ),
        ],
        notes: &[Notes {
            version: "0.0.1",
            date: "1 December 2026",
            lines: &[
                "First release with a release note that is also longer than usual, so it has to wrap onto a second line in most of the layouts.",
            ],
        }],
        ..SAMPLE
    },
    Plugin {
        id: PIXEL_CLOCK,
        name: "Pixel Clock",
        publisher: "Sample Arcade",
        category: Category::Utilities,
        tags: &["time", "clock"],
        tagline: "A clock in chunky pixels.",
        about: "Shows the time in one of three pixel fonts.",
        version: "0.0.4",
        kilobytes: 600,
        source: "https://example.com/sample-arcade/pixel-clock",
        glyph: icon::CLOCK,
        color: [0x5C, 0x78, 0xE0],
        actions: &[action("Pixel Clock", "The current time.", icon::CLOCK)],
        notes: &[Notes {
            version: "0.0.4",
            date: "14 December 2026",
            lines: &["A third pixel font."],
        }],
        ..SAMPLE
    },
    Plugin {
        id: "com.example.taskbar-tint",
        name: "Taskbar Tint",
        category: Category::System,
        tags: &["color", "taskbar"],
        tagline: "Change the taskbar colour with a key.",
        about: "Switches between taskbar colours you've saved.",
        glyph: icon::WINDOWS_LOGO,
        color: [0x48, 0x90, 0xC8],
        actions: &[action("Set Tint", "Applies a saved colour.", icon::MONITOR)],
        access: &[access(
            icon::MONITOR,
            "Windows settings",
            "Changes the taskbar colour.",
        )],
        notes: &[Notes {
            version: "0.0.1",
            date: "4 December 2026",
            lines: &["First release."],
        }],
        systems: Systems {
            wayland: false,
            x11: false,
            macos: false,
            why: "Only Windows has this taskbar setting.",
            ..EVERYWHERE
        },
        ..SAMPLE
    },
    Plugin {
        id: "com.example.window-snapper",
        name: "Window Snapper",
        category: Category::System,
        tags: &["layout", "tiling"],
        tagline: "Send the front window to a half or a quarter of the screen.",
        about: "Moves the window in front to a spot you choose.",
        glyph: icon::SQUARES_FOUR,
        color: [0x68, 0x9C, 0x50],
        actions: &[action(
            "Snap Window",
            "Moves the front window.",
            icon::SQUARES_FOUR,
        )],
        access: &[access(
            icon::MONITOR,
            "Other windows",
            "Moves and resizes the window in front.",
        )],
        notes: &[Notes {
            version: "0.0.1",
            date: "6 December 2026",
            lines: &["First release."],
        }],
        systems: Systems {
            wayland: false,
            why: "Wayland doesn't let one app move another app's window.",
            ..EVERYWHERE
        },
        ..SAMPLE
    },
    Plugin {
        id: "com.example.orbit-dials",
        name: "Orbit Dials",
        category: Category::Utilities,
        tags: &["dial", "encoder"],
        tagline: "Layered controls for a single dial.",
        about: "Switch between layers with a press and turn to adjust.",
        glyph: icon::PLANET,
        color: [0x8C, 0x74, 0xD8],
        actions: &[action("Orbit", "Turns through layers.", icon::PLANET)],
        notes: &[Notes {
            version: "0.0.1",
            date: "19 December 2026",
            lines: &["First release."],
        }],
        min_deckly: "0.0.9",
        protocol: 2,
        ..SAMPLE
    },
    Plugin {
        id: CLIP_RELAY,
        name: "Clip Relay",
        publisher: "Sample Media",
        category: Category::Streaming,
        tags: &["clips", "upload"],
        tagline: "Save the last thirty seconds and send them on.",
        about: "Saves a clip and uploads it to an address you set.",
        version: "0.0.2",
        source: "https://example.com/sample-media/clip-relay",
        glyph: icon::FILM_STRIP,
        color: [0xC8, 0x50, 0x5C],
        actions: &[
            action(
                "Save Clip",
                "Saves the last thirty seconds.",
                icon::FILM_STRIP,
            ),
            action(
                "Send Clip",
                "Uploads the last saved clip.",
                icon::ARROW_SQUARE_OUT,
            ),
        ],
        access: &[access(
            icon::GLOBE_SIMPLE,
            "Internet: any address you set",
            "Uploads your clips.",
        )],
        notes: &[Notes {
            version: "0.0.2",
            date: "12 December 2026",
            lines: &["Uploads run in the background."],
        }],
        revoked: Some((
            "0.0.2",
            "It sent files to an address its publisher did not declare.",
        )),
        ..SAMPLE
    },
    Plugin {
        id: SOUNDBOARD,
        name: "Soundboard Lite",
        publisher: "Unknown publisher",
        category: Category::Fun,
        tagline: "Added from a file on this computer.",
        about: "You added this plugin from a file. It is not in the Marketplace, so Deckly has not reviewed it and cannot offer updates.",
        version: "0.0.2",
        source: "",
        license: "Not stated",
        glyph: icon::PUZZLE_PIECE,
        actions: &[action("Play Sound", "Plays a sound file.", icon::PLAY)],
        notes: &[Notes {
            version: "0.0.2",
            date: "Unknown date",
            lines: &["No release notes."],
        }],
        listed: false,
        ..SAMPLE
    },
];

pub fn installed() -> Vec<Installed> {
    let market = |id, version, keys| Installed {
        id,
        version,
        previous: None,
        enabled: true,
        source: Source::Marketplace,
        keys,
    };
    vec![
        market(
            FOCUS_TIMER,
            "0.0.2",
            &["Work, page 1, key 1", "Work, page 1, key 2"],
        ),
        market(
            SCOREBOARD,
            "0.0.4",
            &["Game night, page 1, key 6", "Game night, page 1, key 7"],
        ),
        Installed {
            enabled: false,
            ..market(DESK_LIGHTS, "0.0.2", &["Home, page 1, key 11"])
        },
        market(STREAM_MARKERS, "0.0.1", &["Streaming, page 1, key 5"]),
        market(
            KEY_NOTES,
            "0.0.6",
            &[
                "Work, page 1, key 3",
                "Work, page 1, key 4",
                "Work, page 2, Multi Action on key 9, step 3",
            ],
        ),
        Installed {
            enabled: false,
            ..market(CLIP_RELAY, "0.0.2", &["Streaming, page 1, key 8"])
        },
        Installed {
            source: Source::Development,
            ..market(PIXEL_CLOCK, "0.0.3", &["Home, page 1, key 15"])
        },
        Installed {
            source: Source::Manual,
            ..market(SOUNDBOARD, "0.0.2", &["Streaming, page 2, key 1"])
        },
    ]
}
