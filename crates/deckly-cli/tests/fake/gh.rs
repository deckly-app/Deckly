//! Stands in for GitHub's `gh` in tests/release.rs, which compiles it with
//! `rustc`. It knows only what `deckly-cli release` may ask, answers from
//! the folder in FAKE_GITHUB, writes down every call, and reaches nothing.
//!
//! ```text
//! calls               one line per call
//! login               the name that is logged in; missing: no login
//! api/<path>          an answer, with `/`, `?`, `=` and `&` as `_`
//! no-create           makes `repo create` fail
//! remotes/<o>/<n>.git the repositories that exist
//! ```

use std::fs;
use std::io::Write;
use std::path::{Path, PathBuf};
use std::process::{Command, exit};

fn main() {
    let root = PathBuf::from(std::env::var_os("FAKE_GITHUB").expect("FAKE_GITHUB"));
    let args: Vec<String> = std::env::args().skip(1).collect();
    let mut calls = fs::OpenOptions::new()
        .create(true)
        .append(true)
        .open(root.join("calls"))
        .unwrap();
    writeln!(calls, "{}", args.join(" ")).unwrap();
    assert_eq!(std::env::var("GH_HOST").as_deref(), Ok("github.com"));
    assert!(std::env::var_os("GH_PROMPT_DISABLED").is_some());

    let Ok(login) = fs::read_to_string(root.join("login")) else {
        eprintln!("To get started with GitHub CLI, please run:  gh auth login");
        exit(4);
    };
    let args: Vec<&str> = args.iter().map(String::as_str).collect();
    match args.as_slice() {
        ["api", "user", "--jq", ".login"] => println!("{}", login.trim()),
        ["api", path] => api(&root, path),
        ["repo", "create", slug, "--public", "--source", source, "--remote", remote] => {
            create(&root, slug, source, remote);
        }
        other => {
            eprintln!("the fake gh does not know {other:?}");
            exit(99);
        }
    }
}

fn api(root: &Path, path: &str) {
    let file = path.replace(['/', '?', '=', '&'], "_");
    if let Ok(answer) = fs::read_to_string(root.join("api").join(file)) {
        println!("{answer}");
        return;
    }
    if let Some(slug) = path.strip_prefix("repos/")
        && slug.matches('/').count() == 1
        && root.join("remotes").join(format!("{slug}.git")).is_dir()
    {
        println!(
            "{{\"full_name\":\"{slug}\",\"private\":false,\"archived\":false,\"fork\":false,\
             \"default_branch\":\"main\",\"permissions\":{{\"push\":true}}}}"
        );
        return;
    }
    println!("{{\"message\":\"Not Found\",\"status\":\"404\"}}");
    eprintln!("gh: Not Found (HTTP 404)");
    exit(1);
}

fn create(root: &Path, slug: &str, source: &str, remote: &str) {
    if root.join("no-create").exists() {
        eprintln!("GraphQL: Repository creation failed (createRepository)");
        exit(1);
    }
    let bare = root.join("remotes").join(format!("{slug}.git"));
    fs::create_dir_all(&bare).unwrap();
    let url = format!("https://github.com/{slug}.git");
    for (dir, args) in [
        (bare.as_path(), &["init", "-q", "--bare", "-b", "main"][..]),
        (Path::new(source), &["remote", "add", remote, &url][..]),
    ] {
        assert!(Command::new("git").args(args).current_dir(dir).status().unwrap().success());
    }
}
