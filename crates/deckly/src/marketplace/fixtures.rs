//! Made-up catalogs for tests and for trying the window while developing
//! (`examples/marketplace_fixtures.rs`). Never part of Deckly itself: no
//! plugin, publisher or address here exists, and every catalog is signed
//! with keys that are made on the spot and thrown away.

use deckly_catalog::{
    Access, Action, Asset, Badge, Catalog, DecklyRange, Deprecated, Details, FORMAT, Image,
    Listing, Package, Publisher, Release, Revocation, Revocations, Session, Source, Target,
    Withheld, sha256,
};
use deckly_plugin_host::proto::{self, PluginMessage, encode_message};
use deckly_trust::testing::{Authority, Edition, Files};
use image::{ExtendedColorType, ImageEncoder, Rgb, RgbImage, codecs::png::PngEncoder};
use semver::Version;
use std::collections::{BTreeMap, HashMap};
use std::io::{Read, Write};
use std::net::{Ipv4Addr, SocketAddr, TcpListener, TcpStream};
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};
use std::time::Duration;

#[path = "../../../deckly-plugin-host/tests/plugin/mod.rs"]
pub mod plugin;

pub struct Fixture {
    pub catalog: Catalog,
    pub revocations: Revocations,
    /// Details documents and images by their path on the host.
    pub files: Files,
    /// Plugin packages by the path of their address.
    pub packages: Files,
}

impl Fixture {
    /// Everything a host serves for this catalog.
    pub fn publish(&self, authority: &Authority, edition: impl FnOnce(&mut Edition)) -> Files {
        let mut next = Edition::new(1, &serde_json::to_vec(&self.catalog).unwrap_or_default());
        next.revocations = serde_json::to_vec(&self.revocations).unwrap_or_default();
        edition(&mut next);
        let mut files = authority.publish(&next).unwrap_or_default();
        files.extend(self.files.clone());
        files
    }

    /// Lists a newer release of a plugin. It is like the newest one there
    /// is, but for what `edit` changes. Returns the path of its package.
    pub fn add_release(
        &mut self,
        id: &str,
        version: Version,
        edit: impl FnOnce(&mut Next),
    ) -> String {
        let mut listings = self.catalog.listings.iter_mut();
        let Some(listing) = listings.find(|l| l.id == id) else {
            return String::new();
        };
        let Some(newest) = listing.releases.iter().max_by_key(|r| &r.version) else {
            return String::new();
        };
        let details = self.files.get(&newest.details.details_path());
        let Some(details) = details.and_then(|d| serde_json::from_slice(d).ok()) else {
            return String::new();
        };
        let mut next = Next {
            release: newest.clone(),
            details,
            publisher: listing.publisher.clone(),
            repository: listing.repository.clone(),
            run: RUN.into(),
            settings: serde_json::json!({}),
            padding: 0,
        };
        next.release.version = version.clone();
        next.details.version = version.clone();
        next.details.changelog = format!("What is new in the made-up version {version}.");
        edit(&mut next);
        let release = &mut next.release;
        release.source.repository.clone_from(&next.repository);
        release.details = store(&next.details, &mut self.files);
        let icon = self.files.get(&release.icon.path());
        let icon = icon.cloned().unwrap_or_default();
        let settings = PluginMessage::SetGlobalSettings {
            settings: next.settings,
        };
        let mut extra = vec![("settings", encode_message(&settings).unwrap_or_default())];
        if next.padding > 0 {
            extra.push(("more", noise(next.padding)));
        }
        let bytes = package(id, release, &icon, &program(id, &version, &next.run), extra);
        let path = list_package(&next.repository, id, release, &bytes);
        self.packages.insert(path.clone(), bytes);
        listing.publisher = next.publisher;
        listing.repository = next.repository;
        listing.releases.push(next.release);
        path
    }

