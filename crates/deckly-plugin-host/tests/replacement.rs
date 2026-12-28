//! Replacing an installed plugin through [`Host`], with Deckly stopped at
//! each step and started again. Everything runs in throwaway folders with
//! small programs as plugins; nothing of the user's Deckly is touched. A few
//! tests need what only Unix has: folders nobody may write to, limits set by a
//! shell, a disk of their own.
#![allow(clippy::unwrap_used)] // Helpers of the tests fail the test.

use deckly_plugin_host::proto::{PluginMessage, current_target, encode_message};
use deckly_plugin_host::{AppInfo, Config, DevConfig, Host, HostEvent, Status};
#[cfg(unix)]
use std::io::Write;
use std::path::PathBuf;
use std::process::{Child, Command};
use std::sync::mpsc::{Receiver, channel};
use std::sync::{Mutex, MutexGuard};
use std::time::{Duration, Instant};

mod plugin;

const ID: &str = "com.example.replaced";
const OTHER: &str = "com.example.bystander";
/// Tells a copy of this test program which folder to work in.
const ROOT: &str = "DECKLY_REPLACEMENT_TEST_ROOT";

/// Answers `hello`, then reads its input until Deckly closes it. The shell
/// stays, holding the output open: closing it means the plugin is gone.
const WORKS: &str = "cat ready; cat >/dev/null; exit 0";
/// Runs but never answers `hello`.
const SILENT: &str = "cat >/dev/null; exit 0";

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
        let root = std::env::temp_dir().join(format!("deckly-{name}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&root);
        std::fs::create_dir_all(root.join("plugins")).unwrap();
        Self(root)
    }

    fn installed(&self, id: &str) -> PathBuf {
        self.0.join("plugins").join(id)
    }

    /// A plugin folder ready to install. Each start of the plugin is
    /// recorded with its version and process id before `script` runs.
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
            "echo \"{id} {version} $$\" >> '{}'\n{script}",
            starts.display()
        );
        plugin::write_program(&dir.join("run"), &script);
        dir
    }

    /// Every start so far, as `<id> <version> <process id>`.
    fn starts(&self) -> Vec<String> {
        std::fs::read_to_string(self.0.join("starts"))
            .unwrap_or_default()
            .lines()
            .map(str::to_owned)
            .collect()
    }

    fn starts_of(&self, id: &str) -> usize {
        let of = format!("{id} ");
        self.starts().iter().filter(|s| s.starts_with(&of)).count()
    }

    /// What is in the plugins folder, hidden leftovers included.
    fn folders(&self) -> Vec<String> {
        let mut names: Vec<String> = std::fs::read_dir(self.0.join("plugins"))
            .unwrap()
            .map(|e| e.unwrap().file_name().into_string().unwrap())
            .collect();
        names.sort();
        names
    }

    fn start(&self) -> Deckly {
        self.start_with(None)
    }

    fn start_with(&self, dev: Option<DevConfig>) -> Deckly {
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
            dev,
            revoked: None,
        };
        Deckly {
            host: Host::start(config, tx).unwrap(),
            events,
        }
    }

    /// Runs one of the ignored tests below in a process of its own.
    fn run_apart(&self, test: &str) -> Child {
        let program = std::env::current_exe().unwrap();
        self.run_through(&mut Command::new(program), test)
    }

    /// The same by way of a shell command that ends in `exec "$@"`.
    #[cfg(unix)]
    fn run_in_shell(&self, shell: &str, test: &str) -> Child {
        let mut command = Command::new("sh");
        command.args(["-c", shell, "sh"]);
        self.run_through(command.arg(std::env::current_exe().unwrap()), test)
    }

    fn run_through(&self, command: &mut Command, test: &str) -> Child {
        command
            .args(["--exact", test, "--ignored", "--nocapture"])
            .env(ROOT, &self.0)
            // A limit on file sizes would also end it for writing to a log
            // that this run's output goes to.
            .stdout(std::process::Stdio::null())
            .stderr(std::process::Stdio::null())
            .spawn()
            .unwrap()
    }

    /// Installs version 1 of the plugin and a second plugin, and stops.
    fn install_first(&self) {
        let deckly = self.start();
        deckly.host.install(&self.package(ID, "1", WORKS)).unwrap();
        let other = self.package(OTHER, "1", WORKS);
        deckly.host.install(&other).unwrap();
        deckly.runs(ID, "1");
        deckly.runs(OTHER, "1");
    }

    /// Makes the plugins folder read-only, for Unix. False where that stops nobody
    /// (root), so there is nothing to test.
    #[cfg(unix)]
    fn deny_writes(&self) -> bool {
        self.set_mode(0o555);
        let probe = self.0.join("plugins/probe");
        let denied = std::fs::write(&probe, b"").is_err();
        if !denied {
            eprintln!("skipped: a read-only folder does not stop this user");
            let _ = std::fs::remove_file(probe);
            self.set_mode(0o755);
        }
        denied
    }

    #[cfg(unix)]
    fn set_mode(&self, mode: u32) {
        use std::os::unix::fs::PermissionsExt;
        let dir = self.0.join("plugins");
        std::fs::set_permissions(dir, PermissionsExt::from_mode(mode)).unwrap();
    }
}

