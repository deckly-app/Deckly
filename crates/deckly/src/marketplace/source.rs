//! Where the Marketplace's catalog and files come from. Everything here
//! runs on its own threads: reading, verifying and decoding never happen in
//! the window's.
//!
//! The catalog is verified by `deckly-trust`, which also keeps the last
//! accepted one for browsing offline. Details and images are named after
//! their content in that catalog; `deckly-catalog` compares each one, also
//! when it comes from the folder of files that were loaded before.

use super::download::Route;
use super::listing::{self, Index, Listed, this_host};
use super::manage::MAX_AT_ONCE;
use super::site::Site;
use crate::prefs::shrink_to;
use deckly_catalog::{Client, Details, Host, Image, Offer};
use deckly_plugin_host::{Host as PluginHost, Revoked};
use deckly_trust::{Authorization, Fresh, Snapshot, Store, TrustRoot};
use eframe::egui::{Color32, ColorImage, Context};
use std::io::{Read, Write};
use std::path::{Path, PathBuf};
use std::sync::mpsc::{Receiver, Sender, channel};
use std::sync::{Arc, Mutex, PoisonError};
use std::time::SystemTime;

/// Files that were loaded before take at most this much room.
const MAX_CACHE_BYTES: u64 = 256 * 1024 * 1024;
/// Long side of a decoded icon, in pixels: the largest one shown is 72
/// points, at more than twice the normal scale.
const ICON_PIXELS: u32 = 192;
/// Long side of a decoded screenshot or banner.
const PICTURE_PIXELS: u32 = 1600;
/// The largest image the format allows, at 16 bits per channel.
const MAX_DECODE_BYTES: u64 = 160 * 1024 * 1024;

pub(super) type Body = Box<dyn Read>;
/// Opens a file of the Marketplace by its relative path. `Ok(None)` means
/// that the host says it does not exist. An error means that the host could
/// not be reached. It needs a time limit of its own.
pub(super) type Open = dyn Fn(&str) -> Result<Option<Body>, String> + Send + Sync;

/// A Marketplace to browse.
#[derive(Clone)]
pub struct Source {
    store: Store,
    files: PathBuf,
    pub(super) open: Arc<Open>,
    /// The last catalog that was checked with the host in this run. Only
    /// this allows an install; the saved one never does.
    newest: Arc<Mutex<Option<Fresh>>>,
    /// Hears of every list of revoked releases that was just checked.
    plugins: Arc<Mutex<Option<PluginHost>>>,
    pub route: Route,
    /// Made-up listings, signed with test keys. The window says so.
    pub test: bool,
}

/// Why nothing newer could be loaded.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Problem {
    /// The host could not be reached.
    Offline(String),
    /// What it sent, or what is saved here, was not accepted.
    Refused(String),
}

/// A verified catalog, ready to browse.
pub struct Loaded {
    pub index: Index,
    /// When the publisher signed it.
    pub issued: SystemTime,
}

pub enum Update {
    /// The catalog saved on this computer, if there is one. The host is
    /// asked next.
    Saved(Option<Loaded>),
    /// The host was asked. `None`: the saved catalog is the current one.
    Checked(Result<Option<Loaded>, Problem>),
}

impl Source {
    /// The Marketplace this Deckly browses, signed for the production root:
    /// no other root is ever trusted here. `None` without a data folder.
    pub fn configured() -> Option<Self> {
        #[cfg(feature = "test-marketplace")]
        if let Some(folder) = std::env::var_os("DECKLY_TEST_MARKETPLACE") {
            return Self::test_folder(Path::new(&folder))
                .inspect_err(|e| eprintln!("deckly: no test Marketplace: {e}"))
                .ok();
        }
        let root = TrustRoot::production().ok()?;
        // Only here, behind the production root, is anything asked for on
        // the web.
        Some(Self::new(
            &crate::store::data_dir()?.join("marketplace"),
            root,
            Self::web(Site::production()),
        ))
    }

    /// Reads the files of the Marketplace from the web.
    pub(super) fn web(site: Site) -> Arc<Open> {
        Arc::new(move |path: &str| {
            let file = site.read(path)?;
            Ok(file.map(|bytes| Box::new(std::io::Cursor::new(bytes)) as Body))
        })
    }

    fn new(dir: &Path, root: TrustRoot, open: Arc<Open>) -> Self {
        Self {
            store: Store::new(dir.join("trust"), root),
            files: dir.join("files"),
            open,
            newest: Arc::default(),
            plugins: Arc::default(),
            route: Route::Web,
            test: false,
        }
    }

