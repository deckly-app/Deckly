//! Keeps what authors and agents read in step with the tool: the SDK book,
//! the skills and the files of a new project. Every `deckly-cli` command and
//! flag they name exists, and what the version on crates.io lacks is said to
//! be missing there. Needs the Deckly repository around this crate; a crate
//! unpacked on its own skips the checks.

#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

use std::collections::{BTreeMap, BTreeSet};
use std::fs;
use std::path::{Path, PathBuf};
use std::process::Command;

/// The help texts of the version on crates.io, not of this source.
const PUBLISHED: &str = include_str!("published/help.txt");
const RELEASED: &str = "docs/sdk/reference/cli.md";
const UNRELEASED: &str = "docs/sdk/reference/cli-unreleased.md";
const SITE: &str = "https://deckly-app.github.io/Deckly/";

/// Each command with its flags.
type Tool = BTreeMap<String, BTreeSet<String>>;

fn repository() -> Option<PathBuf> {
    let dir = std::env::var_os("CARGO_MANIFEST_DIR")
        .map(PathBuf::from)
        .unwrap_or_else(|| env!("CARGO_MANIFEST_DIR").into());
    let root = dir.ancestors().nth(2)?.to_owned();
    root.join("docs/sdk/SUMMARY.md").is_file().then_some(root)
}

fn read(root: &Path, file: &str) -> String {
    let text = fs::read_to_string(root.join(file)).unwrap_or_else(|e| panic!("{file}: {e}"));
    text.replace("\r\n", "\n")
}

fn files(root: &Path, dir: &str, end: &str) -> Vec<String> {
    let mut found = Vec::new();
    for entry in fs::read_dir(root.join(dir)).unwrap().flatten() {
        let path = format!("{dir}/{}", entry.file_name().to_str().unwrap());
        if entry.path().is_dir() {
            found.extend(files(root, &path, end));
        } else if path.ends_with(end) {
            found.push(path);
        }
    }
    found.sort();
    found
}

/// What people and agents read before they have a project.
fn guides(root: &Path) -> Vec<String> {
    let mut all = files(root, "docs/sdk", ".md");
    all.extend(files(root, "skills", ".md"));
    all.push("README.md".into());
    all
}

/// The files a new project gets.
fn templates(root: &Path) -> Vec<String> {
    let dir = "crates/deckly-cli/templates";
    let mut all = files(root, dir, ".md");
    all.extend(files(root, dir, ".yml"));
    all
}

// ---------------------------------------------------------------------
// The tool

fn help(program: &Path, args: &[&str]) -> String {
    let out = Command::new(program).args(args).output().unwrap();
    assert!(out.status.success(), "{args:?}");
    String::from_utf8(out.stdout).unwrap().replace("\r\n", "\n")
}

/// The commands that `deckly-cli help` lists.
fn commands(overview: &str) -> BTreeSet<String> {
    let list = overview.split("Commands:\n").nth(1).unwrap();
    let list = list.split("\n\n").next().unwrap();
    list.lines()
        .filter_map(|l| l.strip_prefix("  ")?.split(' ').next())
        .filter(|c| !c.is_empty() && *c != "help")
        .map(str::to_owned)
        .collect()
}

fn flags(help: &str) -> BTreeSet<String> {
    help.split(|c: char| c.is_whitespace() || "[](),`|".contains(c))
        .filter(|w| is_flag(w))
        .map(str::to_owned)
        .collect()
}

fn is_flag(word: &str) -> bool {
    let name = word.trim_start_matches('-');
    (1..=2).contains(&(word.len() - name.len()))
        && name.starts_with(|c: char| c.is_ascii_alphabetic())
}

/// The same text as in `published/help.txt`, from an installed tool.
fn record(program: &Path) -> String {
    let overview = help(program, &["help"]);
    // In the order of the overview.
    let mut order: Vec<String> = commands(&overview).into_iter().collect();
    order.sort_by_key(|c| overview.find(&format!("\n  {c} ")));
    let mut text = help(program, &["--version"]) + &overview;
    for command in order {
        text += &format!("=== {command}\n{}", help(program, &["help", &command]));
    }
    text
}

