//! `publish` in throwaway projects: against a fake `gh`, a pretend registry
//! and forks of it, all in a local folder. Nothing here can reach GitHub;
//! see `World::isolate` in tests/world.

#![allow(clippy::unwrap_used)]

mod world;

use serde_json::{Value, json};
use sha2::{Digest, Sha256};
use std::fs;
use std::io::Write;
use std::path::{Path, PathBuf};
use world::*;

const ID: &str = "com.example.clock";
const BRANCH: &str = "plugin-com.example.clock-submission";
const LINUX: &str = "x86_64-unknown-linux-gnu";
const MAC: &str = "aarch64-apple-darwin";
const APPROVE: [&str; 2] = ["--approve-submission", "0.0.1"];
const RELEASED: &str = "repos/ada/clock/releases/tags/v0.0.1";
const RUNS: &str = "repos/ada/clock/actions/workflows/release.yml/runs?branch=v0.0.1&per_page=1";

fn png(shade: u8) -> Vec<u8> {
    let mut bytes = Vec::new();
    let mut png = png::Encoder::new(&mut bytes, 2, 2);
    png.set_color(png::ColorType::Grayscale);
    let mut writer = png.write_header().unwrap();
    writer.write_image_data(&[shade; 4]).unwrap();
    writer.finish().unwrap();
    bytes
}

fn hex(bytes: &[u8]) -> String {
    let hash = Sha256::digest(bytes);
    hash.iter().map(|b| format!("{b:02x}")).collect()
}

/// A listing that names a package for each system; the shared build joins
/// them into one.
fn listing(summary: &str, targets: &[&str]) -> String {
    let packages: Vec<Value> = targets
        .iter()
        .map(|t| match t.contains("linux") {
            true => json!({"targets": [{"target": t, "sessions": ["x11", "wayland"]}]}),
            false => json!({"targets": [{"target": t}]}),
        })
        .collect();
    json!({
        "summary": summary,
        "description": "Shows the time.",
        "categories": ["information"],
        "tags": ["clock"],
        "deckly": {"min": "0.0.4"},
        "packages": packages,
        "changelog": "First release.",
        "access": [],
        "paid_services": [],
        "support_url": "https://example.org/help",
        "media": {"icon": {"file": "icon.png", "redistributable": true}, "screenshots": [{"file": "icon.png", "redistributable": true}]}
    })
    .to_string()
}

/// A package as the shared build makes it.
fn package(version: &str) -> Vec<u8> {
    package_for(version, &[LINUX, MAC])
}

fn package_for(version: &str, targets: &[&str]) -> Vec<u8> {
    let programs: serde_json::Map<String, Value> = targets
        .iter()
        .map(|t| ((*t).to_owned(), json!("bin/clock")))
        .collect();
    let manifest = json!({
        "id": ID, "name": "Clock", "version": version, "author": "Ada", "license": "MIT",
        "protocol": 1, "programs": programs,
        "actions": [{"id": format!("{ID}.time"), "name": "Time"}]
    });
    let mut zip = zip::ZipWriter::new(std::io::Cursor::new(Vec::new()));
    let options = zip::write::SimpleFileOptions::default();
    for (name, text) in [
        ("deckly-plugin.json", manifest.to_string()),
        ("bin/clock", "a program".into()),
    ] {
        zip.start_file(format!("{ID}/{name}"), options).unwrap();
        zip.write_all(text.as_bytes()).unwrap();
    }
    zip.finish().unwrap().into_inner()
}

/// GitHub's answer about a finished release.
fn finished(version: &str, bytes: &[u8]) -> Value {
    let file = format!("{ID}-{version}.decklyPlugin");
    json!({
        "tag_name": format!("v{version}"), "draft": false, "prerelease": false,
        "assets": [{
            "id": number(version), "name": file, "state": "uploaded", "size": bytes.len(),
            "digest": format!("sha256:{}", hex(bytes)),
            "browser_download_url":
                format!("https://github.com/ada/clock/releases/download/v{version}/{file}"),
        }]
    })
}

fn number(version: &str) -> u64 {
    version.rsplit('.').next().unwrap().parse().unwrap()
}

fn run(status: &str, conclusion: &str) -> String {
    json!({"workflow_runs": [{"id": 7, "status": status, "conclusion": conclusion}]}).to_string()
}

trait Marketplace {
    /// A plugin with a listing, its finished release 0.0.1, and a registry
    /// that knows its publisher.
    fn ready(name: &str) -> Self;
    fn remote(&self, slug: &str) -> PathBuf;
    fn at(&self, slug: &str, args: &[&str]) -> String;
    /// Commits files to the registry's default branch.
    fn registry(&self, files: &[(&str, &str)]);
    fn release_version(&self, version: &str);
    fn publish(&self, args: &[&str]) -> Ran;
    fn state(&self) -> Vec<String>;
    fn stays(&self, args: &[&str], code: i32, parts: &[&str]);
    fn pulls(&self) -> usize;
    fn proposed(&self) -> Vec<String>;
    fn record(&self, version: &str) -> Value;
}

