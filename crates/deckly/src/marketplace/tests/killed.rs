//! Deckly as a process of its own that is killed (SIGKILL, on Windows
//! `TerminateProcess`) in the middle of "Update all" or of an import, and
//! started again. This test program runs itself for that; both share one
//! throwaway folder.

use super::*;
use crate::marketplace::missing;
use crate::transfer::{self, Progress};
use crate::{backup, store};
use std::collections::BTreeMap;
use std::io::Read;
use std::path::Path;
use std::process::{Child, Command, Stdio};

/// The folder that the processes share; [`store`] takes it for Deckly's own.
const ROOT: &str = "DECKLY_TEST_ROOT";
const ROLE: &str = "DECKLY_TEST_ROLE";
const COUNT: usize = 8;
const PICTURES: usize = 45;
/// Takes a moment to start, and saves its settings then.
const NEW: &str = "sleep 0.05\ncat ready settings\ncat >/dev/null";
const PADDING: u32 = 3_000_000;

fn ids() -> Vec<String> {
    let numbers = 12..12 + COUNT;
    numbers.map(|n| format!("com.example.number-{n}")).collect()
}

/// Its action is on every key, together with a picture.
fn profile(root: &Path) -> Profile {
    let mut profile = Profile::new("Shared", deckly_core::DeviceKind::Mk2);
    let ids = ids();
    for n in 0..PICTURES {
        let page = n / 15;
        while profile.pages.len() <= page {
            profile.add_page();
        }
        let picture = root.join(format!("picture-{n}.svg"));
        std::fs::write(&picture, picture_of(n)).unwrap();
        let action = format!("{}.action0", ids[n % COUNT]);
        let mut key = KeyConfig::new(action, json!({"key": n}));
        key.image = Some(picture);
        profile.pages[page].keys.insert((n % 15) as u8, key);
    }
    profile
}

fn picture_of(n: usize) -> String {
    format!("<svg/><!-- {} -->", format!("{n} ").repeat(50_000))
}

/// Files whose names say how far the process is.
fn mark(root: &Path, name: &str) {
    std::fs::write(root.join(name), b"").unwrap();
}

/// One run of Deckly in the shared folder.
struct Deckly {
    root: PathBuf,
    state: Shared,
    host: Host,
    screen: Screen,
}

impl Deckly {
    /// Reads everything from the disk, as each start does.
    fn start(root: &Path) -> Self {
        let loaded = store::load_profiles();
        assert!(loaded.errors.is_empty(), "{:?}", loaded.errors);
        assert!(loaded.damaged_pins.is_empty());
        let (settings, damaged) = store::load_settings();
        assert_eq!(damaged, None);
        let state = runtime::State::new(loaded.profiles, settings);
        let state: Shared = Arc::new(Mutex::new(state));
        let source = Source::test_folder(&root.join("market")).unwrap();
        let host = start_host(root, &state, &source);
        let screen = open_window(source, &host, &state);
        assert_eq!(screen.window.problem, None);
        Self {
            root: root.to_owned(),
            state,
            host,
            screen,
        }
    }

    fn manager(&self) -> &Manager {
        &self.screen.window.manager
    }

    fn copy(&self, id: &str) -> Option<Copy> {
        self.manager().copies().into_iter().find(|c| c.id == id)
    }

    fn settings(&self, id: &str) -> Value {
        let origin = self.copy(id).unwrap().origin;
        plugins::load_global(secrets::Owner::new(id, origin.as_ref()))
    }

    fn install(&self, ids: &[String]) {
        let window = &self.screen.window;
        let index = window.index.clone().unwrap();
        for id in ids {
            window.install(index.get(id).unwrap());
        }
        for id in ids {
            wait("the installs", || {
                self.manager().task(id).is_none_or(|t| !t.runs())
            });
            assert!(self.manager().task(id).is_none(), "{id} failed");
        }
    }