fn tool(record: &str) -> Tool {
    let mut parts = record.split("\n=== ");
    let listed = commands(parts.next().unwrap());
    let tool: Tool = parts
        .map(|part| {
            let (name, help) = part.split_once('\n').unwrap();
            (name.to_owned(), flags(help))
        })
        .collect();
    assert_eq!(tool.keys().cloned().collect::<BTreeSet<_>>(), listed);
    tool
}

fn published() -> Tool {
    tool(&PUBLISHED.replace("\r\n", "\n"))
}

fn this() -> Tool {
    tool(&record(Path::new(env!("CARGO_BIN_EXE_deckly-cli"))))
}

/// "0.0.2", from "deckly-cli 0.0.2 (new projects ...".
fn published_version() -> &'static str {
    PUBLISHED.split(' ').nth(1).unwrap()
}

// ---------------------------------------------------------------------
// What a text names

/// The code of a Markdown or YAML text: each line of a code block, and each
/// code span, also one that goes on in the next line.
fn code(text: &str) -> Vec<String> {
    let mut found = Vec::new();
    let mut prose = String::new();
    let mut open = false;
    let mut command = String::new();
    for line in text.lines() {
        if line.trim_start().starts_with("```") {
            open = !open;
            prose.push('\n');
        } else if open {
            command += line.trim();
            if command.ends_with('\\') {
                command.pop();
                continue;
            }
            found.push(std::mem::take(&mut command));
        } else {
            let line = line.trim_start().trim_start_matches("- ");
            if let Some(run) = line.strip_prefix("run: ") {
                found.push(run.to_owned());
            }
            prose += line;
            prose.push('\n');
        }
    }
    for paragraph in prose.split("\n\n") {
        let spans = paragraph.split('`').skip(1).step_by(2);
        found.extend(spans.map(|s| s.replace("\\|", "|").replace('\n', " ")));
    }
    found
}

/// The `deckly-cli` commands in a text: the command, its first word after
/// that, and its flags.
fn named(text: &str) -> Vec<(String, Option<String>, Vec<String>)> {
    let mut found = Vec::new();
    for code in code(text) {
        let code = code.trim_start_matches("$ ");
        let Some(rest) = ["deckly-cli ", "cargo deckly "]
            .iter()
            .find_map(|start| code.strip_prefix(start))
        else {
            continue;
        };
        let mut words = rest
            .split(' ')
            .filter(|w| !w.is_empty())
            .take_while(|w| !["|", "&&", ";", "#", ">"].contains(w))
            .peekable();
        if words.peek() == Some(&"help") {
            words.next();
        }
        let Some(command) = words.next() else {
            continue;
        };
        // `deckly-cli <command>`, `deckly-cli ...`, `deckly-cli --version`
        if !command.starts_with(|c: char| c.is_ascii_lowercase()) {
            continue;
        }
        let words: Vec<&str> = words.collect();
        let first = words
            .first()
            .filter(|w| w.starts_with(|c: char| c.is_ascii_lowercase()));
        found.push((
            command.to_owned(),
            first.map(|w| (*w).to_owned()),
            words
                .iter()
                .filter(|w| is_flag(w))
                .map(|w| w.split('=').next().unwrap().to_owned())
                .collect(),
        ));
    }
    found
}

/// What `text` names that `tool` does not have.
fn lacks(tool: &Tool, text: &str) -> Vec<String> {
    let mut missing = Vec::new();
    for (command, first, flags) in named(text) {
        // `new` is another name for `create`.
        let known = if command == "new" { "create" } else { &command };
        let Some(has) = tool.get(known) else {
            missing.push(command);
            continue;
        };
        let words: &[&str] = match known {
            "marketplace" => &["init"],
            "release" => &["patch", "minor", "major", "current"],
            _ => &[],
        };
        if let Some(first) = first.filter(|f| !words.is_empty() && !words.contains(&f.as_str())) {
            missing.push(format!("{command} {first}"));
        }
        let unknown = flags.into_iter().filter(|f| !has.contains(f));
        missing.extend(unknown.map(|f| format!("{command} {f}")));
    }
    missing
}

/// Whether the text has this flag, whole, in code.
fn shows(text: &str, flag: &str) -> bool {
    code(text)
        .iter()
        .any(|c| c.split([' ', ',', '|']).any(|w| w == flag))
}

// ---------------------------------------------------------------------

