//! `release` in throwaway projects: against a fake `gh` and bare git
//! repositories in a local folder. Nothing here can reach GitHub or the
//! logins, git settings and home folder of whoever runs the tests; see
//! `World::isolate` in tests/world.

#![allow(clippy::unwrap_used)]

mod world;

use std::fs;
use world::*;

const REPOSITORY: [&str; 2] = ["--approve-repository", "ada/clock"];

#[test]
fn a_new_repository_and_the_release_need_an_approval_each() {
    let w = World::new("new");
    // What must be listed, and what must stay here.
    w.write("notes.txt", "to be deleted\n");
    w.commit("Add notes");
    fs::remove_file(w.project.join("notes.txt")).unwrap();
    w.commit("Delete the notes");
    w.git(&["branch", "private-idea"]);
    w.git(&["tag", "private-tag"]);

    let shown = [
        "Version     0.0.1 -> 0.0.2 (patch)",
        "v0.0.2 on the branch main",
        "https://github.com/ada/clock (public, to be created)",
        "+version = \"0.0.2\"",
        "+++ b/.github/workflows/release.yml",
        "5 files and 3 commits",
        "  src/main.rs\n",
        "  notes.txt (in ",
        "Ada <ada@example.org>: Delete the notes",
        "Names and e-mail addresses",
        "knows common kinds only",
        "Nothing is submitted to the Deckly Marketplace",
    ];
    let both = ["--approve-repository ada/clock", "--approve-release 0.0.2"];
    w.refuses(&["patch"], &[&shown[..], &both[..]].concat());
    let ran = w.release(&["patch", "--dry-run"]);
    ran.says(0, &shown).says(0, &["Nothing was changed"]);
    // One approval is not the other, and neither fits another preview.
    w.refuses(&["patch", "--approve-release", "0.0.2"], &both[..1]);
    w.refuses(&["patch", REPOSITORY[0], REPOSITORY[1]], &both[1..]);
    w.refuses(
        &[
            "minor",
            REPOSITORY[0],
            REPOSITORY[1],
            "--approve-release",
            "0.0.2",
        ],
        &["is for 0.0.2, but this would release 0.1.0"],
    );
    assert!(!w.bare().exists());

    let all = [
        "patch",
        REPOSITORY[0],
        REPOSITORY[1],
        "--approve-release",
        "0.0.2",
    ];
    w.release(&all).says(
        0,
        &[
            "v0.0.2 is on GitHub",
            "not submitted to the Deckly Marketplace",
        ],
    );
    let head = w.git(&["rev-parse", "HEAD"]);
    let published = w.published();
    // The branch and the new tag only.
    assert_eq!(published.len(), 2, "{published:?}");
    assert_eq!(published[0], format!("refs/heads/main {head}"));
    assert!(published[1].starts_with("refs/tags/v0.0.2 "));
    assert_eq!(w.git(&["rev-parse", "v0.0.2^{commit}"]), head);
    assert_eq!(w.git(&["log", "-1", "--format=%s"]), "Release v0.0.2");
    assert_eq!(w.git(&["status", "--porcelain"]), "");
    assert!(w.read("Cargo.toml").contains("version = \"0.0.2\""));
    assert!(w.read("Cargo.lock").contains("version = \"0.0.2\""));
    let workflow = w.read(".github/workflows/release.yml");
    assert!(workflow.contains(
        "uses: deckly-app/plugin-workflows/.github/workflows/build-plugin.yml@\
         5b10a54fe1ebcda03845b64735ae68c61dfc2562"
    ));
    // One repository was created; nothing was proposed to the registry.
    let writes: Vec<String> = w
        .calls()
        .into_iter()
        .filter(|c| !c.starts_with("api "))
        .collect();
    assert_eq!(writes.len(), 1, "{writes:?}");
    assert!(writes[0].starts_with("repo create ada/clock --public"));
    assert!(w.calls().iter().all(|c| !c.contains("deckly-app/")));
}

