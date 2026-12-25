//! Keeping the release before the installed one, and going back to it, with
//! Deckly stopped at each step. Everything runs in throwaway folders with
//! small programs as plugins; nothing of the user's Deckly is touched.
#![allow(clippy::unwrap_used)] // Helpers of the tests fail the test.

use deckly_plugin_host::proto::{PluginMessage, current_target, encode_message};
use deckly_plugin_host::{
    AppInfo, Config, Declared, Host, HostEvent, Origin, Plugin, Release, Revoked, Status,
};
use sha2::Digest;
use std::io::Write;
use std::path::PathBuf;
use std::sync::mpsc::{Receiver, channel};
use std::sync::{Mutex, MutexGuard};
use std::time::{Duration, Instant};

#[path = "rollback/left_running.rs"]
mod left_running;
mod plugin;
#[path = "rollback/revoked.rs"]
mod revoked;

const ID: &str = "com.example.back";
const KEPT: &str = ".com.example.back.kept";
const PREVIOUS: &str = ".com.example.back.previous";

/// Answers `hello`, then reads its input until Deckly closes it.
const WORKS: &str = "cat ready; cat >/dev/null; exit 0";

/// One test at a time: a program written while another thread starts a
/// process can be "busy" for a moment, and its start then fails.
fn one_at_a_time() -> MutexGuard<'static, ()> {
    static LOCK: Mutex<()> = Mutex::new(());
    LOCK.lock().unwrap_or_else(|p| p.into_inner())
}

/// A throwaway configuration folder, removed at the end.
struct Fixture(PathBuf);

