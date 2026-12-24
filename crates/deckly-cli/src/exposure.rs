//! What `release` would make public: the files of the commit and every
//! commit, file version, name and message in the history that GitHub does
//! not have yet. All of it is scanned for likely secrets.

use crate::repo::{Git, Output, clean_line};
use crate::secrets;
use std::collections::{BTreeMap, BTreeSet, HashMap};
use std::io::{BufRead, BufReader, Read, Write};
use std::process::{Child, ChildStdin, ChildStdout, Stdio};

/// More files or file versions than any plugin has.
const MAX_ENTRIES: usize = 500_000;
/// A larger file is not scanned, and so not published.
const MAX_SCAN: u64 = 32 * 1024 * 1024;
const MAX_LISTED: usize = 50;

pub struct Commit {
    pub short: String,
    pub date: String,
    pub author: String,
    pub subject: String,
}

pub struct Exposure {
    /// The files in the commit that is released.
    pub files: BTreeSet<String>,
    /// The commits GitHub does not have, oldest first.
    pub commits: Vec<Commit>,
    /// Files changed in those commits, with the first such commit.
    pub touched: BTreeMap<String, String>,
    /// Names and addresses in those commits.
    pub people: BTreeSet<String>,
}

/// Finds and scans what goes from `head` to a remote that has the commits
/// `known`. Likely secrets are an error that names files and rules only.
pub fn check(git: &Git, head: &str, known: &[String]) -> Result<Exposure, String> {
    let mut range = format!("{head}\n");
    for commit in present(git, known)? {
        range.push_str(&format!("^{commit}\n"));
    }
    let (ids, commits, people) = commits(git, range)?;

    // Every version of every file, by its object, with the places to name.
    let mut objects: HashMap<String, BTreeMap<String, String>> = HashMap::new();
    let mut files = BTreeSet::new();
    let tree = git.run(&["ls-tree", "-r", "-z", "--full-tree", head])?;
    for entry in nul(&tree) {
        // "<mode> <type> <object>\t<path>"
        let Some((meta, path)) = entry.split_once('\t') else {
            continue;
        };
        let mut meta = meta.split(' ').skip(1);
        files.insert(path.to_owned());
        if meta.next() == Some("blob")
            && let Some(object) = meta.next()
        {
            let places = objects.entry(object.to_owned()).or_default();
            places.insert(path.to_owned(), String::new());
        }
    }
    let touched = history(git, &ids, &mut objects)?;

    let mut leaks: BTreeSet<String> = BTreeSet::new();
    for (path, place) in files
        .iter()
        .map(|p| (p, ""))
        .chain(touched.iter().map(|(p, c)| (p, c.as_str())))
    {
        // A name can hold a secret itself; then it is not printed.
        if let Some(found) = secrets::scan(path.as_bytes()).first() {
            leaks.insert(format!("a file name{}: {}", within(place), found.rule));
        } else if let Some(rule) = secrets::file_name(path)
            && (place.is_empty() || !files.contains(path))
        {
            leaks.insert(format!("{}{}: {rule}", shown(path), within(place)));
        }
    }
    let mut reader = Objects::open(git)?;
    for id in &ids {
        let short = short(id);
        match reader.read(id)? {
            Some(bytes) => {
                for found in secrets::scan(&bytes) {
                    leaks.insert(format!(
                        "the message or author of commit {short}: {}",
                        found.rule
                    ));
                }
            }
            None => {
                leaks.insert(format!("commit {short}: too large to scan"));
            }
        }
    }
    for (object, places) in &objects {
        let problems: Vec<String> = match reader.read(object)? {
            None => vec!["too large to scan".to_owned()],
            Some(bytes) if bytes.starts_with(b"version https://git-lfs.github.com/spec/") => {
                vec![
                    "kept in Git LFS, which this cannot scan and the shared build does not fetch"
                        .to_owned(),
                ]
            }
            Some(bytes) => secrets::scan(&bytes)
                .into_iter()
                .map(|f| format!("line {}: {}", f.line, f.rule))
                .collect(),
        };
        for problem in problems {
            for (path, commit) in places {
                leaks.insert(format!("{}{}, {problem}", shown(path), within(commit)));
            }
        }
    }
    if leaks.is_empty() {
        return Ok(Exposure {
            files,
            commits,
            touched,
            people,
        });
    }
    let more = leaks.len().saturating_sub(MAX_LISTED);
    let mut list: Vec<String> = leaks.into_iter().take(MAX_LISTED).collect();
    if more > 0 {
        list.push(format!("and {more} more"));
    }
    Err(format!(
        "these look like secrets and would become public (the values are not shown):\n  {}\n\
         Nothing was changed or published. If one is real, revoke it where it was issued: it \
         may have been copied already. Then remove it from the files and also from the \
         history (https://docs.github.com/en/authentication/keeping-your-account-and-data-secure/\
         removing-sensitive-data-from-a-repository), and run this again. The scan knows common \
         kinds only: look through the rest yourself too.",
        list.join("\n  ")
    ))
}

/// The path for a message, hidden when it holds a secret itself.
fn shown(path: &str) -> String {
    if secrets::scan(path.as_bytes()).is_empty() {
        clean_line(path)
    } else {
        "a file with a hidden name".into()
    }
}

fn within(commit: &str) -> String {
    if commit.is_empty() {
        String::new()
    } else {
        format!(" (in commit {commit})")
    }
}

fn short(id: &str) -> String {
    id.chars().take(10).collect()
}

fn nul(out: &Output) -> Vec<String> {
    out.stdout
        .split(|b| *b == 0)
        .filter(|part| !part.is_empty())
        .map(|part| String::from_utf8_lossy(part).into_owned())
        .collect()
}

