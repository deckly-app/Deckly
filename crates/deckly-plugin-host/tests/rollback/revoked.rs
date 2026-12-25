//! Copies whose package was revoked: stopped, kept stopped without any
//! network, and refused wherever they come from.

use super::*;

const REASON: &str = "It sends keys to a stranger.";

fn revoke(releases: &[&Release]) -> Vec<Revoked> {
    let releases = releases.iter();
    releases
        .map(|r| Revoked {
            // Case says nothing about a hash.
            sha256: r.sha256.to_uppercase(),
            reason: REASON.into(),
        })
        .collect()
}

fn blocked() -> Status {
    Status::Blocked(REASON.into())
}

impl Deckly {
    /// Waits until the host has done everything it was asked before.
    fn done(&self) {
        let _ = self.host.unlink("com.example.nobody");
    }

    fn learn(&self, revoked: &[&Release]) {
        self.host.set_revoked(revoke(revoked));
        self.done();
    }

    /// How often the app was told that a copy was blocked.
    fn told(&self) -> usize {
        let told = |e: &HostEvent| matches!(e, HostEvent::Blocked { plugin, reason } if plugin == ID && reason == REASON);
        self.events.try_iter().filter(told).count()
    }

    /// Nothing that usually starts a plugin starts it.
    #[track_caller]
    fn stays_blocked(&self, f: &Fixture, version: &str) {
        let starts = f.starts();
        self.host.restart(ID);
        self.host.rescan();
        let why = self.host.reload(ID).unwrap_err();
        assert!(why.contains(REASON), "{why}");
        self.host.set_enabled(ID, false).unwrap();
        self.host.set_enabled(ID, true).unwrap();
        self.is(version, blocked());
        assert!(!self.host.send(ID, "{}".into()));
        assert_eq!(f.starts(), starts);
    }
}

#[test]
fn a_revoked_copy_is_stopped_and_not_started_again_without_a_network() {
    let _one = one_at_a_time();
    let f = Fixture::new("revoked");
    let ended = f.0.join("ended");
    let script = format!("cat ready; cat >/dev/null; touch '{}'", ended.display());
    let (file, one) = f.package("acme", "1", &script);
    let deckly = f.start();
    deckly.release((file, one.clone())).unwrap();
    deckly.runs("1");
    let (_, other) = f.package("acme", "2", WORKS);
    deckly.learn(&[&other]);
    deckly.runs("1");
    assert!(!ended.exists());

    deckly.learn(&[&other, &one]);
    deckly.is("1", blocked());
    assert!(ended.exists());
    assert_eq!(deckly.told(), 1);
    deckly.stays_blocked(&f, "1");
    deckly.learn(&[&other, &one]);
    assert_eq!(deckly.told(), 0);
    drop(deckly);

    // Nothing says so any more but the install record.
    for _ in 0..2 {
        let deckly = f.start();
        deckly.is("1", blocked());
        assert_eq!(deckly.plugin().unwrap().recorded.unwrap().version, "1");
        deckly.stays_blocked(&f, "1");
    }
    assert_eq!(f.starts(), ["1"]);

    // A complete list decides anew: a stolen signer had revoked it.
    let deckly = f.start();
    deckly.learn(&[&other]);
    deckly.runs("1");
    drop(deckly);
    f.start().runs("1");
}

#[test]
fn a_saved_catalog_blocks_a_copy_before_its_first_start() {
    let _one = one_at_a_time();
    let f = Fixture::new("revoked-saved");
    let (file, one) = f.package("acme", "1", WORKS);
    let deckly = f.start();
    deckly.release((file, one.clone())).unwrap();
    deckly.runs("1");
    drop(deckly);
    let starts = f.starts();
    let deckly = f.start_knowing(revoke(&[&one]));
    deckly.is("1", blocked());
    drop(deckly);
    // One that lacks it may be older than what the copy remembers.
    f.start_knowing(Vec::new()).is("1", blocked());
    assert_eq!(f.starts(), starts);
}