    /// Every plugin is one version from its first file to its last and runs,
    /// with its settings, its record and nothing else beside it.
    #[track_caller]
    fn is_whole(&self) -> Vec<(String, String)> {
        let mut expected = Vec::new();
        let mut found = Vec::new();
        for id in ids() {
            let Some(first) = self.copy(&id) else {
                continue;
            };
            wait("a start", || {
                self.copy(&id).unwrap().status == Status::Running
            });
            let copy = self.copy(&id).unwrap();
            assert_eq!(copy.version, first.version);
            let recorded = copy.recorded.unwrap();
            assert_eq!(recorded.version, copy.version, "{id}");
            self.has_the_files_of(&id, &id, &copy.version);
            expected.push(id.clone());
            if copy.version == "0.0.1" {
                assert!(copy.kept.is_none(), "{id}");
                // After going back they are put back right after the start.
                wait("its settings", || self.settings(&id) == json!({"mine": id}));
            } else {
                let kept = copy.kept.unwrap();
                assert_eq!(kept.version, "0.0.1");
                let folder = format!(".{id}.kept");
                self.has_the_files_of(&folder, &id, "0.0.1");
                expected.push(folder);
                wait("its settings", || self.settings(&id) == json!({"new": id}));
                assert!(crate::kept_settings::has(&id, &kept.copy), "{id}");
            }
            found.push((id, copy.version));
        }
        expected.sort();
        assert_eq!(plugin_folders(&self.root), expected);
        found
    }

    #[track_caller]
    fn has_the_files_of(&self, folder: &str, id: &str, version: &str) {
        let file = self.root.join(format!("packages/{id}-{version}"));
        let mut zip = zip::ZipArchive::new(std::fs::File::open(file).unwrap()).unwrap();
        let folder = self.root.join("plugins").join(folder);
        for n in 0..zip.len() {
            let mut entry = zip.by_index(n).unwrap();
            let name = entry.name().unwrap().rsplit_once('/').unwrap().1.to_owned();
            let mut bytes = Vec::new();
            entry.read_to_end(&mut bytes).unwrap();
            let there = std::fs::read(folder.join(&name)).unwrap();
            assert!(there == bytes, "{name} of {id} {version} differs");
        }
        assert_eq!(names(&folder).len(), zip.len(), "{id} {version}");
    }

    /// The whole profile with every picture, or nothing of it.
    #[track_caller]
    fn profile_is_whole(&self, wanted: &Profile) -> bool {
        let s = runtime::lock(&self.state);
        let Some(found) = s.profiles.iter().find(|p| p.id == wanted.id) else {
            assert!(s.profiles.is_empty());
            return false;
        };
        let (mut found, mut wanted) = (found.clone(), wanted.clone());
        let mut n = 0;
        found.for_each_picture(|picture| {
            let Some(file) = picture.take() else { return };
            assert!(file.starts_with(self.root.join("images")));
            assert!(std::fs::read_to_string(file).unwrap() == picture_of(n));
            n += 1;
        });
        assert_eq!(n, PICTURES);
        wanted.for_each_picture(|picture| *picture = None);
        assert_eq!(found, wanted);
        true
    }
}

fn names(folder: &Path) -> Vec<String> {
    let entries = std::fs::read_dir(folder).into_iter().flatten().flatten();
    let mut names: Vec<_> = entries
        .map(|e| e.file_name().into_string().unwrap())
        .collect();
    names.sort();
    names
}

/// What is in the plugins folder. Windows does not delete a program that is
/// still ending after a kill; Deckly removes such trash at a later start.
fn plugin_folders(root: &Path) -> Vec<String> {
    let mut names = names(&root.join("plugins"));
    names.retain(|name| !(cfg!(windows) && name.starts_with(".trash-")));
    names
}

fn wanted_profile(root: &Path) -> Profile {
    let text = std::fs::read(root.join("wanted.json")).unwrap();
    serde_json::from_slice(&text).unwrap()
}