    /// Made-up listings from a folder that `examples/marketplace_fixtures.rs`
    /// wrote. Only in development builds with the feature `test-marketplace`.
    #[cfg(any(test, feature = "test-marketplace"))]
    pub fn test_folder(folder: &Path) -> Result<Self, String> {
        let root = std::fs::read(folder.join("root.json")).map_err(|e| e.to_string())?;
        let dir = crate::store::data_dir().ok_or("no data folder")?;
        let host = folder.join("host");
        let open = move |path: &str| match std::fs::File::open(host.join(path)) {
            Ok(file) => Ok(Some(Box::new(file) as Body)),
            Err(_) if host.is_dir() => Ok(None),
            Err(e) => Err(e.to_string()),
        };
        let server = std::env::var("DECKLY_TEST_PACKAGES").ok();
        // Only this computer: these packages are asked for without https.
        let server = server.filter(|s| s.starts_with("http://127.0.0.1:"));
        Ok(Self {
            test: true,
            route: server.map_or(Route::Web, Route::Local),
            ..Self::new(
                &dir.join("test-marketplace"),
                TrustRoot::test(&root)?,
                Arc::new(open),
            )
        })
    }

    /// Loads the saved catalog, then asks the host for a newer one.
    pub fn load(&self, ctx: &Context, host: Host) -> std::io::Result<Receiver<Update>> {
        let source = self.clone();
        spawn("deckly-catalog", ctx, move |send| {
            // A saved catalog that is damaged is as good as none: the next
            // one replaces it.
            let saved = source.store.cached().ok().flatten();
            let show = |s: &Snapshot| Loaded {
                index: index(s, &host),
                issued: s.issued(),
            };
            if !send(Update::Saved(saved.as_ref().map(show))) {
                return;
            }
            let checked = source.refresh().map(|fresh| {
                let new = saved.is_none_or(|s| {
                    s.bytes() != fresh.bytes() || s.revocations() != fresh.revocations()
                });
                new.then(|| show(&fresh))
            });
            send(Update::Checked(checked));
        })
    }

    /// The folder with everything Deckly keeps for this Marketplace.
    pub fn folder(&self) -> &Path {
        self.files.parent().unwrap_or(&self.files)
    }

    /// Deletes the details and pictures that were loaded before, and says how
    /// many bytes they had. The catalog itself stays, and with it what is
    /// known about revoked releases.
    pub fn clear_cache(&self) -> std::io::Result<u64> {
        clear(&self.files)
    }

    /// The catalog saved on this computer, without asking the host.
    pub fn saved(&self, host: &Host) -> Option<Index> {
        let saved = self.store.cached().ok().flatten()?;
        Some(index(&saved, host))
    }

    /// The packages that the saved catalog says are revoked, also when it
    /// has expired. None when it is damaged: then only the copies on this
    /// computer remember.
    pub fn revoked(&self) -> Vec<Revoked> {
        let saved = self.store.cached().ok().flatten();
        saved.as_ref().map(revoked).unwrap_or_default()
    }

    /// Tells `host` from now on what is revoked, each time this catalog was
    /// checked, whoever asked for that.
    pub fn protect(&self, host: &PluginHost) {
        let mut plugins = self.plugins.lock().unwrap_or_else(PoisonError::into_inner);
        *plugins = Some(host.clone());
    }

    /// Asks the host for the current catalog, and waits for it.
    pub fn check(&self, host: &Host) -> Result<Index, Problem> {
        Ok(index(&self.refresh()?, host))
    }

    /// The details of a release, which the catalog names by their content.
    /// Reads files and may wait for the host.
    pub fn details(&self, plugin: &Listed) -> Result<Details, Problem> {
        let mut loader = Loader {
            cache: Cache::open(&self.files, MAX_CACHE_BYTES),
            open: self.open.clone(),
        };
        loader.load(|client| client.details(&plugin.files()))
    }

