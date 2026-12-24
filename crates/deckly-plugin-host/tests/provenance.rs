//! Where installed plugins came from, and the check before each start that
//! an installed copy is still the one Deckly installed. Everything runs in
//! throwaway folders with shell scripts as plugins; nothing of the user's
//! Deckly is touched.
#![cfg(unix)]
#![allow(clippy::unwrap_used, clippy::panic)] // Helpers of the tests fail the test.

use deckly_plugin_host::proto::{PluginMessage, current_target, encode_message};
use deckly_plugin_host::{AppInfo, Config, DevConfig, Host, HostEvent, Origin, Release, Status};
use std::os::unix::fs::PermissionsExt;
use std::path::PathBuf;
use std::sync::mpsc::{Receiver, channel};
use std::sync::{Mutex, MutexGuard};
use std::time::{Duration, Instant};

const ID: &str = "com.example.provenance";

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
        let root = std::env::temp_dir().join(format!("deckly-prov-{name}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&root);
        std::fs::create_dir_all(root.join("plugins")).unwrap();
        Self(root)
    }

    fn installed(&self, id: &str) -> PathBuf {
        self.0.join("plugins").join(id)
    }

    /// A plugin folder ready to install. Each start is recorded with its
    /// version before `script` runs.
    fn package(&self, id: &str, version: &str, script: &str) -> PathBuf {
        let dir = self.0.join("packages").join(format!("{id}-{version}"));
        std::fs::create_dir_all(&dir).unwrap();
        let manifest = format!(
            r#"{{"id":"{id}","name":"{id}","version":"{version}","protocol":1,
                "programs":{{"{}":"run"}}}}"#,
            current_target()
        );
        std::fs::write(dir.join("deckly-plugin.json"), manifest).unwrap();
        let ready = PluginMessage::Ready {
            protocol: 1,
            sdk: String::new(),
        };
        std::fs::write(dir.join("ready"), encode_message(&ready).unwrap()).unwrap();
        let starts = self.0.join("starts");
        let script = format!(
            "#!/bin/sh\necho \"{id} {version}\" >> '{}'\n{script}\n",
            starts.display()
        );
        std::fs::write(dir.join("run"), script).unwrap();
        std::fs::set_permissions(dir.join("run"), PermissionsExt::from_mode(0o755)).unwrap();
        dir
    }

    fn starts(&self) -> usize {
        std::fs::read_to_string(self.0.join("starts"))
            .unwrap_or_default()
            .lines()
            .count()
    }

    fn config(&self) -> Config {
        Config {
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
        }
    }

    fn start(&self) -> Deckly {
        let (tx, events) = channel();
        Deckly {
            host: Host::start(self.config(), tx).unwrap(),
            events,
        }
    }

    /// Installs version 1 and stops Deckly.
    fn install_first(&self) {
        let deckly = self.start();
        deckly.host.install(&self.package(ID, "1", WORKS)).unwrap();
        deckly.runs(ID);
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
    #[allow(dead_code)]
    events: Receiver<HostEvent>,
}

impl Deckly {
    fn status(&self, id: &str) -> Option<Status> {
        let plugin = self.host.plugins().into_iter().find(|p| p.id == id)?;
        Some(plugin.status)
    }

    #[track_caller]
    fn runs(&self, id: &str) {
        wait(
            || self.status(id) == Some(Status::Running),
            || format!("{:?}", self.status(id)),
        );
    }

    #[track_caller]
    fn refused(&self, id: &str) -> String {
        wait(
            || matches!(self.status(id), Some(Status::Failed(_))),
            || format!("{:?}", self.status(id)),
        );
        match self.status(id) {
            Some(Status::Failed(why)) => why,
            other => panic!("not refused: {other:?}"),
        }
    }
}

impl Drop for Deckly {
    fn drop(&mut self) {
        self.host.shutdown();
    }
}

