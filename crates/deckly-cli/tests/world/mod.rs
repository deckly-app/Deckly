//! Throwaway projects and a pretend GitHub, for tests/release.rs and
//! tests/publish.rs. Nothing here can reach GitHub or the logins, git
//! settings and home folder of whoever runs the tests; see `World::isolate`.

// Each of the two test programs uses a part of this.
#![allow(dead_code)]

use std::fs;
use std::path::{Path, PathBuf};
use std::process::{Command, Output, Stdio};
use std::sync::OnceLock;

pub const CLI: &str = env!("CARGO_BIN_EXE_deckly-cli");
/// Looks random; put together so that no scanner takes this file for a leak.
pub const RANDOM: &str = "a8Fk2Lq9Zx7Vb3Nm5Tr1Wp6Yc4Hd0Js8Ge2Ku";

/// A plugin without dependencies, so its builds need no network.
pub const PLUGIN: &str = r##"
use std::io::{Read, Write};

pub fn main() {
    if std::env::args().any(|a| a == "--describe") {
        print!("{}", include_str!("manifest.json").replace("VERSION", env!("CARGO_PKG_VERSION")));
        return;
    }
    let mut hello = [0; 5];
    std::io::stdin().read_exact(&mut hello).unwrap();
    let ready = br#"{"type":"ready","protocol":1}"#;
    let mut out = std::io::stdout();
    out.write_all(&(ready.len() as u32).to_le_bytes()).unwrap();
    out.write_all(&[0]).unwrap();
    out.write_all(ready).unwrap();
    out.flush().unwrap();
    let _ = std::io::stdin().read_to_end(&mut Vec::new());
}

#[test]
pub fn works() {
    assert!(!std::path::Path::new("broken").exists());
}
"##;

/// The toolchain's own folder: the real programs, not rustup's, which look
/// for settings in the home folder.
pub fn toolchain() -> &'static Path {
    static BIN: OnceLock<PathBuf> = OnceLock::new();
    BIN.get_or_init(|| {
        let out = Command::new("rustc")
            .args(["--print", "sysroot"])
            .output()
            .unwrap();
        PathBuf::from(String::from_utf8(out.stdout).unwrap().trim()).join("bin")
    })
}

/// The folder with the fake `gh`, compiled once.
pub fn fake_gh() -> &'static Path {
    static DIR: OnceLock<PathBuf> = OnceLock::new();
    DIR.get_or_init(|| {
        let dir =
            Path::new(env!("CARGO_TARGET_TMPDIR")).join(concat!("gh-", env!("CARGO_CRATE_NAME")));
        fs::create_dir_all(&dir).unwrap();
        let source = dir.join("gh.rs");
        fs::write(&source, include_str!("../fake/gh.rs")).unwrap();
        let program = dir.join(format!("gh{}", std::env::consts::EXE_SUFFIX));
        let status = Command::new("rustc")
            .args(["--edition=2024", "-o"])
            .args([&program, &source])
            .status()
            .unwrap();
        assert!(status.success());
        dir
    })
}

pub struct World {
    pub root: PathBuf,
    pub project: PathBuf,
}

pub struct Ran {
    pub code: Option<i32>,
    pub text: String,
}

impl Ran {
    #[track_caller]
    pub fn says(&self, code: i32, parts: &[&str]) -> &Self {
        assert_eq!(self.code, Some(code), "{}", self.text);
        for part in parts {
            assert!(self.text.contains(part), "no {part:?} in:\n{}", self.text);
        }
        assert!(!self.text.contains(RANDOM), "a secret was printed");
        self
    }
}

impl World {
    /// A committed plugin `clock` 0.0.1 without a remote, and someone
    /// logged in as `ada`.
    pub fn new(name: &str) -> Self {
        let root = Path::new(env!("CARGO_TARGET_TMPDIR"))
            .join(format!("{}-{name}", env!("CARGO_CRATE_NAME")));
        let _ = fs::remove_dir_all(&root);
        for dir in ["home", "github/api", "github/remotes", "clock/src"] {
            fs::create_dir_all(root.join(dir)).unwrap();
        }
        let world = Self {
            project: root.join("clock"),
            root,
        };
        let remotes = world.root.join("github/remotes");
        // An address, not a path: git then fetches as it does from GitHub,
        // where a clone can leave files out.
        let remotes = remotes.to_str().unwrap().replace('\\', "/");
        let remotes = format!("file:///{}", remotes.trim_start_matches('/'));
        fs::write(
            world.root.join("gitconfig"),
            format!(
                "[user]\n\tname = Ada\n\temail = ada@example.org\n\
                 [init]\n\tdefaultBranch = main\n\
                 [url \"{remotes}/\"]\n\tinsteadOf = https://github.com/\n\
                 \tinsteadOf = git@github.com:\n\tinsteadOf = ssh://git@github.com/\n"
            ),
        )
        .unwrap();
        fs::write(world.root.join("github/login"), "ada\n").unwrap();
        let target = deckly_plugin_protocol::current_target();
        let manifest = format!(
            r#"{{"id":"com.example.clock","name":"Clock","version":"VERSION","protocol":1,"programs":{{"{target}":"bin/clock"}}}}"#
        );
        for (file, text) in [
            (
                "Cargo.toml",
                "[package]\nname = \"clock\"\nversion = \"0.0.1\"\nedition = \"2024\"\n\n[workspace]\n",
            ),
            (
                "Cargo.lock",
                "version = 4\n\n[[package]]\nname = \"clock\"\nversion = \"0.0.1\"\n",
            ),
            (".gitignore", "/target\n"),
            ("src/main.rs", PLUGIN),
            ("src/manifest.json", &manifest),
        ] {
            world.write(file, text);
        }
        world.git(&["init", "-q"]);
        world.commit("Start the clock");
        world
    }