    /// The details of many releases, each with its place in `plugins`, a few
    /// at a time. Ends early when nobody listens any more.
    pub fn compare(
        &self,
        ctx: &Context,
        plugins: Vec<Arc<Listed>>,
    ) -> std::io::Result<Receiver<(usize, Result<Details, Problem>)>> {
        let source = self.clone();
        spawn("deckly-compare", ctx, move |send| {
            let next = Mutex::new(plugins.iter().enumerate());
            let take = || next.lock().unwrap_or_else(PoisonError::into_inner).next();
            let work = || {
                while let Some((at, plugin)) = take() {
                    if !send((at, source.details(plugin))) {
                        return;
                    }
                }
            };
            std::thread::scope(|threads| {
                for _ in 1..MAX_AT_ONCE.min(plugins.len()) {
                    // Without it the others do all of them.
                    let _ = std::thread::Builder::new().spawn_scoped(threads, work);
                }
                work();
            });
        })
    }

    fn refresh(&self) -> Result<Snapshot, Problem> {
        // The store refuses a second refresh meanwhile, and an install may
        // ask for one while the window loads.
        static ONE: Mutex<()> = Mutex::new(());
        let _one = ONE.lock().unwrap_or_else(PoisonError::into_inner);
        let mut offline = false;
        let fresh = self
            .store
            .refresh(|path| (self.open)(path).inspect_err(|_| offline = true))
            .map_err(|e| problem(offline, e))?;
        let snapshot = fresh.snapshot().clone();
        *self.newest.lock().unwrap_or_else(PoisonError::into_inner) = Some(fresh);
        let plugins = self.plugins.lock().unwrap_or_else(PoisonError::into_inner);
        if let Some(plugins) = &*plugins {
            // Before the next refresh, so that the lists arrive in order.
            plugins.set_revoked(revoked(&snapshot));
        }
        Ok(snapshot)
    }

    /// Allows the install of exactly the release that `plugin` shows, by a
    /// catalog that is current. Asks the host for one when there is none, or
    /// when the last one does not allow it any more. The error is for the
    /// user. Reads files and may wait for the host.
    pub fn authorize(&self, plugin: &Listed) -> Result<Authorization, String> {
        self.allow(plugin, Fresh::authorize)
    }

    /// The same for the update of a copy that is on this computer already.
    /// Plugins that are no longer listed still get those.
    pub fn authorize_update(&self, plugin: &Listed) -> Result<Authorization, String> {
        self.allow(plugin, Fresh::authorize_update)
    }

    fn allow(&self, plugin: &Listed, ask: Ask) -> Result<Authorization, String> {
        if let Some(Ok(allowed)) = self.by_newest(plugin, ask) {
            return Ok(allowed);
        }
        self.refresh().map_err(|problem| match problem {
            Problem::Offline(_) => "The Marketplace can't be reached. Deckly installs only from \
                                    a catalog that it has just checked."
                .to_owned(),
            Problem::Refused(why) => {
                format!("The current catalog could not be loaded and verified: {why:.200}.")
            }
        })?;
        self.by_newest(plugin, ask)
            .unwrap_or_else(|| Err("there is no current catalog".into()))
            .map_err(|why| {
                let why = why.trim_end_matches('.');
                format!("The current catalog does not allow it: {why:.200}.")
            })
    }

    fn by_newest(&self, plugin: &Listed, ask: Ask) -> Option<Result<Authorization, String>> {
        let newest = self.newest.lock().unwrap_or_else(PoisonError::into_inner);
        let fresh = newest.as_ref()?;
        let allow = || {
            let allowed = ask(fresh, &plugin.files())?;
            // What the user was asked depends on the badge, which the
            // authorization does not name.
            let mut listings = fresh.snapshot().catalog().all();
            let listed = listings.find(|l| l.id == plugin.id);
            if listed.is_none_or(|l| l.badge != plugin.badge) {
                return Err("its badge has changed".into());
            }
            if allowed.release().package_for(&this_host()) != Some(allowed.package()) {
                return Err("this release does not work on this computer".into());
            }
            Ok(allowed)
        };
        Some(allow())
    }

    /// An empty file without a name, for a package. It is gone once it is
    /// closed, also when Deckly is killed.
    pub fn scratch(&self) -> std::io::Result<std::fs::File> {
        let dir = self.folder();
        std::fs::create_dir_all(dir)?;
        tempfile::tempfile_in(dir)
    }

    /// Starts loading files on request, until the sender is dropped.
    pub fn files(&self, ctx: &Context) -> std::io::Result<Files> {
        let (requests, jobs) = channel();
        let source = self.clone();
        let results = spawn("deckly-marketplace", ctx, move |send| {
            let mut loader = Loader {
                cache: Cache::open(&source.files, MAX_CACHE_BYTES),
                open: source.open,
            };
            while let Ok(job) = jobs.recv() {
                if !send(loader.run(job)) {
                    return;
                }
            }
        })?;
        Ok(Files { requests, results })
    }
}