#[test]
fn every_named_command_and_flag_exists() {
    let Some(root) = repository() else { return };
    let tool = this();
    let mut count = 0;
    for file in guides(&root).into_iter().chain(templates(&root)) {
        let text = read(&root, &file);
        assert_eq!(lacks(&tool, &text), Vec::<String>::new(), "{file}");
        count += named(&text).len();
        // A flag on its own, as in the tables, belongs to some command.
        for code in code(&text) {
            let flag = code.split([' ', '=', '|']).next().unwrap_or_default();
            let others = ["--describe", "--draft", "--prerelease"];
            assert!(
                !flag.starts_with("--")
                    || !is_flag(flag)
                    || others.contains(&flag)
                    || tool.values().any(|has| has.contains(flag)),
                "{file} names {flag}, which no command has"
            );
        }
    }
    assert!(count > 80, "only {count} commands found");
}

#[test]
fn a_wrong_command_or_flag_is_noticed() {
    let tool = this();
    let text = "Run `deckly-cli pack\n--mrege a b`, then:\n\n```sh\n$ deckly-cli lnik\n\
                deckly-cli release huge \\\n  --yes\ndeckly-cli validate --no-start | cat -v\n```\n";
    assert_eq!(
        lacks(&tool, text),
        ["lnik", "release huge", "release --yes", "pack --mrege"]
    );
}

/// A reader has the version from crates.io. A page that names more says so,
/// with a link to the page about it.
#[test]
fn a_guide_says_what_the_published_version_lacks() {
    let Some(root) = repository() else { return };
    let published = published();
    for file in guides(&root) {
        if file == UNRELEASED {
            continue;
        }
        let text = read(&root, &file);
        let missing = lacks(&published, &text);
        assert!(
            missing.is_empty() || text.contains("cli-unreleased."),
            "{file} names {missing:?}, which the published deckly-cli lacks, and does not link \
             to cli-unreleased"
        );
        if file == RELEASED {
            assert_eq!(missing, Vec::<String>::new(), "{file}");
        }
    }
    // GitHub installs the published tool to run these.
    let workflow = "crates/deckly-cli/templates/common/release.yml";
    let workflow = read(&root, workflow);
    assert!(named(&workflow).len() >= 2);
    assert_eq!(lacks(&published, &workflow), Vec::<String>::new());
}

#[test]
fn the_two_reference_pages_cover_the_tool() {
    let Some(root) = repository() else { return };
    let (released, unreleased) = (read(&root, RELEASED), read(&root, UNRELEASED));
    let (published, this) = (published(), this());
    for page in [&released, &unreleased] {
        assert!(page.contains(published_version()), "the version is missing");
    }
    for (command, flags) in &published {
        assert!(shows(&released, command), "{RELEASED} lacks {command}");
        for flag in flags {
            assert!(shows(&released, flag), "{RELEASED} lacks {command} {flag}");
        }
    }
    let mut missing = BTreeSet::new();
    for (command, flags) in &this {
        let has = published.get(command);
        if has.is_none() {
            missing.insert(match command.as_str() {
                "marketplace" => "marketplace init".to_owned(),
                _ => command.clone(),
            });
        }
        for flag in flags {
            if has.is_some_and(|has| has.contains(flag)) {
                continue;
            }
            assert!(
                shows(&unreleased, flag),
                "{UNRELEASED} lacks {command} {flag}"
            );
            if has.is_some() {
                missing.insert(format!("{command} {flag}"));
            }
        }
    }
    // The table at the top lists exactly these: nothing that is out already.
    let table = unreleased.split("| --- | --- | --- |\n").nth(1).unwrap();
    let rows = table.split("\n\n").next().unwrap().lines();
    let rows: BTreeSet<String> = rows
        .map(|row| row.split('`').nth(1).unwrap().to_owned())
        .collect();
    assert_eq!(rows, missing, "{UNRELEASED}");
}

/// Compares the recorded help with an installed tool:
/// `DECKLY_PUBLISHED_CLI=<path> cargo test -p deckly-cli --test docs -- --ignored`
#[test]
#[ignore = "needs the deckly-cli from crates.io in DECKLY_PUBLISHED_CLI"]
fn the_recorded_help_is_that_of_the_published_tool() {
    let program = std::env::var_os("DECKLY_PUBLISHED_CLI").expect("DECKLY_PUBLISHED_CLI");
    let now = record(Path::new(&program));
    if now != PUBLISHED.replace("\r\n", "\n") {
        let file = Path::new(env!("CARGO_TARGET_TMPDIR")).join("help.txt");
        fs::write(&file, now).unwrap();
        panic!(
            "tests/published/help.txt is of another version; replace it with {}",
            file.display()
        );
    }
}