/// Those of the commits that this repository has too.
fn present(git: &Git, commits: &[String]) -> Result<Vec<String>, String> {
    if commits.is_empty() {
        return Ok(Vec::new());
    }
    let asked = commits.join("\n") + "\n";
    let out = git.feed(
        &["cat-file", "--batch-check=%(objectname) %(objecttype)"],
        asked.into_bytes(),
    )?;
    Ok(out
        .text()
        .lines()
        .filter_map(|l| l.strip_suffix(" commit").or_else(|| l.strip_suffix(" tag")))
        .map(str::to_owned)
        .collect())
}

type Commits = (Vec<String>, Vec<Commit>, BTreeSet<String>);

fn commits(git: &Git, range: String) -> Result<Commits, String> {
    let out = git.feed(
        &[
            "log",
            "--stdin",
            "--reverse",
            "-z",
            "--no-color",
            "--date=short",
            "--format=%H%n%an <%ae>%n%cn <%ce>%n%ad%n%s",
        ],
        range.into_bytes(),
    )?;
    let (mut ids, mut commits, mut people) = (Vec::new(), Vec::new(), BTreeSet::new());
    for entry in nul(&out) {
        let mut lines = entry.splitn(5, '\n');
        let mut next = || lines.next().unwrap_or_default().to_owned();
        let (id, author, committer, date, subject) = (next(), next(), next(), next(), next());
        commits.push(Commit {
            short: short(&id),
            date,
            author: author.clone(),
            subject,
        });
        people.extend([author, committer]);
        ids.push(id);
    }
    if ids.len() > MAX_ENTRIES {
        return Err("the history is too large to check".into());
    }
    Ok((ids, commits, people))
}

/// Adds every file version in the commits to `objects`, and returns the
/// paths they touch with the first commit of each.
fn history(
    git: &Git,
    ids: &[String],
    objects: &mut HashMap<String, BTreeMap<String, String>>,
) -> Result<BTreeMap<String, String>, String> {
    let mut touched = BTreeMap::new();
    if ids.is_empty() {
        return Ok(touched);
    }
    let out = git.feed(
        &[
            "diff-tree",
            "--stdin",
            "--root",
            "-r",
            "-m",
            "-z",
            "--raw",
            "--no-abbrev",
            "--no-renames",
        ],
        (ids.join("\n") + "\n").into_bytes(),
    )?;
    let mut commit = String::new();
    let mut parts = out.stdout.split(|b| *b == 0);
    let mut entries = 0;
    while let Some(part) = parts.next() {
        let text = String::from_utf8_lossy(part);
        let Some(meta) = text.strip_prefix(':') else {
            // A commit starts its own list, once per parent.
            if !text.is_empty() {
                commit = short(&text);
            }
            continue;
        };
        // ":<old mode> <new mode> <old object> <new object> <status>"
        let path = parts.next().unwrap_or_default();
        let path = String::from_utf8_lossy(path).into_owned();
        let mut meta = meta.split(' ').skip(1);
        let mode = meta.next().unwrap_or_default();
        let object = meta.nth(1).unwrap_or_default();
        entries += 1;
        if entries > MAX_ENTRIES {
            return Err("the history is too large to check".into());
        }
        touched
            .entry(path.clone())
            .or_insert_with(|| commit.clone());
        // 0 is a deleted file, 160000 a submodule.
        if mode.trim_start_matches('0').is_empty() || mode == "160000" {
            continue;
        }
        objects
            .entry(object.to_owned())
            .or_default()
            .entry(path)
            .or_insert_with(|| commit.clone());
    }
    Ok(touched)
}

/// Reads objects from one `git cat-file --batch`.
struct Objects {
    child: Child,
    ask: ChildStdin,
    answer: BufReader<ChildStdout>,
}

impl Objects {
    fn open(git: &Git) -> Result<Self, String> {
        let mut child = git
            .command(&["cat-file", "--batch"])
            // A partial clone would otherwise fetch while this waits.
            .env("GIT_NO_LAZY_FETCH", "1")
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::null())
            .spawn()
            .map_err(|e| format!("cannot run git: {e}"))?;
        match (child.stdin.take(), child.stdout.take()) {
            (Some(ask), Some(answer)) => Ok(Self {
                child,
                ask,
                answer: BufReader::new(answer),
            }),
            _ => Err("cannot read from git".into()),
        }
    }

    /// The object's bytes; `None` when it is too large to scan.
    fn read(&mut self, object: &str) -> Result<Option<Vec<u8>>, String> {
        let failed = |e: std::io::Error| format!("cannot read the history from git: {e}");
        writeln!(self.ask, "{object}").map_err(failed)?;
        self.ask.flush().map_err(failed)?;
        let mut header = String::new();
        self.answer.read_line(&mut header).map_err(failed)?;
        // "<object> <type> <size>", or "<object> missing"
        let size: u64 = header
            .trim_end()
            .rsplit(' ')
            .next()
            .and_then(|s| s.parse().ok())
            .ok_or_else(|| {
                format!(
                    "the repository lacks the object {}, so it cannot be checked; run `git fsck`",
                    short(object)
                )
            })?;
        // The contents and the line break after them.
        let mut contents = (&mut self.answer).take(size.saturating_add(1));
        if size > MAX_SCAN {
            std::io::copy(&mut contents, &mut std::io::sink()).map_err(failed)?;
            return Ok(None);
        }
        let mut bytes = Vec::new();
        contents.read_to_end(&mut bytes).map_err(failed)?;
        if bytes.len() as u64 != size + 1 {
            return Err("git stopped while its history was read".into());
        }
        bytes.pop();
        Ok(Some(bytes))
    }
}

impl Drop for Objects {
    fn drop(&mut self) {
        let _ = self.child.kill();
        let _ = self.child.wait();
    }
}