/// [`Fresh::authorize`] or [`Fresh::authorize_update`].
type Ask = fn(&Fresh, &Offer) -> Result<Authorization, String>;

fn index(snapshot: &Snapshot, host: &Host) -> Index {
    Index::of(snapshot.catalog(), snapshot.revocations(), host)
}

fn revoked(snapshot: &Snapshot) -> Vec<Revoked> {
    let all = snapshot.revocations().revocations.iter();
    all.flat_map(|r| {
        // It goes into sentences.
        let reason = listing::clean(&r.reason);
        let reason = reason.trim().trim_end_matches('.').to_owned();
        r.packages.iter().map(move |package| Revoked {
            sha256: package.clone(),
            reason: reason.clone(),
        })
    })
    .collect()
}

fn problem(offline: bool, error: String) -> Problem {
    if offline {
        Problem::Offline(error)
    } else {
        Problem::Refused(error)
    }
}

/// Runs `work` on its own thread. Its `send` wakes the window, and says
/// whether anybody still listens.
fn spawn<T: Send + 'static>(
    name: &str,
    ctx: &Context,
    work: impl FnOnce(&(dyn Fn(T) -> bool + Sync)) + Send + 'static,
) -> std::io::Result<Receiver<T>> {
    let (tx, rx) = channel();
    let ctx = ctx.clone();
    std::thread::Builder::new()
        .name(name.into())
        .spawn(move || {
            work(&|value| {
                let heard = tx.send(value).is_ok();
                super::wake(&ctx);
                heard
            });
        })?;
    Ok(rx)
}

/// A running loader of details and images.
pub struct Files {
    pub requests: Sender<Job>,
    pub results: Receiver<Done>,
}

pub enum Job {
    Details(Arc<Listed>),
    Icon(Image),
    Picture(Image),
}

pub enum Done {
    /// For the release with this details hash.
    Details(String, Result<Box<Details>, Problem>),
    Icon(String, Option<Icon>),
    Picture(String, Result<ColorImage, Problem>),
}

pub struct Icon {
    pub image: ColorImage,
    /// The icon's main colour, dark enough for white text.
    pub ground: Color32,
}

struct Loader {
    cache: Cache,
    open: Arc<Open>,
}

type Fetch<'a> = Box<dyn FnMut(&str, u64) -> Result<Vec<u8>, String> + 'a>;

impl Loader {
    fn run(&mut self, job: Job) -> Done {
        match job {
            Job::Details(plugin) => {
                let offer = plugin.files();
                let details = self.load(|client| client.details(&offer));
                Done::Details(offer.release.details.sha256.clone(), details.map(Box::new))
            }
            Job::Icon(image) => {
                let icon = self.picture(&image, ICON_PIXELS).ok().map(|image| Icon {
                    ground: ground(&image),
                    image,
                });
                Done::Icon(image.sha256, icon)
            }
            Job::Picture(image) => {
                let picture = self.picture(&image, PICTURE_PIXELS);
                Done::Picture(image.sha256, picture)
            }
        }
    }

    /// Reads a file from the cache or else from the host. The client accepts
    /// only the bytes that the verified catalog names.
    fn load<T>(
        &mut self,
        read: impl Fn(&mut Client<Fetch>) -> Result<T, String>,
    ) -> Result<T, Problem> {
        let cache = &self.cache;
        let saved = |path: &str, max: u64| cache.read(path, max);
        if let Ok(value) = read(&mut Client::new(Box::new(saved))) {
            return Ok(value);
        }
        let mut offline = false;
        let mut fetched = None;
        let fetch = |path: &str, max: u64| {
            let body = (self.open)(path).inspect_err(|_| offline = true)?;
            let body = body.ok_or_else(|| format!("{path} does not exist"))?;
            let bytes = read_limited(body, max).inspect_err(|_| offline = true)?;
            fetched = Some((path.to_owned(), bytes.clone()));
            Ok(bytes)
        };
        let value = {
            let mut client: Client<Fetch> = Client::new(Box::new(fetch));
            read(&mut client)
        };
        let value = value.map_err(|e| problem(offline, e))?;
        if let Some((path, bytes)) = fetched {
            // Without it the file is loaded again next time.
            let _ = self.cache.write(&path, &bytes);
        }
        Ok(value)
    }