/// Links to the book's site and to files on `main`, also those the tool
/// prints or writes into a project.
#[test]
fn links_to_the_book_and_the_repository_lead_somewhere() {
    let Some(root) = repository() else { return };
    let mut all = guides(&root);
    all.extend(templates(&root));
    all.extend(files(&root, "crates/deckly-cli/src", ".rs"));
    let mut count = 0;
    for file in all {
        let text = read(&root, &file);
        let links = |start: &str| -> Vec<String> {
            text.split(start)
                .skip(1)
                .map(|rest| {
                    let end = rest.find(|c: char| c.is_whitespace() || ")>\"`".contains(c));
                    let link = &rest[..end.unwrap_or(rest.len())];
                    link.trim_end_matches(['.', ',', ';', ':']).to_owned()
                })
                .collect()
        };
        for link in links(SITE) {
            count += 1;
            let (page, anchor) = link.split_once('#').unwrap_or((&link, ""));
            if ["", "llms.txt", "llms-full.txt"].contains(&page) || page.starts_with("api/") {
                continue;
            }
            let name = page
                .strip_suffix(".html")
                .or_else(|| page.strip_suffix(".md"));
            let name = name.unwrap_or_else(|| panic!("{file}: {link} is no page"));
            let page = root.join(format!("docs/sdk/{name}.md"));
            assert!(page.is_file(), "{file}: the book has no page {link}");
            assert!(
                anchor.is_empty(),
                "{file}: link to the page, not to {anchor}"
            );
        }
        for start in [
            "https://github.com/deckly-app/Deckly/blob/main/",
            "https://github.com/deckly-app/Deckly/tree/main/",
            "https://raw.githubusercontent.com/deckly-app/Deckly/main/",
        ] {
            for link in links(start) {
                count += 1;
                assert!(root.join(&link).exists(), "{file}: there is no {link}");
            }
        }
    }
    assert!(count > 30, "only {count} links found");
}

/// Making a plugin and publishing it are two skills, and each public step
/// has an approval of its own.
#[test]
fn only_the_publication_skill_publishes() {
    let Some(root) = repository() else { return };
    let create = read(&root, "skills/create-deckly-plugin/SKILL.md");
    for (command, ..) in named(&create) {
        assert!(
            !["marketplace", "release", "publish"].contains(&command.as_str()),
            "the create skill runs {command}"
        );
    }
    assert!(!create.contains("--approve") && create.contains("publish-deckly-plugin/SKILL.md"));
    let publish = read(&root, "skills/publish-deckly-plugin/SKILL.md");
    for stop in [
        "**A. Public repository**",
        "**B. Release**",
        "**C. Submission**",
        "--approve-repository",
        "--approve-release",
        "--approve-submission",
        "End your turn and wait",
        "It is **not** in the Marketplace yet",
    ] {
        assert!(
            publish.contains(stop),
            "the publication skill lacks {stop:?}"
        );
    }
    let agents = read(&root, "crates/deckly-cli/templates/common/AGENTS.md");
    assert!(agents.contains("Stop and ask before each of these"));
    assert!(agents.contains("skills/publish-deckly-plugin/SKILL.md"));
}

/// The messages that "When something fails" explains are those of the tool.
#[test]
fn the_explained_messages_exist() {
    let Some(root) = repository() else { return };
    let mut source = String::new();
    for file in files(&root, "crates/deckly-cli/src", ".rs") {
        let mut lines = read(&root, &file);
        // Put strings that go on in the next line together.
        while let Some(at) = lines.find("\\\n") {
            let rest = lines[at + 2..].trim_start().to_owned();
            lines.truncate(at);
            source += &lines;
            lines = rest;
        }
        source += &lines;
    }
    let page = read(&root, "docs/sdk/publish/problems.md").replace('\n', " ");
    let messages: Vec<&str> = page
        .split("**\"")
        .skip(1)
        .map(|rest| rest.split("\"**").next().unwrap())
        .collect();
    assert!(messages.len() > 15);
    for message in messages {
        assert!(source.contains(message), "the tool never says {message:?}");
    }
}