    /// Cuts the command off from the real GitHub, home folder and logins.
    pub fn isolate(&self, command: &mut Command) {
        let home = self.root.join("home");
        let path = std::env::var_os("PATH").unwrap_or_default();
        let paths = [fake_gh(), toolchain()]
            .into_iter()
            .map(Path::to_owned)
            .chain(std::env::split_paths(&path));
        for (name, _) in std::env::vars_os() {
            let text = name.to_string_lossy().to_ascii_uppercase();
            if ["GIT", "GH_", "GITHUB_", "SSH_", "DECKLY_", "CARGO_", "XDG_"]
                .iter()
                .any(|p| text.starts_with(p))
            {
                command.env_remove(&name);
            }
        }
        for name in [
            "HOME",
            "USERPROFILE",
            "APPDATA",
            "LOCALAPPDATA",
            "CARGO_HOME",
        ] {
            command.env(name, &home);
        }
        command
            .env("PATH", std::env::join_paths(paths).unwrap())
            .env(
                "CARGO",
                toolchain().join(format!("cargo{}", std::env::consts::EXE_SUFFIX)),
            )
            .env("CARGO_NET_OFFLINE", "true")
            .env("DECKLY_CONFIG_DIR", self.root.join("deckly"))
            .env("FAKE_GITHUB", self.root.join("github"))
            .env("GIT_CONFIG_GLOBAL", self.root.join("gitconfig"))
            .env("GIT_CONFIG_NOSYSTEM", "1")
            // git itself refuses anything but local folders.
            .env("GIT_ALLOW_PROTOCOL", "file")
            .env("HTTPS_PROXY", "http://127.0.0.1:9")
            .env("HTTP_PROXY", "http://127.0.0.1:9");
    }

    pub fn write(&self, file: &str, text: &str) {
        let path = self.project.join(file);
        fs::create_dir_all(path.parent().unwrap()).unwrap();
        fs::write(path, text).unwrap();
    }

    pub fn read(&self, file: &str) -> String {
        fs::read_to_string(self.project.join(file)).unwrap()
    }

    pub fn git_in(&self, dir: &Path, args: &[&str]) -> Output {
        let mut c = Command::new("git");
        c.args(args).current_dir(dir);
        self.isolate(&mut c);
        c.output().unwrap()
    }

    #[track_caller]
    pub fn git(&self, args: &[&str]) -> String {
        let out = self.git_in(&self.project, args);
        assert!(
            out.status.success(),
            "git {args:?}: {}",
            String::from_utf8_lossy(&out.stderr)
        );
        String::from_utf8(out.stdout).unwrap().trim().to_owned()
    }

    pub fn commit(&self, message: &str) {
        self.git(&["add", "-A"]);
        self.git(&["commit", "-q", "-m", message]);
    }

    pub fn bare(&self) -> PathBuf {
        self.root.join("github/remotes/ada/clock.git")
    }

    /// Gives the project a repository on the pretend GitHub.
    pub fn with_remote(self) -> Self {
        fs::create_dir_all(self.bare()).unwrap();
        self.git_in(&self.bare(), &["init", "-q", "--bare", "-b", "main"]);
        self.git(&[
            "remote",
            "add",
            "origin",
            "https://github.com/ada/clock.git",
        ]);
        self.git(&["push", "-q", "origin", "main"]);
        self
    }

    pub fn command(&self, args: &[&str]) -> Command {
        let mut c = Command::new(CLI);
        c.args(args).current_dir(&self.project);
        self.isolate(&mut c);
        c
    }

    /// Runs `release` without a terminal.
    pub fn release(&self, args: &[&str]) -> Ran {
        self.run(&[&["release"], args].concat())
    }

    /// Runs the tool without a terminal.
    pub fn run(&self, args: &[&str]) -> Ran {
        let out = self.command(args).stdin(Stdio::null()).output().unwrap();
        Ran {
            code: out.status.code(),
            text: format!(
                "{}{}",
                String::from_utf8_lossy(&out.stdout),
                String::from_utf8_lossy(&out.stderr)
            ),
        }
    }