    fn picture(&mut self, image: &Image, pixels: u32) -> Result<ColorImage, Problem> {
        let bytes = self.load(|client| client.image(image))?;
        let decoded = decode(bytes, image).map_err(Problem::Refused)?;
        Ok(shrink_to(decoded, pixels))
    }
}

/// Decodes a PNG that must have the size the catalog says.
fn decode(bytes: Vec<u8>, image: &Image) -> Result<image::RgbaImage, String> {
    let format = image::ImageFormat::Png;
    let mut reader = image::ImageReader::with_format(std::io::Cursor::new(bytes), format);
    let mut limits = image::Limits::default();
    limits.max_image_width = Some(image.width);
    limits.max_image_height = Some(image.height);
    limits.max_alloc = Some(MAX_DECODE_BYTES);
    reader.limits(limits);
    let picture = reader.decode().map_err(|e| format!("{e:.200}"))?;
    if (picture.width(), picture.height()) != (image.width, image.height) {
        return Err("the image does not have the size in the catalog".into());
    }
    Ok(picture.into_rgba8())
}

/// The average of the icon's solid pixels, colourful ones first, at a fixed
/// brightness.
fn ground(icon: &ColorImage) -> Color32 {
    let mut sum = [0.0f32; 3];
    for pixel in &icon.pixels {
        let [r, g, b, a] = pixel.to_array();
        if a < 128 {
            continue;
        }
        let spread = r.max(g).max(b) - r.min(g).min(b);
        let weight = f32::from(spread) + 1.0;
        for (sum, c) in sum.iter_mut().zip([r, g, b]) {
            *sum += f32::from(c) * weight;
        }
    }
    let top = sum.iter().copied().fold(0.0, f32::max);
    if top <= 0.0 {
        return super::view::NO_ICON;
    }
    let [r, g, b] = sum.map(|c| (c / top * 120.0) as u8);
    Color32::from_rgb(r, g, b)
}

fn read_limited(body: impl Read, max: u64) -> Result<Vec<u8>, String> {
    let mut bytes = Vec::new();
    // One byte more shows that the file is too long; the client refuses it.
    body.take(max.saturating_add(1))
        .read_to_end(&mut bytes)
        .map_err(|e| e.to_string())?;
    Ok(bytes)
}

/// Deletes the files in `dir`, and nothing in folders or behind links.
fn clear(dir: &Path) -> std::io::Result<u64> {
    let entries = match std::fs::read_dir(dir) {
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(0),
        entries => entries?,
    };
    let (mut bytes, mut failed) = (0, None);
    for entry in entries {
        let entry = entry?;
        let about = entry.metadata()?;
        if !about.is_file() {
            continue;
        }
        match std::fs::remove_file(entry.path()) {
            Ok(()) => bytes += about.len(),
            // Trimmed by a loader at the same time.
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => {}
            Err(e) => failed = Some(e),
        }
    }
    failed.map_or(Ok(bytes), Err)
}

/// Files that were loaded before, by the name their content gives them.
/// Nothing in here is trusted when it is read.
struct Cache {
    dir: PathBuf,
    max: u64,
    bytes: u64,
}

impl Cache {
    fn open(dir: &Path, max: u64) -> Self {
        let mut cache = Self {
            dir: dir.to_owned(),
            max,
            bytes: 0,
        };
        cache.trim();
        cache
    }

    fn file(&self, path: &str) -> Result<PathBuf, String> {
        let name = Path::new(path).file_name().ok_or("no file name")?;
        Ok(self.dir.join(name))
    }

    fn read(&self, path: &str, max: u64) -> Result<Vec<u8>, String> {
        let path = self.file(path)?;
        // Opening a pipe that somebody put here would wait for ever.
        if !path.is_file() {
            return Err("not saved".into());
        }
        read_limited(std::fs::File::open(path).map_err(|e| e.to_string())?, max)
    }

    fn write(&mut self, path: &str, bytes: &[u8]) -> Result<(), String> {
        let path = self.file(path)?;
        let fail = |e: std::io::Error| e.to_string();
        std::fs::create_dir_all(&self.dir).map_err(fail)?;
        let mut file = tempfile::NamedTempFile::new_in(&self.dir).map_err(fail)?;
        file.write_all(bytes).map_err(fail)?;
        file.persist(path).map_err(|e| e.to_string())?;
        self.bytes += bytes.len() as u64;
        if self.bytes > self.max {
            self.trim();
        }
        Ok(())
    }

