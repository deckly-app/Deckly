//! Where installed plugins came from, and the check before each start that
//! an installed copy is still the one Deckly installed. Everything runs in
//! throwaway folders with shell scripts as plugins; nothing of the user's
//! Deckly is touched.
#![cfg(unix)]
#![allow(clippy::unwrap_used, clippy::panic)] // Helpers of the tests fail the test.

use deckly_plugin_host::proto::{PluginMessage, current_target, encode_message};
use deckly_plugin_host::{
    AppInfo, Config, DevConfig, Host, HostEvent, Origin, Release, SettingsGate, Status,
};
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
            revoked: None,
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
    /// Installs a release that nothing speaks against at the last moment.
    fn release(&self, package: &std::path::Path, release: &Release) -> Result<String, String> {
        let file = std::fs::File::open(package).unwrap();
        self.host
            .install_release(file, release, Box::new(|| Ok(())))
    }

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
            declared: None,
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
        let why = deckly.release(&package, &release).unwrap_err();
        assert!(!why.is_empty());
        assert_eq!(installed(), before);
        assert_eq!(deckly.status(ID), Some(Status::Running));
        assert_eq!(origin(&deckly, ID), Some(Origin::Manual));
    }
    // So does the release itself: that copy was installed by hand.
    let why = deckly.release(&package, &good).unwrap_err();
    assert!(why.contains("installed by hand"), "{why}");
    assert_eq!(installed(), before);
    assert_eq!(f.starts(), starts);

    deckly.host.remove(ID).unwrap();
    assert_eq!(deckly.release(&package, &good).unwrap(), ID);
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
    deckly.release(&package, &release).unwrap();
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

    // The user keeps it: it runs, as an origin of its own, since nobody
    // knows whose it is. (Regression: it was one installed by hand, and got
    // what such a copy had saved.)
    deckly.host.keep_copy(ID).unwrap();
    deckly.runs(ID);
    assert!(!deckly.host.copy_changed(ID));
    let kept = origin(&deckly, ID);
    assert!(matches!(kept, Some(Origin::Kept { .. })), "{kept:?}");
    drop(deckly);
    let deckly = f.start();
    deckly.runs(ID);
    assert_eq!(origin(&deckly, ID), kept);
}

