//! A whole plugin author's start, without a terminal: `create --yes`
//! against the SDK in this repository, then the new project's own tests,
//! `build`, `validate` (with the smoke start), `pack` and `link`. Deckly's
//! settings folder is a throwaway one; the user's is never touched.

#![allow(clippy::unwrap_used)]

use std::path::{Path, PathBuf};
use std::process::{Command, Output};

const CLI: &str = env!("CARGO_BIN_EXE_deckly-cli");

/// The repository root, which holds crates/deckly-sdk.
///
/// Read at run time: the path built in by `env!` is not rebuilt when it
/// changes, so a test built in another checkout that shares the target folder
/// would point there.
fn repository() -> PathBuf {
    std::env::var_os("CARGO_MANIFEST_DIR")
        .map(PathBuf::from)
        .unwrap_or_else(|| env!("CARGO_MANIFEST_DIR").into())
        .ancestors()
        .nth(2)
        .unwrap()
        .to_owned()
}

fn folder(name: &str) -> PathBuf {
    let dir = Path::new(env!("CARGO_TARGET_TMPDIR")).join(name);
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();
    dir
}

/// Runs a command with the throwaway settings folder and a build folder
/// shared by these tests, and fails with its output when it fails.
fn run(command: &mut Command, config: &Path) -> Output {
    let target = Path::new(env!("CARGO_TARGET_TMPDIR")).join("create-target");
    let output = command
        .env("DECKLY_CONFIG_DIR", config)
        .env("CARGO_TARGET_DIR", &target)
        .env_remove("DECKLY_SDK_PATH")
        .env_remove("DECKLY_SDK_GIT")
        .output()
        .unwrap();
    assert!(
        output.status.success(),
        "{command:?} failed:\n{}\n{}",
        String::from_utf8_lossy(&output.stdout),
        String::from_utf8_lossy(&output.stderr)
    );
    output
}

fn cli(dir: &Path, args: &[&str]) -> Command {
    let mut c = Command::new(CLI);
    c.args(args).current_dir(dir);
    c
}

#[test]
fn create_yes_makes_a_project_that_tests_builds_validates_and_packs() {
    let root = folder("create-counter");
    let config = root.join("config");
    let sdk = repository();
    run(
        &mut cli(
            &root,
            &[
                "create",
                "Test Counter",
                "--yes",
                "--author",
                "Deckly Tests",
                "--no-git",
                "--sdk-path",
                sdk.to_str().unwrap(),
            ],
        ),
        &config,
    );
    let project = root.join("test-counter");
    for file in [
        "Cargo.toml",
        "src/main.rs",
        "assets/plugin.svg",
        "assets/counter.svg",
        "README.md",
        "docs/development.md",
        "LICENSE",
        ".gitignore",
        "AGENTS.md",
        "CLAUDE.md",
        ".github/workflows/check.yml",
        ".github/workflows/release.yml",
    ] {
        assert!(project.join(file).is_file(), "{file} is missing");
    }
    let cargo_toml = std::fs::read_to_string(project.join("Cargo.toml")).unwrap();
    assert!(
        cargo_toml.contains("deckly-sdk = { path = "),
        "{cargo_toml}"
    );

    // create built and linked it already.
    let id = "com.deckly-tests.test-counter";
    let links = std::fs::read_to_string(config.join("dev-plugins.json")).unwrap();
    assert!(links.contains(id), "{links}");

    let cargo = std::env::var_os("CARGO").unwrap_or_else(|| "cargo".into());
    let tests = run(
        Command::new(&cargo).arg("test").current_dir(&project),
        &config,
    );
    let text = String::from_utf8_lossy(&tests.stdout);
    assert!(
        text.contains("counts_presses_and_saves_the_count ... ok"),
        "{text}"
    );
    // What check.yml and AGENTS.md ask for passes on a new project.
    run(
        Command::new(&cargo)
            .args(["fmt", "--all", "--check"])
            .current_dir(&project),
        &config,
    );
    run(
        Command::new(&cargo)
            .args(["clippy", "--all-targets", "--", "-D", "warnings"])
            .current_dir(&project),
        &config,
    );

    run(&mut cli(&project.join("src"), &["build"]), &config);
    let validated = run(&mut cli(&project, &["validate"]), &config);
    let text = String::from_utf8_lossy(&validated.stdout);
    assert!(text.contains("answered hello"), "{text}");

    let packed = root.join("out").join("test-counter.decklyPlugin");
    run(
        &mut cli(&project, &["pack", "-o", packed.to_str().unwrap()]),
        &config,
    );
    let bytes = std::fs::read(&packed).unwrap();
    // A zip file whose entries sit in the plugin id's folder.
    assert!(bytes.starts_with(b"PK"));
    let needle = format!("{id}/deckly-plugin.json");
    assert!(bytes.windows(needle.len()).any(|w| w == needle.as_bytes()));

    run(&mut cli(&project, &["unlink"]), &config);
    let links = std::fs::read_to_string(config.join("dev-plugins.json")).unwrap();
    assert!(!links.contains(id), "{links}");
    let _ = std::fs::remove_dir_all(&root);
}