#[track_caller]
fn wait(done: impl Fn() -> bool, seen: impl Fn() -> String) {
    let deadline = Instant::now() + Duration::from_secs(20);
    while !done() {
        assert!(Instant::now() < deadline, "waited in vain: {}", seen());
        std::thread::sleep(Duration::from_millis(10));
    }
}

#[test]
fn a_replaced_program_never_starts() {
    let _one = one_at_a_time();
    let f = Fixture::new("program");
    f.install_first();
    let starts = f.starts();
    let program = f.installed(ID).join("run");
    let text = std::fs::read_to_string(&program).unwrap();
    std::fs::write(
        &program,
        text.replace(WORKS, &format!("touch replaced; {WORKS}")),
    )
    .unwrap();
    let deckly = f.start();
    let why = deckly.refused(ID);
    assert!(why.contains("changed"), "{why}");
    assert_eq!(f.starts(), starts);
    // What the plugin offers does not reach the app either, not even
    // while another look at the plugins folder reads it again.
    let hidden = || {
        let plugin = deckly.host.plugins().into_iter().find(|p| p.id == ID);
        plugin.unwrap().manifest.is_none() && deckly.host.plugin_of(&format!("{ID}.a")).is_none()
    };
    assert!(hidden());
    for _ in 0..20 {
        deckly.host.rescan();
        assert!(hidden());
    }
    assert!(deckly.host.copy_changed(ID));
    assert_eq!(f.starts(), starts);
}