impl Drop for Fixture {
    fn drop(&mut self) {
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            let writable = PermissionsExt::from_mode(0o755);
            let _ = std::fs::set_permissions(self.0.join("plugins"), writable);
        }
        let _ = std::fs::remove_dir_all(&self.0);
    }
}

/// A started plugin host; stopped at the end.
struct Deckly {
    host: Host,
    events: Receiver<HostEvent>,
}

impl Deckly {
    fn state(&self, id: &str) -> Option<(String, Status)> {
        let plugin = self.host.plugins().into_iter().find(|p| p.id == id)?;
        let version = plugin.manifest.map_or(String::new(), |m| m.version.clone());
        Some((version, plugin.status))
    }

    /// Waits until this version of a plugin runs.
    #[track_caller]
    fn runs(&self, id: &str, version: &str) {
        let wanted = Some((version.to_owned(), Status::Running));
        wait(
            || self.state(id) == wanted,
            || format!("{:?}", self.state(id)),
        );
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

/// The folder a test run by [`Fixture::run_apart`] works in.
fn apart() -> Option<Fixture> {
    std::env::var_os(ROOT).map(|root| Fixture(root.into()))
}

#[test]
#[ignore = "run by another test, which kills it"]
fn replaces_and_waits() {
    let Some(f) = apart() else { return };
    let deckly = f.start();
    deckly.runs(ID, "1");
    let folder = f.0.join(format!("packages/{ID}-2"));
    let archive = folder.with_extension("decklyPlugin");
    let package = if archive.exists() { archive } else { folder };
    let _ = deckly.host.install(&package);
    std::thread::sleep(Duration::from_secs(60));
}

#[test]
fn killed_before_the_new_copy_answers_the_next_start_runs_the_previous_one() {
    let _one = one_at_a_time();
    let f = Fixture::new("killed-at-start");
    f.install_first();
    f.package(ID, "2", SILENT);
    let mut killed = f.run_apart("replaces_and_waits");
    let new = format!("{ID} 2 ");
    wait(
        || f.starts().iter().any(|s| s.starts_with(&new)),
        || format!("{:?}", f.starts()),
    );
    killed.kill().unwrap();
    killed.wait().unwrap();

    let deckly = f.start();
    deckly.runs(ID, "1");
    deckly.runs(OTHER, "1");
    assert_eq!(f.folders(), [OTHER, ID]);
}

#[cfg(unix)]
#[test]
fn killed_while_unpacking_the_new_copy_the_installed_one_is_untouched() {
    let _one = one_at_a_time();
    let f = Fixture::new("killed-unpacking");
    f.install_first();
    // An archive: macOS copies a folder's files without writing them.
    let v2 = f.package(ID, "2", WORKS);
    let archive = std::fs::File::create(v2.with_extension("decklyPlugin")).unwrap();
    let mut zip = zip::ZipWriter::new(archive);
    let options = zip::write::SimpleFileOptions::default().unix_permissions(0o755);
    for name in ["deckly-plugin.json", "ready", "run"] {
        zip.start_file(format!("{ID}/{name}"), options).unwrap();
        let bytes = std::fs::read(v2.join(name)).unwrap();
        zip.write_all(&bytes).unwrap();
    }
    zip.start_file(format!("{ID}/large"), options).unwrap();
    zip.write_all(&vec![1; 1024 * 1024]).unwrap();
    zip.finish().unwrap();
    // The system kills it in the middle of writing the large file.
    let shell = "ulimit -c 0; ulimit -f 128; exec \"$@\"";
    let mut killed = f.run_in_shell(shell, "replaces_and_waits");
    assert_eq!(killed.wait().unwrap().code(), None, "not killed");
    let left = f.folders();
    assert!(left.iter().any(|n| n.starts_with(".staging-")), "{left:?}");

    let deckly = f.start();
    deckly.runs(ID, "1");
    assert_eq!(f.folders(), [OTHER, ID]);
}

#[test]
fn startup_cleanup_does_not_discard_a_previous_copy_named_like_trash() {
    let _one = one_at_a_time();
    let f = Fixture::new("trash-prefix");
    let id = "trash-plugin";
    std::fs::rename(
        f.package(id, "1", WORKS),
        f.installed(&format!(".{id}.previous")),
    )
    .unwrap();
    std::fs::rename(f.package(id, "2", WORKS), f.installed(id)).unwrap();
    let deckly = f.start();
    wait(
        || matches!(deckly.state(id), Some((_, Status::Running))),
        || format!("{:?}", deckly.state(id)),
    );
    assert_eq!(deckly.state(id), Some(("1".into(), Status::Running)));
}

#[test]
fn stopped_between_the_two_moves_the_next_start_puts_the_previous_copy_back() {
    let _one = one_at_a_time();
    let f = Fixture::new("between-moves");
    f.install_first();
    let staging = f.installed(".staging-0");
    std::fs::create_dir(&staging).unwrap();
    std::fs::rename(f.package(ID, "2", WORKS), staging.join(ID)).unwrap();
    std::fs::rename(f.installed(ID), f.installed(&format!(".{ID}.previous"))).unwrap();

    let deckly = f.start();
    deckly.runs(ID, "1");
    assert_eq!(f.folders(), [OTHER, ID]);
}

#[test]
fn a_new_copy_that_does_not_start_gives_way_to_the_previous_one() {
    let _one = one_at_a_time();
    let f = Fixture::new("does-not-start");
    f.install_first();
    let deckly = f.start();
    deckly.runs(ID, "1");
    deckly.runs(OTHER, "1");
    let bystander = f.starts_of(OTHER);

    let e = deckly
        .host
        .install(&f.package(ID, "2", "exit 3"))
        .unwrap_err();
    assert!(e.contains("exit code 3"), "{e}");
    deckly.runs(ID, "1");
    assert_eq!(f.folders(), [OTHER, ID]);

    deckly.host.install(&f.package(ID, "3", WORKS)).unwrap();
    assert_eq!(deckly.state(ID), Some(("3".into(), Status::Running)));
    assert_eq!(f.folders(), [OTHER, ID]);
    // The other plugin ran through all of it.
    assert_eq!(f.starts_of(OTHER), bystander);
}

#[test]
fn a_new_copy_that_never_answers_gives_way_after_a_while() {
    let _one = one_at_a_time();
    let f = Fixture::new("never-answers");
    f.install_first();
    let deckly = f.start();
    let e = deckly
        .host
        .install(&f.package(ID, "2", SILENT))
        .unwrap_err();
    assert!(e.contains("in time"), "{e}");
    deckly.runs(ID, "1");
    assert_eq!(f.folders(), [OTHER, ID]);
}

#[test]
fn a_new_copy_changes_no_settings_unless_it_starts() {
    let _one = one_at_a_time();
    let f = Fixture::new("settings");
    f.install_first();
    let deckly = f.start();
    deckly.runs(ID, "1");
    let settings = PluginMessage::SetGlobalSettings {
        settings: serde_json::json!({"format": 2}),
    };
    let send = |script| {
        let dir = f.package(ID, "2", script);
        std::fs::write(dir.join("settings"), encode_message(&settings).unwrap()).unwrap();
        dir
    };
    let changes = || {
        let events = deckly.events.try_iter();
        events
            .filter(|e| matches!(e, HostEvent::Command { plugin, .. } if plugin == ID))
            .count()
    };

    let too_soon = send("cat settings ready; cat >/dev/null; exit 0");
    deckly.host.install(&too_soon).unwrap_err();
    deckly.runs(ID, "1");
    assert_eq!(changes(), 0);

    deckly
        .host
        .install(&send("cat ready settings; cat >/dev/null; exit 0"))
        .unwrap();
    wait(|| changes() == 1, || "no settings".to_owned());
    // By then there is no way back to the copy the old settings suit.
    assert_eq!(f.folders(), [OTHER, ID]);
}

#[cfg(unix)]
#[test]
fn denied_confirmation_keeps_settings_and_newer_unrelated_edits_across_restart() {
    let _one = one_at_a_time();
    let f = Fixture::new("denied-confirm");
    f.install_first();
    if !f.deny_writes() {
        return;
    }
    f.set_mode(0o755);
    let data = f.0.join("plugin-data");
    std::fs::create_dir(&data).unwrap();
    let own = data.join(format!("{ID}.json"));
    let other = data.join(format!("{OTHER}.json"));
    let profile = f.0.join("profile.json");
    let original = br#"{"city":"Vilnius"}"#;
    let edited = br#"{"city":"Paris"}"#;
    let assignment = br#"{"action":"com.example.replaced.key","settings":{"n":3}}"#;
    std::fs::write(&own, original).unwrap();
    std::fs::write(&other, original).unwrap();
    std::fs::write(&profile, assignment).unwrap();

    let deckly = f.start();
    deckly.runs(ID, "1");
    deckly.runs(OTHER, "1");
    let starts = f.starts_of(OTHER);
    let v2 = f.package(ID, "2", "chmod 555 ..; cat ready settings; cat >/dev/null");
    let change = PluginMessage::SetGlobalSettings {
        settings: serde_json::json!({"format": 2}),
    };
    std::fs::write(v2.join("settings"), encode_message(&change).unwrap()).unwrap();
    let err = deckly.host.install(&v2).unwrap_err();
    assert!(err.contains("cannot finish"), "{err}");
    assert!(matches!(deckly.state(ID), Some((_, Status::Failed(_)))));
    assert!(
        !deckly
            .events
            .try_iter()
            .any(|e| matches!(e, HostEvent::Command { plugin, .. } if plugin == ID))
    );
    assert_eq!(f.starts_of(OTHER), starts);
    std::fs::write(&other, edited).unwrap();
    drop(deckly);

    f.set_mode(0o755);
    let restarted = f.start();
    restarted.runs(ID, "1");
    restarted.runs(OTHER, "1");
    assert_eq!(std::fs::read(own).unwrap(), original);
    assert_eq!(std::fs::read(other).unwrap(), edited);
    assert_eq!(std::fs::read(profile).unwrap(), assignment);
    assert_eq!(f.folders(), [OTHER, ID]);
}

#[test]
fn the_copy_to_go_back_to_is_the_last_one_that_started() {
    let _one = one_at_a_time();
    let f = Fixture::new("last-started");
    f.install_first();
    let deckly = f.start();
    deckly.runs(ID, "1");
    deckly.runs(OTHER, "1");
    let action = format!("{ID}.key");
    let with_forms = |version, script| {
        let dir = f.package(ID, version, script);
        let path = dir.join("deckly-plugin.json");
        let mut manifest: serde_json::Value =
            serde_json::from_slice(&std::fs::read(&path).unwrap()).unwrap();
        let form = serde_json::json!({"fields":[{"kind":"text","key":"city","label":"City"}]});
        manifest["form"] = form.clone();
        manifest["actions"] = serde_json::json!([{"id":action,"name":"Key","form":form}]);
        std::fs::write(path, manifest.to_string()).unwrap();
        dir
    };
    let silent = with_forms("2", SILENT);
    let host = deckly.host.clone();
    let second = std::thread::spawn(move || host.install(&silent));
    loop {
        if matches!(
            deckly.events.recv_timeout(Duration::from_secs(5)).unwrap(),
            HostEvent::Changed
        ) && matches!(deckly.state(ID), Some((_, Status::Starting)))
        {
            break;
        }
    }
    // The catalog (including an open settings window) reads this snapshot.
    let pending = deckly
        .host
        .plugins()
        .into_iter()
        .find(|p| p.id == ID)
        .unwrap();
    assert!(pending.manifest.is_none());
    assert!(deckly.host.replacement_pending(ID));
    assert!(!deckly.host.replacement_pending(OTHER));
    assert_eq!(deckly.host.plugin_of(&action), None);
    assert_eq!(deckly.state(OTHER), Some(("1".into(), Status::Running)));
    deckly
        .host
        .install(&f.package(ID, "3", "exit 3"))
        .unwrap_err();
    second.join().unwrap().unwrap_err();
    deckly.runs(ID, "1");
    assert_eq!(f.folders(), [OTHER, ID]);

    deckly.host.install(&with_forms("4", WORKS)).unwrap();
    assert!(!deckly.host.replacement_pending(ID));
    assert_eq!(deckly.host.plugin_of(&action).as_deref(), Some(ID));
    let plugin = deckly
        .host
        .plugins()
        .into_iter()
        .find(|p| p.id == ID)
        .unwrap();
    let manifest = plugin.manifest.unwrap();
    let confirmed = manifest.deckly.as_ref().unwrap();
    assert!(confirmed.form.is_some());
    assert!(confirmed.action(&action).unwrap().form.is_some());
}

/// A copy of this test program stands in for a Stream Deck SDK plugin.
#[test]
#[ignore = "launched by the host with a loopback port and token"]
fn sdk_peer() {
    let Ok(port) = std::env::var("TEST_SDK_PORT") else {
        return;
    };
    let token = std::env::var("TEST_SDK_TOKEN").unwrap();
    let event = std::env::var("TEST_SDK_EVENT").unwrap();
    let address = format!("127.0.0.1:{port}");
    let stream = std::net::TcpStream::connect(&address).unwrap();
    let (mut ws, _) = tungstenite::client(format!("ws://{address}"), stream).unwrap();
    let hello = serde_json::json!({"uuid": token, "event": event});
    ws.send(tungstenite::Message::text(hello.to_string()))
        .unwrap();
    let _ = ws.read(); // Stay connected until the host stops this copy.
}

#[test]
fn sdk_replacement_requires_plugin_registration() {
    let _one = one_at_a_time();
    let f = Fixture::new("sdk-registration");
    let folder = format!("{ID}.sdPlugin");
    let package = |version: &str, event: &str| {
        let dir = f.0.join(version).join(&folder);
        std::fs::create_dir_all(&dir).unwrap();
        let manifest = serde_json::json!({"Name":"Peer", "Version":version, "CodePath":"run"});
        std::fs::write(dir.join("manifest.json"), manifest.to_string()).unwrap();
        let exe = std::env::current_exe().unwrap();
        let script = format!(
            "export TEST_SDK_PORT=$2 TEST_SDK_TOKEN=$4 TEST_SDK_EVENT={event}\nexec '{}' --exact sdk_peer --ignored",
            exe.display()
        );
        plugin::write_program(&dir.join("run"), &script);
        dir
    };
    let deckly = f.start();
    let started = |version: &str| {
        while !matches!(deckly.events.recv_timeout(Duration::from_secs(5)).unwrap(), HostEvent::Started(id) if id == ID)
        {
        }
        assert_eq!(deckly.state(ID), Some((version.into(), Status::Running)));
    };
    deckly.host.install(&package("1", "$6")).unwrap();
    started("1");
    let error = deckly
        .host
        .install(&package("2", "registerPropertyInspector"))
        .unwrap_err();
    assert!(error.contains("put back"), "{error}");
    started("1");
    deckly.host.install(&package("3", "$6")).unwrap();
    started("3");
    assert_eq!(f.folders(), [folder]);
}

#[test]
fn another_protocol_with_the_same_id_does_not_stop_the_installed_copy() {
    let _one = one_at_a_time();
    let f = Fixture::new("other-protocol");
    f.install_first();
    let deckly = f.start();
    deckly.runs(ID, "1");
    let starts = f.starts_of(ID);
    let src = f.0.join(format!("{ID}.sdPlugin"));
    std::fs::create_dir(&src).unwrap();
    std::fs::write(
        src.join("manifest.json"),
        br#"{"Name":"Other","CodePath":"missing"}"#,
    )
    .unwrap();
    deckly.host.install(&src).unwrap_err();
    assert_eq!(deckly.state(ID), Some(("1".into(), Status::Running)));
    assert_eq!(f.starts_of(ID), starts);
    assert_eq!(f.folders(), [OTHER, ID]);
}

#[test]
fn a_package_cannot_replace_another_plugin_by_claiming_its_folder_as_an_id() {
    let _one = one_at_a_time();
    let f = Fixture::new("folder-collision");
    let deckly = f.start();
    let id = format!("{ID}.sdPlugin");
    let dir = f.installed(&id);
    std::fs::create_dir(&dir).unwrap();
    let manifest = br#"{"Name":"Original","Version":"1","Actions":[]}"#;
    std::fs::write(dir.join("manifest.json"), manifest).unwrap();
    let error = deckly
        .host
        .install(&f.package(&id, "2", WORKS))
        .unwrap_err();
    assert!(error.contains("sdPlugin"), "{error}");
    assert_eq!(std::fs::read(dir.join("manifest.json")).unwrap(), manifest);
}

/// Windows lets nobody move the folder of a running plugin.
#[cfg(unix)]
#[test]
fn destination_collision_is_refused_before_stopping_the_running_plugin() {
    let _one = one_at_a_time();
    let f = Fixture::new("running-collision");
    let deckly = f.start();
    deckly.host.install(&f.package(ID, "1", WORKS)).unwrap();
    deckly.runs(ID, "1");
    let starts = f.starts();
    let target = f.installed(ID);
    std::fs::rename(&target, f.0.join("moved")).unwrap();
    std::fs::rename(f.package(OTHER, "1", WORKS), &target).unwrap();
    std::fs::write(target.join("notes"), b"keep").unwrap();
    deckly.host.install(&f.package(ID, "2", WORKS)).unwrap_err();
    assert_eq!(deckly.state(ID), Some(("1".into(), Status::Running)));
    assert_eq!(f.starts(), starts);
    assert_eq!(std::fs::read(target.join("notes")).unwrap(), b"keep");
    assert_eq!(f.folders(), [ID]);
}

#[test]
fn invalid_recovery_marker_blocks_install_before_stop() {
    let _one = one_at_a_time();
    let f = Fixture::new("running-marker");
    let deckly = f.start();
    deckly.host.install(&f.package(ID, "1", WORKS)).unwrap();
    deckly.runs(ID, "1");
    let starts = f.starts();
    let marker = f.installed(&format!(".{ID}.previous"));
    std::fs::write(&marker, b"keep").unwrap();
    deckly.host.install(&f.package(ID, "2", WORKS)).unwrap_err();
    assert_eq!(deckly.state(ID), Some(("1".into(), Status::Running)));
    assert_eq!(std::fs::read(marker).unwrap(), b"keep");
    assert_eq!(f.starts(), starts);
}

#[test]
fn uninstall_refuses_unrelated_contents_before_stopping_the_plugin() {
    let _one = one_at_a_time();
    let f = Fixture::new("uninstall-collision");
    let deckly = f.start();
    deckly.host.install(&f.package(ID, "1", WORKS)).unwrap();
    deckly.runs(ID, "1");
    let starts = f.starts();
    let refused = || {
        deckly.host.remove(ID).unwrap_err();
        assert_eq!(deckly.state(ID), Some(("1".into(), Status::Running)));
        assert_eq!(f.starts(), starts);
    };
    let marker = f.installed(&format!(".{ID}.previous"));
    std::fs::write(&marker, b"keep").unwrap();
    refused();
    assert_eq!(std::fs::read(&marker).unwrap(), b"keep");
    assert!(f.installed(ID).join("deckly-plugin.json").is_file());
    std::fs::remove_file(marker).unwrap();

    // Windows lets nobody move the folder of a running plugin.
    #[cfg(unix)]
    {
        let target = f.installed(ID);
        let moved = f.0.join("moved");
        std::fs::rename(&target, &moved).unwrap();
        std::fs::rename(f.package(OTHER, "1", WORKS), &target).unwrap();
        std::fs::write(target.join("notes"), b"keep").unwrap();
        refused();
        std::fs::remove_file(target.join("deckly-plugin.json")).unwrap();
        refused();
        assert_eq!(std::fs::read(target.join("notes")).unwrap(), b"keep");

        std::fs::remove_dir_all(&target).unwrap();
        std::fs::rename(&moved, &target).unwrap();
    }
    deckly.host.remove(ID).unwrap();
    assert_eq!(deckly.state(ID), None);
    assert!(f.folders().is_empty());
}

#[cfg(unix)]
#[test]
fn a_denied_write_leaves_the_running_plugin_alone() {
    let _one = one_at_a_time();
    let f = Fixture::new("denied-install");
    f.install_first();
    let deckly = f.start();
    deckly.runs(ID, "1");
    let starts = f.starts_of(ID);
    let v2 = f.package(ID, "2", WORKS);
    if !f.deny_writes() {
        return;
    }
    deckly.host.install(&v2).unwrap_err();
    assert_eq!(deckly.state(ID), Some(("1".into(), Status::Running)));
    assert_eq!(f.starts_of(ID), starts);
    assert_eq!(f.folders(), [OTHER, ID]);
}

#[test]
fn recovery_does_not_discard_an_unrelated_destination() {
    let _one = one_at_a_time();
    let f = Fixture::new("recovery-collision");
    let previous = f.installed(&format!(".{ID}.previous"));
    std::fs::rename(f.package(ID, "1", WORKS), &previous).unwrap();
    let target = f.installed(ID);
    std::fs::create_dir(&target).unwrap();
    std::fs::write(target.join("notes"), b"keep").unwrap();
    let deckly = f.start();
    deckly.events.recv_timeout(Duration::from_secs(5)).unwrap();
    assert!(matches!(deckly.state(ID), Some((_, Status::Failed(_)))));
    assert_eq!(std::fs::read(target.join("notes")).unwrap(), b"keep");
    assert!(previous.join("deckly-plugin.json").is_file());
}

#[test]
fn invalid_previous_copy_cannot_replace_the_installed_plugin() {
    let _one = one_at_a_time();
    let f = Fixture::new("unrelated-previous");
    let previous = f.installed(&format!(".{ID}.previous"));
    let target = f.installed(ID);
    std::fs::rename(f.package(ID, "1", WORKS), &target).unwrap();
    std::fs::write(target.join("notes"), b"keep").unwrap();
    std::fs::rename(f.package(OTHER, "1", WORKS), &previous).unwrap();
    let blocked = || {
        let deckly = f.start();
        deckly.events.recv_timeout(Duration::from_secs(5)).unwrap();
        assert!(matches!(deckly.state(ID), Some((_, Status::Failed(_)))));
        assert_eq!(std::fs::read(target.join("notes")).unwrap(), b"keep");
        assert!(previous.join("deckly-plugin.json").is_file());
    };
    blocked();
    #[cfg(unix)]
    {
        let manifest = previous.join("deckly-plugin.json");
        std::fs::remove_file(&manifest).unwrap();
        std::os::unix::fs::symlink(target.join("deckly-plugin.json"), &manifest).unwrap();
        blocked();
        assert!(manifest.is_symlink());
    }
}

#[test]
fn an_empty_recovery_folder_neither_erases_nor_starts_the_installed_copy() {
    let _one = one_at_a_time();
    let f = Fixture::new("empty-recovery");
    f.install_first();
    let starts = f.starts_of(ID);
    std::fs::create_dir(f.installed(&format!(".{ID}.previous"))).unwrap();
    let deckly = f.start();
    deckly.runs(OTHER, "1");
    assert!(matches!(deckly.state(ID), Some((_, Status::Failed(_)))));
    assert_eq!(f.starts_of(ID), starts);
    assert!(f.installed(ID).join("deckly-plugin.json").is_file());
}

#[test]
fn an_unreadable_previous_manifest_never_authorizes_a_failed_candidate() {
    let _one = one_at_a_time();
    let f = Fixture::new("bad-previous");
    f.install_first();
    let previous = f.installed(&format!(".{ID}.previous"));
    std::fs::rename(f.installed(ID), &previous).unwrap();
    let manifest = previous.join("deckly-plugin.json");
    let original = std::fs::read(&manifest).unwrap();
    std::fs::write(&manifest, "{").unwrap();
    std::fs::rename(f.package(ID, "2", WORKS), f.installed(ID)).unwrap();
    {
        let deckly = f.start();
        deckly.runs(OTHER, "1");
        assert!(matches!(deckly.state(ID), Some((_, Status::Failed(_)))));
        assert!(!f.starts().iter().any(|s| s.starts_with(&format!("{ID} 2"))));
    }
    std::fs::write(f.installed(ID).join("deckly-plugin.json"), original).unwrap();
    f.start().runs(ID, "1");
}

#[cfg(unix)]
#[test]
fn a_recovery_that_is_denied_leaves_the_plugin_stopped_until_it_works() {
    let _one = one_at_a_time();
    let f = Fixture::new("denied-recovery");
    f.install_first();
    // Stopped before the new copy had started.
    std::fs::rename(f.installed(ID), f.installed(&format!(".{ID}.previous"))).unwrap();
    std::fs::rename(f.package(ID, "2", WORKS), f.installed(ID)).unwrap();
    if !f.deny_writes() {
        return;
    }
    let deckly = f.start();
    deckly.runs(OTHER, "1");
    let state = deckly.state(ID);
    assert!(
        matches!(&state, Some((_, Status::Failed(why))) if why.contains("put back")),
        "{state:?}"
    );
    assert!(!f.starts().iter().any(|s| s.starts_with(&format!("{ID} 2"))));

    f.set_mode(0o755);
    let bystander = f.starts_of(OTHER);
    deckly.host.restart(ID);
    deckly.runs(ID, "1");
    assert_eq!(f.starts_of(OTHER), bystander);
    assert_eq!(f.folders(), [OTHER, ID]);
}

#[test]
fn a_linked_plugin_runs_on_while_its_installed_copy_is_replaced() {
    let _one = one_at_a_time();
    let f = Fixture::new("linked");
    f.install_first();
    let links = f.0.join("dev-plugins.json");
    let project = f.package(ID, "dev", WORKS);
    let text = serde_json::json!({"plugins": {ID: project}}).to_string();
    std::fs::write(&links, &text).unwrap();
    let deckly = f.start_with(Some(DevConfig {
        links: links.clone(),
        run_dir: f.0.join("dev-run"),
    }));
    deckly.runs(ID, "dev");
    let starts = f.starts_of(ID);

    // It is not started to see whether it would.
    deckly.host.install(&f.package(ID, "2", "exit 3")).unwrap();
    assert_eq!(deckly.state(ID), Some(("dev".into(), Status::Running)));
    assert_eq!(f.starts_of(ID), starts);
    assert_eq!(std::fs::read_to_string(&links).unwrap(), text);
    assert_eq!(f.folders(), [OTHER, ID]);
    let manifest = f.installed(ID).join("deckly-plugin.json");
    assert!(
        std::fs::read_to_string(manifest)
            .unwrap()
            .contains(r#""version":"2""#)
    );
}

/// A megabyte of disk of its own, which takes a user namespace; systems
/// that do not hand those out skip this.
#[cfg(target_os = "linux")]
#[test]
fn a_full_disk_neither_replaces_nor_stops_a_recovery() {
    let _one = one_at_a_time();
    let f = Fixture::new("full-disk");
    let allowed = Command::new("unshare").args(["-Urm", "true"]).status();
    if !allowed.is_ok_and(|s| s.success()) {
        eprintln!("skipped: no user namespaces here");
        return;
    }
    let shell = "exec unshare -Urm sh -c \
        'mount -t tmpfs -o size=1m tmpfs \"$DECKLY_REPLACEMENT_TEST_ROOT/plugins\" && exec \"$@\"' \
        sh \"$@\"";
    let mut done = f.run_in_shell(shell, "on_a_full_disk");
    assert!(done.wait().unwrap().success());
}

#[cfg(target_os = "linux")]
#[test]
#[ignore = "run by another test, on a small disk"]
fn on_a_full_disk() {
    let Some(f) = apart() else { return };
    f.install_first();
    let v2 = f.package(ID, "2", WORKS);
    std::fs::write(v2.join("large"), vec![1; 2 * 1024 * 1024]).unwrap();
    {
        let deckly = f.start();
        deckly.runs(ID, "1");
        let starts = f.starts_of(ID);
        let e = deckly.host.install(&v2).unwrap_err();
        assert!(e.contains("No space left"), "{e}");
        assert_eq!(deckly.state(ID), Some(("1".into(), Status::Running)));
        assert_eq!(f.starts_of(ID), starts);
        assert_eq!(f.folders(), [OTHER, ID]);
    }
    // An unconfirmed new copy, and then not a byte left.
    std::fs::rename(f.installed(ID), f.installed(&format!(".{ID}.previous"))).unwrap();
    plugin::copy_dir(&f.package(ID, "3", WORKS), &f.installed(ID));
    std::fs::write(f.installed(ID).join("filler"), vec![1; 2 * 1024 * 1024]).unwrap_err();
    let deckly = f.start();
    deckly.runs(ID, "1");
    deckly.runs(OTHER, "1");
    assert_eq!(f.folders(), [OTHER, ID]);
}