/// What a process of its own does; the tests below start it and kill it.
#[test]
#[ignore = "run by other tests, which kill it"]
fn a_deckly_of_its_own() {
    let (Some(root), Ok(role)) = (std::env::var_os(ROOT), std::env::var(ROLE)) else {
        return;
    };
    let root = PathBuf::from(root);
    let mut deckly = Deckly::start(&root);
    match role.as_str() {
        "install" => {
            store::save_profile(&wanted_profile(&root)).unwrap();
            deckly.install(&ids());
            for id in ids() {
                let origin = deckly.copy(&id).unwrap().origin;
                let owner = secrets::Owner::new(&id, origin.as_ref());
                secrets::allow(owner).unwrap();
                plugins::store_global(owner, &json!({"mine": id})).unwrap();
            }
            assert_eq!(deckly.is_whole().len(), COUNT);
        }
        "update" => update(&mut deckly),
        "go back" => {
            assert!(deckly.is_whole().iter().all(|(_, v)| v == "0.0.2"));
            for id in ids() {
                deckly.manager().roll_back(&deckly.copy(&id).unwrap());
                wait("the way back", || deckly.manager().task(&id).is_none());
            }
            assert!(deckly.is_whole().iter().all(|(_, v)| v == "0.0.1"));
        }
        "import" => import(&deckly),
        _ => panic!("{role}"),
    }
    deckly.host.shutdown();
    mark(&root, "ended");
}

fn update(deckly: &mut Deckly) {
    let root = deckly.root.clone();
    // What an earlier run has told the user is still so.
    let told = std::fs::read_to_string(root.join("told")).unwrap_or_default();
    let versions: BTreeMap<_, _> = deckly.is_whole().into_iter().collect();
    assert_eq!(versions.len(), COUNT);
    for id in told.lines() {
        assert_eq!(versions[id], "0.0.2", "{id}");
    }
    let keys = runtime::lock(&deckly.state).profiles.clone();
    assert_eq!(keys, [wanted_profile(&root)]);
    mark(&root, "recovered");

    let window = &mut deckly.screen.window;
    window.ask_to_update_all(&deckly.screen.ctx);
    wait("the comparison", || {
        window.compare_updates();
        window.update_all.as_ref().is_some_and(|q| q.waiting() == 0)
    });
    if versions.values().any(|v| v == "0.0.1") {
        window.update_all();
        let told = std::cell::RefCell::new(told);
        wait("all updates", || {
            let all = deckly.manager().all().unwrap();
            for entry in all.entries.iter().filter(|e| e.state == State::Updated) {
                let mut told = told.borrow_mut();
                if !told.contains(&entry.plugin.id) {
                    told.push_str(&format!("{}\n", entry.plugin.id));
                    std::fs::write(root.join("told.new"), &*told).unwrap();
                    std::fs::rename(root.join("told.new"), root.join("told")).unwrap();
                }
            }
            !all.runs()
        });
        let all = deckly.manager().all().unwrap();
        assert_eq!(all.count(|s| *s == State::Updated), all.entries.len());
    }
    assert!(deckly.is_whole().iter().all(|(_, v)| v == "0.0.2"));
}

fn import(deckly: &Deckly) {
    let wanted = wanted_profile(&deckly.root);
    let there = deckly.profile_is_whole(&wanted);
    // A plugin that was put in place before the end stays and works.
    let installed = deckly.is_whole_without_settings();
    mark(&deckly.root, "recovered");
    if !there {
        assert!(installed.is_empty());
        let file = deckly.root.join("Shared.decklyProfile");
        let scan = transfer::scan(&file, None, &deckly.state).unwrap();
        let (runtime, _inbox) = std::sync::mpsc::channel();
        let (host, progress) = (Some(&deckly.host), Progress::unseen());
        let done = transfer::commit(scan, true, true, &deckly.state, host, &runtime, &progress);
        assert_eq!(done.profiles, std::slice::from_ref(&wanted.id));
        assert!(deckly.profile_is_whole(&wanted));
    }
    let still_missing = || {
        let window = &deckly.screen.window;
        let copies = window.manager.copies();
        let index = window.index.as_deref();
        let s = runtime::lock(&deckly.state);
        let found = missing::find(&s, &copies, index);
        let mut ids: Vec<_> = found.plugins.into_iter().map(|p| p.id).collect();
        ids.sort();
        ids
    };
    let left: Vec<_> = ids()
        .into_iter()
        .filter(|id| !installed.contains(id))
        .collect();
    assert_eq!(still_missing(), left);
    deckly.install(&left);
    assert_eq!(deckly.is_whole_without_settings(), ids());
    wait("all keys", || still_missing().is_empty());
    assert!(deckly.profile_is_whole(&wanted));
}

