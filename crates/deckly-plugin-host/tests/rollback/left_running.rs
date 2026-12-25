//! Plugins that leave a program running which has their folder as its working
//! directory and a file in it open, and other things that Windows is
//! particular about. The outcome is the same on every system.

use super::*;

impl Fixture {
    /// Where a program left behind looks for its end.
    fn end(&self, version: &str) -> PathBuf {
        self.0.join(format!("end-{version}"))
    }

    /// Leaves a program running and then does the rest.
    fn leaves(&self, version: &str, rest: &str) -> String {
        format!("hold ready '{}'\n{rest}", self.end(version).display())
    }

    /// Whether the program that this version left was started.
    fn left(&self, version: &str) -> bool {
        self.0.join(format!("end-{version}.held")).exists()
    }

    fn let_go(&self, versions: &[&str]) {
        for version in versions {
            std::fs::write(self.end(version), "").unwrap();
        }
    }
}

#[test]
fn what_a_plugin_left_running_does_not_keep_it_from_changing() {
    let _one = one_at_a_time();
    let f = Fixture::new("left-running");
    let deckly = f.start();
    let release = |version| f.package("acme", version, &f.leaves(version, WORKS));
    deckly.release(release("1")).unwrap();
    deckly.runs("1");
    deckly.release(release("2")).unwrap();
    deckly.runs("2");
    assert_eq!(deckly.kept().as_deref(), Some("1"));
    deckly.release(release("3")).unwrap();
    deckly.runs("3");
    assert_eq!(deckly.kept().as_deref(), Some("2"));
    deckly.back().unwrap();
    deckly.runs("2");
    assert_eq!(f.folders(), [ID]);
    assert!(["1", "2", "3"].iter().all(|v| f.left(v)));
    deckly.host.remove(ID).unwrap();
    assert!(deckly.plugin().is_none());
    assert!(f.folders().is_empty(), "{:?}", f.folders());
    f.let_go(&["1", "2", "3"]);
}

/// Regression: a program that had inherited the plugin's output hid its exit.
/// It was taken for one that is slow to answer, and on Windows its folder
/// could then not be moved, so nothing was left to run.
#[test]
fn a_new_version_that_stops_and_leaves_a_program_gives_way() {
    let _one = one_at_a_time();
    let f = Fixture::new("left-failing");
    let deckly = f.updated();
    let why = deckly.release(f.package("acme", "3", &f.leaves("3", "exit 3")));
    let why = why.unwrap_err();
    assert!(why.contains("exit code 3"), "{why}");
    assert!(why.contains("previous one was put back"), "{why}");
    deckly.runs("2");
    assert_eq!(deckly.kept().as_deref(), Some("1"));
    assert_eq!(f.folders(), [KEPT, ID]);
    // One that never answers.
    let silent = f.leaves("4", "cat >/dev/null");
    let why = deckly.release(f.package("acme", "4", &silent)).unwrap_err();
    assert!(why.contains("in time"), "{why}");
    deckly.runs("2");
    assert_eq!(f.folders(), [KEPT, ID]);
    f.let_go(&["3", "4"]);
}

/// Regression: such a plugin was shown as running for as long as the program
/// it had started ran.
#[test]
fn an_exit_is_noticed_while_a_program_it_started_goes_on() {
    let _one = one_at_a_time();
    let f = Fixture::new("left-exit");
    let deckly = f.start();
    let stop = f.0.join("stop");
    let script = f.leaves(
        "1",
        &format!(
            "cat ready\n[ -e '{0}' ] || sleep 0.3\n[ -e '{0}' ] || exit 7\n{WORKS}",
            stop.display()
        ),
    );
    deckly.release(f.package("acme", "1", &script)).unwrap();
    let deadline = Instant::now() + Duration::from_secs(20);
    while !matches!(deckly.plugin().unwrap().status, Status::Restarting(why) if why.contains("exit code 7"))
    {
        assert!(Instant::now() < deadline, "{:?}", deckly.plugin());
        std::thread::sleep(Duration::from_millis(5));
    }
    std::fs::write(&stop, "").unwrap();
    // It is started again, and counts as one that runs.
    deckly.runs("1");
    assert!(f.starts().len() >= 2);
    f.let_go(&["1"]);
}