    /// Revokes a release: it leaves the catalog, and its copies must stop.
    #[cfg_attr(test, allow(dead_code))]
    pub fn revoke(&mut self, id: &str, version: &Version, reason: &str) {
        for listing in self.catalog.listings.iter_mut().filter(|l| l.id == id) {
            for release in listing.releases.iter().filter(|r| r.version == *version) {
                let mut packages: Vec<_> =
                    release.packages.iter().map(|p| p.sha256.clone()).collect();
                packages.dedup();
                self.revocations.revocations.push(Revocation {
                    id: id.into(),
                    version: version.clone(),
                    packages,
                    reason: reason.into(),
                    since: SINCE.into(),
                });
            }
            listing.releases.retain(|r| r.version != *version);
        }
        self.catalog.listings.retain(|l| !l.releases.is_empty());
    }

    fn withhold(&mut self, id: &str, reason: &str) -> Vec<Withheld> {
        let listings = std::mem::take(&mut self.catalog.listings);
        let (out, stay) = listings.into_iter().partition(|l| l.id == id);
        self.catalog.listings = stay;
        let withheld = |listing| Withheld {
            since: SINCE.into(),
            reason: reason.into(),
            listing,
        };
        Vec::into_iter(out).map(withheld).collect()
    }

    #[cfg_attr(test, allow(dead_code))]
    pub fn suspend(&mut self, id: &str, reason: &str) {
        let out = self.withhold(id, reason);
        self.catalog.suspended.extend(out);
    }

    #[cfg_attr(test, allow(dead_code))]
    pub fn unlist(&mut self, id: &str, reason: &str) {
        let out = self.withhold(id, reason);
        self.catalog.unlisted.extend(out);
    }

    #[cfg_attr(test, allow(dead_code))]
    pub fn deprecate(&mut self, id: &str, reason: &str, replacement: &str) {
        for listing in self.catalog.listings.iter_mut().filter(|l| l.id == id) {
            listing.deprecated = Some(Deprecated {
                since: SINCE.into(),
                reason: reason.into(),
                replacement: Some(replacement.into()),
            });
        }
    }

    /// Newer releases of several plugins, one for each way an update can go,
    /// and one plugin for each thing that maintainers can decide later.
    /// The numbered ones all get a plain update. Needs the first twelve.
    #[cfg_attr(test, allow(dead_code))]
    pub fn add_updates(&mut self) {
        let next = Version::new(0, 0, 2);
        self.add_release("com.example.timer", next.clone(), |new| {
            new.details.changelog = "The timer beeps when it ends.\nIt no longer drifts when the \
                                     computer sleeps."
                .into();
        });
        self.add_release("com.example.translate", next.clone(), |new| {
            new.publisher.name = "Sample Arcade International".into();
            new.repository = "https://github.com/deckly-fixtures/translator".into();
            new.details.changelog = "Translates whole documents.".into();
            new.details.access.push(Access {
                what: "Files: documents that you choose".into(),
                why: "Reads the document to translate.".into(),
            });
            if let Some(first) = new.details.access.first_mut() {
                first.why = "Reads the text to translate whenever it changes.".into();
            }
            new.details
                .paid_services
                .push("Example Documents, from 9 euros a month".into());
            new.release.actions = vec![Action {
                id: "com.example.translate.document".into(),
                name: "Translate Document".into(),
            }];
        });
        self.add_release("com.example.captions", next.clone(), |new| {
            new.details.changelog = "This one stops right after it starts.".into();
            new.run = "exit 3".into();
        });
        self.add_release("com.deckly.sample-clock", next.clone(), |new| {
            new.details.changelog = "Knows more made-up time zones.".into();
        });
        self.add_release("com.example.dice", next, |new| {
            new.details.changelog = "Rolls the dice here and tells nobody.".into();
        });
        let numbered = (12..self.catalog.listings.len()).map(|n| format!("com.example.number-{n}"));
        for id in numbered.collect::<Vec<_>>() {
            self.add_release(&id, Version::new(0, 0, 2), |_| {});
        }
        let first = Version::new(0, 0, 1);
        self.revoke(
            "com.example.dice",
            &first,
            "It sent every roll to a stranger.",
        );
        self.suspend("com.example.long", "Under review by the maintainers.");
        self.unlist(
            "com.deckly.sample-clock",
            "It will not be developed further.",
        );
        self.deprecate(
            "com.example.score",
            "Nobody looks after it any more.",
            "com.example.timer",
        );
    }
}