#[test]
fn each_bump_changes_the_version_and_a_rerun_reports_the_release() {
    let w = World::new("bump").with_remote();
    w.refuses(
        &[],
        &[
            "current  0.0.1",
            "patch    0.0.2",
            "minor    0.1.0",
            "major    1.0.0",
        ],
    );
    w.write("README.md", "A clock.\n");
    w.commit("Explain the clock");
    w.refuses(
        &["patch"],
        &[
            "1 commit not on GitHub yet",
            "Explain the clock",
            "  README.md\n",
        ],
    );
    for (bump, version) in [("patch", "0.0.2"), ("minor", "0.1.0"), ("major", "1.0.0")] {
        w.release(&[bump, "--approve-release", version])
            .says(0, &[]);
        assert!(
            w.read("Cargo.toml")
                .contains(&format!("version = \"{version}\""))
        );
        assert!(
            w.published()
                .iter()
                .any(|r| r.starts_with(&format!("refs/tags/v{version} ")))
        );
    }

    // The same command again must not release another version.
    let before = w.snapshot();
    let again = ["major", "--approve-release", "1.0.0"];
    w.release(&again).says(1, &["no build has started"]);
    let runs = "repos/ada/clock/actions/workflows/release.yml/runs?branch=v1.0.0&per_page=1";
    w.answer(
        runs,
        r#"{"workflow_runs":[{"id":7,"status":"in_progress","conclusion":null}]}"#,
    );
    w.release(&again)
        .says(1, &["still building", "actions/runs/7"]);
    w.answer(
        runs,
        r#"{"workflow_runs":[{"id":7,"status":"completed","conclusion":"failure"}]}"#,
    );
    w.release(&["current"]).says(
        1,
        &["(failure)", "gh run rerun 7", "deckly-cli release patch"],
    );
    let release = "repos/ada/clock/releases/tags/v1.0.0";
    w.answer(release, r#"{"draft":false,"assets":[]}"#);
    w.release(&["current"]).says(1, &["(failure)"]);
    w.answer(
        release,
        r#"{"draft":false,"assets":[{"name":"com.example.clock-1.0.0.decklyPlugin","state":"uploaded"}]}"#,
    );
    w.release(&["current"])
        .says(0, &["v1.0.0 is released", "not submitted"]);
    assert_eq!(w.snapshot(), before);
}

#[test]
fn likely_secrets_stop_it_in_files_history_and_messages() {
    let approved = [
        "patch",
        REPOSITORY[0],
        REPOSITORY[1],
        "--approve-release",
        "0.0.2",
    ];
    let token = format!("ghp_{RANDOM}");

    let w = World::new("secret-file");
    w.write(
        "src/key.rs",
        &format!("// one\nconst KEY: &str = \"{token}\";\n"),
    );
    w.commit("Add a key");
    w.refuses(
        &approved,
        &[
            "src/key.rs, line 2: GitHub token",
            "revoke it",
            "common kinds only",
        ],
    );
    // Deleting it leaves it in the history.
    fs::remove_file(w.project.join("src/key.rs")).unwrap();
    w.commit("Remove the key");
    w.refuses(
        &approved,
        &["src/key.rs (in commit ", "line 2: GitHub token"],
    );

    let w = World::new("secret-message");
    w.write("a.txt", "a");
    w.commit(&format!("Use {token}"));
    w.refuses(&approved, &["the message or author of commit"]);

    let w = World::new("secret-name");
    w.write(".env", "MODE=fast\n");
    w.commit("Add settings");
    w.refuses(&approved, &[".env: environment file"]);

    // Commits that an existing repository does not have yet count too.
    let w = World::new("secret-unpushed").with_remote();
    w.write("a.txt", &format!("https://ada:{RANDOM}@example.org/\n"));
    w.commit("Add an address");
    w.refuses(
        &["patch", "--approve-release", "0.0.2"],
        &["a.txt, line 1: password in an address"],
    );
}

#[test]
fn missing_logins_say_what_to_do() {
    let w = World::new("login");
    fs::remove_file(w.root.join("github/login")).unwrap();
    w.refuses(&["patch"], &["gh auth login"]);
    // No GitHub CLI at all: a PATH with git only.
    #[cfg(unix)]
    {
        let bin = w.root.join("bin");
        fs::create_dir(&bin).unwrap();
        let git = std::env::split_paths(&std::env::var_os("PATH").unwrap())
            .map(|p| p.join("git"))
            .find(|p| p.is_file())
            .unwrap();
        std::os::unix::fs::symlink(git, bin.join("git")).unwrap();
        let paths = std::env::join_paths([bin.as_path(), toolchain()]).unwrap();
        let out = w
            .command(&["release", "patch"])
            .env("PATH", paths)
            .output()
            .unwrap();
        let text = String::from_utf8_lossy(&out.stderr);
        assert_eq!(out.status.code(), Some(1), "{text}");
        assert!(text.contains("https://cli.github.com"), "{text}");
    }
}

#[test]
fn a_repository_that_is_not_ready_is_refused_with_the_next_step() {
    let go = ["patch", "--approve-release", "0.0.2"];
    let w = World::new("state").with_remote();
    w.write("draft.txt", "x");
    w.refuses(&go, &["not committed", "draft.txt", "git stash -u"]);
    fs::remove_file(w.project.join("draft.txt")).unwrap();

    w.git(&["switch", "-q", "-c", "idea"]);
    w.refuses(&go, &["releases from main", "git switch main"]);
    w.git(&["switch", "-q", "main"]);
    w.git(&["checkout", "-q", "--detach"]);
    let detached = w.release(&go);
    detached.says(1, &["no branch is checked out"]);
    w.git(&["switch", "-q", "main"]);

    w.git(&["tag", "v0.0.2"]);
    w.write("a.txt", "a");
    w.commit("Add a");
    w.refuses(&go, &["on another commit", "git tag -d v0.0.2"]);
    w.git(&["push", "-q", "origin", "main", "v0.0.2"]);
    w.refuses(&go, &["v0.0.2 is on GitHub already"]);
    w.git(&["push", "-q", "origin", ":v0.0.2"]);
    w.git(&["tag", "-d", "v0.0.2"]);

    // Behind, then apart.
    w.git(&["reset", "-q", "--hard", "HEAD~1"]);
    w.refuses(&go, &["behind GitHub", "git pull --ff-only"]);
    w.write("b.txt", "b");
    w.commit("Add b");
    w.refuses(
        &go,
        &["commits on main that are not here", "never overwrites"],
    );
    w.git(&["reset", "-q", "--hard", "origin/main"]);

    let repo = "repos/ada/clock";
    w.answer(
        repo,
        r#"{"full_name":"ada/clock","private":true,"default_branch":"main","permissions":{"push":true}}"#,
    );
    w.refuses(&go, &["is private"]);
    w.answer(
        repo,
        r#"{"full_name":"ada/clock","private":false,"default_branch":"main","permissions":{"push":false}}"#,
    );
    w.refuses(&go, &["may not push"]);
    fs::remove_dir_all(w.root.join("github/api")).unwrap();
    w.refuses(
        &["patch", "--approve-repository", "ada/other"],
        &["is ada/clock, not ada/other"],
    );
    w.git(&[
        "remote",
        "set-url",
        "origin",
        "https://ada:hunter2@example.org/clock.git",
    ]);
    let ran = w.release(&go);
    ran.says(1, &["not a GitHub repository"]);
    assert!(!ran.text.contains("hunter2"), "{}", ran.text);
}

#[test]
fn a_project_that_github_could_not_build_is_refused() {
    let go = ["patch", "--approve-release", "0.0.2"];
    let w = World::new("build").with_remote();
    w.write("broken", "");
    w.commit("Break the test");
    w.refuses(&go, &["the tests fail"]);
    fs::remove_file(w.project.join("broken")).unwrap();

    // A file that git ignores is there locally but not on GitHub.
    w.write(".gitignore", "/target\n/src/manifest.json\n");
    w.git(&["rm", "-q", "--cached", "src/manifest.json"]);
    w.commit("Forget the manifest");
    w.refuses(&go, &["the tests fail"]);
    w.git(&["reset", "-q", "--hard", "HEAD~1"]);
    w.git(&["reset", "-q", "--hard", "HEAD~1"]);

    let outside = w.root.join("helper");
    fs::create_dir_all(outside.join("src")).unwrap();
    fs::write(outside.join("src/lib.rs"), "").unwrap();
    fs::write(
        outside.join("Cargo.toml"),
        "[package]\nname = \"helper\"\nversion = \"0.0.1\"\n[workspace]\n",
    )
    .unwrap();
    let toml = w.read("Cargo.toml");
    let path = serde_json::to_string(outside.to_str().unwrap()).unwrap();
    w.write(
        "Cargo.toml",
        &format!("{toml}\n[dependencies]\nhelper = {{ path = {path} }}\n"),
    );
    w.commit("Use a helper");
    w.refuses(&go, &["does not resolve with its Cargo.lock"]);
    let lock = "version = 4\n\n[[package]]\nname = \"clock\"\nversion = \"0.0.1\"\n\
                dependencies = [\n \"helper\",\n]\n\n[[package]]\nname = \"helper\"\nversion = \"0.0.1\"\n";
    w.write("Cargo.lock", lock);
    w.commit("Lock the helper");
    w.refuses(&go, &["helper comes from a folder outside this repository"]);

    w.write("Cargo.toml", &toml);
    w.git(&["rm", "-q", "--cached", "Cargo.lock"]);
    w.write(".gitignore", "/target\n/Cargo.lock\n");
    w.commit("Forget the lock file");
    w.refuses(&go, &["Cargo.lock is not committed"]);
}

#[test]
fn an_interrupted_release_is_finished_and_not_repeated() {
    let w = World::new("interrupted");
    let all = [
        "patch",
        REPOSITORY[0],
        REPOSITORY[1],
        "--approve-release",
        "0.0.2",
    ];
    // GitHub refuses the repository: the version is prepared here only.
    let refuse = w.root.join("github/no-create");
    fs::write(&refuse, "").unwrap();
    w.release(&all).says(
        1,
        &[
            "did not create ada/clock",
            "deckly-cli release current",
            "git tag -d v0.0.2",
        ],
    );
    assert!(!w.bare().exists());
    let head = w.git(&["rev-parse", "HEAD"]);
    assert_eq!(w.git(&["rev-parse", "v0.0.2^{commit}"]), head);
    w.refuses(
        &["patch"],
        &["prepared here but is not on GitHub", "release current"],
    );
    fs::remove_file(&refuse).unwrap();

    // The repository is made, but the push fails: nothing arrives.
    let template = w.root.join("template");
    let refuse = hook(&template, "pre-receive", "echo no room >&2; exit 1");
    let config = fs::read_to_string(w.root.join("gitconfig")).unwrap();
    let with_template = format!(
        "{config}[init]\n\ttemplateDir = {}\n",
        template.to_str().unwrap().replace('\\', "/")
    );
    fs::write(w.root.join("gitconfig"), with_template).unwrap();
    w.release(&all).says(
        1,
        &["no room", "not on GitHub", "deckly-cli release current"],
    );
    assert_eq!(w.published(), Vec::<String>::new());
    fs::remove_file(refuse).unwrap();
    fs::remove_file(w.bare().join("hooks/pre-receive")).unwrap();

    // The repository is there now, still empty, so all of it is shown
    // again; the same command finishes the same version.
    w.refuses(&["current"], &["Becomes public", "--approve-release 0.0.2"]);
    w.release(&all).says(0, &["v0.0.2 is on GitHub"]);
    assert_eq!(w.git(&["rev-parse", "HEAD"]), head);
    assert_eq!(w.published().len(), 2);
    let created = w
        .calls()
        .iter()
        .filter(|c| c.starts_with("repo create"))
        .count();
    assert_eq!(created, 2);
}

/// A tag made by hand is pushed as it is, with whatever its author wrote.
#[test]
fn the_text_of_a_tag_that_is_here_already_is_shown_and_scanned() {
    let w = World::new("own-tag").with_remote();
    // The workflow of an earlier release, so that the tag can stay.
    w.release(&["patch", "--approve-release", "0.0.2"])
        .says(0, &["v0.0.2 is on GitHub"]);
    let toml = w.read("Cargo.toml").replace("0.0.2", "0.0.3");
    let lock = w.read("Cargo.lock").replace("0.0.2", "0.0.3");
    w.write("Cargo.toml", &toml);
    w.write("Cargo.lock", &lock);
    w.commit("Raise the version");
    w.git(&[
        "tag",
        "-a",
        "-m",
        &format!("password = \"{RANDOM}\""),
        "v0.0.3",
    ]);
    let go = ["current", "--approve-release", "0.0.3"];
    w.refuses(&go, &["the message of the tag v0.0.3", "git tag -d v0.0.3"]);
    w.git(&["tag", "-d", "v0.0.3"]);
    w.git(&["tag", "-a", "-m", "Thanks to Grace", "v0.0.3"]);
    w.release(&go).says(
        0,
        &[
            "becomes public with this text",
            "Ada <ada@example.org>",
            "Thanks to Grace",
            "v0.0.3 is on GitHub",
        ],
    );
}

#[test]
fn a_commit_hook_cannot_slip_something_into_the_release() {
    let go = ["patch", "--approve-release", "0.0.2"];
    let w = World::new("hooks").with_remote();
    let git = w.project.join(".git");
    let refuse = hook(&git, "pre-commit", "echo not today >&2; exit 1");
    w.refuses(&go, &["not today", "files were put back"]);
    fs::remove_file(refuse).unwrap();

    let published = w.published();
    let adds = hook(
        &git,
        "pre-commit",
        "echo more > extra.txt; git add extra.txt",
    );
    w.release(&go)
        .says(1, &["differs from the preview", "git show"]);
    assert_eq!(w.published(), published);
    assert_eq!(w.git(&["tag"]), "");
    fs::remove_file(adds).unwrap();
}

#[cfg(target_os = "linux")]
#[test]
fn cancelling_either_question_changes_nothing() {
    let w = World::new("cancel");
    let before = w.snapshot();
    let (first, second) = ("Create ada/clock?", "Release 0.0.2?");
    type Answers<'a> = &'a [(&'a str, &'a str)];
    let stops: [(i32, Answers); 5] = [
        (0, &[(first, "\r")]),
        (0, &[(first, "n")]),
        (1, &[(first, "\u{3}")]),
        (0, &[(first, "y"), (second, "\r")]),
        (1, &[(first, "y"), (second, "\u{1b}")]),
    ];
    for (code, answers) in stops {
        let Some(ran) = in_terminal(&w, "release patch", answers) else {
            return;
        };
        assert_eq!(ran.code, Some(code), "{answers:?}:\n{}", ran.text);
        assert_eq!(w.snapshot(), before, "{answers:?} changed something");
    }
    // Choosing no version is a way out too.
    let ran = in_terminal(&w, "release", &[("Version:", "\u{3}")]).unwrap();
    assert_eq!((ran.code, w.snapshot()), (Some(1), before));
    let ran = in_terminal(&w, "release patch", &[(first, "y"), (second, "y")]).unwrap();
    assert_eq!(ran.code, Some(0), "{}", ran.text);
    assert_eq!(w.published().len(), 2);
}