#[test]
fn a_revoked_plugin_that_left_a_program_can_be_replaced_and_removed() {
    let _one = one_at_a_time();
    let f = Fixture::new("left-revoked");
    let deckly = f.start();
    let (file, one) = f.package("acme", "1", &f.leaves("1", WORKS));
    deckly.release((file, one.clone())).unwrap();
    deckly.runs("1");
    let revoked = Revoked {
        sha256: one.sha256,
        reason: "It is bad.".into(),
    };
    deckly.host.set_revoked(vec![revoked]);
    deckly.is("1", Status::Blocked("It is bad.".into()));
    deckly.release(f.package("acme", "2", WORKS)).unwrap();
    deckly.runs("2");
    // Nobody may go back to it.
    assert_eq!(deckly.kept(), None);
    assert_eq!(f.folders(), [ID]);
    deckly.host.remove(ID).unwrap();
    assert!(f.folders().is_empty(), "{:?}", f.folders());
    f.let_go(&["1"]);
}

/// What a Deckly that was killed leaves: an update that is not finished, and
/// a program in the folder of the new version that nobody knows.
#[test]
fn a_stop_during_an_update_is_recovered_once_the_folder_is_free() {
    let _one = one_at_a_time();
    let f = Fixture::new("left-stopped");
    drop(f.updated());
    std::fs::rename(f.folder(ID), f.folder(PREVIOUS)).unwrap();
    plugin::copy_dir(&f.folder(KEPT), &f.folder(ID));
    std::fs::write(
        f.folder(ID).join("run"),
        plugin::program(&f.leaves("3", "exit 0")).unwrap(),
    )
    .unwrap();
    plugin::make_executable(&f.folder(ID).join("run"));
    let program = f.folder(ID).join("run");
    let done = std::process::Command::new(program)
        .current_dir(f.folder(ID))
        .status();
    assert!(done.unwrap().success() && f.left("3"));

    let deckly = f.start();
    if cfg!(windows) {
        // Neither version is started, and the reason is given.
        let deadline = Instant::now() + Duration::from_secs(20);
        let why = loop {
            if let Some(Status::Failed(why)) = deckly.plugin().map(|p| p.status) {
                break why;
            }
            assert!(Instant::now() < deadline, "{:?}", deckly.plugin());
            std::thread::sleep(Duration::from_millis(10));
        };
        assert!(why.contains("still uses the folder"), "{why}");
        assert_eq!(f.starts(), ["1", "2"]);
        f.let_go(&["3"]);
        std::thread::sleep(Duration::from_millis(200));
        deckly.host.restart(ID);
    }
    deckly.runs("2");
    assert_eq!(f.folders(), [KEPT, ID]);
    f.let_go(&["3"]);
}

#[test]
fn long_paths_and_read_only_files_are_replaced_and_removed() {
    let _one = one_at_a_time();
    let f = Fixture::new("long");
    // Longer than the 260 characters that Windows once allowed.
    let long = format!("{}file.txt", "a-folder-with-a-long-name/".repeat(12));
    let deckly = f.start();
    for version in ["1", "2", "3"] {
        let more = [(long.as_str(), version.as_bytes().to_vec())];
        let release = f.package_with("acme", version, WORKS, &more);
        deckly.release(release).unwrap();
        deckly.runs(version);
        let file = f.folder(ID).join(&long);
        assert_eq!(std::fs::read_to_string(&file).unwrap(), version);
        for file in [file, f.folder(ID).join("run"), f.folder(ID).join("ready")] {
            let mut permissions = std::fs::metadata(&file).unwrap().permissions();
            permissions.set_readonly(true);
            std::fs::set_permissions(&file, permissions).unwrap();
        }
    }
    assert_eq!(f.folders(), [KEPT, ID]);
    deckly.back().unwrap();
    deckly.runs("2");
    assert_eq!(f.folders(), [ID]);
    deckly.host.remove(ID).unwrap();
    assert!(f.folders().is_empty(), "{:?}", f.folders());
}
