//! Stands in for GitHub's `gh` in tests/release.rs and tests/publish.rs,
//! which compile it with `rustc`. It knows only what `deckly-cli release` and
//! `publish` may ask, answers from the folder in FAKE_GITHUB, writes down
//! every call, and reaches nothing.
//!
//! ```text
//! calls               one line per call
//! login               the name that is logged in; missing: no login
//! api/<path>          an answer, with `/`, `?`, `=` and `&` as `_`
//! then/<path>         what that answer becomes after it was given once
//! assets/<number>     a file attached to a release
//! evidence            the commit that packages are proven to come from
//! pulls/<number>      a pull request: state, author, fork, branch, a line each
//! remotes/<o>/<n>.git the repositories that exist
//! no-create           makes `repo create` fail
//! refuse-<what>       makes the next `fork` or `pull` fail
//! lose-<what>         does it, but the answer does not arrive
//! ```

use std::fs;
use std::io::Write;
use std::path::{Path, PathBuf};
use std::process::{Command, exit};

const REGISTRY: &str = "deckly-app/marketplace";

fn main() {
    let root = PathBuf::from(std::env::var_os("FAKE_GITHUB").expect("FAKE_GITHUB"));
    let args: Vec<String> = std::env::args().skip(1).collect();
    let mut calls = fs::OpenOptions::new()
        .create(true)
        .append(true)
        .open(root.join("calls"))
        .unwrap();
    writeln!(calls, "{}", args.join(" ").replace('\n', " ")).unwrap();
    assert_eq!(std::env::var("GH_HOST").as_deref(), Ok("github.com"));
    assert!(std::env::var_os("GH_PROMPT_DISABLED").is_some());

    let Ok(login) = fs::read_to_string(root.join("login")) else {
        eprintln!("To get started with GitHub CLI, please run:  gh auth login");
        exit(4);
    };
    let login = login.trim();
    let args: Vec<&str> = args.iter().map(String::as_str).collect();
    match args.as_slice() {
        ["api", "user"] => println!("{}", user(login)),
        ["api", path] => api(&root, path),
        ["api", "-H", "Accept: application/octet-stream", path] => {
            let id = path.rsplit('/').next().unwrap();
            let file = fs::read(root.join("assets").join(id)).unwrap_or_else(|_| missing());
            std::io::stdout().write_all(&file).unwrap();
        }
        ["api", "--method", "POST", path, fields @ ..] => post(&root, login, path, fields),
        ["attestation", "verify", package, rest @ ..] => {
            assert!(Path::new(package).is_file() && rest.contains(&"--signer-digest"));
            let commit = fs::read_to_string(root.join("evidence")).unwrap_or_default();
            let at = rest.iter().position(|a| *a == "--source-digest").unwrap();
            if commit != rest[at + 1] {
                eprintln!("Error: no attestations found");
                exit(1);
            }
            println!("[{{}}]");
        }
        ["repo", "create", slug, "--public", "--source", source, "--remote", remote] => {
            create(&root, slug, source, remote);
        }
        other => {
            eprintln!("the fake gh does not know {other:?}");
            exit(99);
        }
    }
}

fn missing() -> ! {
    println!("{{\"message\":\"Not Found\",\"status\":\"404\"}}");
    eprintln!("gh: Not Found (HTTP 404)");
    exit(1);
}

fn user(login: &str) -> String {
    let id = match login {
        "ada" => 200,
        "grace" => 300,
        "deckly-app" => 100,
        _ => 999,
    };
    format!("{{\"login\":\"{login}\",\"id\":{id}}}")
}

fn bare(root: &Path, slug: &str) -> PathBuf {
    root.join("remotes").join(format!("{slug}.git"))
}

fn git(dir: &Path, args: &[&str]) -> Option<String> {
    let out = Command::new("git").args(args).current_dir(dir).output().unwrap();
    out.status.success().then(|| String::from_utf8(out.stdout).unwrap())
}

fn api(root: &Path, path: &str) {
    let file = path.replace(['/', '?', '=', '&'], "_");
    if let Ok(answer) = fs::read_to_string(root.join("api").join(&file)) {
        println!("{answer}");
        let _ = fs::rename(root.join("then").join(&file), root.join("api").join(&file));
        return;
    }
    let (path, query) = path.split_once('?').unwrap_or((path, ""));
    let Some(rest) = path.strip_prefix("repos/") else { missing() };
    let mut parts = rest.splitn(3, '/');
    let (owner, name) = (parts.next().unwrap(), parts.next().unwrap_or_default());
    let slug = format!("{owner}/{name}");
    let dir = bare(root, &slug);
    if !dir.is_dir() {
        missing();
    }
    let rest = parts.next().unwrap_or_default();
    if rest.is_empty() {
        println!("{}", repository(&slug));
    } else if let Some(file) = rest.strip_prefix("contents/") {
        match git(&dir, &["cat-file", "-e", &format!("main:{file}")]) {
            Some(_) => println!("{{}}"),
            None => missing(),
        }
    } else if rest == "pulls" {
        let state = if query.contains("state=open") { "open" } else { "closed" };
        let from = query.split('&').find_map(|q| q.strip_prefix("head="));
        let pulls: Vec<String> = pulls(root)
            .iter()
            .filter(|p| p.state == state)
            .filter(|p| from.is_none_or(|f| f == format!("{}:{}", p.author, p.branch)))
            .map(Pull::json)
            .collect();
        println!("[{}]", pulls.join(","));
    } else if let Some(number) = rest.strip_prefix("pulls/").and_then(|r| r.strip_suffix("/files")) {
        let all = pulls(root);
        let pull = all.iter().find(|p| p.number.to_string() == number).unwrap();
        let range = format!("main...{}", pull.branch);
        let files = git(&bare(root, &pull.fork), &["diff", "--name-only", &range]).unwrap();
        let files: Vec<_> = files.lines().map(|f| format!("{{\"filename\":\"{f}\"}}")).collect();
        println!("[{}]", files.join(","));
    } else {
        missing();
    }
}