fn policy(publishers: Value) -> String {
    json!({
        "builders": [format!("deckly-app/build/.github/workflows/build.yml@{}", "b".repeat(40))],
        "publishers": publishers, "maintainers": [11], "owner": 10
    })
    .to_string()
}

impl Marketplace for World {
    fn ready(name: &str) -> Self {
        let w = World::new(name).with_remote();
        let registry = w.remote("deckly-app/marketplace");
        fs::create_dir_all(&registry).unwrap();
        fs::create_dir_all(w.root.join("github/assets")).unwrap();
        for args in [
            &["init", "-q", "--bare", "-b", "main"][..],
            &["config", "uploadpack.allowFilter", "true"],
            &["config", "uploadpack.allowAnySHA1InWant", "true"],
        ] {
            w.at("deckly-app/marketplace", args);
        }
        let dice = json!({
            "id": "com.example.dice", "badge": "community",
            "publisher": {"id": "grace", "name": "Grace"},
            "repository": "https://github.com/grace/dice"
        });
        w.registry(&[
            (
                "policy.json",
                &policy(json!({"ada": {"account": 200}, "grace": {"account": 300}})),
            ),
            ("plugins/com.example.dice/plugin.json", &dice.to_string()),
            ("README.md", "The registry.\n"),
        ]);
        w.write(
            "marketplace/listing.json",
            &listing("A clock.", &[LINUX, MAC]),
        );
        fs::create_dir_all(w.project.join("marketplace/media")).unwrap();
        fs::write(w.project.join("marketplace/media/icon.png"), png(1)).unwrap();
        w.release_version("0.0.1");
        w
    }

    fn remote(&self, slug: &str) -> PathBuf {
        self.root.join(format!("github/remotes/{slug}.git"))
    }

    #[track_caller]
    fn at(&self, slug: &str, args: &[&str]) -> String {
        let out = self.git_in(&self.remote(slug), args);
        let problem = String::from_utf8_lossy(&out.stderr);
        assert!(out.status.success(), "git {args:?}: {problem}");
        String::from_utf8(out.stdout).unwrap().trim().to_owned()
    }

    fn registry(&self, files: &[(&str, &str)]) {
        let work = self.root.join("registry");
        let git = |args: &[&str]| {
            let out = self.git_in(&work, args);
            assert!(out.status.success(), "{args:?}: {out:?}");
        };
        if !work.exists() {
            fs::create_dir(&work).unwrap();
            git(&["init", "-q"]);
        }
        for (file, text) in files {
            let path = work.join(file);
            fs::create_dir_all(path.parent().unwrap()).unwrap();
            fs::write(path, text).unwrap();
        }
        git(&["add", "-A"]);
        git(&["commit", "-q", "-m", "Change the registry"]);
        let url = "https://github.com/deckly-app/marketplace.git";
        git(&["push", "-q", url, "HEAD:refs/heads/main"]);
    }

    /// Commits, tags and pushes a version whose build has finished.
    fn release_version(&self, version: &str) {
        let toml = self.read("Cargo.toml");
        let old = toml.split('"').nth(3).unwrap().to_owned();
        let lock = self.read("Cargo.lock").replace(&old, version);
        self.write("Cargo.toml", &toml.replacen(&old, version, 1));
        self.write("Cargo.lock", &lock);
        self.write("CHANGES", &format!("{version}\n"));
        self.commit(&format!("Release v{version}"));
        let tag = format!("v{version}");
        self.git(&["tag", "-a", "-m", &tag, &tag]);
        self.git(&["push", "-q", "origin", "main", &tag]);
        let bytes = package(version);
        let github = self.root.join("github");
        fs::write(github.join("evidence"), self.git(&["rev-parse", "HEAD"])).unwrap();
        let asset = github.join(format!("assets/{}", number(version)));
        fs::write(asset, &bytes).unwrap();
        self.answer(
            &RELEASED.replace("0.0.1", version),
            &finished(version, &bytes).to_string(),
        );
        self.answer(
            &RUNS.replace("0.0.1", version),
            &run("completed", "success"),
        );
    }

    fn publish(&self, args: &[&str]) -> Ran {
        self.run(&[&["publish"], args].concat())
    }

    /// Everything `publish` could change: the project, every repository on
    /// the pretend GitHub and the pull requests.
    fn state(&self) -> Vec<String> {
        let mut all = vec![
            self.git(&["for-each-ref"]),
            self.git(&["symbolic-ref", "HEAD"]),
            self.git(&["status", "--porcelain", "-uall"]),
            self.read(".git/config"),
        ];
        for slug in ["ada/clock", "ada/marketplace", "deckly-app/marketplace"] {
            if self.remote(slug).exists() {
                all.push(format!("{slug} {}", self.at(slug, &["for-each-ref"])));
            }
        }
        for n in 1..=self.pulls() {
            let file = self.root.join(format!("github/pulls/{n}"));
            all.push(fs::read_to_string(file).unwrap());
        }
        all
    }