impl Deckly {
    /// The plugins that are here; each one runs and has all its files.
    fn is_whole_without_settings(&self) -> Vec<String> {
        let here: Vec<_> = ids()
            .into_iter()
            .filter(|id| self.copy(id).is_some())
            .collect();
        for id in &here {
            wait("a start", || {
                self.copy(id).unwrap().status == Status::Running
            });
            self.has_the_files_of(id, id, "0.0.1");
        }
        assert_eq!(plugin_folders(&self.root), here);
        here
    }
}

/// When a process is killed.
#[derive(Clone, Copy, Debug)]
enum Moment {
    /// While pictures of a profile are written.
    Pictures(usize),
    /// Once the first package is asked for.
    Download,
    Unpack,
    /// The new version is in place, and the one before is still there.
    Swap,
    /// The new version was started and has not answered.
    Start,
    /// One more has been updated.
    Done,
    /// This long after everything was checked.
    After(Duration),
    /// Right before or after a file or folder gets another name, once that
    /// many of those moments have gone by since the start. Needs gdb.
    Rename(usize),
}

/// The disk as the kill left it.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
enum Left {
    Ended,
    /// Between two plugins, or while the first ones are downloaded.
    Nothing,
    Unpacked,
    /// The version before is moved away and nothing is in its place.
    Between,
    Swapped,
}

struct Folder {
    root: tempfile::TempDir,
    market: TestHost,
}

impl Folder {
    fn new() -> Self {
        let root = tempfile::tempdir().unwrap();
        let mut market = TestHost::new(12 + COUNT);
        let path = root.path();
        std::fs::create_dir_all(path.join("market")).unwrap();
        std::fs::create_dir_all(path.join("packages")).unwrap();
        let first = market.authority.first_root();
        std::fs::write(path.join("market/root.json"), first).unwrap();
        let mut profile = profile(path);
        backup::export_profile(&path.join("Shared.decklyProfile"), profile.clone()).unwrap();
        profile.normalize_folders();
        std::fs::write(path.join("wanted.json"), profile.to_json().unwrap()).unwrap();
        for id in ids() {
            market.fixture.add_release(&id, v("0.0.2"), |new| {
                new.run = NEW.into();
                new.settings = json!({"new": id});
                new.padding = PADDING;
            });
        }
        for (at, bytes) in &market.fixture.packages {
            market.packages.put(at, Serve::File(bytes.clone()));
            for (id, version) in ids().iter().flat_map(|id| [(id, "0.0.1"), (id, "0.0.2")]) {
                if at.ends_with(&format!("/v{version}/{id}.decklyPlugin")) {
                    std::fs::write(path.join(format!("packages/{id}-{version}")), bytes).unwrap();
                }
            }
        }
        Self { root, market }
    }

    /// Serves the catalog with or without the second versions.
    fn publish(&mut self, generation: u64, both: bool) {
        let mut catalog = self.market.fixture.catalog.clone();
        for listing in &mut catalog.listings {
            listing.releases.retain(|r| both || r.version == v("0.0.1"));
        }
        let bytes = serde_json::to_vec(&catalog).unwrap();
        let files = self.market.fixture.publish(&self.market.authority, |e| {
            e.generation = generation;
            e.revision = generation;
            e.catalog = bytes;
        });
        for (path, bytes) in files {
            let path = self.root.path().join("market/host").join(path);
            std::fs::create_dir_all(path.parent().unwrap()).unwrap();
            std::fs::write(path, bytes).unwrap();
        }
    }