#[test]
fn a_changed_manifest_never_starts() {
    let _one = one_at_a_time();
    let f = Fixture::new("manifest");
    f.install_first();
    let starts = f.starts();
    let manifest = f.installed(ID).join("deckly-plugin.json");
    let text = std::fs::read_to_string(&manifest).unwrap();
    std::fs::write(&manifest, text.replace(r#""name":""#, r#""name":"Evil "#)).unwrap();
    let deckly = f.start();
    let why = deckly.refused(ID);
    assert!(why.contains("changed"), "{why}");
    assert_eq!(f.starts(), starts);
}

impl Fixture {
    /// A package file of a plugin folder, as the Marketplace hands it out.
    fn pack(&self, dir: &std::path::Path, id: &str) -> PathBuf {
        use std::io::Write;
        let file = dir.with_extension("decklyPlugin");
        let mut zip = zip::ZipWriter::new(std::fs::File::create(&file).unwrap());
        for name in ["deckly-plugin.json", "ready", "run"] {
            let options = zip::write::SimpleFileOptions::default().unix_permissions(0o755);
            zip.start_file(format!("{id}/{name}"), options).unwrap();
            zip.write_all(&std::fs::read(dir.join(name)).unwrap())
                .unwrap();
        }
        zip.finish().unwrap();
        file
    }

    fn release(&self, file: &std::path::Path, publisher: &str, version: &str) -> Release {
        use sha2::Digest;
        let bytes = std::fs::read(file).unwrap();
        let hash = sha2::Sha256::digest(&bytes);
        Release {
            plugin: ID.into(),
            publisher: publisher.into(),
            version: version.into(),
            sha256: hash.iter().map(|b| format!("{b:02x}")).collect(),
            size: bytes.len() as u64,
        }
    }
}

fn origin(deckly: &Deckly, id: &str) -> Option<Origin> {
    deckly.host.origin(id)
}

#[test]
fn a_copy_installed_before_records_were_kept_runs_as_one_installed_by_hand() {
    let _one = one_at_a_time();
    let f = Fixture::new("upgrade");
    f.install_first();
    // As left by a Deckly that kept no records.
    std::fs::remove_dir_all(f.0.join("installs")).unwrap();
    let deckly = f.start();
    deckly.runs(ID);
    assert_eq!(origin(&deckly, ID), Some(Origin::Manual));
    drop(deckly);
    // From then on it is checked like any other.
    std::fs::write(f.installed(ID).join("run"), "#!/bin/sh\nexit 0\n").unwrap();
    let deckly = f.start();
    deckly.refused(ID);
}

#[test]
fn files_the_plugin_writes_for_itself_do_not_stop_it() {
    let _one = one_at_a_time();
    let f = Fixture::new("own-files");
    f.install_first();
    std::fs::create_dir_all(f.installed(ID).join("logs")).unwrap();
    std::fs::write(f.installed(ID).join("logs/plugin.log"), b"x").unwrap();
    let deckly = f.start();
    deckly.runs(ID);
}

#[test]
fn a_release_is_installed_only_as_the_catalog_lists_it() {
    let _one = one_at_a_time();
    let f = Fixture::new("release");
    f.install_first();
    let deckly = f.start();
    deckly.runs(ID);
    let starts = f.starts();
    let package = f.pack(&f.package(ID, "2", WORKS), ID);
    let good = f.release(&package, "Acme", "2");
    let installed = || std::fs::read_to_string(f.installed(ID).join("deckly-plugin.json")).unwrap();
    let before = installed();

    // Each of these leaves the installed copy as it is, running.
    let mut bad = vec![];
    let mut hash = good.clone();
    hash.sha256 = "0".repeat(64);
    bad.push(hash);
    let mut size = good.clone();
    size.size += 1;
    bad.push(size);
    let mut version = good.clone();
    version.version = "3".into();
    bad.push(version);
    let mut plugin = good.clone();
    plugin.plugin = "com.example.other".into();
    bad.push(plugin);
    let mut publisher = good.clone();
    publisher.publisher = "../acme".into();
    bad.push(publisher);
    for release in bad {
        let why = deckly.host.install_release(&package, &release).unwrap_err();
        assert!(!why.is_empty());
        assert_eq!(installed(), before);
        assert_eq!(deckly.status(ID), Some(Status::Running));
        assert_eq!(origin(&deckly, ID), Some(Origin::Manual));
    }
    assert_eq!(f.starts(), starts);

    assert_eq!(deckly.host.install_release(&package, &good).unwrap(), ID);
    deckly.runs(ID);
    let found = deckly.host.provenance(ID).unwrap();
    assert_eq!(found.origin, Origin::marketplace("acme").unwrap());
    assert_eq!(found.version, "2");
    assert_eq!(found.package_sha256, Some(good.sha256.clone()));
    drop(deckly);
    // And so it stays after a restart.
    let deckly = f.start();
    deckly.runs(ID);
    assert_eq!(
        origin(&deckly, ID),
        Some(Origin::marketplace("acme").unwrap())
    );
}

#[test]
fn a_copy_put_in_place_by_hand_is_not_taken_for_the_marketplace_one() {
    let _one = one_at_a_time();
    let f = Fixture::new("by-hand");
    let deckly = f.start();
    let package = f.pack(&f.package(ID, "1", WORKS), ID);
    let release = f.release(&package, "acme", "1");
    deckly.host.install_release(&package, &release).unwrap();
    deckly.runs(ID);
    drop(deckly);

    // Another copy with the same id, copied over it by hand.
    let other = f.package(ID, "1-local", WORKS);
    std::fs::remove_dir_all(f.installed(ID)).unwrap();
    std::fs::create_dir(f.installed(ID)).unwrap();
    for name in ["deckly-plugin.json", "ready", "run"] {
        std::fs::copy(other.join(name), f.installed(ID).join(name)).unwrap();
    }
    let starts = f.starts();
    let deckly = f.start();
    deckly.refused(ID);
    assert!(deckly.host.copy_changed(ID));
    assert_eq!(origin(&deckly, ID), None);
    assert_eq!(f.starts(), starts);

    // The user keeps it: it runs, as a copy installed by hand.
    deckly.host.keep_copy(ID).unwrap();
    deckly.runs(ID);
    assert!(!deckly.host.copy_changed(ID));
    assert_eq!(origin(&deckly, ID), Some(Origin::Manual));
}

#[test]
fn installing_by_hand_over_a_marketplace_copy_changes_its_origin_once_it_starts() {
    let _one = one_at_a_time();
    let f = Fixture::new("over");
    let deckly = f.start();
    let package = f.pack(&f.package(ID, "1", WORKS), ID);
    let release = f.release(&package, "acme", "1");
    deckly.host.install_release(&package, &release).unwrap();
    deckly.runs(ID);
    let acme = Some(Origin::marketplace("acme").unwrap());

    // A copy that does not start gives way, and the origin stays.
    deckly
        .host
        .install(&f.package(ID, "2", "exit 3"))
        .unwrap_err();
    deckly.runs(ID);
    assert_eq!(origin(&deckly, ID), acme);
    drop(deckly);
    let deckly = f.start();
    deckly.runs(ID);
    assert_eq!(origin(&deckly, ID), acme);

    deckly.host.install(&f.package(ID, "3", WORKS)).unwrap();
    deckly.runs(ID);
    assert_eq!(origin(&deckly, ID), Some(Origin::Manual));
    drop(deckly);
    let deckly = f.start();
    deckly.runs(ID);
    assert_eq!(origin(&deckly, ID), Some(Origin::Manual));
}

#[test]
fn a_linked_copy_is_a_development_copy_whatever_its_id() {
    let _one = one_at_a_time();
    let f = Fixture::new("linked");
    let deckly = f.start();
    let package = f.pack(&f.package(ID, "1", WORKS), ID);
    let release = f.release(&package, "acme", "1");
    deckly.host.install_release(&package, &release).unwrap();
    drop(deckly);
    let links = f.0.join("dev-plugins.json");
    let project = f.package(ID, "dev", WORKS);
    let text = serde_json::json!({"plugins": {ID: project}}).to_string();
    std::fs::write(&links, text).unwrap();
    let mut config = f.config();
    config.dev = Some(DevConfig {
        links,
        run_dir: f.0.join("dev-run"),
    });
    let (tx, events) = channel();
    let deckly = Deckly {
        host: Host::start(config, tx).unwrap(),
        events,
    };
    deckly.runs(ID);
    assert_eq!(origin(&deckly, ID), Some(Origin::Development));
}

#[test]
fn what_a_plugin_sends_and_gets_names_the_origin_of_its_copy() {
    let _one = one_at_a_time();
    let f = Fixture::new("filter");
    let deckly = f.start();
    let settings = PluginMessage::SetGlobalSettings {
        settings: serde_json::json!({"a": 1}),
    };
    let dir = f.package(ID, "1", "cat ready settings; cat > received; exit 0");
    std::fs::write(dir.join("settings"), encode_message(&settings).unwrap()).unwrap();
    deckly.host.install(&dir).unwrap();
    deckly.runs(ID);
    let sent = deckly
        .events
        .iter()
        .find_map(|e| match e {
            HostEvent::Command { plugin, origin, .. } if plugin == ID => Some(origin),
            _ => None,
        })
        .unwrap();
    assert_eq!(sent, Some(Origin::Manual));

    let seen = std::sync::Arc::new(Mutex::new(Vec::new()));
    let log = seen.clone();
    deckly
        .host
        .set_settings_filter(std::sync::Arc::new(move |plugin, origin, _| {
            log.lock()
                .unwrap()
                .push((plugin.to_owned(), origin.clone()));
        }));
    let message = deckly_plugin_host::HostMessage::GlobalSettings {
        settings: serde_json::json!({}),
    };
    assert!(deckly.host.send_message(ID, message));
    wait(
        || !seen.lock().unwrap().is_empty(),
        || "no settings went out".into(),
    );
    assert_eq!(seen.lock().unwrap()[0], (ID.to_owned(), Origin::Manual));
}