    /// Runs `publish`, which must say this and change nothing.
    #[track_caller]
    fn stays(&self, args: &[&str], code: i32, parts: &[&str]) {
        let before = self.state();
        self.publish(args).says(code, parts);
        assert_eq!(self.state(), before, "{args:?} changed something");
    }

    fn pulls(&self) -> usize {
        fs::read_dir(self.root.join("github/pulls")).map_or(0, Iterator::count)
    }

    /// The files that the author's branch changes in the registry.
    #[track_caller]
    fn proposed(&self) -> Vec<String> {
        let registry = self.remote("deckly-app/marketplace");
        let registry = registry.to_str().unwrap();
        self.at("ada/marketplace", &["fetch", "-q", registry, "main"]);
        let range = format!("FETCH_HEAD...{BRANCH}");
        let files = self.at("ada/marketplace", &["diff", "--name-only", &range]);
        files.lines().map(str::to_owned).collect()
    }

    #[track_caller]
    fn record(&self, version: &str) -> Value {
        let file = format!("{BRANCH}:plugins/{ID}/releases/{version}.json");
        serde_json::from_str(&self.at("ada/marketplace", &["show", &file])).unwrap()
    }
}

fn fault(w: &World, name: &str) {
    fs::write(w.root.join("github").join(name), "").unwrap();
}

#[test]
fn a_finished_release_is_submitted_only_after_its_own_approval() {
    let w = World::ready("submit");
    let sha256 = hex(&package("0.0.1"));
    let commit = w.git(&["rev-parse", "HEAD"]);
    let shown = [
        "Nothing has been changed yet",
        "0.0.1 (first in the Marketplace)",
        "https://github.com/ada/clock/releases/tag/v0.0.1",
        commit.as_str(),
        sha256.as_str(),
        "GitHub signed that deckly-app/build/",
        "Ada (ada), confirmed; the plugin is new",
        "ada, number 200 (public)",
        "https://github.com/deckly-app/marketplace (public)",
        "public fork in your account, to be created",
        "opens a new pull request",
        "plugins/com.example.clock/plugin.json:",
        "plugins/com.example.clock/releases/0.0.1.json:",
        "\"review\": \"pending\"",
        "plugins/com.example.clock/media/icon.png (2 x 2,",
        "All of this becomes public",
    ];
    let missing = ["no terminal to ask in", "--approve-submission 0.0.1"];
    w.stays(&[], 1, &[&shown[..], &missing[..]].concat());
    let dry = [&shown[..], &["Nothing was changed (--dry-run)"]].concat();
    w.stays(&["--dry-run"], 0, &dry);
    w.stays(&["--dry-run", APPROVE[0], APPROVE[1]], 0, &dry);
    // An approval for another version, or for a release, is none.
    let other = ["--approve-submission", "0.0.2"];
    w.stays(
        &other,
        1,
        &["is for 0.0.2, but Cargo.toml has version 0.0.1"],
    );
    w.stays(&["--approve-release", "0.0.1"], 2, &["--approve-release"]);
    assert!(!w.calls().iter().any(|c| c.contains("POST")));

    let main = w.at("deckly-app/marketplace", &["rev-parse", "main"]);
    w.publish(&APPROVE).says(
        0,
        &["Submitted com.example.clock 0.0.1: https://github.com/deckly-app/marketplace/pull/1"],
    );
    assert_eq!(w.pulls(), 1);
    let folder = "plugins/com.example.clock";
    assert_eq!(
        w.proposed(),
        [
            format!("{folder}/media/icon.png"),
            format!("{folder}/plugin.json"),
            format!("{folder}/releases/0.0.1.json")
        ]
    );
    let record = w.record("0.0.1");
    let bytes = package("0.0.1").len();
    assert_eq!(record["review"], "pending");
    assert_eq!(record["summary"], "A clock.");
    assert_eq!(record["source"]["revision"], commit.as_str());
    assert_eq!(
        record["packages"],
        json!([{
            "url": "https://github.com/ada/clock/releases/download/v0.0.1/com.example.clock-0.0.1.decklyPlugin",
            "bytes": bytes, "sha256": sha256,
            "targets": [{"target": LINUX, "sessions": ["x11", "wayland"]}, {"target": MAC}]
        }])
    );
    assert_eq!(record["media"]["icon"]["sha256"], hex(&png(1)).as_str());
    let plugin = w.at(
        "ada/marketplace",
        &["show", &format!("{BRANCH}:{folder}/plugin.json")],
    );
    let plugin: Value = serde_json::from_str(&plugin).unwrap();
    assert_eq!(plugin["publisher"], json!({"id": "ada", "name": "Ada"}));
    // One new branch in the fork; the commit names the account only.
    let heads = w.at(
        "ada/marketplace",
        &["for-each-ref", "--format=%(refname:short)"],
    );
    assert_eq!(heads.lines().collect::<Vec<_>>(), ["main", BRANCH]);
    for slug in ["ada/marketplace", "deckly-app/marketplace"] {
        assert_eq!(w.at(slug, &["rev-parse", "main"]), main);
    }
    let who = w.at(
        "ada/marketplace",
        &["log", "-1", "--format=%an %ae %cn %ce", BRANCH],
    );
    let mail = "200+ada@users.noreply.github.com";
    assert_eq!(who, format!("ada {mail} ada {mail}"));
}