fn marketplace_project(name: &str) -> (PathBuf, PathBuf) {
    let root = folder(name);
    let config = root.join("config");
    run(
        &mut cli(
            &root,
            &[
                "create",
                name,
                "--author",
                "Test Author",
                "--yes",
                "--no-git",
                "--no-build",
                "--no-link",
                "--sdk-path",
                repository().to_str().unwrap(),
            ],
        ),
        &config,
    );
    let project = root.join(name);
    (project, config)
}

#[test]
fn marketplace_init_is_optional_and_preserves_local_work() {
    let (project, config) = marketplace_project("marketplace-init");
    let listing = project.join("marketplace/listing.json");
    assert!(!listing.exists());
    let init = || run(&mut cli(&project, &["marketplace", "init"]), &config);
    init();
    let draft: serde_json::Value =
        serde_json::from_slice(&std::fs::read(&listing).unwrap()).unwrap();
    assert_eq!(draft["media"]["icon"]["file"], "icon.png");
    assert_eq!(draft["media"]["icon"]["redistributable"], false);
    let dir = project.join("marketplace");
    let leftovers = [
        ".deckly-listing-a1B2c3D4e5F6.tmp",
        ".deckly-listing-123456789012.tmp",
    ];
    let unrelated = [
        ".tmpABC123",
        ".deckly-listing-123.tmp",
        ".deckly-listing-12345678901_.tmp",
        ".deckly-listing-123456789012.tmp.bak",
    ];
    for name in leftovers.into_iter().chain(unrelated) {
        std::fs::write(dir.join(name), "keep").unwrap();
    }
    let edited = draft.to_string();
    std::fs::write(&listing, &edited).unwrap();
    let retry = init();
    let warnings = String::from_utf8_lossy(&retry.stderr);
    for name in leftovers {
        assert!(
            warnings.contains(name) && warnings.contains("can be deleted"),
            "{warnings}"
        );
        assert_eq!(std::fs::read_to_string(dir.join(name)).unwrap(), "keep");
    }
    for name in unrelated {
        assert!(!warnings.contains(name), "{warnings}");
    }
    assert_eq!(std::fs::read_to_string(&listing).unwrap(), edited);
    std::fs::write(&listing, "unfinished").unwrap();
    let media = project.join("marketplace/media");
    std::fs::remove_dir(&media).unwrap();
    let retry = cli(&project, &["marketplace", "init"])
        .env("DECKLY_CONFIG_DIR", &config)
        .output()
        .unwrap();
    assert_eq!(retry.status.code(), Some(1));
    assert!(String::from_utf8_lossy(&retry.stderr).contains("listing.json"));
    assert!(!media.exists());
    assert_eq!(std::fs::read_to_string(&listing).unwrap(), "unfinished");
    assert!(!config.exists());
}

