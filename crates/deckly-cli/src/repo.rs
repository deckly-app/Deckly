//! Runs `git` and `gh` for `release` and `publish`. Neither program may wait for
//! an answer that nobody can give: they get no input, prompts are off, and each has a time
//! limit. Their logins are the author's own; this tool never sees a token.

use std::fmt;
use std::io::{Read, Write};
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::sync::{Arc, Mutex, PoisonError};
use std::time::{Duration, Instant};

const LOCAL: Duration = Duration::from_secs(120);
const NETWORK: Duration = Duration::from_secs(600);
/// The most output kept of one command.
const MAX_OUTPUT: usize = 256 * 1024 * 1024;

pub struct Output {
    pub ok: bool,
    pub code: Option<i32>,
    pub stdout: Vec<u8>,
    stderr: Vec<u8>,
}

impl Output {
    pub fn text(&self) -> String {
        String::from_utf8_lossy(&self.stdout).trim_end().to_owned()
    }

    /// What the command said went wrong, safe to print.
    pub fn problem(&self) -> String {
        let text = String::from_utf8_lossy(&self.stderr);
        let text = clean(text.trim());
        if text.is_empty() {
            format!("it failed with status {:?}", self.code)
        } else {
            text
        }
    }
}

/// Text from a repository or a program, safe for a terminal: no control
/// characters but line breaks and tabs, and no login inside an address.
pub fn clean(text: &str) -> String {
    let mut out = String::with_capacity(text.len());
    for (i, part) in text.split("://").enumerate() {
        if i == 0 {
            out.push_str(part);
            continue;
        }
        out.push_str("://");
        let end = part
            .find(|c: char| c == '/' || c.is_whitespace() || matches!(c, '\'' | '"'))
            .unwrap_or(part.len());
        let (host, rest) = part.split_at(end);
        out.push_str(host.rsplit('@').next().unwrap_or(host));
        out.push_str(rest);
    }
    out.chars()
        .map(|c| match c {
            '\n' | '\t' => c,
            c if c.is_control() => '\u{fffd}',
            c => c,
        })
        .collect()
}

/// The same for one line of a list.
pub fn clean_line(text: &str) -> String {
    clean(text).replace(['\n', '\t'], "\u{fffd}")
}

type Shared = Arc<Mutex<Vec<u8>>>;

fn collect(mut from: impl Read + Send + 'static) -> (Shared, std::thread::JoinHandle<()>) {
    let shared = Shared::default();
    let into = Arc::clone(&shared);
    let reader = std::thread::spawn(move || {
        let mut buffer = vec![0; 64 * 1024];
        while let Ok(n) = from.read(&mut buffer) {
            if n == 0 {
                break;
            }
            let mut into = into.lock().unwrap_or_else(PoisonError::into_inner);
            // One byte over the limit marks it as passed.
            let room = (MAX_OUTPUT + 1).saturating_sub(into.len()).min(n);
            into.extend_from_slice(buffer.get(..room).unwrap_or_default());
        }
    });
    (shared, reader)
}

/// Runs a command to its end, or stops it at the limit.
fn capture(mut command: Command, input: Vec<u8>, limit: Duration) -> Result<Output, String> {
    let name = command.get_program().to_string_lossy().into_owned();
    let mut child = command
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .map_err(|e| format!("cannot run {name}: {e}"))?;
    if let Some(mut stdin) = child.stdin.take() {
        std::thread::spawn(move || {
            let _ = stdin.write_all(&input);
        });
    }
    let out = child.stdout.take().map(collect);
    let err = child.stderr.take().map(collect);
    let began = Instant::now();
    let mut pause = Duration::from_millis(1);
    let status = loop {
        match child.try_wait() {
            Ok(Some(status)) => break status,
            Ok(None) if began.elapsed() < limit => std::thread::sleep(pause),
            Ok(None) => {
                let _ = child.kill();
                let _ = child.wait();
                return Err(format!(
                    "{name} did not finish within {} s and was stopped",
                    limit.as_secs()
                ));
            }
            Err(e) => return Err(format!("{name} did not finish: {e}")),
        }
        pause = (pause * 2).min(Duration::from_millis(50));
    };
    // A helper that git leaves running can hold the pipes open; what the
    // command itself wrote is there by then.
    let deadline = Instant::now() + Duration::from_secs(2);
    let take = |pipe: Option<(Shared, std::thread::JoinHandle<()>)>| {
        let Some((shared, reader)) = pipe else {
            return Vec::new();
        };
        while !reader.is_finished() && Instant::now() < deadline {
            std::thread::sleep(Duration::from_millis(1));
        }
        std::mem::take(&mut *shared.lock().unwrap_or_else(PoisonError::into_inner))
    };
    let (stdout, stderr) = (take(out), take(err));
    if stdout.len() > MAX_OUTPUT {
        return Err(format!("{name} printed more than this tool can read"));
    }
    Ok(Output {
        ok: status.success(),
        code: status.code(),
        stdout,
        stderr,
    })
}