#[test]
fn a_repeat_changes_nothing_and_a_new_version_replaces_the_candidate() {
    let w = World::ready("replace");
    w.publish(&APPROVE).says(0, &["/pull/1"]);
    let first = w.at("ada/marketplace", &["rev-parse", BRANCH]);
    for args in [&APPROVE[..], &[], &["--dry-run"]] {
        w.stays(args, 0, &["submitted already", "/pull/1"]);
    }

    // The registry goes on, and the author changes the text and the icon.
    w.registry(&[("README.md", "The registry, version 2.\n")]);
    w.stays(&APPROVE, 0, &["submitted already"]);
    w.write(
        "marketplace/listing.json",
        &listing("A better clock.", &[LINUX, MAC]),
    );
    fs::write(w.project.join("marketplace/media/icon.png"), png(2)).unwrap();
    w.release_version("0.0.2");
    w.stays(
        &[],
        1,
        &[
            "updates your open pull request",
            "the candidate 0.0.1 there",
        ],
    );
    let next = ["--approve-submission", "0.0.2"];
    w.publish(&next)
        .says(0, &["now proposes com.example.clock 0.0.2", "/pull/1"]);
    assert_eq!(w.pulls(), 1);
    let folder = "plugins/com.example.clock";
    assert_eq!(
        w.proposed(),
        [
            format!("{folder}/media/icon.png"),
            format!("{folder}/plugin.json"),
            format!("{folder}/releases/0.0.2.json")
        ]
    );
    assert_eq!(w.record("0.0.2")["summary"], "A better clock.");
    // On top of the first one, never over it.
    w.at(
        "ada/marketplace",
        &["merge-base", "--is-ancestor", &first, BRANCH],
    );
    w.stays(&next, 0, &["submitted already"]);
}

/// A maintainer approves the candidate and closes its pull request.
fn approve(w: &World, version: &str, number: u32) {
    let work = w.root.join("registry");
    let fork = w.remote("ada/marketplace");
    let out = w.git_in(
        &work,
        &["pull", "-q", "--no-edit", fork.to_str().unwrap(), BRANCH],
    );
    assert!(out.status.success(), "{out:?}");
    let file = format!("plugins/{ID}/releases/{version}.json");
    let record = fs::read_to_string(work.join(&file)).unwrap();
    w.registry(&[(&file, &record.replace("\"pending\"", "\"approved\""))]);
    let pull = w.root.join(format!("github/pulls/{number}"));
    let closed = fs::read_to_string(&pull).unwrap().replace("open", "merged");
    fs::write(pull, closed).unwrap();
}

/// A maintainer records a decision about the plugin.
fn decide(w: &World, number: u32, mut record: Value) {
    record["id"] = ID.into();
    record["account"] = 11.into();
    record["at"] = format!("2026-02-{number:02}T10:00:00Z").into();
    let file = format!("plugins/{ID}/states/{number}.json");
    w.registry(&[(&file, &record.to_string())]);
}

#[test]
fn a_suspended_plugin_takes_no_submission_until_that_is_lifted() {
    let w = World::ready("suspended");
    w.publish(&APPROVE).says(0, &[]);
    approve(&w, "0.0.1", 1);
    w.release_version("0.0.2");
    let next = ["--approve-submission", "0.0.2"];
    let suspended = json!({"state": "suspended", "change": "set", "reason": "Under review."});
    decide(&w, 1, suspended);
    let parts = [
        "has suspended com.example.clock",
        "Under review.",
        "https://github.com/deckly-app/marketplace/issues/new",
        "Nothing was changed",
    ];
    w.stays(&next, 1, &parts);
    w.stays(&["--dry-run"], 1, &parts);
    decide(
        &w,
        2,
        json!({"state": "suspended", "change": "lift", "reason": "Fine."}),
    );
    decide(
        &w,
        3,
        json!({"state": "deprecated", "change": "set", "reason": "Old."}),
    );
    let ran = w.publish(&next);
    ran.says(
        0,
        &[
            "the plugin is deprecated in the Marketplace: Old.",
            "/pull/2",
        ],
    );
    // The decisions themselves are not part of a submission.
    assert!(w.proposed().iter().all(|f| !f.contains("/states/")));
}