#[test]
fn a_copy_that_is_off_is_blocked_and_stays_off_afterwards() {
    let _one = one_at_a_time();
    let f = Fixture::new("revoked-off");
    let (file, one) = f.package("acme", "1", WORKS);
    let deckly = f.start();
    deckly.release((file, one.clone())).unwrap();
    deckly.host.set_enabled(ID, false).unwrap();
    let starts = f.starts();
    deckly.learn(&[&one]);
    deckly.is("1", blocked());
    assert!(!deckly.plugin().unwrap().enabled);
    // Turning it on is remembered, and does not start it.
    deckly.host.set_enabled(ID, true).unwrap();
    deckly.is("1", blocked());
    deckly.host.set_enabled(ID, false).unwrap();
    drop(deckly);
    let deckly = f.start();
    deckly.is("1", blocked());
    deckly.learn(&[]);
    deckly.is("1", Status::Disabled);
    assert_eq!(f.starts(), starts);
}

#[test]
fn a_revoked_package_is_refused_from_a_file_a_folder_and_the_catalog() {
    let _one = one_at_a_time();
    let f = Fixture::new("revoked-install");
    let (file, one) = f.package("acme", "1", WORKS);
    let deckly = f.start_knowing(revoke(&[&one]));
    let refused = |why: Result<String, String>| {
        let why = why.unwrap_err();
        assert!(why.contains("version 1 was revoked"), "{why}");
        assert!(why.contains(REASON), "{why}");
    };
    refused(deckly.host.install(&file));
    refused(deckly.release((file.clone(), one.clone())));
    assert!(f.folders().is_empty());
    assert!(f.starts().is_empty());
    deckly.learn(&[]);
    deckly.release((file.clone(), one.clone())).unwrap();
    deckly.runs("1");

    // As a backup or another folder brings it back.
    let folder = f.0.join(format!("restored/{ID}"));
    std::fs::create_dir_all(folder.parent().unwrap()).unwrap();
    let copied = std::process::Command::new("cp")
        .arg("-r")
        .args([&f.folder(ID), &folder])
        .status();
    assert!(copied.unwrap().success());
    // It is known again, although a folder names no package.
    deckly.host.install(&folder).unwrap();
    deckly.runs("1");
    let recorded = deckly.plugin().unwrap().recorded.unwrap();
    assert_eq!(recorded.origin, Origin::Manual);
    assert_eq!(recorded.package_sha256.as_ref(), Some(&one.sha256));
    deckly.learn(&[&one]);
    deckly.is("1", blocked());
    let starts = f.starts();
    refused(deckly.host.install(&folder));
    drop(deckly);

    // Also once it was removed, and with nothing but the record left.
    let deckly = f.start();
    deckly.host.remove(ID).unwrap();
    refused(deckly.host.install(&folder));
    refused(deckly.host.install(&file));
    refused(deckly.release((file.clone(), one.clone())));
    drop(deckly);
    std::fs::rename(&folder, f.folder(ID)).unwrap();
    let deckly = f.start();
    deckly.is("1", blocked());
    assert_eq!(f.starts(), starts);

    // Another version is no problem, and neither is this one once it is off
    // the list.
    let (two, _) = f.package("acme", "2", WORKS);
    deckly.host.install(&two).unwrap();
    deckly.runs("2");
    refused(deckly.host.install(&file));
    deckly.runs("2");
    deckly.host.remove(ID).unwrap();
    deckly.learn(&[]);
    assert_eq!(std::fs::read_dir(f.0.join("installs")).unwrap().count(), 0);
    deckly.host.install(&file).unwrap();
    deckly.runs("1");
}

