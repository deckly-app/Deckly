//! Made-up catalogs for tests and for trying the window while developing
//! (`examples/marketplace_fixtures.rs`). Never part of Deckly itself: no
//! plugin, publisher or address here exists, and every catalog is signed
//! with keys that are made on the spot and thrown away.

use deckly_catalog::{
    Access, Action, Asset, Badge, Catalog, DecklyRange, Details, FORMAT, Image, Listing, Package,
    Publisher, Release, Session, Source, Target, sha256,
};
use deckly_trust::testing::{Authority, Edition, Files};
use image::{ExtendedColorType, ImageEncoder, Rgb, RgbImage, codecs::png::PngEncoder};
use semver::Version;
use std::collections::BTreeMap;

pub struct Fixture {
    pub catalog: Catalog,
    /// Details documents and images by their path on the host.
    pub files: Files,
}

impl Fixture {
    /// Everything a host serves for this catalog.
    pub fn publish(&self, authority: &Authority, edition: impl FnOnce(&mut Edition)) -> Files {
        let mut next = Edition::new(1, &serde_json::to_vec(&self.catalog).unwrap_or_default());
        edition(&mut next);
        let mut files = authority.publish(&next).unwrap_or_default();
        files.extend(self.files.clone());
        files
    }
}

const LINUX: &str = "x86_64-unknown-linux-gnu";
const WINDOWS: &str = "x86_64-pc-windows-msvc";
const MAC: &str = "aarch64-apple-darwin";
const INTEL_MAC: &str = "x86_64-apple-darwin";
const BOTH: &[Session] = &[Session::X11, Session::Wayland];

/// The parts of a listing that differ. The rest is filled in.
struct Sample {
    id: &'static str,
    name: &'static str,
    summary: &'static str,
    category: &'static str,
    actions: &'static [&'static str],
    targets: &'static [(&'static str, &'static [Session])],
    access: &'static [(&'static str, &'static str)],
    paid: &'static [&'static str],
    screenshots: u32,
}

const EVERYWHERE: &[(&str, &[Session])] =
    &[(LINUX, BOTH), (WINDOWS, &[]), (MAC, &[]), (INTEL_MAC, &[])];

const PLAIN: Sample = Sample {
    id: "",
    name: "",
    summary: "A made-up plugin for trying the Marketplace window.",
    category: "utilities",
    actions: &["Do Something"],
    targets: EVERYWHERE,
    access: &[],
    paid: &[],
    screenshots: 0,
};

const SAMPLES: [Sample; 12] = [
    Sample {
        id: "com.example.sky",
        name: "Sample Sky",
        summary: "Made-up sky conditions and the week ahead, right on your keys.",
        category: "Information",
        actions: &["Current Conditions", "Week Ahead", "Storm Radar"],
        access: &[
            ("Network: sky.example.com", "Loads the made-up conditions."),
            (
                "The place you enter",
                "Is sent to sky.example.com to find its conditions.",
            ),
        ],
        screenshots: 3,
        ..PLAIN
    },
    Sample {
        id: "com.example.dice",
        name: "Sample Dice",
        summary: "Roll imaginary dice, flip a coin or draw a number with one key.",
        category: "games",
        actions: &["Roll Dice", "Flip a Coin", "Draw a Number"],
        screenshots: 1,
        ..PLAIN
    },
    Sample {
        id: "com.example.translate",
        name: "Sample Translator",
        summary: "Translates the clipboard with a paid service that does not exist.",
        category: "Productivity",
        actions: &["Translate Clipboard"],
        access: &[
            (
                "Clipboard",
                "Reads the text to translate when you press the key.",
            ),
            (
                "Network: translate.example.com",
                "Sends that text to the service.",
            ),
        ],
        paid: &["Example Translate, from 5 euros a month"],
        ..PLAIN
    },
    Sample {
        id: "com.example.mac-notes",
        name: "Sample Mac Notes",
        summary: "Opens made-up notes. macOS only.",
        category: "notes",
        targets: &[(MAC, &[]), (INTEL_MAC, &[])],
        ..PLAIN
    },
    Sample {
        id: "com.example.wayland-only",
        name: "Sample Window Tiler",
        summary: "Arranges imaginary windows. On Linux it needs Wayland.",
        targets: &[(LINUX, &[Session::Wayland]), (WINDOWS, &[])],
        ..PLAIN
    },
    Sample {
        id: "com.example.future",
        name: "Sample From the Future",
        summary: "Needs a Deckly that is not out yet.",
        ..PLAIN
    },
    Sample {
        id: "com.example.retired",
        name: "Sample Retired",
        summary: "Was made for an older Deckly.",
        ..PLAIN
    },
    Sample {
        id: "com.example.timer",
        name: "Sample Focus Timer",
        summary: "Work and break timers that count down on the key.",
        category: "Productivity",
        actions: &["Start Timer", "Pause Timer"],
        ..PLAIN
    },
    Sample {
        id: "com.example.score",
        name: "Sample Scoreboard",
        summary: "Keep score for two teams from your keys.",
        category: "Games",
        actions: &["Add a Point", "Take a Point", "Reset"],
        ..PLAIN
    },
    Sample {
        id: "com.example.captions",
        name: "Sample Captions",
        summary: "Turns imaginary captions on and off.",
        category: "Streaming",
        actions: &["Toggle Captions"],
        ..PLAIN
    },
    Sample {
        id: "com.example.long",
        name: "Sample With a Remarkably Long Name That Goes On and On Until It Has to Be Cut Somewhere",
        summary: "A summary that uses all the room it may have, so that the window has to show \
                  what happens to texts that are much longer than anybody would like to read on \
                  one small card in a row of cards.",
        category: "Streaming",
        actions: &[
            "An Action With a Long Name That Says Exactly What Happens When You Press Its Key",
        ],
        access: &[(
            "Files: every made-up document in a folder with a long name that you choose yourself",
            "Averyveryverylongwordwithoutanyspacesthatstillhastobebrokensomewhereinsidethecolumn.",
        )],
        screenshots: 5,
        ..PLAIN
    },
    Sample {
        id: "com.deckly.sample-clock",
        name: "Sample Clock",
        summary: "Shows a made-up time in any time zone.",
        category: "Information",
        actions: &["Clock", "World Clock"],
        ..PLAIN
    },
];