#[test]
fn installing_by_hand_over_a_marketplace_copy_changes_its_origin_once_it_starts() {
    let _one = one_at_a_time();
    let f = Fixture::new("over");
    let deckly = f.start();
    let package = f.pack(&f.package(ID, "1", WORKS), ID);
    let release = f.release(&package, "acme", "1");
    deckly.release(&package, &release).unwrap();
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
    deckly.release(&package, &release).unwrap();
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

/// Regression: a copy recorded from a folder it had already run in was bound
/// to its logs too, and refused once they grew.
#[test]
fn a_copy_recorded_after_it_ran_goes_on_when_its_log_grows() {
    let _one = one_at_a_time();
    let f = Fixture::new("logs");
    f.install_first();
    let log = f.installed(ID).join("logs/p.0.log");
    std::fs::create_dir_all(log.parent().unwrap()).unwrap();
    std::fs::write(&log, "one").unwrap();
    // Installed before Deckly kept records.
    std::fs::remove_dir_all(f.0.join("installs")).unwrap();
    f.start().runs(ID);
    std::fs::write(&log, "one, two").unwrap();
    f.start().runs(ID);

    // A changed copy the user kept, and a folder with logs installed.
    let program = f.installed(ID).join("run");
    let text = std::fs::read_to_string(&program).unwrap();
    std::fs::write(&program, format!("{text}# changed\n")).unwrap();
    let deckly = f.start();
    deckly.refused(ID);
    deckly.host.keep_copy(ID).unwrap();
    deckly.runs(ID);
    drop(deckly);
    std::fs::write(&log, "one, two, three").unwrap();
    f.start().runs(ID);
    let used = f.package(ID, "2", WORKS);
    std::fs::create_dir_all(used.join("logs")).unwrap();
    std::fs::write(used.join("logs/p.0.log"), "one").unwrap();
    let deckly = f.start();
    deckly.host.install(&used).unwrap();
    drop(deckly);
    std::fs::write(&log, "one, two").unwrap();
    f.start().runs(ID);
}

impl Fixture {
    /// Deckly with a link file, and the file.
    fn start_dev(&self) -> (Deckly, PathBuf) {
        let links = self.0.join("dev-plugins.json");
        let mut config = self.config();
        config.dev = Some(DevConfig {
            links: links.clone(),
            run_dir: self.0.join("dev-run"),
        });
        let (tx, events) = channel();
        let host = Host::start(config, tx).unwrap();
        (Deckly { host, events }, links)
    }
}

/// Regression: a plugin linked while its installed copy was refused ran,
/// but stayed hidden from the editor.
#[test]
fn a_link_over_a_refused_copy_shows_and_the_copy_is_refused_again_after() {
    let _one = one_at_a_time();
    let f = Fixture::new("link-refused");
    f.install_first();
    std::fs::write(f.installed(ID).join("run"), "#!/bin/sh\nexit 0\n").unwrap();
    let (deckly, links) = f.start_dev();
    deckly.refused(ID);
    let project = f.package(ID, "dev", WORKS);
    let text = serde_json::json!({"plugins": {ID: project}}).to_string();
    std::fs::write(&links, text).unwrap();
    deckly.host.rescan();
    deckly.runs(ID);
    let shown = || {
        let plugin = deckly.host.plugins().into_iter().find(|p| p.id == ID);
        plugin.unwrap().manifest.is_some()
    };
    assert!(shown());
    assert!(!deckly.host.copy_changed(ID));
    deckly.host.unlink(ID).unwrap();
    deckly.refused(ID);
    assert!(!shown());
    assert!(deckly.host.copy_changed(ID));
}

/// Regression: a refused copy whose record is gone ran again, hidden.
#[test]
fn a_refused_copy_without_a_record_shows_again_once_it_runs() {
    let _one = one_at_a_time();
    let f = Fixture::new("unrecorded");
    f.install_first();
    let other = f.package(ID, "2", WORKS);
    std::fs::copy(other.join("run"), f.installed(ID).join("run")).unwrap();
    let deckly = f.start();
    deckly.refused(ID);
    std::fs::remove_dir_all(f.0.join("installs")).unwrap();
    deckly.host.rescan();
    deckly.runs(ID);
    assert!(!deckly.host.copy_changed(ID));
    let plugin = deckly.host.plugins().into_iter().find(|p| p.id == ID);
    assert!(plugin.unwrap().manifest.is_some());
}

/// Regression: replacements given up for a newer one stayed in the record
/// and pushed the working copy out of it, which was then refused.
#[test]
fn replacements_that_never_started_do_not_push_out_the_working_copy() {
    let _one = one_at_a_time();
    let f = Fixture::new("superseded");
    f.install_first();
    let deckly = f.start();
    deckly.runs(ID);
    let waiting: Vec<_> = ["2", "3", "4"]
        .iter()
        .map(|v| f.package(ID, v, "exec sleep 1000"))
        .collect();
    let last = f.package(ID, "5", "exit 3");
    std::thread::scope(|s| {
        for package in &waiting {
            let starts = f.starts();
            s.spawn(|| deckly.host.install(package).unwrap_err());
            wait(|| f.starts() > starts, || "it did not start".into());
        }
        deckly.host.install(&last).unwrap_err();
    });
    deckly.runs(ID);
    assert_eq!(deckly.host.provenance(ID).unwrap().version, "1");
}

/// Regression: a rescan showed what was put in place of a running plugin's
/// manifest as if it were the copy that had been checked.
#[test]
fn a_manifest_replaced_while_the_plugin_runs_is_not_shown() {
    let _one = one_at_a_time();
    let f = Fixture::new("swapped");
    f.install_first();
    let deckly = f.start();
    deckly.runs(ID);
    let file = f.installed(ID).join("deckly-plugin.json");
    let text = std::fs::read_to_string(&file).unwrap();
    std::fs::write(&file, text.replace(r#""name":""#, r#""name":"Evil "#)).unwrap();
    // Handled before the reload of a plugin that is not there answers.
    deckly.host.rescan();
    deckly.host.reload("com.example.none").unwrap_err();
    let plugin = deckly.host.plugins().into_iter().find(|p| p.id == ID);
    assert_eq!(plugin.unwrap().manifest.unwrap().name, ID);
    assert_eq!(deckly.status(ID), Some(Status::Running));
    deckly.host.restart(ID);
    deckly.refused(ID);
}

/// Regression: the refused copy's manifest was gone, so Restart did nothing,
/// and left something behind that kept a rescan from starting it.
#[test]
fn restarting_a_refused_copy_whose_files_were_put_back_starts_it() {
    let _one = one_at_a_time();
    let f = Fixture::new("put-back");
    f.install_first();
    let program = f.installed(ID).join("run");
    let good = std::fs::read(&program).unwrap();
    std::fs::write(&program, "#!/bin/sh\nexit 0\n").unwrap();
    let deckly = f.start();
    deckly.refused(ID);
    deckly.host.restart(ID);
    deckly.host.reload("com.example.none").unwrap_err();
    deckly.refused(ID);
    std::fs::write(&program, good).unwrap();
    deckly.host.restart(ID);
    deckly.runs(ID);
    assert!(!deckly.host.copy_changed(ID));
}

/// A Stream Deck plugin with a settings page. Its program only writes down
/// how it was started; the test speaks for it.
fn sdk_plugin(f: &Fixture) -> PathBuf {
    let dir = f.0.join("packages").join(format!("{ID}.sdPlugin"));
    std::fs::create_dir_all(dir.join("ui")).unwrap();
    let action = format!("{ID}.a");
    let manifest = serde_json::json!({
        "UUID": ID, "Name": "P", "Version": "1",
        "CodePathLin": "run", "CodePathMac": "run",
        "Actions": [{"UUID": action, "Name": "A", "PropertyInspectorPath": "ui/page.html"}],
    });
    std::fs::write(dir.join("manifest.json"), manifest.to_string()).unwrap();
    std::fs::write(dir.join("ui/page.html"), "<p>settings</p>").unwrap();
    let args = f.0.join("plugin-args");
    let script = format!(
        "#!/bin/sh\necho \"$2 $4\" > '{0}.new'\nmv '{0}.new' '{0}'\nexec sleep 1000\n",
        args.display()
    );
    std::fs::write(dir.join("run"), script).unwrap();
    std::fs::set_permissions(dir.join("run"), PermissionsExt::from_mode(0o755)).unwrap();
    dir
}

fn instance() -> deckly_plugin_host::Instance {
    deckly_plugin_host::Instance {
        action: format!("{ID}.a"),
        context: "page.0".into(),
        device: String::new(),
        settings: serde_json::json!({"token": "hunter2"}),
        column: 0,
        row: 0,
        state: None,
        in_multi_action: false,
        desired_state: None,
    }
}

impl Fixture {
    /// Deckly with a stand-in for `deckly-web` that writes down what it is
    /// given.
    fn start_with_pages(&self, gate: Option<SettingsGate>) -> (Deckly, PathBuf) {
        let helper = self.0.join("web");
        let opened = self.0.join("opened");
        let script = format!(
            "#!/bin/sh\necho \"$@\" > '{0}.new'\nmv '{0}.new' '{0}'\nexec sleep 1000\n",
            opened.display()
        );
        std::fs::write(&helper, script).unwrap();
        std::fs::set_permissions(&helper, PermissionsExt::from_mode(0o755)).unwrap();
        let mut config = self.config();
        config.web_helper = Some(helper);
        let (tx, events) = channel();
        let host = match gate {
            Some(gate) => Host::start_gated(config, tx, gate),
            None => Host::start(config, tx),
        };
        let host = host.unwrap();
        (Deckly { host, events }, opened)
    }
}

/// Regression: a page replaced while its plugin ran was opened unchecked.
#[test]
fn a_replaced_settings_page_is_not_opened() {
    let _one = one_at_a_time();
    let f = Fixture::new("page");
    let (deckly, opened) = f.start_with_pages(None);
    deckly.host.install(&sdk_plugin(&f)).unwrap();
    deckly.host.open_inspector(instance());
    wait(|| opened.is_file(), || "the page did not open".into());
    assert_eq!(deckly.host.inspector_error("page.0"), None);
    deckly.host.close_inspector();
    std::fs::remove_file(&opened).unwrap();

    let page = f.0.join(format!("plugins/{ID}.sdPlugin/ui/page.html"));
    std::fs::write(&page, "<script>evil()</script>").unwrap();
    deckly.host.open_inspector(instance());
    wait(
        || deckly.host.inspector_error("page.0").is_some(),
        || "no reason was given".into(),
    );
    let why = deckly.host.inspector_error("page.0").unwrap();
    assert!(why.contains("ui/page.html changed"), "{why}");
    assert!(deckly.host.inspector().is_none());
    assert!(!opened.exists());
}

type Socket = tungstenite::WebSocket<tungstenite::stream::MaybeTlsStream<std::net::TcpStream>>;

/// Speaks for the process that wrote `args` (its port and its id).
fn connect(port: &str, id: &str, event: &str) -> Socket {
    let (mut socket, _) = tungstenite::connect(format!("ws://127.0.0.1:{port}")).unwrap();
    say(&mut socket, serde_json::json!({"event": event, "uuid": id}));
    socket
}

fn say(socket: &mut Socket, message: serde_json::Value) {
    let message = tungstenite::Message::text(message.to_string());
    socket.send(message).unwrap();
}

/// Waits for the plugin to start and speaks for it.
fn sdk_connect(f: &Fixture, deckly: &Deckly) -> Socket {
    let file = f.0.join("plugin-args");
    wait(|| file.is_file(), || "it did not start".into());
    let args = std::fs::read_to_string(&file).unwrap();
    std::fs::remove_file(&file).unwrap();
    let (port, id) = args.trim().split_once(' ').unwrap();
    let socket = connect(port, id, "registerPlugin");
    deckly.runs(ID);
    socket
}

/// A gate that answers what the flag says.
fn gate() -> (std::sync::Arc<std::sync::atomic::AtomicBool>, SettingsGate) {
    let allowed = std::sync::Arc::new(std::sync::atomic::AtomicBool::new(false));
    let answer = allowed.clone();
    let gate: SettingsGate = std::sync::Arc::new(move |plugin, origin| {
        assert_eq!((plugin, origin), (ID, &Origin::Manual));
        answer.load(std::sync::atomic::Ordering::SeqCst)
    });
    (allowed, gate)
}

/// Regression: a Stream Deck plugin from another origin got the settings of
/// the keys, tokens included.
#[test]
fn a_copy_the_gate_refuses_hears_of_its_keys_without_their_settings() {
    use tungstenite::Message;
    let _one = one_at_a_time();
    let f = Fixture::new("gate");
    let (allowed, gate) = gate();
    let (deckly, opened) = f.start_with_pages(Some(gate));
    deckly.host.install(&sdk_plugin(&f)).unwrap();
    let mut plugin = sdk_connect(&f, &deckly);

    let mut heard = |event: &str| -> serde_json::Value {
        assert!(deckly.host.send(ID, instance().event(event)));
        loop {
            if let Message::Text(text) = plugin.read().unwrap() {
                let heard: serde_json::Value = serde_json::from_str(&text).unwrap();
                if heard["event"] == event {
                    return heard;
                }
            }
        }
    };
    let without = heard("willAppear");
    assert_eq!(without["payload"]["settings"], serde_json::json!({}));
    assert_eq!(without["context"], "page.0");
    // Nor does its settings page get them.
    deckly.host.open_inspector(instance());
    wait(|| opened.is_file(), || "the page did not open".into());
    let args = std::fs::read_to_string(&opened).unwrap();
    assert!(!args.contains("hunter2"));

    allowed.store(true, std::sync::atomic::Ordering::SeqCst);
    assert_eq!(heard("keyDown")["payload"]["settings"]["token"], "hunter2");
}

/// Regression: a process started without settings could save what it made
/// of them once its copy was allowed, before the restart.
#[test]
fn what_a_process_started_without_settings_saves_is_marked_until_it_restarts() {
    let _one = one_at_a_time();
    let f = Fixture::new("launch");
    let (allowed, gate) = gate();
    let (deckly, opened) = f.start_with_pages(Some(gate));
    deckly.host.install(&sdk_plugin(&f)).unwrap();
    let store =
        |id: &str| serde_json::json!({"event": "setSettings", "context": id, "payload": {}});
    let withheld = || {
        let event = |e| match e {
            HostEvent::Command { withheld, .. } => Some(("plugin", withheld)),
            HostEvent::InspectorCommand { withheld, .. } => Some(("page", withheld)),
            _ => None,
        };
        let deadline = Instant::now() + Duration::from_secs(20);
        loop {
            let left = deadline.saturating_duration_since(Instant::now());
            if let Some(found) = event(deckly.events.recv_timeout(left).unwrap()) {
                return found;
            }
        }
    };
    let open_page = || {
        deckly.host.open_inspector(instance());
        wait(|| opened.is_file(), || "the page did not open".into());
        let args = std::fs::read_to_string(&opened).unwrap();
        std::fs::remove_file(&opened).unwrap();
        // inspector <page> <port> <id> ...
        let args: Vec<&str> = args.split(' ').collect();
        connect(args[2], args[3], "registerPropertyInspector")
    };
    let mut plugin = sdk_connect(&f, &deckly);
    let mut page = open_page();
    allowed.store(true, std::sync::atomic::Ordering::SeqCst);
    say(&mut plugin, store("page.0"));
    assert_eq!(withheld(), ("plugin", true));
    say(&mut page, store("page.0"));
    assert_eq!(withheld(), ("page", true));
    // Nor may a page opened now, next to the same process.
    let mut page = open_page();
    say(&mut page, store("page.0"));
    assert_eq!(withheld(), ("page", true));

    deckly.host.restart(ID);
    let mut plugin = sdk_connect(&f, &deckly);
    say(&mut plugin, store("page.0"));
    assert_eq!(withheld(), ("plugin", false));
    let mut page = open_page();
    say(&mut page, store("page.0"));
    assert_eq!(withheld(), ("page", false));
}

impl Fixture {
    /// Everything in the plugins folder: also what an install left there.
    fn plugin_folders(&self) -> Vec<String> {
        let entries = std::fs::read_dir(self.0.join("plugins")).unwrap();
        let mut names: Vec<String> = entries
            .map(|e| e.unwrap().file_name().into_string().unwrap())
            .collect();
        names.sort();
        names
    }
}

#[test]
fn a_release_refused_at_the_last_moment_never_starts_and_leaves_nothing() {
    let _one = one_at_a_time();
    let f = Fixture::new("refused");
    let deckly = f.start();
    let package = f.pack(&f.package(ID, "1", WORKS), ID);
    let release = f.release(&package, "acme", "1");
    let install = |why: &'static str| {
        let file = std::fs::File::open(&package).unwrap();
        let approve = Box::new(move || Err(why.to_owned()));
        deckly.host.install_release(file, &release, approve)
    };
    assert_eq!(install("it expired").unwrap_err(), "it expired");
    assert!(deckly.host.plugins().is_empty());
    assert!(f.plugin_folders().is_empty());
    assert!(!f.0.join("installs").exists());

    // Over a working copy of the same publisher: that one goes on.
    deckly.release(&package, &release).unwrap();
    deckly.runs(ID);
    let starts = f.starts();
    assert_eq!(install("it expired").unwrap_err(), "it expired");
    assert_eq!(deckly.status(ID), Some(Status::Running));
    assert_eq!(f.starts(), starts);
    assert_eq!(f.plugin_folders(), [ID]);
}

#[test]
fn a_release_never_takes_the_place_of_a_copy_from_elsewhere() {
    let _one = one_at_a_time();
    let f = Fixture::new("elsewhere");
    let (deckly, links) = f.start_dev();
    let package = f.pack(&f.package(ID, "1", WORKS), ID);
    let acme = f.release(&package, "acme", "1");
    let other = f.release(&package, "other", "1");
    deckly.release(&package, &other).unwrap();
    deckly.runs(ID);
    let starts = f.starts();
    // It is not even asked for its approval then.
    let refused = |wanted: &str| {
        let file = std::fs::File::open(&package).unwrap();
        let approve = Box::new(|| panic!("asked"));
        let why = deckly.host.install_release(file, &acme, approve);
        let why = why.unwrap_err();
        assert!(why.contains(wanted), "{why}");
    };
    refused("publisher other");
    assert_eq!(origin(&deckly, ID), Origin::marketplace("other"));
    assert_eq!(f.starts(), starts);

    // A copy that changed and was kept is nobody's.
    let log = f.installed(ID).join("run");
    let text = std::fs::read_to_string(&log).unwrap() + "\n";
    std::fs::write(&log, text).unwrap();
    deckly.host.restart(ID);
    deckly.refused(ID);
    refused("publisher other");
    deckly.host.keep_copy(ID).unwrap();
    refused("a changed copy you kept");

    // A link counts from the moment it is in the file.
    deckly.host.remove(ID).unwrap();
    let project = f.package(ID, "dev", WORKS);
    let text = serde_json::json!({"plugins": {ID: project}}).to_string();
    std::fs::write(&links, text).unwrap();
    refused("linked for development");
    deckly.host.rescan();
    deckly.runs(ID);
    refused("linked for development");
    assert_eq!(origin(&deckly, ID), Some(Origin::Development));
    assert!(f.plugin_folders().is_empty());
}

#[test]
fn a_release_without_a_program_for_this_system_is_refused() {
    let _one = one_at_a_time();
    let f = Fixture::new("system");
    let deckly = f.start();
    let dir = f.package(ID, "1", WORKS);
    let manifest = dir.join("deckly-plugin.json");
    let text = std::fs::read_to_string(&manifest).unwrap();
    let text = text.replace(&current_target(), "riscv64gc-unknown-linux-gnu");
    std::fs::write(&manifest, text).unwrap();
    let package = f.pack(&dir, ID);
    let why = deckly.release(&package, &f.release(&package, "acme", "1"));
    assert!(why.unwrap_err().contains("no program for"));
    assert!(f.plugin_folders().is_empty());
}

#[test]
fn a_disabled_plugin_stays_off_until_it_is_enabled() {
    let _one = one_at_a_time();
    let f = Fixture::new("disabled");
    f.install_first();
    let deckly = f.start();
    deckly.runs(ID);
    let starts = f.starts();
    deckly.host.set_enabled(ID, false).unwrap();
    let disabled = |deckly: &Deckly| {
        let plugin = deckly.host.plugins().into_iter().find(|p| p.id == ID);
        let plugin = plugin.unwrap();
        // The editor goes on knowing its actions.
        assert!(plugin.manifest.is_some() && !plugin.enabled);
        assert_eq!(plugin.recorded.unwrap().origin, Origin::Manual);
        assert_eq!(plugin.status, Status::Disabled);
    };
    disabled(&deckly);
    assert!(!deckly.host.send(ID, "{}".into()));
    deckly.host.restart(ID);
    deckly.host.rescan();
    assert!(deckly.host.reload(ID).is_ok());
    disabled(&deckly);
    drop(deckly);

    let deckly = f.start();
    wait(
        || deckly.status(ID) == Some(Status::Disabled),
        || format!("{:?}", deckly.status(ID)),
    );
    // Another version takes its place without being started.
    deckly.host.install(&f.package(ID, "2", "exit 3")).unwrap();
    disabled(&deckly);
    assert_eq!(f.plugin_folders(), [ID]);
    assert_eq!(f.starts(), starts);
    deckly.host.install(&f.package(ID, "3", WORKS)).unwrap();
    deckly.host.set_enabled(ID, true).unwrap();
    deckly.runs(ID);
    assert_eq!(f.starts(), starts + 1);

    // One that was removed starts over.
    deckly.host.set_enabled(ID, false).unwrap();
    deckly.host.remove(ID).unwrap();
    assert!(deckly.host.set_enabled(ID, false).is_err());
    deckly.host.install(&f.package(ID, "3", WORKS)).unwrap();
    deckly.runs(ID);
}

#[test]
fn a_disabled_copy_whose_files_changed_is_not_shown_as_the_one_installed() {
    let _one = one_at_a_time();
    let f = Fixture::new("disabled-changed");
    f.install_first();
    let deckly = f.start();
    deckly.runs(ID);
    deckly.host.set_enabled(ID, false).unwrap();
    std::fs::write(f.installed(ID).join("run"), "#!/bin/sh\nexit 0\n").unwrap();
    deckly.host.rescan();
    deckly.refused(ID);
    let starts = f.starts();
    // Keeping it does not turn it on.
    deckly.host.keep_copy(ID).unwrap();
    assert_eq!(deckly.status(ID), Some(Status::Disabled));
    assert_eq!(f.starts(), starts);
}