    /// Counts the files, and removes the oldest ones when there is too much,
    /// down to three quarters so that it does not happen on every write.
    fn trim(&mut self) {
        let entries = std::fs::read_dir(&self.dir).into_iter().flatten().flatten();
        let mut files: Vec<(SystemTime, u64, PathBuf)> = entries
            .filter_map(|e| {
                let about = e.metadata().ok().filter(|m| m.is_file())?;
                let written = about.modified().unwrap_or(SystemTime::UNIX_EPOCH);
                Some((written, about.len(), e.path()))
            })
            .collect();
        self.bytes = files.iter().map(|(_, len, _)| len).sum();
        if self.bytes <= self.max {
            return;
        }
        files.sort();
        for (_, len, path) in files {
            if self.bytes <= self.max / 4 * 3 {
                break;
            }
            if std::fs::remove_file(path).is_ok() {
                self.bytes -= len;
            }
        }
    }
}

#[cfg(test)]
pub mod tests {
    use super::super::fixtures::{self, Fixture, Serve, Server};
    use super::super::listing::this_host;
    use super::*;
    use deckly_trust::testing::{Authority, Files as Served};

    /// A host that can be changed and taken offline.
    pub struct TestHost {
        pub dir: tempfile::TempDir,
        pub authority: Authority,
        pub fixture: Fixture,
        /// `None`: it cannot be reached.
        pub served: Arc<Mutex<Option<Served>>>,
        /// Has the fixture's packages.
        pub packages: Server,
        pub asked: Arc<Mutex<Vec<String>>>,
    }

    impl TestHost {
        pub fn new(count: usize) -> Self {
            Self::with(fixtures::catalog(count))
        }

        pub fn with(fixture: Fixture) -> Self {
            let authority = Authority::new().unwrap();
            let served = fixture.publish(&authority, |_| {});
            let packages = Server::start().unwrap();
            for (path, bytes) in &fixture.packages {
                packages.put(path, Serve::File(bytes.clone()));
            }
            Self {
                packages,
                dir: tempfile::tempdir().unwrap(),
                authority,
                fixture,
                served: Arc::new(Mutex::new(Some(served))),
                asked: Arc::default(),
            }
        }

        /// Opened anew, as after a restart.
        pub fn source(&self) -> Source {
            self.source_at(SystemTime::now)
        }

        pub fn source_at(&self, clock: fn() -> SystemTime) -> Source {
            let (served, asked) = (self.served.clone(), self.asked.clone());
            let open = move |path: &str| {
                asked.lock().unwrap().push(path.to_owned());
                let served = served.lock().unwrap();
                let files = served.as_ref().ok_or("no network")?;
                let body = files.get(path).cloned();
                Ok(body.map(|b| Box::new(std::io::Cursor::new(b)) as Body))
            };
            let root = TrustRoot::test(self.authority.first_root()).unwrap();
            let source = Source::new(self.dir.path(), root, Arc::new(open));
            Source {
                route: self.packages.route(),
                store: source.store.with_clock(clock),
                ..source
            }
        }

        pub fn set_offline(&self) {
            *self.served.lock().unwrap() = None;
        }

        pub fn edit(&self, edit: impl FnOnce(&mut Served)) {
            edit(self.served.lock().unwrap().as_mut().unwrap());
        }

        pub fn load(&self) -> (Option<Loaded>, Result<Option<Loaded>, Problem>) {
            let updates = self
                .source()
                .load(&Context::default(), this_host())
                .unwrap();
            let Update::Saved(saved) = updates.recv().unwrap() else {
                panic!("the saved catalog comes first");
            };
            let Update::Checked(checked) = updates.recv().unwrap() else {
                panic!("the host is asked once");
            };
            assert!(updates.recv().is_err());
            (saved, checked)
        }

        fn run(&self, job: Job) -> Done {
            let files = self.source().files(&Context::default()).unwrap();
            files.requests.send(job).unwrap();
            files.results.recv().unwrap()
        }

        fn details(&self, plugin: &Arc<Listed>) -> Result<Box<Details>, Problem> {
            match self.run(Job::Details(plugin.clone())) {
                Done::Details(hash, details) => {
                    assert_eq!(hash, plugin.files().release.details.sha256);
                    details
                }
                _ => panic!("not details"),
            }
        }

        fn picture(&self, image: &Image) -> Result<ColorImage, Problem> {
            match self.run(Job::Picture(image.clone())) {
                Done::Picture(_, picture) => picture,
                _ => panic!("not a picture"),
            }
        }
    }