/// The samples above and as many numbered ones as `count` needs.
pub fn catalog(count: usize) -> Fixture {
    let mut files = Files::new();
    let mut art = Art::default();
    let mut listings: Vec<Listing> = SAMPLES
        .iter()
        .take(count)
        .enumerate()
        .map(|(n, s)| listing(s, s.id.into(), s.name.into(), n, &mut art, &mut files))
        .collect();
    for n in listings.len()..count {
        let (what, category, action) = match n % 5 {
            0 => ("Timer", "Productivity", "Start Timer"),
            1 => ("Mixer", "Streaming", "Mute a Channel"),
            2 => ("Lamp", "Utilities", "Toggle Lamp"),
            3 => ("Counter", "Games", "Count Up"),
            _ => ("Ticker", "Information", "Show Next"),
        };
        let id = format!("com.example.number-{n}");
        let name = format!("Sample {what} {n}");
        let mut entry = listing(&PLAIN, id, name, n, &mut art, &mut files);
        for release in &mut entry.releases {
            release.categories = vec![category.into()];
            for a in &mut release.actions {
                a.name = action.into();
            }
        }
        listings.push(entry);
    }
    for listing in &mut listings {
        let id = listing.id.clone();
        let Some(release) = listing.releases.first_mut() else {
            continue;
        };
        match id.as_str() {
            "com.example.future" => {
                release.deckly.min = Version::new(0, 0, 99);
                release.protocol = 2;
            }
            "com.example.retired" => {
                release.deckly = DecklyRange {
                    min: Version::new(0, 0, 1),
                    below: Some(Version::new(0, 0, 5)),
                };
            }
            "com.deckly.sample-clock" => {
                listing.badge = Badge::Deckly;
                listing.publisher = Publisher {
                    id: "deckly".into(),
                    name: "Deckly".into(),
                };
            }
            // The newer release gave up X11; the older one stays on offer.
            "com.example.sky" => {
                let mut newer = release.clone();
                newer.version = Version::new(0, 0, 2);
                for t in newer.packages.iter_mut().flat_map(|p| &mut p.targets) {
                    t.sessions.retain(|s| *s == Session::Wayland);
                }
                let mut document = details(&SAMPLES[0], &id, &newer.version, &mut art, &mut files);
                document.changelog = "Uses the sky's own protocol on Linux, so it needs Wayland \
                                      there.\nShows the radar on two keys."
                    .into();
                newer.details = store(&document, &mut files);
                listing.releases.push(newer);
            }
            _ => {}
        }
    }
    let catalog = Catalog {
        format: FORMAT,
        listings,
    };
    Fixture { catalog, files }
}