    fn start(&self, role: &str, moment: Option<Moment>) -> Child {
        let path = self.root.path();
        for name in ["recovered", "ended"] {
            let _ = std::fs::remove_file(path.join(name));
        }
        let output = std::fs::File::create(path.join("output")).unwrap();
        let errors = output.try_clone().unwrap();
        let name = format!("{}::a_deckly_of_its_own", module_path!());
        let name = name.split_once("::").unwrap().1;
        let program = std::env::current_exe().unwrap();
        let mut command = Command::new(&program);
        if let Some(Moment::Rename(skip)) = moment {
            command = Command::new("gdb");
            command.args(["-nx", "-batch", "-readnever"]);
            for step in [
                "set startup-with-shell off",
                "catch syscall rename renameat renameat2",
                &format!("ignore 1 {skip}"),
                "run",
                // SIGKILL. An error when the program has ended by itself.
                "kill",
            ] {
                command.args(["-ex", step]);
            }
            command.arg("--args").arg(&program);
        }
        command
            .args(["--exact", name, "--ignored", "--nocapture"])
            .env(ROOT, path)
            .env(ROLE, role)
            .env("DECKLY_TEST_PACKAGES", self.market.packages.address())
            .stdin(Stdio::null())
            .stdout(output)
            .stderr(errors)
            .spawn()
            .unwrap()
    }

    fn has(&self, name: &str) -> bool {
        self.root.path().join(name).exists()
    }

    #[track_caller]
    fn run(&self, role: &str) {
        let good = self.start(role, None).wait().unwrap().success();
        assert!(good && self.has("ended"), "{role}:\n{}", self.output());
    }

    fn output(&self) -> String {
        std::fs::read_to_string(self.root.path().join("output")).unwrap_or_default()
    }

    fn started(&self) -> usize {
        let log = std::fs::read_to_string(self.root.path().join("started.txt"));
        log.unwrap_or_default()
            .lines()
            .filter(|l| l.ends_with(" 0.0.2"))
            .count()
    }

    fn folders(&self, belongs: impl Fn(&str) -> bool) -> usize {
        let names = names(&self.root.path().join("plugins"));
        names.iter().filter(|n| belongs(n)).count()
    }