    impl Server {
        pub fn route(&self) -> Route {
            Route::Local(self.address())
        }
    }

    fn sky(index: &Index) -> Arc<Listed> {
        index.get("com.example.sky").unwrap().clone()
    }

    /// Without a test folder it is the real one, never made-up listings.
    #[test]
    fn deckly_itself_browses_the_production_marketplace() {
        let source = Source::configured().unwrap();
        assert!(!source.test);
        assert!(matches!(source.route, Route::Web));
    }

    #[test]
    fn the_saved_catalog_is_browsed_without_a_network() {
        let host = TestHost::new(1000);
        let (saved, checked) = host.load();
        assert!(saved.is_none());
        let first = checked.unwrap().expect("a new catalog");
        let plugin = sky(&first.index);
        let details = host.details(&plugin).unwrap();
        let shot = details.screenshots.first().unwrap().clone();
        host.picture(&shot).unwrap();

        host.set_offline();
        let (saved, checked) = host.load();
        let saved = saved.expect("the saved catalog");
        assert_eq!(saved.issued, first.issued);
        assert_eq!(saved.index.find("sample", None, true).rows.len(), 1000);
        assert!(matches!(checked, Err(Problem::Offline(_))));
        // What was shown before is still there, the rest says why it is not.
        assert_eq!(host.details(&plugin).unwrap(), details);
        assert_eq!(host.picture(&shot).unwrap().size, [960, 600]);
        let other = saved.index.get("com.example.dice").unwrap();
        assert!(matches!(host.details(other), Err(Problem::Offline(_))));
    }

    #[test]
    fn an_unchanged_catalog_is_not_sent_again() {
        let host = TestHost::new(3);
        host.load().1.unwrap().expect("new");
        let (saved, checked) = host.load();
        assert!(saved.is_some());
        assert!(checked.unwrap().is_none());
    }

    #[test]
    fn a_catalog_that_fails_its_check_is_refused_and_the_saved_one_stays() {
        let host = TestHost::new(3);
        host.load().1.unwrap();
        let other = Authority::new().unwrap();
        let forged = fixtures::catalog(5).publish(&other, |e| {
            e.generation = 2;
            e.revision = 2;
        });
        host.edit(|files| {
            files.extend(forged);
            files.insert("trust/1.root.json".into(), other.first_root().to_vec());
        });
        let (saved, checked) = host.load();
        assert_eq!(saved.unwrap().index.find("", None, true).rows.len(), 3);
        assert!(matches!(checked, Err(Problem::Refused(_))));
    }

    #[test]
    fn a_damaged_saved_catalog_is_replaced() {
        let host = TestHost::new(3);
        host.load().1.unwrap();
        let file = host.dir.path().join("trust/accepted.json");
        std::fs::write(file, b"{ not json").unwrap();
        let (saved, checked) = host.load();
        assert!(saved.is_none());
        assert!(checked.unwrap().is_some());
        assert!(host.load().0.is_some());
    }

    #[test]
    fn files_other_than_the_approved_ones_are_refused() {
        let host = TestHost::new(3);
        let index = host.load().1.unwrap().unwrap().index;
        let plugin = sky(&index);
        let path = plugin.files().release.details.details_path();
        host.edit(|files| {
            files.insert(path.clone(), b"{}".to_vec());
            files.remove(&plugin.icon.path());
        });
        assert!(matches!(host.details(&plugin), Err(Problem::Refused(_))));
        let icon = host.picture(&plugin.icon);
        assert!(matches!(icon, Err(Problem::Refused(_))));
        // Neither was kept.
        assert!(!host.dir.path().join("files").exists());
    }

    #[test]
    fn a_damaged_file_in_the_cache_is_loaded_again() {
        let host = TestHost::new(3);
        let index = host.load().1.unwrap().unwrap().index;
        let plugin = sky(&index);
        host.details(&plugin).unwrap();
        let name = format!("{}.json", plugin.files().release.details.sha256);
        let file = host.dir.path().join("files").join(name);
        std::fs::write(&file, b"damaged").unwrap();
        host.details(&plugin).unwrap();
        assert_ne!(std::fs::read(&file).unwrap(), b"damaged");
    }