fn preflight(project: &Path, config: &Path, code: i32) -> String {
    let output = cli(project, &["validate", "--marketplace", "--no-start"])
        .env("DECKLY_CONFIG_DIR", config)
        .env(
            "CARGO_TARGET_DIR",
            Path::new(env!("CARGO_TARGET_TMPDIR")).join("create-target"),
        )
        .output()
        .unwrap();
    let report = format!(
        "{}{}",
        String::from_utf8_lossy(&output.stdout),
        String::from_utf8_lossy(&output.stderr)
    );
    assert_eq!(output.status.code(), Some(code), "{report}");
    report
}

#[test]
fn marketplace_distinguishes_local_errors_from_release_checks() {
    let (project, config) = marketplace_project("marketplace-errors");
    assert!(preflight(&project, &config, 1).contains("marketplace init"));
    run(&mut cli(&project, &["marketplace", "init"]), &config);
    let report = preflight(&project, &config, 1);
    for expected in [
        "error: summary",
        "categories",
        "support_url",
        "deckly.min",
        "targets",
        "requires a published release",
    ] {
        assert!(report.contains(expected), "{report}");
    }
    let file = project.join("marketplace/listing.json");
    std::fs::write(&file, r#"{"summmary":"typo"}"#).unwrap();
    assert!(preflight(&project, &config, 1).contains("unknown field"));
    let mut draft = listing();
    draft["categories"] = serde_json::json!(["one", "two", "three", "four"]);
    std::fs::write(&file, draft.to_string()).unwrap();
    let report = preflight(&project, &config, 1);
    assert!(
        report.contains("categories") && report.contains("at most 3"),
        "{report}"
    );
    std::fs::write(&file, vec![b' '; 262145]).unwrap();
    assert!(preflight(&project, &config, 1).contains("262144"));
    run(&mut cli(&project, &["validate"]), &config);
}

fn listing() -> serde_json::Value {
    let host = deckly_plugin_protocol::current_target();
    let mut target = serde_json::json!({"target": host});
    if cfg!(target_os = "linux") {
        target["sessions"] = serde_json::json!(["x11", "wayland"]);
    }
    serde_json::json!({
        "summary":"Shows the time", "description":"A clock.", "categories":["information"], "tags":[],
        "deckly":{"min":"0.0.4"},"changelog":"","paid_services":[],"access":[],
        "support_url":"https://example.org/help",
        "packages":[{"targets":[target]}],
        "media":{"icon":{"file":"icon.png","redistributable":true},
            "screenshots":[{"file":"icon.png","redistributable":true}]}
    })
}

#[test]
fn marketplace_checks_package_targets_across_packages() {
    let (project, config) = marketplace_project("marketplace-targets");
    run(&mut cli(&project, &["marketplace", "init"]), &config);
    let mut draft = listing();
    draft["packages"] = serde_json::json!([
        {"targets":[{"target":"x86_64-unknown-linux-gnu"},{"target":"aarch64-apple-darwin","sessions":["x11"]}]},
        {"targets":[{"target":"x86_64-unknown-linux-gnu","sessions":["wayland","wayland"]},{"target":"imaginary-linux"},{"target":"aarch64-unknown-linux-gnu","sessions":["other"]}]}
    ]);
    std::fs::write(project.join("marketplace/listing.json"), draft.to_string()).unwrap();
    let report = preflight(&project, &config, 1);
    for expected in [
        "unknown target",
        "duplicate target",
        "Linux requires",
        "only Linux",
        "duplicate session",
        "x11 or wayland",
    ] {
        assert!(report.contains(expected), "{report}");
    }
}

#[test]
fn marketplace_checks_media_before_reporting_local_success() {
    let (project, config) = marketplace_project("marketplace-media");
    run(&mut cli(&project, &["marketplace", "init"]), &config);
    let dir = project.join("marketplace");
    let file = dir.join("listing.json");
    let icon = dir.join("media/icon.png");
    let mut draft = listing();
    draft["media"]["screenshots"] =
        serde_json::json!([{"file":"../outside.png","redistributable":false}]);
    draft["media"]["banner"] = serde_json::json!({"file":"missing.png","redistributable":true});
    std::fs::write(&file, draft.to_string()).unwrap();
    std::fs::write(&icon, vec![0; 512001]).unwrap();
    let report = preflight(&project, &config, 1);
    for expected in ["512000", "plain PNG", "redistributable", "missing.png"] {
        assert!(report.contains(expected), "{report}");
    }
    std::fs::write(&file, listing().to_string()).unwrap();
    let png = |width| {
        let mut bytes = Vec::new();
        let mut writer = png::Encoder::new(&mut bytes, width, 1)
            .write_header()
            .unwrap();
        writer.write_image_data(&vec![0; width as usize]).unwrap();
        writer.finish().unwrap();
        bytes
    };
    std::fs::write(&icon, png(4097)).unwrap();
    assert!(preflight(&project, &config, 1).contains("4096"));
    let mut bytes = png(1);
    std::fs::write(&icon, &bytes).unwrap();
    let report = preflight(&project, &config, 0);
    for expected in [
        "requires a published release",
        "Local Marketplace checks passed",
    ] {
        assert!(report.contains(expected), "{report}");
    }
    let mut unseen = listing();
    unseen["media"]["screenshots"] = serde_json::json!([]);
    std::fs::write(&file, unseen.to_string()).unwrap();
    let report = preflight(&project, &config, 1);
    assert!(report.contains("deckly-cli screenshot"), "{report}");
    let mut foreign = listing();
    let host = deckly_plugin_protocol::current_target();
    let other = if host == "aarch64-apple-darwin" {
        "x86_64-apple-darwin"
    } else {
        "aarch64-apple-darwin"
    };
    foreign["packages"] = serde_json::json!([{"targets":[{"target":other}]}]);
    std::fs::write(&file, foreign.to_string()).unwrap();
    let report = preflight(&project, &config, 0);
    assert!(
        report.contains("requires a published release") && report.contains("target coverage"),
        "{report}"
    );
    std::fs::write(&file, listing().to_string()).unwrap();
    bytes.truncate(33);
    std::fs::write(&icon, bytes).unwrap();
    assert!(preflight(&project, &config, 1).contains("invalid PNG"));
    #[cfg(unix)]
    {
        std::fs::remove_file(&icon).unwrap();
        std::os::unix::fs::symlink(project.join("Cargo.toml"), &icon).unwrap();
        assert!(preflight(&project, &config, 1).contains("regular file"));
    }
}

#[test]
fn marketplace_uses_the_built_manifest_not_cargo_defaults() {
    let (project, config) = marketplace_project("marketplace-manifest");
    run(&mut cli(&project, &["marketplace", "init"]), &config);
    std::fs::write(
        project.join("src/main.rs"),
        r#"
fn main() {
    deckly_sdk::Plugin::new("org.example.empty", "Empty")
        .version("1.0.0-beta.1")
        .run_or_exit()
}
"#,
    )
    .unwrap();
    let report = preflight(&project, &config, 1);
    for expected in [
        "manifest license",
        "manifest author",
        "manifest version",
        "at least one action",
    ] {
        assert!(report.contains(expected), "{report}");
    }
}

#[test]
fn marketplace_only_initializes_on_an_explicit_local_request() {
    let (project, config) = marketplace_project("marketplace-opt-in");
    for args in [
        &["marketplace"][..],
        &["marketplace", "publish"],
        &["marketplace", "init", "--release"],
    ] {
        let output = cli(&project, args)
            .env("DECKLY_CONFIG_DIR", &config)
            .output()
            .unwrap();
        assert_eq!(output.status.code(), Some(2), "{args:?}");
    }
    let dir = project.join("marketplace");
    assert!(!dir.exists());
    #[cfg(unix)]
    {
        std::os::unix::fs::symlink(&project, &dir).unwrap();
        let output = cli(&project, &["marketplace", "init"])
            .env("DECKLY_CONFIG_DIR", &config)
            .output()
            .unwrap();
        assert_eq!(output.status.code(), Some(1));
        assert!(!project.join("listing.json").exists());
        assert!(!project.join("media").exists());
    }
}

#[cfg(target_os = "linux")]
#[test]
fn marketplace_init_short_write_never_installs_a_fragment() {
    let (project, config) = marketplace_project("marketplace-short");
    let result = Command::new("prlimit")
        .args(["--fsize=16", "--", CLI, "marketplace", "init"])
        .env("DECKLY_CONFIG_DIR", &config)
        .current_dir(&project)
        .output();
    if result
        .as_ref()
        .is_err_and(|e| e.kind() == std::io::ErrorKind::NotFound)
    {
        return;
    }
    let output = result.unwrap();
    assert!(!output.status.success());
    let dir = project.join("marketplace");
    let path = dir.join("listing.json");
    assert!(!path.exists());
    let retry = run(&mut cli(&project, &["marketplace", "init"]), &config);
    // SIGXFSZ kills the process before the temporary file can be dropped.
    if std::os::unix::process::ExitStatusExt::signal(&output.status).is_some() {
        let fragment = std::fs::read_dir(&dir)
            .unwrap()
            .flatten()
            .find(|e| e.metadata().unwrap().len() == 16 && e.path().is_file())
            .unwrap();
        assert!(
            String::from_utf8_lossy(&retry.stderr).contains(fragment.file_name().to_str().unwrap())
        );
    } else {
        assert!(
            String::from_utf8_lossy(&output.stderr)
                .contains("cannot create marketplace/listing.json")
        );
    }
    assert_eq!(
        serde_json::from_slice::<serde_json::Value>(&std::fs::read(path).unwrap()).unwrap()["summary"],
        ""
    );
}

#[cfg(unix)]
#[test]
fn marketplace_init_checks_collisions_before_creating_media() {
    let (project, config) = marketplace_project("marketplace-collision");
    let dir = project.join("marketplace");
    std::fs::create_dir(&dir).unwrap();
    std::os::unix::fs::symlink(project.join("Cargo.toml"), dir.join("listing.json")).unwrap();
    let output = cli(&project, &["marketplace", "init"])
        .env("DECKLY_CONFIG_DIR", config)
        .output()
        .unwrap();
    assert_eq!(output.status.code(), Some(1));
    assert!(!dir.join("media").exists());
}

#[cfg(unix)]
#[test]
fn marketplace_workspace_confines_writes_but_allows_a_link_to_the_checkout() {
    let root = folder("marketplace-workspace");
    let workspace = root.join("workspace");
    let outside = root.join("outside");
    std::fs::create_dir(&workspace).unwrap();
    std::fs::create_dir_all(outside.join("src")).unwrap();
    std::fs::write(outside.join("src/main.rs"), "fn main(){}").unwrap();
    std::fs::write(
        outside.join("Cargo.toml"),
        "[package]\nname='member'\nversion='1.0.0'\n",
    )
    .unwrap();
    std::fs::write(
        workspace.join("Cargo.toml"),
        "[workspace]\nmembers=['member']\n",
    )
    .unwrap();
    std::os::unix::fs::symlink(&outside, workspace.join("member")).unwrap();
    let config = root.join("config");
    let args = ["marketplace", "init", "-p", "member"];
    let result = cli(&workspace, &args)
        .env("DECKLY_CONFIG_DIR", &config)
        .output()
        .unwrap();
    assert_eq!(result.status.code(), Some(1));
    assert!(String::from_utf8_lossy(&result.stderr).contains("outside"));
    assert!(!outside.join("marketplace").exists());
    std::fs::remove_file(workspace.join("member")).unwrap();
    std::fs::rename(outside, workspace.join("member")).unwrap();
    let alias = root.join("alias");
    std::os::unix::fs::symlink(&workspace, &alias).unwrap();
    run(&mut cli(&alias, &args), &config);
    assert!(workspace.join("member/marketplace/listing.json").is_file());
}

#[test]
fn marketplace_release_budget_includes_manifest_actions() {
    let (project, config) = marketplace_project("marketplace-budget");
    run(&mut cli(&project, &["marketplace", "init"]), &config);
    // Four UTF-8 bytes per character: individual fields fit their character
    // limits, but the listing and the manifest actions together do not.
    let actions: Vec<_> = (0..256)
        .map(|i| {
            serde_json::json!({
                "id":format!("org.example.large.action{i}"), "name":"\u{10000}".repeat(200)
            })
        })
        .collect();
    let target = deckly_plugin_protocol::current_target();
    let manifest = serde_json::json!({
        "id":"org.example.large", "name":"Large", "author":"Test", "license":"MIT",
        "version":"1.0.0", "protocol":1, "programs":{target:"bin/large"}, "actions":actions
    });
    std::fs::write(
        project.join("src/main.rs"),
        format!(
            r#"fn main() {{ println!("{{}}", {:?}); }}"#,
            manifest.to_string()
        ),
    )
    .unwrap();
    let mut draft = listing();
    draft["access"] = serde_json::json!(vec![
        serde_json::json!({"what":"\u{10000}".repeat(500),"why":"\u{10000}".repeat(500)});
        16
    ]);
    std::fs::write(project.join("marketplace/listing.json"), draft.to_string()).unwrap();
    std::fs::write(project.join("marketplace/media/icon.png"), png_stream(2, 0)).unwrap();
    let report = preflight(&project, &config, 1);
    assert!(
        report.contains("release record") && report.contains("262144"),
        "{report}"
    );
}

fn png_stream(len: usize, truncate: usize) -> Vec<u8> {
    png_with_padding(len, truncate, &[])
}

fn png_with_padding(len: usize, truncate: usize, padding: &[u8]) -> Vec<u8> {
    use std::io::Write;
    let mut encoder = flate2::write::ZlibEncoder::new(Vec::new(), flate2::Compression::fast());
    encoder.write_all(&vec![0; len]).unwrap();
    let mut data = encoder.finish().unwrap();
    data.truncate(data.len() - truncate);
    let mut bytes = Vec::new();
    let mut writer = png::Encoder::new(&mut bytes, 1, 1).write_header().unwrap();
    let (first, last) = data.split_at(5);
    writer.write_chunk(png::chunk::IDAT, first).unwrap();
    writer
        .write_chunk(png::chunk::IDAT, &[last, padding].concat())
        .unwrap();
    writer.finish().unwrap();
    bytes
}

#[test]
fn marketplace_png_requires_complete_zlib_and_exact_filtered_size() {
    let (project, config) = marketplace_project("marketplace-png");
    run(&mut cli(&project, &["marketplace", "init"]), &config);
    std::fs::write(
        project.join("marketplace/listing.json"),
        listing().to_string(),
    )
    .unwrap();
    let file = project.join("marketplace/media/icon.png");
    std::fs::write(&file, png_stream(2, 0)).unwrap();
    preflight(&project, &config, 0);
    std::fs::write(&file, png_with_padding(2, 0, &[0; 16])).unwrap();
    preflight(&project, &config, 0);
    for bytes in [png_stream(2, 4), png_stream(1024 * 1024, 0)] {
        std::fs::write(&file, bytes).unwrap();
        assert!(preflight(&project, &config, 1).contains("invalid PNG"));
    }
}

#[test]
fn marketplace_png_names_are_portable_and_case_exact() {
    let (project, config) = marketplace_project("marketplace-names");
    run(&mut cli(&project, &["marketplace", "init"]), &config);
    let dir = project.join("marketplace");
    let mut draft = listing();
    std::fs::write(dir.join("media/icon.png"), png_stream(2, 0)).unwrap();
    for name in [
        "CON.png",
        "prn.image.png",
        "Lpt9.png",
        "com1.png",
        "Icon.png",
    ] {
        #[cfg(target_os = "linux")]
        if name != "Icon.png" {
            std::fs::write(dir.join("media").join(name), png_stream(2, 0)).unwrap();
        }
        draft["media"]["icon"]["file"] = serde_json::json!(name);
        std::fs::write(dir.join("listing.json"), draft.to_string()).unwrap();
        let report = preflight(&project, &config, 1);
        let reason = if name == "Icon.png" {
            "exact spelling"
        } else {
            "reserved"
        };
        assert!(report.contains(reason), "{name}: {report}");
    }
}

#[test]
fn marketplace_support_url_requires_a_host() {
    let (project, config) = marketplace_project("marketplace-url");
    run(&mut cli(&project, &["marketplace", "init"]), &config);
    let mut draft = listing();
    for address in [
        "https://?",
        "https://#help",
        "https://:443/path",
        "https://user@",
        "https://example.org:bogus",
        "https:///example.org",
    ] {
        draft["support_url"] = serde_json::json!(address);
        std::fs::write(project.join("marketplace/listing.json"), draft.to_string()).unwrap();
        let report = preflight(&project, &config, 1);
        assert!(report.contains("error: support_url"), "{address}: {report}");
    }
}
#[test]
fn the_minimal_example_passes_its_own_test() {
    let root = folder("create-minimal");
    let config = root.join("config");
    let sdk = repository();
    run(
        &mut cli(
            &root,
            &[
                "new",
                "Tiny",
                "--yes",
                "--author",
                "Deckly Tests",
                "--example",
                "minimal",
                "--license",
                "mit-or-apache-2.0",
                "--no-git",
                "--no-ci",
                "--no-build",
                "--no-link",
                "--sdk-path",
                sdk.to_str().unwrap(),
            ],
        ),
        &config,
    );
    let project = root.join("tiny");
    assert!(project.join("LICENSE-MIT").is_file());
    assert!(project.join("LICENSE-APACHE").is_file());
    assert!(project.join("AGENTS.md").is_file());
    assert!(project.join("CLAUDE.md").is_file());
    assert!(!project.join(".github").exists());
    // --no-link: nothing was written into Deckly's folder.
    assert!(!config.exists());
    let cargo = std::env::var_os("CARGO").unwrap_or_else(|| "cargo".into());
    let tests = run(
        Command::new(&cargo).arg("test").current_dir(&project),
        &config,
    );
    assert!(String::from_utf8_lossy(&tests.stdout).contains("a_press_shows_ok ... ok"));
    run(&mut cli(&project, &["validate"]), &config);
    let _ = std::fs::remove_dir_all(&root);
}

#[test]
fn without_a_terminal_or_yes_it_lists_the_missing_flags() {
    let root = folder("create-missing");
    let output = Command::new(CLI)
        .args(["create", "Clock"])
        .current_dir(&root)
        .output()
        .unwrap();
    assert_eq!(output.status.code(), Some(1));
    let text = String::from_utf8_lossy(&output.stderr);
    assert!(
        text.contains("--author") && text.contains("--yes"),
        "{text}"
    );
    // Nothing was written.
    assert_eq!(std::fs::read_dir(&root).unwrap().count(), 0);
}

/// As in `deckly-cli help | head -1`: the reader is gone before all is said.
#[test]
fn a_reader_that_stops_early_is_no_crash() {
    let mut child = Command::new(CLI)
        .arg("help")
        .stdout(std::process::Stdio::piped())
        .stderr(std::process::Stdio::piped())
        .spawn()
        .unwrap();
    drop(child.stdout.take());
    let output = child.wait_with_output().unwrap();
    let said = String::from_utf8_lossy(&output.stderr);
    assert!(output.status.success() && said.is_empty(), "{said}");
}