#[test]
fn a_revoked_release_is_not_published_and_does_not_come_back() {
    let w = World::ready("revoked");
    let revoke = |number, version: &str| {
        let sha256 = hex(&package(version));
        decide(
            &w,
            number,
            json!({"state": "revoked", "change": "set", "reason": "It leaks keys.",
                   "version": version, "packages": [sha256]}),
        );
    };
    w.publish(&APPROVE).says(0, &[]);
    approve(&w, "0.0.1", 1);
    w.release_version("0.0.2");
    let second = ["--approve-submission", "0.0.2"];
    w.publish(&second).says(0, &["/pull/2"]);
    approve(&w, "0.0.2", 2);
    revoke(1, "0.0.2");
    w.stays(
        &second,
        1,
        &["revoked version 0.0.2", "It leaks keys.", "release patch"],
    );
    // Compared with the one that users still have.
    w.release_version("0.0.3");
    w.stays(&["--dry-run"], 0, &["0.0.3 (published now: 0.0.1)"]);
    revoke(2, "0.0.1");
    w.publish(&["--approve-submission", "0.0.3"])
        .says(0, &["0.0.3 (no version is published now)", "/pull/3"]);
}

#[test]
fn an_update_shows_every_change_since_the_published_version() {
    let w = World::ready("update");
    w.publish(&APPROVE).says(0, &[]);
    approve(&w, "0.0.1", 1);
    w.stays(
        &APPROVE,
        1,
        &["0.0.1 is published in the Marketplace already"],
    );

    // A candidate in between is not what it is compared with.
    w.write(
        "marketplace/listing.json",
        &listing("A better clock.", &[LINUX, MAC]),
    );
    w.release_version("0.0.2");
    w.publish(&["--approve-submission", "0.0.2"])
        .says(0, &["/pull/2"]);
    fs::write(w.project.join("marketplace/media/icon.png"), png(3)).unwrap();
    w.release_version("0.0.3");
    w.publish(&["--approve-submission", "0.0.3"]).says(
        0,
        &[
            "0.0.3 (published now: 0.0.1)",
            "the candidate 0.0.2 there",
            "compared with the published version 0.0.1",
            "-  \"summary\": \"A clock.\"",
            "+  \"summary\": \"A better clock.\"",
            "2 commits:",
            "Release v0.0.2",
            "Release v0.0.3",
            "M  marketplace/listing.json",
            "/pull/2",
        ],
    );
    // The published icon keeps its name; the new one gets another.
    let short: String = hex(&png(3)).chars().take(12).collect();
    assert_eq!(
        w.proposed(),
        [
            format!("plugins/{ID}/media/icon-{short}.png"),
            format!("plugins/{ID}/releases/0.0.3.json")
        ]
    );
    let icon = &w.record("0.0.3")["media"]["icon"];
    assert_eq!(icon["file"], format!("icon-{short}.png").as_str());
}