    #[test]
    fn clearing_the_cache_leaves_the_catalog() {
        let host = TestHost::new(3);
        assert_eq!(host.source().clear_cache().unwrap(), 0);
        let index = host.load().1.unwrap().unwrap().index;
        let plugin = sky(&index);
        host.details(&plugin).unwrap();
        host.picture(&plugin.icon).unwrap();
        let files = host.dir.path().join("files");
        assert_eq!(std::fs::read_dir(&files).unwrap().count(), 2);
        std::fs::create_dir(files.join("folder")).unwrap();
        assert!(host.source().clear_cache().unwrap() > plugin.icon.bytes);
        let left = std::fs::read_dir(&files).unwrap();
        assert_eq!(left.count(), 1);
        // What is known about revoked releases is not in there.
        host.set_offline();
        let (saved, _) = host.load();
        assert!(saved.is_some());
        assert!(matches!(host.details(&plugin), Err(Problem::Offline(_))));
    }

    #[test]
    fn a_picture_must_have_the_size_in_the_catalog() {
        let host = TestHost::new(1);
        let index = host.load().1.unwrap().unwrap().index;
        let real = sky(&index).icon.clone();
        assert_eq!(host.picture(&real).unwrap().size, [128, 128]);
        for (width, height) in [(64, 64), (128, 64), (256, 256)] {
            let wrong = Image {
                width,
                height,
                ..real.clone()
            };
            assert!(matches!(host.picture(&wrong), Err(Problem::Refused(_))));
        }
        let text = b"not a picture".to_vec();
        assert!(decode(text, &real).is_err());
    }

    #[test]
    fn large_pictures_are_made_smaller() {
        let big = image::RgbaImage::from_pixel(4000, 1000, image::Rgba([200, 40, 40, 255]));
        let mut bytes = Vec::new();
        let mut out = std::io::Cursor::new(&mut bytes);
        big.write_to(&mut out, image::ImageFormat::Png).unwrap();
        let about = Image {
            sha256: String::new(),
            bytes: 0,
            width: 4000,
            height: 1000,
        };
        let picture = shrink_to(decode(bytes, &about).unwrap(), PICTURE_PIXELS);
        assert_eq!(picture.size, [1600, 400]);
        let [r, g, _, _] = ground(&picture).to_array();
        assert!(r == 120 && g < 40, "{r} {g}");
        let clear = ColorImage::filled([2, 2], Color32::TRANSPARENT);
        assert_eq!(ground(&clear), super::super::view::NO_ICON);
    }

    #[test]
    fn the_cache_removes_the_oldest_files_when_it_is_full() {
        let dir = tempfile::tempdir().unwrap();
        let mut cache = Cache::open(dir.path(), 1000);
        for n in 0..30u64 {
            let name = format!("media/{n}.png");
            cache.write(&name, &[0; 100]).unwrap();
            let file = std::fs::File::options()
                .write(true)
                .open(cache.file(&name).unwrap())
                .unwrap();
            let time = SystemTime::UNIX_EPOCH + std::time::Duration::from_secs(n);
            file.set_modified(time).unwrap();
            assert!(cache.bytes <= 1000);
        }
        assert!(cache.read("media/29.png", 100).is_ok());
        assert!(cache.read("media/0.png", 100).is_err());
        assert_eq!(Cache::open(dir.path(), 1000).bytes, cache.bytes);
        // More than was asked for is never read whole.
        assert_eq!(cache.read("media/29.png", 10).unwrap().len(), 11);
    }

    /// The host learns which files are shown, never what was searched for.
    #[test]
    fn searching_asks_the_host_for_nothing() {
        let host = TestHost::new(20);
        let index = host.load().1.unwrap().unwrap().index;
        let before = host.asked.lock().unwrap().len();
        index.find("dice", Some("games"), true);
        assert_eq!(host.asked.lock().unwrap().len(), before);
    }

    #[test]
    fn a_test_folder_is_marked_and_can_go_offline() {
        let dir = tempfile::tempdir().unwrap();
        let host = TestHost::new(3);
        for (path, bytes) in host.served.lock().unwrap().iter().flatten() {
            let path = dir.path().join("host").join(path);
            std::fs::create_dir_all(path.parent().unwrap()).unwrap();
            std::fs::write(path, bytes).unwrap();
        }
        std::fs::write(dir.path().join("root.json"), host.authority.first_root()).unwrap();
        let source = Source::test_folder(dir.path()).unwrap();
        assert!(source.test);
        source.refresh().unwrap();
        std::fs::rename(dir.path().join("host"), dir.path().join("away")).unwrap();
        assert!(matches!(source.refresh(), Err(Problem::Offline(_))));
        assert!(source.store.cached().unwrap().is_some());
    }
}