impl Fixture {
    fn new(name: &str) -> Self {
        let root = std::env::temp_dir().join(format!("deckly-back-{name}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&root);
        std::fs::create_dir_all(root.join("plugins")).unwrap();
        Self(root)
    }

    fn folder(&self, name: &str) -> PathBuf {
        self.0.join("plugins").join(name)
    }

    fn folders(&self) -> Vec<String> {
        let entries = std::fs::read_dir(self.0.join("plugins")).unwrap();
        let mut names: Vec<String> = entries
            .map(|e| e.unwrap().file_name().into_string().unwrap())
            .collect();
        names.sort();
        names
    }

    fn starts(&self) -> Vec<String> {
        let text = std::fs::read_to_string(self.0.join("starts")).unwrap_or_default();
        text.lines().map(str::to_owned).collect()
    }

    /// A release whose program notes its version before `script` runs.
    fn package(&self, publisher: &str, version: &str, script: &str) -> (PathBuf, Release) {
        self.package_with(publisher, version, script, &[])
    }

    /// The same with more files, by name.
    fn package_with(
        &self,
        publisher: &str,
        version: &str,
        script: &str,
        more: &[(&str, Vec<u8>)],
    ) -> (PathBuf, Release) {
        let manifest = serde_json::json!({
            "id": ID, "name": ID, "version": version, "protocol": 1,
            "programs": {current_target(): "run"},
        });
        let ready = PluginMessage::Ready {
            protocol: 1,
            sdk: String::new(),
        };
        let run = format!(
            "echo {version} >> '{}'\n{script}",
            self.0.join("starts").display()
        );
        let file = self.0.join(format!("{publisher}-{version}.decklyPlugin"));
        let mut zip = zip::ZipWriter::new(std::fs::File::create(&file).unwrap());
        for (name, bytes) in [
            ("deckly-plugin.json", manifest.to_string().into_bytes()),
            ("ready", encode_message(&ready).unwrap()),
            ("run", plugin::program(&run).unwrap()),
        ]
        .into_iter()
        .chain(more.iter().cloned())
        {
            let options = zip::write::SimpleFileOptions::default().unix_permissions(0o755);
            zip.start_file(format!("{ID}/{name}"), options).unwrap();
            zip.write_all(&bytes).unwrap();
        }
        zip.finish().unwrap();
        let bytes = std::fs::read(&file).unwrap();
        let hash = sha2::Sha256::digest(&bytes);
        let release = Release {
            plugin: ID.into(),
            publisher: publisher.into(),
            version: version.into(),
            sha256: hash.iter().map(|b| format!("{b:02x}")).collect(),
            size: bytes.len() as u64,
            declared: Some(Declared {
                publisher: format!("Publisher of {version}"),
                ..Declared::default()
            }),
        };
        (file, release)
    }

    fn start(&self) -> Deckly {
        self.start_knowing(Vec::new())
    }

    /// With what a saved catalog says is revoked.
    fn start_knowing(&self, revoked: Vec<Revoked>) -> Deckly {
        let (tx, events) = channel();
        let config = Config {
            plugins_dir: self.0.join("plugins"),
            logs_dir: self.0.join("logs"),
            web_helper: None,
            node: None,
            wine: None,
            runtimes_dir: self.0.join("runtimes"),
            provenance_dir: self.0.join("installs"),
            guard: None,
            app: AppInfo {
                language: "en".into(),
                platform_version: String::new(),
                font: String::new(),
            },
            dev: None,
            revoked: Some(Box::new(move || revoked)),
        };
        Deckly {
            host: Host::start(config, tx).unwrap(),
            events,
        }
    }

    /// Version 1, then version 2 over it.
    fn updated(&self) -> Deckly {
        let deckly = self.start();
        deckly.release(self.package("acme", "1", WORKS)).unwrap();
        deckly.runs("1");
        deckly.release(self.package("acme", "2", WORKS)).unwrap();
        deckly.runs("2");
        deckly
    }
}

impl Drop for Fixture {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}

/// A started plugin host; stopped at the end.
struct Deckly {
    host: Host,
    events: Receiver<HostEvent>,
}

impl Deckly {
    fn release(&self, (file, release): (PathBuf, Release)) -> Result<String, String> {
        let file = std::fs::File::open(file).unwrap();
        self.host
            .install_release(file, &release, Box::new(|| Ok(())))
    }

    fn back(&self) -> Result<String, String> {
        self.host.roll_back(ID, Box::new(|| Ok(())))
    }

    fn plugin(&self) -> Option<Plugin> {
        self.host.plugins().into_iter().find(|p| p.id == ID)
    }

    fn kept(&self) -> Option<String> {
        self.plugin()?.kept.map(|k| k.version)
    }

    fn status(&self) -> Option<(String, Status)> {
        let plugin = self.plugin()?;
        Some((plugin.manifest?.version.clone(), plugin.status))
    }

    #[track_caller]
    fn is(&self, version: &str, status: Status) {
        let wanted = Some((version.to_owned(), status));
        let deadline = Instant::now() + Duration::from_secs(20);
        while self.status() != wanted {
            assert!(Instant::now() < deadline, "{:?}", self.plugin());
            std::thread::sleep(Duration::from_millis(10));
        }
    }

    #[track_caller]
    fn runs(&self, version: &str) {
        self.is(version, Status::Running);
    }
}

impl Drop for Deckly {
    fn drop(&mut self) {
        self.host.shutdown();
    }
}

#[test]
fn an_update_keeps_the_release_before_it_and_one_way_back() {
    let _one = one_at_a_time();
    let f = Fixture::new("one-way");
    let deckly = f.updated();
    assert_eq!(f.folders(), [KEPT, ID]);
    assert_eq!(deckly.kept().as_deref(), Some("1"));
    // Only the last one before is kept.
    deckly.release(f.package("acme", "3", WORKS)).unwrap();
    assert_eq!(deckly.kept().as_deref(), Some("2"));
    drop(deckly);

    // It survives a restart, with what the release declared.
    let deckly = f.start();
    deckly.runs("3");
    let kept = deckly.plugin().unwrap().kept.unwrap();
    assert_eq!(kept.version, "2");
    assert_eq!(kept.declared.unwrap().publisher, "Publisher of 2");
    deckly.back().unwrap();
    deckly.runs("2");
    let plugin = deckly.plugin().unwrap();
    let recorded = plugin.recorded.unwrap();
    assert_eq!(recorded.came_back, Some(kept.copy));
    assert_eq!(Some(recorded.origin), Origin::marketplace("acme"));
    assert_eq!(recorded.declared.unwrap().publisher, "Publisher of 2");
    // The release that was left is gone, and so is the way back.
    assert_eq!(plugin.kept, None);
    assert_eq!(f.folders(), [ID]);
    assert!(deckly.back().unwrap_err().contains("no earlier version"));
    drop(deckly);
    let deckly = f.start();
    deckly.runs("2");
    // The next update keeps this one again.
    deckly.release(f.package("acme", "3", WORKS)).unwrap();
    assert_eq!(deckly.kept().as_deref(), Some("2"));
}

#[test]
fn a_failed_update_does_not_touch_the_way_back() {
    let _one = one_at_a_time();
    let f = Fixture::new("failed-update");
    let deckly = f.updated();
    let why = deckly.release(f.package("acme", "3", "exit 3"));
    assert!(why.unwrap_err().contains("previous one was put back"));
    deckly.runs("2");
    assert_eq!(deckly.kept().as_deref(), Some("1"));
    deckly.back().unwrap();
    deckly.runs("1");
}

/// Not keeping the release before takes away the way back afterwards, and
/// nothing of what a failed or interrupted update needs.
#[test]
fn without_a_way_back_a_failed_or_interrupted_update_is_undone_all_the_same() {
    let _one = one_at_a_time();
    let f = Fixture::new("drop-previous");
    let deckly = f.updated();
    deckly.host.keep_previous(false);
    // What was kept before that stays until the next update has started.
    assert_eq!(deckly.kept().as_deref(), Some("1"));
    let why = deckly.release(f.package("acme", "3", "exit 3"));
    assert!(why.unwrap_err().contains("previous one was put back"));
    deckly.runs("2");
    assert_eq!(deckly.kept().as_deref(), Some("1"));

    // Stopped before the new one answered.
    let (file, release) = f.package("acme", "3", "exec sleep 60");
    let host = deckly.host.clone();
    let update = std::thread::spawn(move || {
        let file = std::fs::File::open(file).unwrap();
        host.install_release(file, &release, Box::new(|| Ok(())))
    });
    let deadline = Instant::now() + Duration::from_secs(20);
    while f.starts().iter().filter(|v| *v == "3").count() < 2 {
        assert!(Instant::now() < deadline, "{:?}", f.starts());
        std::thread::sleep(Duration::from_millis(10));
    }
    assert_eq!(f.folders(), [KEPT, PREVIOUS, ID]);
    drop(deckly);
    assert!(update.join().unwrap().is_err());
    let deckly = f.start();
    deckly.runs("2");
    deckly.host.keep_previous(false);

    deckly.release(f.package("acme", "3", WORKS)).unwrap();
    deckly.runs("3");
    assert_eq!(deckly.kept(), None);
    assert_eq!(f.folders(), [ID]);
    assert!(deckly.back().unwrap_err().contains("no earlier version"));
    // From the next update on there is a way back again.
    deckly.host.keep_previous(true);
    deckly.release(f.package("acme", "4", WORKS)).unwrap();
    assert_eq!(deckly.kept().as_deref(), Some("3"));
}

#[test]
fn an_earlier_version_that_does_not_start_any_more_gives_way() {
    let _one = one_at_a_time();
    let f = Fixture::new("back-fails");
    let deckly = f.start();
    // Works until there is a file that says otherwise.
    let broken = f.0.join("broken");
    let script = format!("[ -e '{}' ] && exit 4\n{WORKS}", broken.display());
    deckly.release(f.package("acme", "1", &script)).unwrap();
    deckly.release(f.package("acme", "2", WORKS)).unwrap();
    std::fs::write(&broken, "").unwrap();
    let why = deckly.back().unwrap_err();
    assert!(why.contains("earlier version did not start"), "{why}");
    assert!(why.contains("exit code 4"), "{why}");
    deckly.runs("2");
    // It is still there for another try.
    assert_eq!(deckly.kept().as_deref(), Some("1"));
    std::fs::remove_file(&broken).unwrap();
    deckly.back().unwrap();
    deckly.runs("1");
}

#[test]
fn a_kept_version_that_changed_is_neither_offered_nor_started() {
    let _one = one_at_a_time();
    let f = Fixture::new("tampered");
    let deckly = f.updated();
    let ready = f.folder(KEPT).join("ready");
    let good = std::fs::read(&ready).unwrap();
    std::fs::write(&ready, [&good[..], b"x"].concat()).unwrap();
    let starts = f.starts();
    let why = deckly.back().unwrap_err();
    assert!(why.contains("ready changed"), "{why}");
    deckly.runs("2");
    assert_eq!(f.starts(), starts);
    drop(deckly);
    let deckly = f.start();
    deckly.runs("2");
    assert_eq!(deckly.kept(), None);
    drop(deckly);

    // The same size and time do not hide it.
    std::fs::write(&ready, &good).unwrap();
    let time = std::fs::metadata(&ready).unwrap().modified().unwrap();
    let deckly = f.start();
    deckly.runs("2");
    assert_eq!(deckly.kept().as_deref(), Some("1"));
    let mut other = good.clone();
    *other.last_mut().unwrap() ^= 1;
    std::fs::write(&ready, other).unwrap();
    let file = std::fs::File::options().write(true).open(&ready).unwrap();
    file.set_modified(time).unwrap();
    assert!(deckly.back().unwrap_err().contains("ready changed"));
    // Nor does a folder of something else.
    std::fs::remove_dir_all(f.folder(KEPT)).unwrap();
    assert!(deckly.back().unwrap_err().contains("gone"));
    deckly.runs("2");
}

#[test]
fn a_disabled_plugin_is_updated_and_put_back_without_a_start() {
    let _one = one_at_a_time();
    let f = Fixture::new("disabled");
    let deckly = f.start();
    deckly.release(f.package("acme", "1", WORKS)).unwrap();
    deckly.runs("1");
    deckly.host.set_enabled(ID, false).unwrap();
    let starts = f.starts();
    deckly.release(f.package("acme", "2", "exit 3")).unwrap();
    deckly.is("2", Status::Disabled);
    assert_eq!(deckly.kept().as_deref(), Some("1"));
    deckly.back().unwrap();
    deckly.is("1", Status::Disabled);
    assert_eq!(f.starts(), starts);
    drop(deckly);
    let deckly = f.start();
    deckly.is("1", Status::Disabled);
    assert_eq!(f.starts(), starts);
}

#[test]
fn only_a_release_of_the_same_publisher_is_kept() {
    let _one = one_at_a_time();
    let f = Fixture::new("same-publisher");
    let deckly = f.updated();
    // Over it by hand: nobody goes back from that to a Marketplace copy.
    let (file, _) = f.package("acme", "3", WORKS);
    deckly.host.install(&file).unwrap();
    deckly.runs("3");
    assert_eq!(f.folders(), [ID]);
    assert_eq!(deckly.kept(), None);
    assert!(deckly.back().is_err());
    // And a removal leaves nothing.
    deckly.host.remove(ID).unwrap();
    deckly.release(f.package("acme", "1", WORKS)).unwrap();
    deckly.release(f.package("acme", "2", WORKS)).unwrap();
    assert_eq!(f.folders(), [KEPT, ID]);
    deckly.host.remove(ID).unwrap();
    assert!(f.folders().is_empty());
    assert_eq!(std::fs::read_dir(f.0.join("installs")).unwrap().count(), 0);
}

#[test]
fn a_way_back_can_be_refused_at_the_last_moment() {
    let _one = one_at_a_time();
    let f = Fixture::new("refused");
    let deckly = f.updated();
    let starts = f.starts();
    let why = deckly
        .host
        .roll_back(ID, Box::new(|| Err("it is blocked".into())));
    assert_eq!(why.unwrap_err(), "it is blocked");
    deckly.runs("2");
    assert_eq!(f.starts(), starts);
    assert_eq!(f.folders(), [KEPT, ID]);
    assert_eq!(deckly.kept().as_deref(), Some("1"));
}

#[test]
fn a_package_without_a_listed_action_is_refused() {
    let _one = one_at_a_time();
    let f = Fixture::new("actions");
    let deckly = f.start();
    let (file, mut release) = f.package("acme", "1", WORKS);
    let declared = release.declared.as_mut().unwrap();
    declared.actions = vec![(format!("{ID}.gone"), "Gone".into())];
    let why = deckly.release((file, release)).unwrap_err();
    assert!(why.contains("com.example.back.gone"), "{why}");
    assert!(f.folders().is_empty());
}

/// The folders and records as a stop at each step leaves them.
#[test]
fn a_stop_between_any_two_steps_leaves_one_working_copy() {
    let _one = one_at_a_time();
    let f = Fixture::new("stops");
    drop(f.updated());
    let record = f.0.join(format!("installs/{ID}.json"));
    let after: serde_json::Value =
        serde_json::from_slice(&std::fs::read(&record).unwrap()).unwrap();
    let write = |value: &serde_json::Value| std::fs::write(&record, value.to_string()).unwrap();
    let both = |kept: bool| {
        let mut value = after.clone();
        let first = value["kept"].clone();
        value["copies"].as_array_mut().unwrap().insert(0, first);
        if !kept {
            value.as_object_mut().unwrap().remove("kept");
        }
        value
    };
    let rename = |from: &str, to: &str| std::fs::rename(f.folder(from), f.folder(to)).unwrap();

    // The new copy started and the earlier one was moved, but the record
    // still has both as installed.
    write(&both(true));
    let deckly = f.start();
    deckly.runs("2");
    assert_eq!(deckly.kept().as_deref(), Some("1"));
    drop(deckly);

    // In the middle of a way back: version 1 is in place and did not answer.
    rename(ID, PREVIOUS);
    plugin::copy_dir(&f.folder(KEPT), &f.folder(ID));
    let deckly = f.start();
    deckly.runs("2");
    assert_eq!(deckly.kept().as_deref(), Some("1"));
    assert_eq!(f.folders(), [KEPT, ID]);
    drop(deckly);

    // Recorded as kept, but not moved yet: the update is undone.
    for kept in [true, false] {
        if kept {
            rename(KEPT, PREVIOUS);
        } else {
            rename(ID, PREVIOUS);
            std::fs::create_dir(f.folder(".staging-1")).unwrap();
        }
        write(&both(kept));
        let deckly = f.start();
        deckly.runs("1");
        assert_eq!(deckly.kept(), None);
        assert_eq!(f.folders(), [ID]);
        assert!(deckly.back().is_err());
    }
}