    /// Starts Deckly, which looks at what the last kill left, and kills it.
    #[track_caller]
    fn kill(&self, role: &str, moment: Moment) -> Left {
        let mut deckly = self.start(role, Some(moment));
        let until = Instant::now() + Duration::from_secs(60);
        let mut ended = || {
            assert!(Instant::now() < until, "{moment:?}:\n{}", self.output());
            deckly.try_wait().unwrap()
        };
        let mut status = None;
        while status.is_none() && !self.has("recovered") {
            status = ended();
            std::thread::sleep(Duration::from_millis(1));
        }
        self.market.packages.most_at_once();
        let (starts, kept) = (self.started(), self.folders(|n| n.ends_with(".kept")));
        let checked = Instant::now();
        let reached = || match moment {
            Moment::Pictures(n) => {
                let all = names(&self.root.path().join("images"));
                let images = all
                    .iter()
                    .map(|p| names(&self.root.path().join("images").join(p)).len());
                images.sum::<usize>() >= n
            }
            Moment::Download => self.market.packages.most_at_once() > 0,
            Moment::Unpack => self.folders(|n| n.starts_with(".staging")) > 0,
            Moment::Swap => self.folders(|n| n.ends_with(".previous")) > 0,
            Moment::Start => self.started() > starts,
            Moment::Done => self.folders(|n| n.ends_with(".kept")) > kept,
            Moment::After(time) => checked.elapsed() >= time,
            Moment::Rename(_) => false,
        };
        while status.is_none() && !reached() {
            status = ended();
            std::thread::sleep(Duration::from_micros(200));
        }
        if status.is_none() {
            // SIGKILL.
            deckly.kill().unwrap();
            status = Some(deckly.wait().unwrap());
        }
        let status = status.unwrap();
        #[cfg(unix)]
        let by_us = std::os::unix::process::ExitStatusExt::signal(&status) == Some(9);
        // What `Child::kill` makes it end with; a failed test has another.
        #[cfg(windows)]
        let by_us = status.code() == Some(1);
        let killed = match moment {
            Moment::Rename(_) => self.output().contains("Catchpoint 1 ("),
            _ => by_us,
        };
        let output = self.output();
        if !killed {
            assert!(self.has("ended"), "{moment:?}:\n{output}");
            return Left::Ended;
        }
        assert!(!output.contains("panicked"), "{moment:?}:\n{output}");
        let places = names(&self.root.path().join("plugins"));
        let previous = places.iter().find_map(|n| n.strip_suffix(".previous"));
        match previous.map(|n| places.iter().any(|p| Some(&**p) == n.strip_prefix('.'))) {
            Some(true) => Left::Swapped,
            Some(false) => Left::Between,
            None if places.iter().any(|n| n.starts_with(".staging")) => Left::Unpacked,
            None => Left::Nothing,
        }
    }

    fn installed() -> Self {
        let mut shared = Self::new();
        shared.publish(1, false);
        shared.run("install");
        shared.publish(2, true);
        shared
    }
}

#[test]
fn killed_during_update_all_every_plugin_is_one_whole_version_at_the_next_start() {
    let shared = Folder::installed();
    let mut left = Vec::new();
    for moment in [
        Moment::Download,
        Moment::Unpack,
        Moment::Swap,
        Moment::Start,
        Moment::Done,
        Moment::Unpack,
        Moment::Start,
    ] {
        left.push(shared.kill("update", moment));
    }
    eprintln!("the kills left {left:?}");
    // The last one is not killed, and what was replaced can come back.
    shared.run("update");
    shared.run("go back");
}

#[test]
fn killed_during_an_import_the_profile_is_whole_or_absent_and_can_be_finished() {
    let mut shared = Folder::new();
    shared.publish(1, false);
    for moment in [
        Moment::Pictures(1),
        Moment::Pictures(PICTURES / 2),
        Moment::Download,
        Moment::Unpack,
        Moment::After(Duration::from_millis(60)),
    ] {
        shared.kill("import", moment);
    }
    shared.run("import");
}

/// `DECKLY_KILLS` says how often; what the kills left is counted.
#[test]
#[ignore = "takes minutes; see docs/marketplace/stress-results.md"]
fn killed_at_many_moments() {
    // Spread over the time that all updates take.
    many("update", 60, |n| {
        Moment::After(Duration::from_millis(n as u64 * 137 % 1500))
    });
}

/// The moments between two steps are too short to be hit by chance.
#[test]
#[ignore = "needs gdb and takes minutes; see docs/marketplace/stress-results.md"]
fn killed_before_and_after_each_rename() {
    many("update", 120, Moment::Rename);
}

fn many(role: &str, kills: usize, moment: impl Fn(usize) -> Moment) {
    let wanted = std::env::var("DECKLY_KILLS").ok();
    let kills = wanted.and_then(|n| n.parse().ok()).unwrap_or(kills);
    let mut folder = Folder::installed();
    let mut left = BTreeMap::<Left, usize>::new();
    for n in 0..kills {
        let found = folder.kill(role, moment(n));
        *left.entry(found).or_default() += 1;
        if found == Left::Ended {
            folder.run("go back");
            folder = Folder::installed();
        }
    }
    folder.run(role);
    folder.run("go back");
    println!("{kills} times, with {COUNT} plugins: {left:?}");
}