#[test]
fn a_build_that_is_not_complete_is_refused_with_the_next_step() {
    let w = World::ready("incomplete");
    let good = package("0.0.1");
    let release = finished("0.0.1", &good);
    let refused = |parts: &[&str]| w.stays(&APPROVE, 1, parts);
    let with = |change: &dyn Fn(&mut Value)| {
        let mut changed = release.clone();
        change(&mut changed);
        w.answer(RELEASED, &changed.to_string());
    };
    let api = |path: &str| {
        let file = path.replace(['/', '?', '=', '&'], "_");
        w.root.join("github/api").join(file)
    };

    // No release yet: not started, running, failed, or a draft.
    fs::remove_file(api(RELEASED)).unwrap();
    fs::remove_file(api(RUNS)).unwrap();
    refused(&["no build has started", "gh workflow run"]);
    w.answer(RUNS, &run("in_progress", ""));
    refused(&["still building", "actions/runs/7"]);
    w.answer(RUNS, &run("completed", "failure"));
    refused(&["(failure)", "gh run rerun 7", "release patch"]);
    let drafts = "repos/ada/clock/releases?per_page=30";
    w.answer(drafts, r#"[{"tag_name":"v0.0.1","draft":true}]"#);
    refused(&["still a draft", "--draft=false"]);

    // A release is there, but not a finished one.
    w.answer(RELEASED, &release.to_string());
    refused(&["newest build did not succeed (failure)"]);
    w.answer(RUNS, &run("queued", ""));
    refused(&["still building"]);
    w.answer(RUNS, &run("completed", "success"));
    with(&|r| r["draft"] = true.into());
    refused(&["still a draft"]);
    with(&|r| r["prerelease"] = true.into());
    refused(&["pre-release"]);
    with(&|r| r["assets"] = json!([]));
    refused(&["without a package"]);
    with(&|r| r["assets"][0]["state"] = "starter".into());
    refused(&["without a package"]);
    with(&|r| r["assets"][0]["size"] = 100_000_001.into());
    refused(&["at most 100000000"]);

    // The file is not what GitHub says, or not this version.
    let asset = w.root.join("github/assets/1");
    w.answer(RELEASED, &release.to_string());
    fs::write(&asset, package("0.0.9")).unwrap();
    refused(&["not the file that GitHub describes"]);
    w.answer(RELEASED, &finished("0.0.1", &package("0.0.9")).to_string());
    refused(&["holds com.example.clock 0.0.9"]);
    fs::write(&asset, "not a package").unwrap();
    w.answer(RELEASED, &finished("0.0.1", b"not a package").to_string());
    refused(&["cannot be used"]);
    fs::write(&asset, &good).unwrap();
    w.answer(RELEASED, &release.to_string());

    // Nobody signed that it was built from this commit.
    let evidence = w.root.join("github/evidence");
    let commit = fs::read_to_string(&evidence).unwrap();
    fs::write(&evidence, "0".repeat(40)).unwrap();
    refused(&["no confirmed evidence", "no attestations found"]);
    fs::write(&evidence, commit).unwrap();

    // The version here was never released.
    w.write(
        "Cargo.toml",
        &w.read("Cargo.toml").replace("0.0.1", "0.0.2"),
    );
    let next = ["--approve-submission", "0.0.2"];
    w.stays(&next, 1, &["v0.0.2", "not released", "release current"]);
    assert_eq!(w.pulls(), 0);
}

#[test]
fn an_approval_does_not_hold_for_a_package_that_changed_since_the_preview() {
    let w = World::ready("changed");
    let then = w.root.join("github/then");
    fs::create_dir_all(&then).unwrap();
    let mut other = finished("0.0.1", &package("0.0.1"));
    other["assets"][0]["id"] = 9.into();
    fs::write(then.join(RELEASED.replace('/', "_")), other.to_string()).unwrap();
    w.stays(
        &APPROVE,
        1,
        &["changed after the preview", "nothing was done"],
    );
    assert_eq!(w.pulls(), 0);
}

#[test]
fn only_the_released_commit_counts_and_its_listing_must_fit() {
    let w = World::ready("dirty");
    w.write(
        "marketplace/listing.json",
        &listing("Not released.", &[LINUX, MAC]),
    );
    w.write("draft.txt", "x");
    let ran = w.publish(&APPROVE);
    ran.says(
        0,
        &["not committed", "differs from the released one", "/pull/1"],
    );
    assert_eq!(w.record("0.0.1")["summary"], "A clock.");

    let targets = [LINUX];
    w.write("marketplace/listing.json", &listing("A clock.", &targets));
    w.release_version("0.0.2");
    let args = ["--approve-submission", "0.0.2"];
    w.stays(
        &args,
        1,
        &["different systems", "Listing:  x86_64-unknown-linux-gnu\n"],
    );
    w.write("marketplace/listing.json", &listing("", &[LINUX, MAC]));
    w.release_version("0.0.3");
    let args = ["--approve-submission", "0.0.3"];
    w.stays(
        &args,
        1,
        &["summary", "cannot change any more", "release patch"],
    );
    fs::remove_dir_all(w.project.join("marketplace")).unwrap();
    w.release_version("0.0.4");
    let args = ["--approve-submission", "0.0.4"];
    w.stays(&args, 1, &["marketplace init", "release patch"]);
}

/// The code block after a comment in a page of the SDK book. Nothing when the
/// Deckly repository is not around this crate.
fn from_the_book(page: &str, comment: &str) -> Option<Value> {
    let crate_dir = std::env::var_os("CARGO_MANIFEST_DIR")
        .map(PathBuf::from)
        .unwrap_or_else(|| env!("CARGO_MANIFEST_DIR").into());
    let book = crate_dir.ancestors().nth(2)?.join("docs/sdk");
    if !book.join("SUMMARY.md").is_file() {
        return None;
    }
    let text = fs::read_to_string(book.join(page)).unwrap();
    let block = text.split(comment).nth(1).unwrap();
    let block = block.split("```json").nth(1).unwrap();
    Some(serde_json::from_str(block.split("```").next().unwrap()).unwrap())
}

/// Every field name in a JSON value, with the fields it is in.
fn fields(value: &Value, at: &str, found: &mut std::collections::BTreeSet<String>) {
    match value {
        Value::Object(map) => {
            for (key, value) in map {
                let at = format!("{at}/{key}");
                fields(value, &at, found);
                found.insert(at);
            }
        }
        Value::Array(list) => list.iter().for_each(|v| fields(v, at, found)),
        _ => {}
    }
}

/// The listing that the book shows passes, and the record that it tells
/// people to write by hand is the one this tool makes from it.
#[test]
fn the_examples_in_the_book_are_what_is_submitted() {
    let Some(shown) = from_the_book("publish/listing.md", "<!-- listing:") else {
        return;
    };
    let w = World::ready("book");
    w.write("marketplace/listing.json", &shown.to_string());
    fs::write(w.project.join("marketplace/media/keys.png"), png(3)).unwrap();
    w.release_version("0.0.2");
    let targets = [LINUX, MAC, "x86_64-pc-windows-msvc"];
    let bytes = package_for("0.0.2", &targets);
    fs::write(w.root.join("github/assets/2"), &bytes).unwrap();
    w.answer(
        &RELEASED.replace("0.0.1", "0.0.2"),
        &finished("0.0.2", &bytes).to_string(),
    );
    w.publish(&["--approve-submission", "0.0.2"])
        .says(0, &["Submitted com.example.clock 0.0.2"]);

    let made = w.record("0.0.2");
    let by_hand = from_the_book("publish/submit.md", "<!-- record:").unwrap();
    let all = |value: &Value| {
        let mut found = std::collections::BTreeSet::new();
        fields(value, "", &mut found);
        found
    };
    assert_eq!(all(&by_hand), all(&made));
    for (key, value) in by_hand.as_object().unwrap() {
        // These hold the facts of one release.
        if !["version", "source", "packages", "media"].contains(&key.as_str()) {
            assert_eq!(value, &made[key], "{key}");
        }
    }
    assert_eq!(
        by_hand["packages"][0]["targets"],
        shown["packages"][0]["targets"]
    );

    let file = format!("{BRANCH}:plugins/{ID}/plugin.json");
    let made: Value = serde_json::from_str(&w.at("ada/marketplace", &["show", &file])).unwrap();
    let by_hand = from_the_book("publish/submit.md", "`plugins/<plugin id>/plugin.json`").unwrap();
    assert_eq!(all(&by_hand), all(&made));
    assert_eq!(by_hand["badge"], made["badge"]);
}

#[test]
fn an_interruption_after_each_step_is_continued() {
    let w = World::ready("interrupted");
    let registry = w.at("deckly-app/marketplace", &["for-each-ref"]);
    // GitHub does not make the fork.
    fault(&w, "refuse-fork");
    w.stays(
        &APPROVE,
        1,
        &["HTTP 502", "Nothing was submitted", "publish` again"],
    );
    assert!(!w.remote("ada/marketplace").exists());
    // It makes it, but its answer is lost; then the push is refused.
    fault(&w, "lose-fork");
    let template = w.root.join("template");
    let refuse = hook(&template, "pre-receive", "echo no room >&2; exit 1");
    let config = w.root.join("gitconfig");
    let settings = fs::read_to_string(&config).unwrap();
    let folder = template.to_str().unwrap().replace('\\', "/");
    fs::write(
        &config,
        format!("{settings}[init]\n\ttemplateDir = {folder}\n"),
    )
    .unwrap();
    w.publish(&APPROVE)
        .says(1, &["no room", "Nothing was submitted", "publish` again"]);
    fs::write(&config, settings).unwrap();
    fs::remove_file(refuse).unwrap();
    fs::remove_file(w.remote("ada/marketplace").join("hooks/pre-receive")).unwrap();
    let heads = w.at(
        "ada/marketplace",
        &["for-each-ref", "--format=%(refname:short)"],
    );
    assert_eq!(heads, "main");
    // The branch arrives, but no pull request.
    w.stays(
        &[],
        1,
        &["your fork ada/marketplace", "opens a new pull request"],
    );
    fault(&w, "refuse-pull");
    w.publish(&APPROVE).says(
        1,
        &["HTTP 502", "there is no pull request", "publish` again"],
    );
    assert_eq!(w.pulls(), 0);
    let pushed = w.at("ada/marketplace", &["rev-parse", BRANCH]);
    // The pull request is opened, but the answer is lost.
    fault(&w, "lose-pull");
    w.publish(&APPROVE).says(0, &["Submitted", "/pull/1"]);
    assert_eq!(w.at("ada/marketplace", &["rev-parse", BRANCH]), pushed);
    w.stays(&APPROVE, 0, &["submitted already", "/pull/1"]);
    assert_eq!(w.pulls(), 1);
    assert_eq!(w.at("deckly-app/marketplace", &["for-each-ref"]), registry);
}

#[test]
fn a_closed_pull_request_is_named_and_a_new_one_opened() {
    let w = World::ready("closed");
    w.publish(&APPROVE).says(0, &["/pull/1"]);
    let pull = w.root.join("github/pulls/1");
    let closed = fs::read_to_string(&pull).unwrap().replace("open", "closed");
    fs::write(&pull, closed).unwrap();
    let parts = [
        "was closed without publishing it",
        "/pull/1",
        "opens a new pull request",
    ];
    w.stays(&[], 1, &parts);
    let pushed = w.at("ada/marketplace", &["rev-parse", BRANCH]);
    w.publish(&APPROVE).says(0, &["Submitted", "/pull/2"]);
    assert_eq!(w.at("ada/marketplace", &["rev-parse", BRANCH]), pushed);
}

/// Opens a pull request of somebody else for the same plugin.
fn pull_of(w: &World, who: &str, number: u32) {
    let fork = w.remote(&format!("{who}/marketplace"));
    fs::create_dir_all(fork.parent().unwrap()).unwrap();
    let args = [
        "clone",
        "-q",
        "--bare",
        "deckly-app/marketplace.git",
        fork.to_str().unwrap(),
    ];
    let out = w.git_in(&w.root.join("github/remotes"), &args);
    assert!(out.status.success(), "{out:?}");
    let work = w.root.join(who);
    let steps: [&[&str]; 3] = [
        &["add", "-A"],
        &["commit", "-q", "-m", "Mine"],
        &["push", "-q", fork.to_str().unwrap(), "HEAD:refs/heads/idea"],
    ];
    let out = w.git_in(&w.root, &["clone", "-q", fork.to_str().unwrap(), who]);
    assert!(out.status.success(), "{out:?}");
    let file = work.join(format!("plugins/{ID}/releases/0.0.1.json"));
    fs::create_dir_all(file.parent().unwrap()).unwrap();
    fs::write(file, "{}").unwrap();
    for args in steps {
        assert!(w.git_in(&work, args).status.success(), "{args:?}");
    }
    let pulls = w.root.join("github/pulls");
    fs::create_dir_all(&pulls).unwrap();
    let text = format!("open\n{who}\n{who}/marketplace\nidea\n");
    fs::write(pulls.join(number.to_string()), text).unwrap();
}

#[test]
fn a_pull_request_of_somebody_else_is_reported_and_never_touched() {
    let w = World::ready("strangers");
    pull_of(&w, "mallory", 1);
    let theirs = w.at("mallory/marketplace", &["for-each-ref"]);
    let note = "mallory also has an open pull request for com.example.clock";
    w.publish(&APPROVE).says(0, &[note, "/pull/2"]);
    assert_eq!(w.at("mallory/marketplace", &["for-each-ref"]), theirs);

    // The registry takes the older one of a confirmed publisher.
    let w = World::ready("colleague");
    pull_of(&w, "grace", 1);
    w.stays(
        &APPROVE,
        1,
        &["grace has submitted com.example.clock already", "/pull/1"],
    );
}

#[test]
fn other_work_on_the_branch_is_not_written_over() {
    let w = World::ready("foreign");
    fault(&w, "refuse-pull");
    w.publish(&APPROVE).says(1, &["there is no pull request"]);
    let work = w.root.join("work");
    let fork = w.remote("ada/marketplace");
    let out = w.git_in(
        &w.root,
        &["clone", "-q", "-b", BRANCH, fork.to_str().unwrap(), "work"],
    );
    assert!(out.status.success(), "{out:?}");
    fs::write(work.join("README.md"), "My notes.\n").unwrap();
    for args in [
        &["commit", "-qam", "Notes"][..],
        &["push", "-q", "origin", BRANCH],
    ] {
        assert!(w.git_in(&work, args).status.success(), "{args:?}");
    }
    w.stays(
        &APPROVE,
        1,
        &["not a submission of com.example.clock", "README.md"],
    );
}

#[test]
fn a_publisher_that_is_not_confirmed_learns_what_to_send() {
    let w = World::ready("publisher");
    w.registry(&[("policy.json", &policy(json!({"grace": {"account": 300}})))]);
    let parts = [
        "This publisher is new to the Marketplace",
        "https://github.com/deckly-app/marketplace/issues/new",
        "Publisher ID    ada",
        "GitHub account  ada, number 200",
        "First plugin    com.example.clock, https://github.com/ada/clock",
    ];
    w.stays(&APPROVE, 1, &parts);
    w.stays(&["--dry-run"], 0, &parts);
    // Somebody else's login, for a publisher that is confirmed.
    w.registry(&[("policy.json", &policy(json!({"ada": {"account": 200}})))]);
    fs::write(w.root.join("github/login"), "mallory\n").unwrap();
    w.stays(
        &APPROVE,
        1,
        &["mallory may not submit for the publisher ada", "number 999"],
    );
}

#[test]
fn without_a_registry_or_a_login_nothing_happens() {
    let w = World::ready("closed-registry");
    fs::remove_file(w.root.join("github/login")).unwrap();
    w.stays(&APPROVE, 1, &["gh auth login"]);
    fs::write(w.root.join("github/login"), "ada\n").unwrap();
    // The repository is there, but not the registry in it.
    let refuse = ["does not accept submissions yet", "Nothing was changed"];
    let work: &Path = &w.root.join("registry");
    fs::remove_file(work.join("policy.json")).unwrap();
    w.registry(&[]);
    w.stays(&APPROVE, 1, &refuse);
    fs::remove_dir_all(w.remote("deckly-app/marketplace")).unwrap();
    w.publish(&APPROVE).says(1, &refuse);
    w.publish(&["--dry-run"]).says(1, &refuse);
    assert!(!w.calls().iter().any(|c| c.contains("POST")));
}

#[cfg(target_os = "linux")]
#[test]
fn cancelling_the_question_changes_nothing() {
    let w = World::ready("cancel");
    let before = w.state();
    let question = "Submit 0.0.1?";
    for (code, answer) in [(0, "\r"), (0, "n"), (1, "\u{3}"), (1, "\u{1b}")] {
        let Some(ran) = in_terminal(&w, "publish", &[(question, answer)]) else {
            return;
        };
        assert_eq!(ran.code, Some(code), "{answer:?}:\n{}", ran.text);
        assert_eq!(w.state(), before, "{answer:?} changed something");
    }
    let ran = in_terminal(&w, "publish", &[(question, "y")]).unwrap();
    assert_eq!(ran.code, Some(0), "{}", ran.text);
    assert_eq!(w.pulls(), 1);
}