/// A git repository, by a folder in it.
pub struct Git {
    pub dir: PathBuf,
    /// Whether someone is there to unlock an SSH key.
    pub interactive: bool,
    /// Extra settings for every command (`-c key=value`).
    pub config: Vec<String>,
}

impl Git {
    pub fn command(&self, args: &[&str]) -> Command {
        let mut c = Command::new("git");
        c.arg("--no-pager");
        // Submodules, extra tags or signature lines set in the author's
        // settings must not add to what is pushed or printed.
        for setting in [
            "push.followTags=false",
            "push.recurseSubmodules=no",
            "log.showSignature=false",
            "core.quotePath=false",
        ] {
            c.args(["-c", setting]);
        }
        for setting in &self.config {
            c.args(["-c", setting]);
        }
        c.args(args).current_dir(&self.dir);
        // Set when the tool runs from a git hook; they would point git at
        // another repository. Replaced objects would hide what is pushed.
        for name in ["GIT_DIR", "GIT_WORK_TREE", "GIT_INDEX_FILE", "GIT_PREFIX"] {
            c.env_remove(name);
        }
        c.env("GIT_NO_REPLACE_OBJECTS", "1")
            .env("GIT_TERMINAL_PROMPT", "0")
            .env("GIT_ASKPASS", "");
        if !self.interactive {
            c.env("GCM_INTERACTIVE", "never");
            if ["GIT_SSH_COMMAND", "GIT_SSH"]
                .iter()
                .all(|v| std::env::var_os(v).is_none())
                && self.setting("core.sshCommand").is_none()
            {
                c.env("GIT_SSH_COMMAND", "ssh -oBatchMode=yes");
            }
        }
        c
    }

    /// A setting's value, read without going through `command`.
    fn setting(&self, key: &str) -> Option<String> {
        let mut c = Command::new("git");
        c.args(["config", "--get", key]).current_dir(&self.dir);
        let out = capture(c, Vec::new(), LOCAL).ok()?;
        Some(out.text()).filter(|t| out.ok && !t.is_empty())
    }

    pub fn try_run(&self, args: &[&str]) -> Result<Output, String> {
        capture(self.command(args), Vec::new(), LOCAL)
    }

    /// Runs git and returns its output; failing is an error.
    pub fn run(&self, args: &[&str]) -> Result<Output, String> {
        self.feed(args, Vec::new())
    }

    pub fn feed(&self, args: &[&str], input: Vec<u8>) -> Result<Output, String> {
        checked(args, capture(self.command(args), input, LOCAL)?)
    }

    pub fn text(&self, args: &[&str]) -> Result<String, String> {
        Ok(self.run(args)?.text())
    }

    /// A command that talks to the remote.
    pub fn network(&self, args: &[&str]) -> Result<Output, String> {
        checked(args, capture(self.command(args), Vec::new(), NETWORK)?)
    }
}

fn checked(args: &[&str], out: Output) -> Result<Output, String> {
    if out.ok {
        Ok(out)
    } else {
        let what = args.first().copied().unwrap_or_default();
        Err(format!("git {what}: {}", out.problem()))
    }
}

/// `owner/name` on GitHub.
#[derive(Clone, Debug)]
pub struct Slug {
    pub owner: String,
    pub name: String,
}