/// When the maintainers decided everything here.
const SINCE: &str = "2026-02-01T10:00:00Z";

/// A release for [`Fixture::add_release`].
pub struct Next {
    pub release: Release,
    pub details: Details,
    pub publisher: Publisher,
    pub repository: String,
    /// What its program does, as a shell script. `ready` and `settings` are messages that
    /// it can send.
    pub run: String,
    /// The plugin-wide settings in the message `settings`.
    pub settings: serde_json::Value,
    /// Bytes of one more file, so that unpacking takes a while.
    pub padding: u32,
}

/// Says that it is ready and stays, and with it the pipe that says so.
const RUN: &str = "cat ready\ncat >/dev/null";

/// Puts a package's address into its release. Returns the path of that.
fn list_package(repository: &str, id: &str, release: &mut Release, bytes: &[u8]) -> String {
    let version = &release.version;
    let url = format!("{repository}/releases/download/v{version}/{id}.decklyPlugin");
    let path = url.trim_start_matches("https://github.com").to_owned();
    for listed in &mut release.packages {
        listed.url.clone_from(&url);
        listed.bytes = bytes.len() as u64;
        listed.sha256 = sha256(bytes);
    }
    path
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

/// One of each badge has a larger package, so that its download takes a
/// while.
const LARGE: [&str; 2] = ["com.example.sky", "com.deckly.sample-clock"];
const PADDING: u32 = 600_000;

/// A plugin that leaves a line in `started.txt` in the configuration folder
/// and then does what `run` says.
fn program(id: &str, version: &Version, run: &str) -> Vec<u8> {
    let script = format!("echo '{id} {version}' >> ../../started.txt\n{run}");
    plugin::program(&script).unwrap_or_else(|why| {
        eprintln!("the sample plugins will not start: {why}");
        script.into_bytes()
    })
}

fn package(
    id: &str,
    release: &Release,
    icon: &[u8],
    program: &[u8],
    extra: Vec<(&str, Vec<u8>)>,
) -> Vec<u8> {
    let version = &release.version;
    let actions = release.actions.iter();
    let programs = EVERYWHERE.iter().map(|(target, _)| (*target, "run"));
    let actions =
        actions.map(|a| serde_json::json!({"id": a.id, "name": a.name, "icon": "icon.png"}));
    let manifest = serde_json::json!({
        "id": id,
        "name": release.name,
        "version": version.to_string(),
        "protocol": proto::PROTOCOL,
        "icon": "icon.png",
        "programs": programs.collect::<BTreeMap<_, _>>(),
        "actions": actions.collect::<Vec<_>>(),
    });
    let ready = PluginMessage::Ready {
        protocol: proto::PROTOCOL,
        sdk: String::new(),
    };
    let mut files = vec![
        (proto::MANIFEST_FILE, manifest.to_string().into_bytes()),
        ("icon.png", icon.to_vec()),
        ("ready", encode_message(&ready).unwrap_or_default()),
        ("run", program.to_vec()),
    ];
    files.extend(extra);
    if LARGE.contains(&id) {
        files.push(("padding", noise(PADDING)));
    }
    let mut zip = zip::ZipWriter::new(std::io::Cursor::new(Vec::new()));
    let options = zip::write::SimpleFileOptions::default()
        .compression_method(zip::CompressionMethod::Stored)
        .unix_permissions(0o755);
    for (name, bytes) in files {
        let _ = zip.start_file(format!("{id}/{name}"), options);
        let _ = zip.write_all(&bytes);
    }
    // An empty file would fail the catalog.
    zip.finish().map(|out| out.into_inner()).unwrap_or_default()
}

fn noise(bytes: u32) -> Vec<u8> {
    let byte = |n: u32| (n.wrapping_mul(2_654_435_761) >> 13) as u8;
    (0..bytes).map(byte).collect()
}

/// What a [`Server`] answers for a path. The example that serves a catalog
/// uses only the first ones.
#[derive(Clone)]
#[cfg_attr(not(test), allow(dead_code))]
pub enum Serve {
    File(Vec<u8>),
    /// Slowly: this many bytes a second.
    Slow(Vec<u8>, usize),
    /// The first byte, and the rest once this is true.
    Held(Vec<u8>, Arc<AtomicBool>),
    /// To another path of the server.
    Redirect(String),
    Elsewhere(String),
    Missing,
    /// This status, with a page that says so.
    Error(&'static str),
    /// Promises more than it sends.
    Broken(Vec<u8>),
    /// Without a length and without an end.
    Endless,
    /// Takes the question and does not answer.
    Silent,
}

/// A small web server on this computer, for packages.
pub struct Server {
    at: SocketAddr,
    files: Arc<Mutex<HashMap<String, Serve>>>,
    stop: Arc<AtomicBool>,
    /// How many it answers right now, and the most there have been.
    busy: Arc<(AtomicUsize, AtomicUsize)>,
    /// The first requests, word for word.
    asked: Arc<Mutex<Vec<String>>>,
}

fn lock<T>(value: &Mutex<T>) -> MutexGuard<'_, T> {
    value.lock().unwrap_or_else(PoisonError::into_inner)
}

impl Server {
    pub fn start() -> std::io::Result<Self> {
        let listener = TcpListener::bind((Ipv4Addr::LOCALHOST, 0))?;
        let server = Self {
            at: listener.local_addr()?,
            files: Arc::default(),
            stop: Arc::default(),
            busy: Arc::default(),
            asked: Arc::default(),
        };
        let (files, stop) = (server.files.clone(), server.stop.clone());
        let (busy, asked) = (server.busy.clone(), server.asked.clone());
        std::thread::spawn(move || {
            for stream in listener.incoming() {
                if stop.load(Ordering::Relaxed) {
                    return;
                }
                let (files, stop, busy) = (files.clone(), stop.clone(), busy.clone());
                let asked = asked.clone();
                std::thread::spawn(move || {
                    let now = busy.0.fetch_add(1, Ordering::SeqCst) + 1;
                    busy.1.fetch_max(now, Ordering::SeqCst);
                    let _ = stream.and_then(|s| answer(s, &files, &asked, &stop));
                    busy.0.fetch_sub(1, Ordering::SeqCst);
                });
            }
        });
        Ok(server)
    }

    pub fn address(&self) -> String {
        format!("http://{}", self.at)
    }

    /// The most downloads at the same time since this was last asked.
    #[cfg_attr(not(test), allow(dead_code))]
    pub fn most_at_once(&self) -> usize {
        self.busy.1.swap(0, Ordering::SeqCst)
    }

    #[cfg_attr(not(test), allow(dead_code))]
    pub fn asked(&self) -> Vec<String> {
        lock(&self.asked).clone()
    }

    pub fn put(&self, path: &str, serve: Serve) {
        lock(&self.files).insert(path.to_owned(), serve);
    }
}

impl Drop for Server {
    fn drop(&mut self) {
        self.stop.store(true, Ordering::Relaxed);
        let _ = TcpStream::connect(self.at);
    }
}

fn answer(
    mut stream: TcpStream,
    files: &Mutex<HashMap<String, Serve>>,
    requests: &Mutex<Vec<String>>,
    stop: &AtomicBool,
) -> std::io::Result<()> {
    let mut asked = Vec::new();
    while !asked.ends_with(b"\r\n\r\n") {
        let mut byte = [0];
        if asked.len() > 16_384 || stream.read(&mut byte)? == 0 {
            return Ok(());
        }
        asked.extend(byte);
    }
    let asked = String::from_utf8_lossy(&asked).into_owned();
    {
        let mut requests = lock(requests);
        if requests.len() < 1000 {
            requests.push(asked.clone());
        }
    }
    let path = asked.split(' ').nth(1).unwrap_or_default();
    let here = stream.local_addr()?;
    let serve = lock(files).get(path).cloned().unwrap_or(Serve::Missing);
    let to = |place: String| format!("302 Found\r\nLocation: {place}\r\nContent-Length: 0");
    let (head, body) = match &serve {
        Serve::File(b) | Serve::Slow(b, _) | Serve::Held(b, _) => {
            (format!("200 OK\r\nContent-Length: {}", b.len()), &b[..])
        }
        Serve::Redirect(path) => (to(format!("http://{here}{path}")), &[][..]),
        Serve::Elsewhere(place) => (to(place.clone()), &[][..]),
        Serve::Missing => ("404 Not Found\r\nContent-Length: 0".into(), &[][..]),
        Serve::Error(status) => {
            let page = b"<h1>error</h1>";
            let head = format!("{status}\r\nContent-Length: {}", page.len());
            (head, &page[..])
        }
        Serve::Broken(b) => (format!("200 OK\r\nContent-Length: {}", b.len() + 1), &b[..]),
        Serve::Endless => ("200 OK".into(), &[][..]),
        Serve::Silent => {
            while !stop.load(Ordering::Relaxed) {
                std::thread::sleep(Duration::from_millis(20));
            }
            return Ok(());
        }
    };
    write!(stream, "HTTP/1.1 {head}\r\nConnection: close\r\n\r\n")?;
    match &serve {
        Serve::Slow(_, rate) => {
            for part in body.chunks((rate / 20).max(1)) {
                std::thread::sleep(Duration::from_millis(50));
                stream.write_all(part)?;
            }
            Ok(())
        }
        Serve::Held(_, open) => {
            let (first, rest) = body.split_at(body.len().min(1));
            stream.write_all(first)?;
            while !open.load(Ordering::Relaxed) && !stop.load(Ordering::Relaxed) {
                std::thread::sleep(Duration::from_millis(5));
            }
            stream.write_all(rest)
        }
        // Ends when the other side has had enough.
        Serve::Endless => loop {
            stream.write_all(&[0; 65_536])?;
        },
        _ => stream.write_all(body),
    }
}

/// The samples above and as many numbered ones as `count` needs.
#[cfg_attr(not(test), allow(dead_code))]
pub fn catalog(count: usize) -> Fixture {
    catalog_with(count, 24)
}

/// The same with this many different icons.
pub fn catalog_with(count: usize, icons: u32) -> Fixture {
    let mut files = Files::new();
    let mut packages = Files::new();
    let mut art = Art {
        icons: icons.max(1),
        drawn: BTreeMap::new(),
    };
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
    // Last, so that each package holds what the listing says.
    for (n, listing) in listings.iter_mut().enumerate() {
        for release in &mut listing.releases {
            let icon = files.get(&release.icon.path()).cloned().unwrap_or_default();
            // Only so many are ever installed, and on Windows each program
            // takes room.
            let program = match n {
                0..200 => program(&listing.id, &release.version, RUN),
                _ => RUN.into(),
            };
            let bytes = package(&listing.id, release, &icon, &program, Vec::new());
            let path = list_package(&listing.repository, &listing.id, release, &bytes);
            packages.insert(path, bytes);
        }
    }
    let catalog = Catalog {
        format: FORMAT,
        listings,
        unlisted: Vec::new(),
        suspended: Vec::new(),
    };
    Fixture {
        catalog,
        revocations: Revocations::default(),
        files,
        packages,
    }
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
            // Filled in at the end.
            url: String::new(),
            bytes: 0,
            sha256: String::new(),
            targets: sample
                .targets
                .iter()
                .map(|(target, sessions)| Target {
                    target: (*target).into(),
                    sessions: sessions.to_vec(),
                })
                .collect(),
        }],
        icon: art.image(128, 128, n as u32 % art.icons, files),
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
        deprecated: None,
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
struct Art {
    icons: u32,
    drawn: BTreeMap<(u32, u32, u32), Image>,
}

impl Art {
    fn image(&mut self, width: u32, height: u32, n: u32, files: &mut Files) -> Image {
        let drawn = self.drawn.entry((width, height, n)).or_insert_with(|| {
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
        // The colours repeat; these dots do not.
        if y == 0 && x < 32 && (n / 24) >> x & 1 == 1 {
            return Rgb([255; 3]);
        }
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