#[test]
fn nobody_goes_back_to_a_revoked_version() {
    let _one = one_at_a_time();
    let f = Fixture::new("revoked-kept");
    let deckly = f.updated();
    let (_, one) = f.package("acme", "1", WORKS);
    deckly.learn(&[&one]);
    deckly.runs("2");
    let kept = |deckly: &Deckly| deckly.plugin().unwrap().kept.unwrap().blocked;
    assert_eq!(kept(&deckly).as_deref(), Some(REASON));
    let starts = f.starts();
    let why = deckly.back().unwrap_err();
    assert!(why.contains("version 1 was revoked"), "{why}");
    drop(deckly);

    let deckly = f.start();
    deckly.runs("2");
    assert_eq!(kept(&deckly).as_deref(), Some(REASON));
    assert!(deckly.back().unwrap_err().contains(REASON));
    assert_eq!(f.starts().len(), starts.len() + 1);
    deckly.learn(&[]);
    assert_eq!(kept(&deckly), None);
    deckly.back().unwrap();
    deckly.runs("1");
}

#[test]
fn a_blocked_copy_gives_way_to_a_good_version() {
    let _one = one_at_a_time();
    let f = Fixture::new("revoked-ways-out");
    let deckly = f.updated();
    let (_, two) = f.package("acme", "2", WORKS);
    deckly.learn(&[&two]);
    deckly.is("2", blocked());
    // One that does not start does not bring it back to life.
    let why = deckly.release(f.package("acme", "3", "exit 3"));
    assert!(why.unwrap_err().contains("previous one was put back"));
    deckly.is("2", blocked());
    // The version kept is the last one that may run.
    deckly.release(f.package("acme", "4", WORKS)).unwrap();
    deckly.runs("4");
    assert_eq!(deckly.kept().as_deref(), Some("1"));
    let (_, four) = f.package("acme", "4", WORKS);
    deckly.learn(&[&two, &four]);
    deckly.is("4", blocked());
    deckly.back().unwrap();
    deckly.runs("1");
    assert_eq!(f.starts(), ["1", "2", "3", "4", "1"]);
}

#[test]
fn a_version_revoked_while_it_is_put_in_place_does_not_stay() {
    let _one = one_at_a_time();
    let f = Fixture::new("revoked-meanwhile");
    let deckly = f.start();
    deckly.release(f.package("acme", "1", WORKS)).unwrap();
    // Never says that it is ready.
    let (file, two) = f.package("acme", "2", "cat >/dev/null");
    let host = deckly.host.clone();
    let release = two.clone();
    let update = std::thread::spawn(move || {
        let file = std::fs::File::open(file).unwrap();
        host.install_release(file, &release, Box::new(|| Ok(())))
    });
    let deadline = Instant::now() + Duration::from_secs(20);
    while f.starts().len() < 2 {
        assert!(Instant::now() < deadline);
        std::thread::sleep(Duration::from_millis(10));
    }
    deckly.learn(&[&two]);
    let why = update.join().unwrap().unwrap_err();
    assert!(why.contains(REASON), "{why}");
    deckly.runs("1");
    assert_eq!(f.folders(), [ID]);
}

#[test]
fn a_change_does_not_make_a_revoked_copy_a_good_one() {
    let _one = one_at_a_time();
    let f = Fixture::new("revoked-changed");
    let (file, one) = f.package("acme", "1", WORKS);
    let deckly = f.start();
    deckly.release((file, one.clone())).unwrap();
    deckly.runs("1");
    deckly.learn(&[&one]);
    drop(deckly);
    let run = f.folder(ID).join("run");
    let text = std::fs::read_to_string(&run).unwrap();
    std::fs::write(&run, text + "\n").unwrap();
    let deckly = f.start();
    let deadline = Instant::now() + Duration::from_secs(20);
    while deckly.plugin().map(|p| p.status) != Some(blocked()) {
        assert!(Instant::now() < deadline, "{:?}", deckly.plugin());
        std::thread::sleep(Duration::from_millis(10));
    }
    assert!(deckly.host.keep_copy(ID).unwrap_err().contains(REASON));
    assert_eq!(f.starts(), ["1"]);
}