impl PartialEq for Slug {
    fn eq(&self, other: &Self) -> bool {
        self.owner.eq_ignore_ascii_case(&other.owner) && self.name.eq_ignore_ascii_case(&other.name)
    }
}

impl fmt::Display for Slug {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{}/{}", self.owner, self.name)
    }
}

impl Slug {
    pub fn parse(text: &str) -> Option<Self> {
        let (owner, name) = text.split_once('/')?;
        let owner_ok = (1..=39).contains(&owner.len())
            && owner
                .bytes()
                .all(|b| b.is_ascii_alphanumeric() || b == b'-' || b == b'_')
            && !owner.starts_with('-');
        let name_ok = (1..=100).contains(&name.len())
            && name
                .bytes()
                .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'-' | b'_' | b'.'))
            && !name.starts_with('-')
            && name.bytes().any(|b| b != b'.');
        (owner_ok && name_ok).then(|| Slug {
            owner: owner.to_owned(),
            name: name.to_owned(),
        })
    }

    /// The repository a remote's address names, when it is on GitHub.
    pub fn from_url(url: &str) -> Option<Self> {
        let path = if let Some((scheme, rest)) = url.split_once("://") {
            if !["https", "ssh", "http", "git"].contains(&scheme) {
                return None;
            }
            let (host, path) = rest.split_once('/')?;
            let host = host.rsplit('@').next()?;
            let host = host.split(':').next()?;
            ["github.com", "www.github.com", "ssh.github.com"]
                .iter()
                .any(|h| host.eq_ignore_ascii_case(h))
                .then_some(path)?
        } else {
            let (host, path) = url.split_once(':')?;
            let host = host.rsplit('@').next()?;
            host.eq_ignore_ascii_case("github.com").then_some(path)?
        };
        let path = path.trim_matches('/');
        Slug::parse(path.strip_suffix(".git").unwrap_or(path))
    }
}

/// What a request to GitHub came back with.
pub enum Answer {
    Found(serde_json::Value),
    NotFound,
}

/// Who `gh` is logged in as. A name can change hands, the number cannot.
#[derive(Clone, Debug, PartialEq)]
pub struct Account {
    pub login: String,
    pub id: u64,
}

/// The author's `gh`, always for github.com.
pub struct Gh {
    pub dir: PathBuf,
}

impl Gh {
    pub fn new(dir: &Path) -> Self {
        Self {
            dir: dir.to_owned(),
        }
    }

    pub fn run(&self, args: &[&str]) -> Result<Output, String> {
        let mut c = Command::new("gh");
        c.args(args)
            .current_dir(&self.dir)
            .env("GH_HOST", "github.com")
            .env("GH_PROMPT_DISABLED", "1")
            .env("GH_NO_UPDATE_NOTIFIER", "1")
            .env("NO_COLOR", "1")
            .env("GIT_TERMINAL_PROMPT", "0");
        // GH_REPO would send a request elsewhere; the others change what is
        // printed.
        for name in ["GH_REPO", "GH_FORCE_TTY", "GH_DEBUG", "CLICOLOR_FORCE"] {
            c.env_remove(name);
        }
        capture(c, Vec::new(), NETWORK).map_err(|e| {
            if e.starts_with("cannot run") {
                "the GitHub CLI `gh` is needed for this; install it from \
                 https://cli.github.com, run `gh auth login`, and run this again"
                    .into()
            } else {
                e
            }
        })
    }

    /// The name `gh` is logged in as.
    pub fn login(&self) -> Result<String, String> {
        Ok(self.account()?.login)
    }

    pub fn account(&self) -> Result<Account, String> {
        let out = self.run(&["api", "user"])?;
        if out.ok {
            let user: serde_json::Value = serde_json::from_slice(&out.stdout).unwrap_or_default();
            return match (user["login"].as_str(), user["id"].as_u64()) {
                (Some(login), Some(id)) => Ok(Account {
                    login: clean_line(login),
                    id,
                }),
                _ => Err("cannot read GitHub's answer to who you are".into()),
            };
        }
        let problem = out.problem();
        // gh ends with 4 when it has no login at all.
        if out.code == Some(4) || problem.contains("401") || problem.contains("gh auth login") {
            return Err(
                "gh is not logged in to github.com, or its login has expired. Run `gh auth \
                 login`, then run this again"
                    .into(),
            );
        }
        Err(format!("cannot ask GitHub who you are: {problem}"))
    }