fn repository(slug: &str) -> String {
    let (owner, name) = slug.split_once('/').unwrap();
    let fork = name == "marketplace" && slug != REGISTRY;
    let parent = if fork {
        format!(",\"parent\":{{\"full_name\":\"{REGISTRY}\"}}")
    } else {
        String::new()
    };
    format!(
        "{{\"full_name\":\"{slug}\",\"private\":false,\"archived\":false,\"fork\":{fork},\
         \"owner\":{},\"default_branch\":\"main\",\"permissions\":{{\"push\":true}}{parent}}}",
        user(owner)
    )
}

struct Pull {
    number: u64,
    state: String,
    author: String,
    fork: String,
    branch: String,
}

impl Pull {
    fn json(&self) -> String {
        format!(
            "{{\"number\":{0},\"html_url\":\"https://github.com/{REGISTRY}/pull/{0}\",\"user\":{1},\
             \"merged_at\":null,\"head\":{{\"ref\":\"{2}\",\"repo\":{{\"full_name\":\"{3}\"}}}}}}",
            self.number,
            user(&self.author),
            self.branch,
            self.fork
        )
    }
}

/// Oldest first.
fn pulls(root: &Path) -> Vec<Pull> {
    let mut all: Vec<Pull> = fs::read_dir(root.join("pulls"))
        .into_iter()
        .flatten()
        .map(|e| {
            let path = e.unwrap().path();
            let text = fs::read_to_string(&path).unwrap();
            let mut lines = text.lines().map(str::to_owned);
            let mut next = || lines.next().unwrap();
            Pull {
                number: path.file_name().unwrap().to_str().unwrap().parse().unwrap(),
                state: next(),
                author: next(),
                fork: next(),
                branch: next(),
            }
        })
        .collect();
    all.sort_by_key(|p| p.number);
    all
}

/// Whether the next `what` is to go wrong in this way, once.
fn fault(root: &Path, way: &str, what: &str) -> bool {
    fs::remove_file(root.join(format!("{way}-{what}"))).is_ok()
}

fn post(root: &Path, login: &str, path: &str, fields: &[&str]) {
    let what = match path.strip_prefix("repos/deckly-app/marketplace/") {
        Some("forks") => "fork",
        Some("pulls") => "pull",
        _ => {
            eprintln!("the fake gh does not make {path}");
            exit(99);
        }
    };
    if fault(root, "refuse", what) {
        eprintln!("gh: Server Error (HTTP 502)");
        exit(1);
    }
    let answer = if what == "fork" {
        let fork = format!("{login}/marketplace");
        let (from, to) = (bare(root, REGISTRY), bare(root, &fork));
        fs::create_dir_all(to.parent().unwrap()).unwrap();
        let args = ["clone", "-q", "--bare", from.to_str().unwrap(), to.to_str().unwrap()];
        git(root, &args).unwrap();
        repository(&fork)
    } else {
        let field = |name: &str| {
            let start = format!("{name}=");
            fields.iter().find_map(|f| f.strip_prefix(start.as_str())).unwrap()
        };
        let (author, branch) = field("head").split_once(':').unwrap();
        assert_eq!((field("base"), author), ("main", login));
        let fork = format!("{author}/marketplace");
        git(&bare(root, &fork), &["rev-parse", "--verify", branch]).expect("the branch");
        let all = pulls(root);
        assert!(
            !all.iter().any(|p| p.state == "open" && p.author == author && p.branch == branch),
            "GitHub has one pull request for a branch"
        );
        let number = all.last().map_or(1, |p| p.number + 1);
        fs::create_dir_all(root.join("pulls")).unwrap();
        let text = format!("open\n{author}\n{fork}\n{branch}\n");
        fs::write(root.join("pulls").join(number.to_string()), text).unwrap();
        pulls(root).last().unwrap().json()
    };
    if fault(root, "lose", what) {
        eprintln!("error connecting to api.github.com");
        exit(1);
    }
    println!("{answer}");
}

fn create(root: &Path, slug: &str, source: &str, remote: &str) {
    if root.join("no-create").exists() {
        eprintln!("GraphQL: Repository creation failed (createRepository)");
        exit(1);
    }
    let bare = bare(root, slug);
    fs::create_dir_all(&bare).unwrap();
    let url = format!("https://github.com/{slug}.git");
    for (dir, args) in [
        (bare.as_path(), &["init", "-q", "--bare", "-b", "main"][..]),
        (Path::new(source), &["remote", "add", remote, &url][..]),
    ] {
        assert!(Command::new("git").args(args).current_dir(dir).status().unwrap().success());
    }
}