fn listing(
    sample: &Sample,
    id: String,
    name: String,
    n: usize,
    art: &mut Art,
    files: &mut Files,
) -> Listing {
    let repository = format!(
        "https://github.com/deckly-fixtures/{}",
        id.replace('.', "-")
    );
    let version = Version::new(0, 0, 1);
    let document = details(sample, &id, &version, art, files);
    let actions = sample.actions.iter().enumerate();
    let release = Release {
        name,
        summary: sample.summary.into(),
        license: "MIT".into(),
        categories: vec![sample.category.into()],
        tags: vec!["fixture".into()],
        actions: actions
            .map(|(i, a)| Action {
                id: format!("{id}.action{i}"),
                name: (*a).into(),
            })
            .collect(),
        deckly: DecklyRange {
            min: Version::new(0, 0, 4),
            below: None,
        },
        protocol: 1,
        source: Source {
            repository: repository.clone(),
            revision: "db4dd16541df373c1cacab2a39e626d7d34b9358".into(),
        },
        packages: vec![Package {
            url: format!("{repository}/releases/download/v{version}/{id}.decklyPlugin"),
            bytes: 900_000 + n as u64,
            sha256: sha256(id.as_bytes()),
            targets: sample
                .targets
                .iter()
                .map(|(target, sessions)| Target {
                    target: (*target).into(),
                    sessions: sessions.to_vec(),
                })
                .collect(),
        }],
        icon: art.image(128, 128, n as u32 % 24, files),
        details: store(&document, files),
        version,
    };
    let (publisher, name) = match n % 3 {
        0 => ("example-sky-labs", "Example Sky Labs"),
        1 => ("sample-studio", "Sample Studio"),
        _ => ("sample-arcade", "Sample Arcade"),
    };
    Listing {
        id,
        publisher: Publisher {
            id: publisher.into(),
            name: name.into(),
        },
        badge: Badge::Community,
        repository,
        releases: vec![release],
    }
}

fn details(
    sample: &Sample,
    id: &str,
    version: &Version,
    art: &mut Art,
    files: &mut Files,
) -> Details {
    let shots = 0..sample.screenshots;
    Details {
        id: id.into(),
        version: version.clone(),
        description: format!(
            "{}\n\nThis listing is made up. No such plugin, publisher or service exists; it is \
             here to try the Marketplace window.",
            sample.summary
        ),
        changelog: "First made-up release.".into(),
        access: sample
            .access
            .iter()
            .map(|(what, why)| Access {
                what: (*what).into(),
                why: (*why).into(),
            })
            .collect(),
        paid_services: sample.paid.iter().map(|p| (*p).into()).collect(),
        support_url: "https://github.com/deckly-fixtures/support/issues".into(),
        screenshots: shots.map(|n| art.image(960, 600, n, files)).collect(),
        banner: (sample.screenshots > 1).then(|| art.image(1080, 240, 7, files)),
    }
}

fn store(details: &Details, files: &mut Files) -> Asset {
    let bytes = serde_json::to_vec(details).unwrap_or_default();
    let asset = Asset {
        sha256: sha256(&bytes),
        bytes: bytes.len() as u64,
    };
    files.insert(asset.details_path(), bytes);
    asset
}

/// Drawn pictures, each made once.
#[derive(Default)]
struct Art(BTreeMap<(u32, u32, u32), Image>);

impl Art {
    fn image(&mut self, width: u32, height: u32, n: u32, files: &mut Files) -> Image {
        let drawn = self.0.entry((width, height, n)).or_insert_with(|| {
            let bytes = draw(width, height, n);
            let image = Image {
                sha256: sha256(&bytes),
                bytes: bytes.len() as u64,
                width,
                height,
            };
            files.insert(image.path(), bytes);
            image
        });
        drawn.clone()
    }
}

/// A grid of keys on a coloured ground.
fn draw(width: u32, height: u32, n: u32) -> Vec<u8> {
    let hue = |shift: u32| 90 + ((n * 67 + shift) % 140) as u8;
    let ground = [hue(0) / 2, hue(50) / 2, hue(100) / 2];
    let key = [hue(0), hue(50), hue(100)];
    let columns = if width == height { 2 } else { 5 };
    let pitch = width / columns;
    let picture = RgbImage::from_fn(width, height, |x, y| {
        let inside = |v: u32| (pitch / 8..pitch - pitch / 8).contains(&(v % pitch));
        let lit = inside(x) && inside(y) && !(x / pitch + y / pitch + n).is_multiple_of(3);
        let shade = |c: u8| c - (u32::from(c) * y / height / 3) as u8;
        Rgb(if lit { key } else { ground }.map(shade))
    });
    let mut out = Vec::new();
    // Drawing into memory cannot fail; an empty file would fail the catalog.
    let _ = PngEncoder::new(&mut out).write_image(
        picture.as_raw(),
        width,
        height,
        ExtendedColorType::Rgb8,
    );
    out
}