    pub fn get(&self, path: &str) -> Result<Answer, String> {
        let out = self.run(&["api", path])?;
        if out.ok {
            return serde_json::from_slice(&out.stdout)
                .map(Answer::Found)
                .map_err(|e| format!("cannot read GitHub's answer: {e}"));
        }
        let problem = out.problem();
        if problem.contains("HTTP 404") {
            return Ok(Answer::NotFound);
        }
        Err(format!("GitHub did not answer: {problem}"))
    }

    /// The bytes of a file that is attached to a release.
    pub fn download(&self, path: &str) -> Result<Vec<u8>, String> {
        let out = self.run(&["api", "-H", "Accept: application/octet-stream", path])?;
        if out.ok {
            return Ok(out.stdout);
        }
        Err(format!("GitHub did not send the file: {}", out.problem()))
    }

    /// Asks GitHub to make something. After an error it may still have done
    /// so: look before asking again.
    pub fn post(&self, path: &str, fields: &[&str]) -> Result<serde_json::Value, String> {
        let mut args = vec!["api", "--method", "POST", path];
        for field in fields {
            // `true` and `false` become JSON ones, and nothing else is read.
            let typed = field.ends_with("=true") || field.ends_with("=false");
            args.extend([if typed { "-F" } else { "-f" }, field]);
        }
        let out = self.run(&args)?;
        if !out.ok {
            return Err(format!(
                "GitHub refused or did not answer: {}",
                out.problem()
            ));
        }
        serde_json::from_slice(&out.stdout).map_err(|e| format!("cannot read GitHub's answer: {e}"))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn github_addresses_name_a_repository() {
        for url in [
            "https://github.com/Ada/clock.git",
            "https://github.com/ada/clock/",
            "https://ada:hunter2@github.com/ada/clock",
            "git@github.com:ada/clock.git",
            "github.com:ada/clock",
            "ssh://git@github.com:22/ada/clock.git",
            "ssh://git@ssh.github.com:443/ada/clock.git",
        ] {
            assert_eq!(Slug::from_url(url), Slug::parse("ada/clock"), "{url}");
        }
        for url in [
            "https://gitlab.com/ada/clock.git",
            "https://github.com.example.org/ada/clock",
            "https://example.org/github.com/ada/clock",
            "https://github.com/ada",
            "https://github.com/ada/clock/tree",
            "file:///srv/clock",
            "/srv/clock",
            "C:\\work\\clock",
            "",
        ] {
            assert!(Slug::from_url(url).is_none(), "{url}");
        }
        for wrong in [
            "a", "a/b/c", "-a/b", "a/-b", "a/..", "a/b c", "a b/c", "/b", "a/",
        ] {
            assert!(Slug::parse(wrong).is_none(), "{wrong}");
        }
    }

    #[test]
    fn printed_text_has_no_logins_and_no_control_characters() {
        assert_eq!(
            clean("fatal: 'https://ada:hunter2@github.com/a/b' \u{1b}[31mred"),
            "fatal: 'https://github.com/a/b' \u{fffd}[31mred"
        );
        assert_eq!(clean("mail ada@example.org"), "mail ada@example.org");
        assert_eq!(clean_line("a\nb"), "a\u{fffd}b");
    }

    #[test]
    fn a_command_that_waits_is_stopped() {
        let mut c = Command::new(std::env::current_exe().unwrap());
        c.args(["--exact", "repo::tests::sleeps", "--ignored"]);
        let began = Instant::now();
        let e = capture(c, Vec::new(), Duration::from_millis(300))
            .err()
            .unwrap();
        assert!(e.contains("was stopped"), "{e}");
        assert!(began.elapsed() < Duration::from_secs(10));
    }

    /// Run as a child by the test above.
    #[test]
    #[ignore = "helper of a_command_that_waits_is_stopped"]
    fn sleeps() {
        std::thread::sleep(Duration::from_secs(20));
    }
}