    pub fn calls(&self) -> Vec<String> {
        fs::read_to_string(self.root.join("github/calls"))
            .unwrap_or_default()
            .lines()
            .map(str::to_owned)
            .collect()
    }

    /// The branches and tags on the pretend GitHub.
    pub fn published(&self) -> Vec<String> {
        if !self.bare().exists() {
            return Vec::new();
        }
        let out = self.git_in(
            &self.bare(),
            &["for-each-ref", "--format=%(refname) %(objectname)"],
        );
        String::from_utf8(out.stdout)
            .unwrap()
            .lines()
            .map(str::to_owned)
            .collect()
    }

    /// Everything a release may change: files, commits, tags, settings
    /// and what GitHub has.
    pub fn snapshot(&self) -> Vec<String> {
        let mut all = vec![
            self.git(&["for-each-ref"]),
            self.git(&["symbolic-ref", "HEAD"]),
            self.git(&["status", "--porcelain", "-uall"]),
            self.read(".git/config"),
        ];
        let mut folders = vec![self.project.clone()];
        while let Some(folder) = folders.pop() {
            let mut entries: Vec<_> = fs::read_dir(folder).unwrap().map(|e| e.unwrap()).collect();
            entries.sort_by_key(|e| e.path());
            for entry in entries {
                let name = entry.file_name();
                if entry.path().is_dir() {
                    if name != "target" && name != ".git" {
                        folders.push(entry.path());
                    }
                } else {
                    all.push(format!(
                        "{:?} {:?}",
                        entry.path(),
                        fs::read(entry.path()).unwrap()
                    ));
                }
            }
        }
        all.extend(self.published());
        all.extend(self.calls().into_iter().filter(|c| !c.starts_with("api ")));
        all
    }

    /// Runs `release`, which must refuse, say why and change nothing.
    #[track_caller]
    pub fn refuses(&self, args: &[&str], parts: &[&str]) {
        let before = self.snapshot();
        self.release(args).says(1, parts);
        assert_eq!(self.snapshot(), before, "{args:?} changed something");
    }

    pub fn answer(&self, path: &str, json: &str) {
        let file = path.replace(['/', '?', '=', '&'], "_");
        fs::write(self.root.join("github/api").join(file), json).unwrap();
    }
}

impl Drop for World {
    fn drop(&mut self) {
        if !std::thread::panicking() {
            let _ = fs::remove_dir_all(&self.root);
        }
    }
}

/// Writes a git hook; git runs it with its own `sh` on Windows too.
pub fn hook(repository: &Path, name: &str, script: &str) -> PathBuf {
    let path = repository.join("hooks").join(name);
    fs::create_dir_all(path.parent().unwrap()).unwrap();
    fs::write(&path, format!("#!/bin/sh\n{script}\n")).unwrap();
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        fs::set_permissions(&path, fs::Permissions::from_mode(0o755)).unwrap();
    }
    path
}

/// Answers the questions in a real terminal, made by util-linux `script`.
#[cfg(target_os = "linux")]
pub fn in_terminal(w: &World, args: &str, answers: &[(&str, &str)]) -> Option<Ran> {
    use std::io::{Read, Write};
    let mut c = Command::new("script");
    c.args([
        "-qec",
        &format!("stty cols 100 rows 40; '{CLI}' {args}"),
        "/dev/null",
    ])
    .current_dir(&w.project)
    .stdin(Stdio::piped())
    .stdout(Stdio::piped());
    w.isolate(&mut c);
    c.env("TERM", "xterm")
        .env("NO_COLOR", "1")
        .env("SHELL", "/bin/sh");
    let mut child = match c.spawn() {
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => return None,
        child => child.unwrap(),
    };
    let mut stdin = child.stdin.take().unwrap();
    let mut stdout = child.stdout.take().unwrap();
    let (mut seen, mut from) = (Vec::new(), 0);
    let mut answers = answers.iter();
    let mut next = answers.next();
    let mut buffer = [0; 4096];
    while let Ok(n) = stdout.read(&mut buffer) {
        if n == 0 {
            break;
        }
        seen.extend_from_slice(&buffer[..n]);
        let text = String::from_utf8_lossy(&seen[from..]).into_owned();
        if let Some((question, answer)) = next
            && text.contains(question)
        {
            from = seen.len();
            stdin.write_all(answer.as_bytes()).unwrap();
            stdin.flush().unwrap();
            next = answers.next();
        }
    }
    assert!(
        next.is_none(),
        "not asked: {next:?}\n{}",
        String::from_utf8_lossy(&seen)
    );
    Some(Ran {
        code: child.wait().unwrap().code(),
        text: String::from_utf8_lossy(&seen).into_owned(),
    })
}
