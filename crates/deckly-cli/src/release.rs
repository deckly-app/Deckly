//! `release`: a new version of the plugin on the author's own GitHub
//! repository. The order is fixed: look at everything, check a copy of what
//! would be released, show it, get the approvals, and only then change
//! anything. Creating a public repository and releasing are two approvals.
//!
//! The package itself is built on GitHub, by the workflow this writes. It
//! submits nothing to the Marketplace.

use crate::args::{Bump, ReleaseArgs};
use crate::exposure::{self, Exposure};
use crate::project::{Project, cargo};
use crate::repo::{Answer, Gh, Git, Slug, clean, clean_line};
use crate::{build, bump, prompt, secrets, term, validate};
use semver::Version;
use serde_json::Value;
use std::collections::BTreeMap;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};

/// Commits listed as the changes since the last version.
const MAX_CHANGES: usize = 50;

/// Where the release goes.
pub struct Target {
    pub slug: Slug,
    /// The git remote; `None` when the repository has to be created.
    remote: Option<String>,
    /// Another address that git pushes to, set in its settings.
    pushes_to: Option<String>,
}

/// The branches and tags on GitHub, each with its commit.
#[derive(Default, PartialEq)]
pub struct Refs {
    pub heads: BTreeMap<String, String>,
    pub tags: BTreeMap<String, String>,
}

/// The author's repository as it is now.
struct State {
    /// The project's folder from the top of the repository, "" or "a/b/".
    prefix: String,
    top: PathBuf,
    branch: String,
    head: String,
}

/// What was checked and would be released.
struct Plan {
    target: Target,
    state: State,
    refs: Refs,
    bump: Bump,
    old: Version,
    new: Version,
    tag: String,
    /// The tag is there already, from an interrupted release.
    tagged: bool,
    /// What that tag says, which is pushed with it.
    tag_text: String,
    checked: Checked,
    exposure: Exposure,
}

pub fn command(args: &ReleaseArgs) -> Result<(), String> {
    let interactive = term::is_interactive();
    let project = Project::find(args.package.as_deref())?;
    let git = Git {
        dir: project.dir.clone(),
        interactive,
        config: Vec::new(),
    };
    let state = state(&git)?;
    let gh = Gh::new(&state.top);
    let login = gh.login()?;
    let (target, refs) = find_target(&git, &gh, args, &project, &login, &state)?;

    let old = Version::parse(&project.version)
        .map_err(|e| format!("Cargo.toml has version {:?}: {e}", project.version))?;
    let old_tag = format!("v{old}");
    let on_github = refs.tags.contains_key(&old_tag);
    let unfinished = !on_github
        && (local_tag(&git, &old_tag)?.as_ref() == Some(&state.head)
            || git.text(&["log", "-1", "--format=%s"])? == format!("Release {old_tag}"));
    let choice = choose(args, &old, on_github, unfinished, interactive)?;
    if choice == Bump::Current && on_github {
        return report(&gh, &target.slug, &old_tag);
    }
    let new = bump::next(&old, choice)?;
    if let Some(approved) = args.approve_release.as_ref().filter(|v| **v != new) {
        return Err(format!(
            "--approve-release is for {approved}, but this would release {new}. Nothing was \
             changed. Look at the preview, then approve {new}"
        ));
    }
    own_versions(choice, target.slug.owner.eq_ignore_ascii_case("deckly-app"))?;
    clean_tree(&git)?;
    let tag = format!("v{new}");
    let tagged = free_tag(&git, &refs, &tag, &state.head, &new)?;
    if target.remote.is_some() {
        on_top_of_github(&git, &target, &refs, &state)?;
    }

    let exposure = crate::step("scan the files and history for likely secrets", || {
        let known: Vec<String> = refs
            .heads
            .values()
            .chain(refs.tags.values())
            .cloned()
            .collect();
        exposure::check(&git, &state.head, &known)
    })?;
    let tag_text = if tagged {
        tag_text(&git, &tag)?
    } else {
        String::new()
    };
    let checked = check_copy(&git, &project, args, &state, &old, &new)?;
    own_versions(choice, checked.id.starts_with("com.deckly."))?;
    if tagged && !checked.paths.is_empty() {
        return Err(format!(
            "the tag {tag} is on a commit without the current release workflow. It is not on \
             GitHub, so it can go: `git tag -d {tag}`, then run this again"
        ));
    }

    let plan = Plan {
        target,
        state,
        refs,
        bump: choice,
        old,
        new,
        tag,
        tagged,
        tag_text,
        checked,
        exposure,
    };
    preview(&git, &plan)?;
    if args.dry_run {
        println!("\nNothing was changed (--dry-run).");
        return Ok(());
    }
    let ask = |what: &str, question: &str| {
        // A question is cut to half the terminal; what it means is not.
        println!("\n{what}");
        prompt::confirm(question, false).map_err(|e| e.to_string())
    };
    let create = plan.target.remote.is_none().then_some(&plan.target.slug);
    if !approvals(
        create,
        &plan.new,
        plan.bump,
        args,
        interactive.then_some(&ask),
    )? {
        println!("\nNothing was changed.");
        return Ok(());
    }
    println!();
    apply(&git, &gh, &plan)
}

// ---------------------------------------------------------------------
// Looking

fn state(git: &Git) -> Result<State, String> {
    let top = git
        .try_run(&["rev-parse", "--show-toplevel"])
        .map_err(|e| format!("{e}. A release needs git: https://git-scm.com/downloads"))?;
    if !top.ok {
        return Err(format!(
            "the project is not in a git repository ({}). Run `git init`, commit the project, \
             and run this again",
            top.problem()
        ));
    }
    let head = git.try_run(&["rev-parse", "-q", "--verify", "HEAD^{commit}"])?;
    if !head.ok {
        return Err("there is no commit yet; commit the project, then run this again".into());
    }
    let branch = git.try_run(&["symbolic-ref", "-q", "--short", "HEAD"])?;
    if !branch.ok {
        return Err(
            "no branch is checked out (a detached HEAD); switch to the branch you release \
             from, such as `git switch main`"
                .into(),
        );
    }
    if git.text(&["rev-parse", "--is-shallow-repository"])? == "true" {
        return Err(
            "this clone has only part of the history, so what becomes public cannot be \
             checked; run `git fetch --unshallow`, then run this again"
                .into(),
        );
    }
    Ok(State {
        prefix: git.text(&["rev-parse", "--show-prefix"])?,
        top: PathBuf::from(top.text()),
        branch: branch.text(),
        head: head.text(),
    })
}

/// The repository to release to, and what it has. Reads only.
fn find_target(
    git: &Git,
    gh: &Gh,
    args: &ReleaseArgs,
    project: &Project,
    login: &str,
    state: &State,
) -> Result<(Target, Refs), String> {
    let named = match (&args.repository, &args.approve_repository) {
        (Some(a), Some(b)) if Slug::parse(a) != Slug::parse(b) => {
            return Err(format!(
                "--repository says {a} and --approve-repository {b}; nothing was changed"
            ));
        }
        (Some(name), _) | (None, Some(name)) => Slug::parse(name),
        (None, None) => None,
    };
    let Some(target) = remote(git)? else {
        let slug = named
            .or_else(|| Slug::parse(&format!("{login}/{}", project.package)))
            .ok_or("give the new repository's name with --repository <owner>/<name>")?;
        if let Answer::Found(_) = gh.get(&format!("repos/{slug}"))? {
            return Err(format!(
                "this project has no git remote, but {slug} exists on GitHub. If it is this \
                 plugin's repository, run `git remote add origin https://github.com/{slug}.git` \
                 and run this again; otherwise pick another name with --repository"
            ));
        }
        let target = Target {
            slug,
            remote: None,
            pushes_to: None,
        };
        return Ok((target, Refs::default()));
    };
    let slug = &target.slug;
    if let Some(named) = named.filter(|n| n != slug) {
        return Err(format!(
            "the project's git remote is {slug}, not {named}; nothing was changed"
        ));
    }
    let Answer::Found(repo) = gh.get(&format!("repos/{slug}"))? else {
        return Err(format!(
            "the git remote names {slug}, which does not exist or which {login} cannot see. \
             Correct it with `git remote set-url`, or log in as its owner with `gh auth login`"
        ));
    };
    if let Some(name) = repo["full_name"].as_str().and_then(Slug::parse)
        && name != *slug
    {
        return Err(format!(
            "{slug} is now called {name}; run `git remote set-url {} https://github.com/{name}.git`",
            target.remote.as_deref().unwrap_or("origin")
        ));
    }
    if repo["archived"] == true {
        return Err(format!(
            "{slug} is archived on GitHub and takes no releases"
        ));
    }
    if repo["permissions"]["push"] != true {
        return Err(format!(
            "{login} may not push to {slug}; log in as someone who may with `gh auth login`"
        ));
    }
    if repo["private"] != false {
        return Err(format!(
            "{slug} is private, and Deckly's shared build needs a public repository. This tool \
             does not change that: check its files and whole history first, make it public on \
             GitHub yourself, then run this again"
        ));
    }
    if repo["fork"] == true {
        println!(
            "  note    {slug} is a fork; GitHub runs no workflows there until you turn them on \
             in its Actions tab"
        );
    }
    let refs = known(git, &target)?;
    // An empty repository takes any branch as its first.
    let default = repo["default_branch"].as_str().unwrap_or_default();
    if !refs.heads.is_empty() && default != state.branch {
        let default = clean_line(default);
        return Err(format!(
            "you are on the branch {}, and {slug} releases from {default}. Bring your changes \
             there, run `git switch {default}`, and run this again",
            clean_line(&state.branch),
        ));
    }
    Ok((target, refs))
}

/// The git remote on GitHub, if there is any remote.
pub fn remote(git: &Git) -> Result<Option<Target>, String> {
    let names = git.text(&["remote"])?;
    let names: Vec<&str> = names.lines().collect();
    let name = match names.as_slice() {
        [] => return Ok(None),
        [one] => *one,
        many if many.contains(&"origin") => "origin",
        many => {
            return Err(format!(
                "there are several git remotes ({}) and none is called origin; name the one to \
                 release to with `git remote rename <name> origin`",
                clean_line(&many.join(", "))
            ));
        }
    };
    let setting = |key: &str| -> Result<Vec<String>, String> {
        let out = git.try_run(&["config", "--get-all", &format!("remote.{name}.{key}")])?;
        Ok(out.text().lines().map(str::to_owned).collect())
    };
    let (urls, push) = (setting("url")?, setting("pushurl")?);
    if urls.len() > 1 || push.len() > 1 {
        return Err(format!(
            "the git remote {name} has several addresses, so a push would go to more places \
             than the preview can show; keep one"
        ));
    }
    let effective = git.text(&["remote", "get-url", name])?;
    let slug = urls
        .first()
        .and_then(|u| Slug::from_url(u))
        .or_else(|| Slug::from_url(&effective))
        .ok_or_else(|| {
            format!(
                "the git remote {name} ({}) is not a GitHub repository; Deckly's shared build \
                 runs on GitHub only",
                clean_line(&effective)
            )
        })?;
    let address = git.text(&["remote", "get-url", "--push", name])?;
    let pushes_to = match Slug::from_url(&address) {
        Some(other) if other != slug => {
            return Err(format!(
                "the git remote {name} reads from {slug} but pushes to {other}; make them the same"
            ));
        }
        Some(_) => None,
        None => Some(address),
    };
    Ok(Some(Target {
        slug,
        remote: Some(name.to_owned()),
        pushes_to,
    }))
}

/// The branches and tags of a remote, given by its name or address.
pub fn refs(git: &Git, remote: &str) -> Result<Refs, String> {
    let out = git
        .network(&["ls-remote", "--heads", "--tags", remote])
        .map_err(|e| login_help(&e))?;
    let mut refs = Refs::default();
    for line in out.text().lines() {
        let Some((commit, name)) = line.split_once('\t') else {
            continue;
        };
        if let Some(head) = name.strip_prefix("refs/heads/") {
            refs.heads.insert(head.to_owned(), commit.to_owned());
        } else if let Some(tag) = name.strip_prefix("refs/tags/") {
            // "v1^{}" follows "v1" and is the commit an annotated tag is on.
            let tag = tag.strip_suffix("^{}").unwrap_or(tag);
            refs.tags.insert(tag.to_owned(), commit.to_owned());
        }
    }
    Ok(refs)
}

fn known(git: &Git, target: &Target) -> Result<Refs, String> {
    match &target.remote {
        Some(remote) => refs(git, remote),
        None => Ok(Refs::default()),
    }
}

fn local_tag(git: &Git, tag: &str) -> Result<Option<String>, String> {
    let name = format!("refs/tags/{tag}^{{commit}}");
    let out = git.try_run(&["rev-parse", "-q", "--verify", &name])?;
    Ok(out.ok.then(|| out.text()))
}

/// The tagger and message of a tag that is here already: the author may have
/// written it by hand, and it becomes public too. Empty for a plain tag.
fn tag_text(git: &Git, tag: &str) -> Result<String, String> {
    let name = format!("refs/tags/{tag}");
    if git.text(&["cat-file", "-t", &name])? != "tag" {
        return Ok(String::new());
    }
    let object = git.run(&["cat-file", "tag", &name])?;
    if let Some(found) = secrets::scan(&object.stdout).first() {
        return Err(format!(
            "the message of the tag {tag} looks like it has a secret ({}; the value is not \
             shown) and would become public. Nothing was changed or published. Delete the tag \
             with `git tag -d {tag}`, then run this again",
            found.rule
        ));
    }
    git.text(&[
        "for-each-ref",
        "--format=%(taggername) %(taggeremail)%0a%(contents)",
        &name,
    ])
}

/// Which version to make, from the flags or by asking.
fn choose(
    args: &ReleaseArgs,
    old: &Version,
    on_github: bool,
    unfinished: bool,
    interactive: bool,
) -> Result<Bump, String> {
    // The same command again, after it was interrupted: the version is in
    // Cargo.toml already and must not go up twice.
    let again = args.approve_release.as_ref() == Some(old) && (on_github || unfinished);
    match args.bump {
        Some(_) if again => Ok(Bump::Current),
        Some(Bump::Current) => Ok(Bump::Current),
        Some(_) if unfinished => Err(format!(
            "version {old} was prepared here but is not on GitHub. Finish it with `deckly-cli \
             release current`; or drop it with `git tag -d v{old}` and `git reset --keep \
             HEAD~1`, after checking with `git log` that the last commit is only that release"
        )),
        Some(bump) => Ok(bump),
        None if unfinished => {
            println!("  note    version {old} was prepared here before; this finishes it");
            Ok(Bump::Current)
        }
        None => {
            let mut options = Vec::new();
            if !on_github {
                options.push((
                    Bump::Current,
                    format!("{old}  the version in Cargo.toml now"),
                ));
            }
            for (bump, what) in [
                (Bump::Patch, "patch: fixes"),
                (Bump::Minor, "minor: new features"),
                (Bump::Major, "major: changes that break what users have"),
            ] {
                options.push((bump, format!("{}  {what}", bump::next(old, bump)?)));
            }
            if !interactive {
                let list: Vec<String> = options
                    .iter()
                    .map(|(b, text)| format!("{:<8} {text}", b.name()))
                    .collect();
                return Err(format!(
                    "say which version to release; nothing was changed:\n  {}",
                    list.join("\n  ")
                ));
            }
            let options: Vec<(Bump, &str)> = options
                .iter()
                .map(|(b, text)| (*b, text.as_str()))
                .collect();
            prompt::select("Version:", &options).map_err(|e| e.to_string())
        }
    }
}

/// Deckly's own plugins stay at 0.0.x until the project's owner decides.
fn own_versions(bump: Bump, own: bool) -> Result<(), String> {
    if own && matches!(bump, Bump::Minor | Bump::Major) {
        return Err(
            "Deckly's own plugins stay at 0.0.x until the project's owner decides otherwise; \
             use patch"
                .into(),
        );
    }
    Ok(())
}

fn clean_tree(git: &Git) -> Result<(), String> {
    let out = git.run(&["status", "--porcelain=v1", "-z", "--untracked-files=normal"])?;
    if out.stdout.is_empty() {
        return Ok(());
    }
    let text = String::from_utf8_lossy(&out.stdout).into_owned();
    let mut list: Vec<String> = text
        .split('\0')
        .filter(|l| !l.is_empty())
        .map(clean_line)
        .collect();
    let more = list.len().saturating_sub(20);
    list.truncate(20);
    if more > 0 {
        list.push(format!("and {more} more"));
    }
    Err(format!(
        "there are changes that are not committed:\n  {}\nCommit them, or put them aside with \
         `git stash -u`, then run this again. Nothing was changed",
        list.join("\n  ")
    ))
}

/// Whether the tag is there already, on this commit and only here.
fn free_tag(git: &Git, refs: &Refs, tag: &str, head: &str, new: &Version) -> Result<bool, String> {
    if refs.tags.contains_key(tag) {
        return Err(format!(
            "{tag} is on GitHub already, and a version is never released twice. Set a version \
             above {new} in Cargo.toml and Cargo.lock, commit, and run `deckly-cli release current`"
        ));
    }
    match local_tag(git, tag)? {
        None => Ok(false),
        Some(at) if at == head => Ok(true),
        Some(at) => Err(format!(
            "the tag {tag} exists here on another commit ({at:.10}) and is not on GitHub. If it \
             is left over, delete it with `git tag -d {tag}`, then run this again"
        )),
    }
}

/// The branch must be what GitHub has, plus maybe commits of one's own.
fn on_top_of_github(git: &Git, target: &Target, refs: &Refs, state: &State) -> Result<(), String> {
    let Some(theirs) = refs.heads.get(&state.branch) else {
        return Ok(());
    };
    let remote = target.remote.as_deref().unwrap_or("origin");
    let branch = clean_line(&state.branch);
    let known = git
        .try_run(&["cat-file", "-e", &format!("{theirs}^{{commit}}")])?
        .ok;
    let above = |a: &str, b: &str| -> Result<bool, String> {
        Ok(git.try_run(&["merge-base", "--is-ancestor", a, b])?.ok)
    };
    if known && above(theirs, &state.head)? {
        return Ok(());
    }
    if known && above(&state.head, theirs)? {
        return Err(format!(
            "{branch} is behind GitHub; run `git pull --ff-only {remote} {branch}`, then run \
             this again"
        ));
    }
    Err(format!(
        "GitHub has commits on {branch} that are not here. Run `git pull --rebase {remote} \
         {branch}`, check the result, then run this again. This tool never overwrites them"
    ))
}

// ---------------------------------------------------------------------
// Checking a copy

/// The outcome of the checks on a copy of the commit.
struct Checked {
    id: String,
    name: String,
    /// The files the release commit changes, from the repository's top.
    paths: Vec<String>,
    cargo_toml: String,
    cargo_lock: String,
    package: String,
    workflow: String,
    diff: String,
    /// The contents of the whole release commit, as git names them.
    tree: String,
    /// Other workflows that also run on tags.
    others: Vec<String>,
}

/// Makes the release commit's contents in a temporary checkout, and tests
/// and builds them there as GitHub will: only what is committed, with the
/// locked dependencies. The author's files and repository stay untouched;
/// only Cargo's target folder is reused.
fn check_copy(
    git: &Git,
    project: &Project,
    args: &ReleaseArgs,
    state: &State,
    old: &Version,
    new: &Version,
) -> Result<Checked, String> {
    let temporary = |e: std::io::Error| format!("cannot use a temporary folder: {e}");
    let temp = tempfile::Builder::new()
        .prefix("deckly-release-")
        .tempdir()
        .map_err(temporary)?;
    let temp_path = PathBuf::from(plain(&temp.path().canonicalize().map_err(temporary)?));
    let hooks = temp_path.join("no-hooks");
    std::fs::create_dir(&hooks).map_err(temporary)?;
    let top = temp_path.join("plugin");
    let copy_git = Git {
        dir: temp_path.clone(),
        interactive: git.interactive,
        config: vec![
            format!("core.hooksPath={}", plain(&hooks)),
            // The shared build keeps line endings as committed too.
            "core.autocrlf=false".into(),
        ],
    };
    copy_git.run(&[
        "clone",
        "-q",
        "--shared",
        "--no-checkout",
        "--template=",
        "--",
        &plain(&state.top),
        "plugin",
    ])?;
    let copy_git = Git {
        dir: top.clone(),
        ..copy_git
    };
    copy_git.run(&["checkout", "-q", "--detach", &state.head])?;

    let copy = Project::find_in(&top.join(&state.prefix), args.package.as_deref())
        .map_err(|e| format!("the committed project does not work on its own: {e}"))?;
    let lock_file = copy.workspace_root.join("Cargo.lock");
    if !lock_file.is_file() {
        return Err(
            "Cargo.lock is not committed, and the shared build needs it. Run `cargo check`, \
             take Cargo.lock out of .gitignore if it is there, commit it, and run this again"
                .into(),
        );
    }
    let (toml_path, lock_path) = (
        relative(&copy.manifest_path, &top)?,
        relative(&lock_file, &top)?,
    );
    let mut paths = Vec::new();
    if old != new {
        let (old, new) = (old.to_string(), new.to_string());
        let toml = bump::cargo_toml(&read(&copy.manifest_path)?, &old, &new)?;
        let lock = bump::cargo_lock(&read(&lock_file)?, &copy.package, &old, &new)?;
        write(&copy.manifest_path, toml.as_bytes())?;
        write(&lock_file, lock.as_bytes())?;
        paths.extend([toml_path.clone(), lock_path.clone()]);
    }
    crate::step("resolve the locked dependencies", || locked(&copy, &top))?;
    println!("          Testing and building a copy with version {new}; Cargo's output follows.");
    crate::step("cargo test", || test(&copy, &project.target_dir))?;
    // Not in target/deckly: Deckly may be running a linked plugin there.
    let assembled = project.target_dir.join("deckly-release");
    let built = build::build_locked(
        &Project {
            target_dir: assembled.clone(),
            ..copy.clone()
        },
        &project.target_dir,
    )
    .and_then(|built| validate::run(&built.dir, true));
    let _ = std::fs::remove_dir_all(&assembled);
    let manifest = built?;
    if manifest.version != new.to_string() {
        return Err(format!(
            "the plugin says it is version {}, but Cargo.toml says {new}. Let the code take \
             the version from Cargo.toml: `plugin!` does, or env!(\"CARGO_PKG_VERSION\")",
            clean_line(&manifest.version)
        ));
    }

    let workflow = bump::workflow(&manifest.id, &state.prefix)?;
    let file = top.join(bump::WORKFLOW);
    if std::fs::read(&file).ok().as_deref() != Some(workflow.as_bytes()) {
        write(&file, workflow.as_bytes())?;
        paths.push(bump::WORKFLOW.to_owned());
    }
    let mut diff = String::new();
    if !paths.is_empty() {
        let mut add = vec!["add", "--"];
        add.extend(paths.iter().map(String::as_str));
        copy_git.run(&add)?;
        diff = copy_git.text(&[
            "diff",
            "--cached",
            "--no-color",
            "--no-ext-diff",
            "--no-textconv",
        ])?;
    }
    Ok(Checked {
        id: manifest.id,
        name: manifest.name,
        tree: copy_git.text(&["write-tree"])?,
        paths,
        cargo_toml: toml_path,
        cargo_lock: lock_path,
        package: copy.package,
        workflow,
        diff,
        others: other_tag_workflows(&top),
    })
}

/// A path as text for git and Cargo, without Windows' `\\?\` form, which
/// git misreads.
pub fn plain(path: &Path) -> String {
    let text = path.to_string_lossy().into_owned();
    if cfg!(windows)
        && let Some(rest) = text.strip_prefix(r"\\?\")
        && !rest.starts_with("UNC")
    {
        return rest.to_owned();
    }
    text
}

/// A file's path from the top of the repository, as git writes it.
fn relative(file: &Path, top: &Path) -> Result<String, String> {
    let real = |p: &Path| p.canonicalize().unwrap_or_else(|_| p.to_owned());
    let (file, top) = (real(file), real(top));
    let rel = file.strip_prefix(&top).map_err(|_| {
        "the plugin's Cargo workspace reaches outside its git repository; the shared build \
         gets only the repository"
            .to_owned()
    })?;
    let parts: Vec<String> = rel
        .components()
        .map(|c| c.as_os_str().to_string_lossy().into_owned())
        .collect();
    Ok(parts.join("/"))
}

fn read(path: &Path) -> Result<String, String> {
    std::fs::read_to_string(path).map_err(|e| format!("cannot read {}: {e}", path.display()))
}

/// Writes a file, and its folder when that is missing.
fn write(path: &Path, bytes: &[u8]) -> Result<(), String> {
    path.parent()
        .map_or(Ok(()), std::fs::create_dir_all)
        .and_then(|()| std::fs::write(path, bytes))
        .map_err(|e| format!("cannot write {}: {e}", path.display()))
}

/// Cargo.lock fits Cargo.toml, and nothing comes from a folder outside the
/// repository, which GitHub would not have.
fn locked(copy: &Project, top: &Path) -> Result<(), String> {
    let out = Command::new(cargo())
        .args(["metadata", "--locked", "--format-version", "1"])
        .current_dir(&copy.dir)
        .stdin(Stdio::null())
        .output()
        .map_err(|e| format!("cannot run cargo: {e}"))?;
    if !out.status.success() {
        return Err(format!(
            "a clean checkout does not resolve with its Cargo.lock:\n{}\nRun `cargo check`, \
             commit Cargo.lock, and run this again",
            clean(String::from_utf8_lossy(&out.stderr).trim())
        ));
    }
    let meta: Value = serde_json::from_slice(&out.stdout)
        .map_err(|e| format!("cannot read cargo metadata: {e}"))?;
    let outside: Vec<&str> = meta["packages"]
        .as_array()
        .into_iter()
        .flatten()
        .filter(|p| p["source"].is_null())
        .filter(|p| {
            p["manifest_path"]
                .as_str()
                .is_none_or(|m| relative(Path::new(m), top).is_err())
        })
        .filter_map(|p| p["name"].as_str())
        .collect();
    if outside.is_empty() {
        return Ok(());
    }
    Err(format!(
        "{} comes from a folder outside this repository, which GitHub does not have. Use the \
         published version in Cargo.toml, commit, and run this again",
        outside.join(", ")
    ))
}

fn test(copy: &Project, target: &Path) -> Result<(), String> {
    let status = Command::new(cargo())
        .args(["test", "--locked", "--target-dir"])
        .arg(target)
        .current_dir(&copy.dir)
        .stdin(Stdio::null())
        .status()
        .map_err(|e| format!("cannot run cargo: {e}"))?;
    if status.success() {
        return Ok(());
    }
    Err(
        "the tests fail on a clean checkout; cargo's messages are above. Fix them, commit, and \
         run this again. Nothing was changed"
            .into(),
    )
}

/// Other workflows with a `tags` trigger, which the pushed tag may start.
fn other_tag_workflows(top: &Path) -> Vec<String> {
    let mut found: Vec<String> = std::fs::read_dir(top.join(".github").join("workflows"))
        .into_iter()
        .flatten()
        .flatten()
        .filter(|e| {
            std::fs::read_to_string(e.path())
                .is_ok_and(|t| t.lines().any(|l| l.trim_start().starts_with("tags:")))
        })
        .map(|e| e.file_name().to_string_lossy().into_owned())
        .filter(|name| name != "release.yml")
        .collect();
    found.sort();
    found
}

// ---------------------------------------------------------------------
// Showing and asking

fn preview(git: &Git, plan: &Plan) -> Result<(), String> {
    let (target, checked, exposure) = (&plan.target, &plan.checked, &plan.exposure);
    println!(
        "\n{}\n",
        term::bold("Release preview. Nothing has been changed yet.")
    );
    let row = |label: &str, value: String| {
        println!("  {}  {value}", term::dim(format!("{label:<10}")));
    };
    row(
        "Plugin",
        format!("{} ({})", clean_line(&checked.name), checked.id),
    );
    row(
        "Version",
        if plan.old == plan.new {
            format!("{} (as in Cargo.toml)", plan.new)
        } else {
            format!("{} -> {} ({})", plan.old, plan.new, plan.bump.name())
        },
    );
    row(
        "Tag",
        format!(
            "{} on the branch {}",
            plan.tag,
            clean_line(&plan.state.branch)
        ),
    );
    let new = if target.remote.is_none() {
        " (public, to be created)"
    } else {
        ""
    };
    row(
        "Repository",
        format!("https://github.com/{}{new}", target.slug),
    );
    if let Some(address) = &target.pushes_to {
        row("Pushes to", clean_line(address));
    }
    if !plan.tagged {
        // "Name <mail> 1700000000 +0100"
        let who = git.text(&["var", "GIT_COMMITTER_IDENT"]).map_err(|e| {
            format!("{e}\nSet git config user.name and user.email, then run this again")
        })?;
        let who = who.rsplitn(3, ' ').last().unwrap_or_default();
        row("Made by", format!("{} (public)", clean_line(who)));
    }

    if !plan.tag_text.is_empty() {
        println!("\nThe tag is here already and becomes public with this text:");
        for line in plan.tag_text.lines() {
            println!("  {}", clean_line(line));
        }
    }

    changes(git, plan)?;
    if checked.paths.is_empty() {
        println!("\nFiles changed for the release: none");
    } else {
        println!(
            "\nFiles changed for the release, as one commit \"Release {}\":\n",
            plan.tag
        );
        for line in checked.diff.lines() {
            println!("  {}", clean_line(line));
        }
    }
    for name in &checked.others {
        println!(
            "\nNote: the workflow {} also mentions tags; the new tag may start it.",
            clean_line(name)
        );
    }

    if plan.refs.heads.is_empty() {
        everything(plan);
    } else if exposure.commits.is_empty() {
        println!("\nGitHub has every other commit already; nothing else becomes public.");
    } else {
        println!(
            "\nAlso becomes public: {} not on GitHub yet, with full messages",
            count(exposure.commits.len(), "commit")
        );
        list_commits(exposure);
        println!("\nFiles in those commits, also where a later one deletes them:");
        for path in exposure.touched.keys() {
            println!("  {}", clean_line(path));
        }
        people(exposure);
    }
    println!(
        "\nThe scan found no likely secrets, but it knows common kinds only and does not look \
         inside\nimages, archives or encoded text. Look through the list yourself."
    );
    println!(
        "\nGitHub then builds the package for Linux, Windows and macOS with Deckly's shared \
         build\nand publishes the release {}. Nothing is submitted to the Deckly Marketplace.",
        plan.tag
    );
    Ok(())
}

/// The commits since the version before.
fn changes(git: &Git, plan: &Plan) -> Result<(), String> {
    let out = git.try_run(&[
        "describe",
        "--tags",
        "--abbrev=0",
        "--match=v[0-9]*",
        &format!("--exclude={}", plan.tag),
        "HEAD",
    ])?;
    if !out.ok {
        println!("\nThere is no earlier version tag.");
        return Ok(());
    }
    let last = out.text();
    let range = format!("refs/tags/{last}..HEAD");
    let log = git.text(&["log", "--no-color", "--format=%s", &range, "--"])?;
    let last = clean_line(&last);
    if log.is_empty() {
        println!("\nNo commits since {last}.");
        return Ok(());
    }
    println!("\nChanges since {last}:");
    for line in log.lines().take(MAX_CHANGES) {
        println!("  {}", clean_line(line));
    }
    let more = log.lines().count().saturating_sub(MAX_CHANGES);
    if more > 0 {
        println!("  and {more} more");
    }
    Ok(())
}

/// The complete list, for a repository that has nothing yet.
fn everything(plan: &Plan) {
    let e = &plan.exposure;
    println!(
        "\nBecomes public, for anyone to read and copy: {} and {} of the branch {}.\n\
         Other branches and tags stay here.",
        count(e.files.len(), "file"),
        count(e.commits.len(), "commit"),
        clean_line(&plan.state.branch)
    );
    println!("\nFiles:");
    for path in &e.files {
        println!("  {}", clean_line(path));
    }
    let gone: Vec<_> = e
        .touched
        .iter()
        .filter(|(path, _)| !e.files.contains(*path))
        .collect();
    if !gone.is_empty() {
        println!("\nDeleted files that stay readable in the history:");
        for (path, commit) in gone {
            println!("  {} (in {commit})", clean_line(path));
        }
    }
    println!("\nHistory, with full messages and every earlier version of the files:");
    list_commits(e);
    people(e);
}

fn list_commits(e: &Exposure) {
    for c in &e.commits {
        println!(
            "  {} {} {}: {}",
            c.short,
            clean_line(&c.date),
            clean_line(&c.author),
            clean_line(&c.subject)
        );
    }
}

fn people(e: &Exposure) {
    println!("\nNames and e-mail addresses in those commits:");
    for person in &e.people {
        println!("  {}", clean_line(person));
    }
}

pub fn count(n: usize, what: &str) -> String {
    format!("{n} {what}{}", if n == 1 { "" } else { "s" })
}

/// Asks a short question after saying what a yes does.
type Ask<'a> = &'a dyn Fn(&str, &str) -> Result<bool, String>;

/// Both approvals, each from its own flag or its own question; `false` when
/// one is refused. `create` is the repository to create, if any. Nothing
/// happens until both are there.
fn approvals(
    create: Option<&Slug>,
    new: &Version,
    bump: Bump,
    args: &ReleaseArgs,
    ask: Option<Ask>,
) -> Result<bool, String> {
    let flagged = args.approve_repository.as_deref().and_then(Slug::parse);
    let create = create.filter(|slug| flagged.as_ref() != Some(slug));
    let release = args.approve_release.as_ref() != Some(new);
    let Some(ask) = ask else {
        let mut missing = Vec::new();
        if let Some(slug) = create {
            missing.push(format!(
                "--approve-repository {slug}   create this public repository with the files and \
                 history above"
            ));
        }
        if release {
            missing.push(format!(
                "--approve-release {new}   commit, tag and push this version"
            ));
        }
        if missing.is_empty() {
            return Ok(true);
        }
        return Err(format!(
            "nothing was changed: there is no terminal to ask in, and approval is missing. \
             After reading the preview, add to `deckly-cli release {}`:\n  {}",
            bump.name(),
            missing.join("\n  ")
        ));
    };
    if let Some(slug) = create
        && !ask(
            &format!(
                "Approval 1 of 2: create the public repository {slug} and publish the files and \
                 history above.\nNothing happens until you also approve the release."
            ),
            &format!("Create {slug}?"),
        )?
    {
        return Ok(false);
    }
    let number = if create.is_some() { " 2 of 2" } else { "" };
    Ok(!release
        || ask(
            &format!(
                "Approval{number}: commit, tag and push version {new}, and start its release."
            ),
            &format!("Release {new}?"),
        )?)
}

// ---------------------------------------------------------------------
// Doing

fn apply(git: &Git, gh: &Gh, plan: &Plan) -> Result<(), String> {
    let (state, tag, slug) = (&plan.state, &plan.tag, &plan.target.slug);
    // The approval was for what the preview showed.
    let now = self::state(git)?;
    if now.head != state.head
        || now.branch != state.branch
        || known(git, &plan.target)? != plan.refs
    {
        return Err(
            "the repository changed after the preview, so nothing was done; run this again".into(),
        );
    }
    clean_tree(git)?;

    let mut commit = state.head.clone();
    if !plan.checked.paths.is_empty() {
        commit = crate::step(&format!("commit \"Release {tag}\""), || {
            commit_files(git, plan)
        })?;
    }
    // From here on a rerun continues where this one stops.
    let left = |e: String| {
        let undo = if commit == state.head {
            String::new()
        } else {
            format!(", then `git reset --keep {:.10}`", state.head)
        };
        format!(
            "{e}\n{tag} is prepared here but not on GitHub. When that is fixed, run \
             `deckly-cli release current` to finish it. To give it up instead: \
             `git tag -d {tag}`{undo}"
        )
    };
    if !plan.tagged {
        crate::step(&format!("tag {tag}"), || {
            let message = format!("{} {}", clean_line(&plan.checked.name), plan.new);
            git.run(&["tag", "-a", "-m", &message, tag, &commit])
        })
        .map_err(left)?;
    }
    let remote = match &plan.target.remote {
        Some(remote) => remote.clone(),
        None => crate::step(&format!("create the public repository {slug}"), || {
            create(git, gh, plan)
        })
        .map_err(left)?,
    };
    crate::step(
        &format!("push {} and {tag}", clean_line(&state.branch)),
        || {
            // Both or neither, never over other commits, and nothing else.
            git.network(&[
                "push",
                "-q",
                "--atomic",
                &remote,
                &format!("{commit}:refs/heads/{}", state.branch),
                &format!("refs/tags/{tag}:refs/tags/{tag}"),
            ])
            .map_err(|e| login_help(&e))
        },
    )
    .map_err(left)?;
    if plan.target.remote.is_none() {
        let upstream = format!("--set-upstream-to={remote}/{}", state.branch);
        let _ = git.try_run(&["branch", "-q", &upstream, &state.branch]);
    }
    println!(
        "\n{tag} is on GitHub, which now builds the package; that takes some minutes. The \
         release is\nthere only when the build has finished.\n  Watch it:   \
         https://github.com/{slug}/actions/workflows/release.yml\n  Or ask:     deckly-cli release \
         current\n  The result: https://github.com/{slug}/releases/tag/{tag}\nThe plugin was not \
         submitted to the Deckly Marketplace."
    );
    Ok(())
}

/// Makes the release commit from the author's own files, and puts them back
/// when that fails.
fn commit_files(git: &Git, plan: &Plan) -> Result<String, String> {
    let checked = &plan.checked;
    let (old, new) = (plan.old.to_string(), plan.new.to_string());
    let mut before: Vec<(PathBuf, Option<Vec<u8>>)> = Vec::new();
    let result = (|| {
        for path in &checked.paths {
            let file = plan.state.top.join(path);
            let text = if *path == checked.cargo_toml {
                bump::cargo_toml(&read(&file)?, &old, &new)?
            } else if *path == checked.cargo_lock {
                bump::cargo_lock(&read(&file)?, &checked.package, &old, &new)?
            } else {
                checked.workflow.clone()
            };
            before.push((file.clone(), std::fs::read(&file).ok()));
            write(&file, text.as_bytes())?;
        }
        // The paths are from the top of the repository.
        let paths: Vec<String> = checked.paths.iter().map(|p| format!(":/{p}")).collect();
        let mut add = vec!["add", "--"];
        add.extend(paths.iter().map(String::as_str));
        git.run(&add)?;
        git.run(&["commit", "-q", "-m", &format!("Release {}", plan.tag)])
    })();
    if let Err(mut e) = result {
        let _ = git.try_run(&["reset", "-q"]);
        for (file, contents) in before {
            let undone = match contents {
                Some(bytes) => std::fs::write(&file, bytes),
                None => std::fs::remove_file(&file),
            };
            if undone.is_err() {
                e.push_str(&format!("\ncould not restore {}", file.display()));
            }
        }
        return Err(format!(
            "{e}\nThe commit was not made and its files were put back. Nothing was published"
        ));
    }
    let tree = git.text(&["rev-parse", "HEAD^{tree}"])?;
    let parent = git.text(&["rev-parse", "HEAD~1"])?;
    if tree != checked.tree || parent != plan.state.head {
        return Err(format!(
            "the commit differs from the preview; a git hook may have changed it. It is only \
             here, nothing was published. Look at it with `git show`, then run `deckly-cli \
             release current` to check and preview it as it is, or undo it with `git reset \
             --keep {:.10}`",
            plan.state.head
        ));
    }
    git.text(&["rev-parse", "HEAD"])
}

/// Creates the empty public repository and returns the new remote's name.
fn create(git: &Git, gh: &Gh, plan: &Plan) -> Result<String, String> {
    let slug = plan.target.slug.to_string();
    let source = plain(&plan.state.top);
    let out = gh.run(&[
        "repo", "create", &slug, "--public", "--source", &source, "--remote", "origin",
    ])?;
    if !out.ok {
        return Err(format!("GitHub did not create {slug}: {}", out.problem()));
    }
    match remote(git)? {
        Some(made) if made.slug == plan.target.slug => {
            Ok(made.remote.unwrap_or_else(|| "origin".into()))
        }
        _ => Err(format!(
            "{slug} was created, but the git remote origin does not lead there; run `git remote \
             add origin https://github.com/{slug}.git`"
        )),
    }
}

/// A failed git connection, with what usually helps.
pub fn login_help(problem: &str) -> String {
    let lower = problem.to_ascii_lowercase();
    let help = if lower.contains("workflow") && lower.contains("scope") {
        "gh's login may not change workflows yet: run `gh auth refresh -s workflow`"
    } else if [
        "could not read username",
        "authentication failed",
        "permission denied",
        "terminal prompts disabled",
        "403",
    ]
    .iter()
    .any(|p| lower.contains(p))
    {
        "git has no working login for GitHub: `gh auth setup-git` lets it use the one from gh, \
         or unlock your SSH key"
    } else {
        return problem.to_owned();
    };
    format!("{problem}\n{help}")
}

/// How a version whose tag is on GitHub is doing. Changes nothing.
fn report(gh: &Gh, slug: &Slug, tag: &str) -> Result<(), String> {
    if let Answer::Found(release) = gh.get(&format!("repos/{slug}/releases/tags/{tag}"))? {
        let packed = release["assets"].as_array().is_some_and(|assets| {
            assets.iter().any(|a| {
                a["state"] == "uploaded"
                    && a["name"]
                        .as_str()
                        .is_some_and(|n| n.ends_with(".decklyPlugin"))
            })
        });
        if packed && release["draft"] != true {
            println!(
                "{tag} is released: https://github.com/{slug}/releases/tag/{tag}\nIt was not \
                 submitted to the Deckly Marketplace. `deckly-cli publish` previews that. For \
                 newer changes, release patch, minor or major."
            );
            return Ok(());
        }
    }
    Err(unfinished(slug, tag, &latest_run(gh, slug, tag)?))
}

/// The newest run of the release workflow for a tag, or null.
pub fn latest_run(gh: &Gh, slug: &Slug, tag: &str) -> Result<Value, String> {
    let runs = gh.get(&format!(
        "repos/{slug}/actions/workflows/release.yml/runs?branch={tag}&per_page=1"
    ))?;
    Ok(match &runs {
        Answer::Found(runs) => runs["workflow_runs"][0].clone(),
        Answer::NotFound => Value::Null,
    })
}

/// Why a tag that is on GitHub has no package, and what to do.
pub fn unfinished(slug: &Slug, tag: &str, run: &Value) -> String {
    let Some(id) = run["id"].as_u64() else {
        return format!(
            "{tag} is on GitHub, but no build has started for it. Check that Actions are on in \
             the repository's settings, then start it: gh workflow run release.yml --ref {tag} \
             -R {slug}"
        );
    };
    let link = format!("https://github.com/{slug}/actions/runs/{id}");
    if run["status"] != "completed" {
        return format!(
            "{tag} is not released yet: GitHub is still building it. Watch {link}, or ask again \
             later"
        );
    }
    format!(
        "{tag} is not released: its build ended without a package ({}). See {link}\nIf GitHub \
         had a passing problem, start it again: gh run rerun {id} -R {slug}\nIf the plugin needs \
         a fix, commit it and run `deckly-cli release patch`; {tag} is public and stays as it is",
        clean_line(run["conclusion"].as_str().unwrap_or("unknown"))
    )
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::cell::RefCell;

    fn args() -> ReleaseArgs {
        ReleaseArgs::default()
    }

    #[test]
    fn creating_and_releasing_are_two_questions() {
        let slug = Slug::parse("ada/clock").unwrap();
        let v = Version::new(0, 0, 2);
        let asked = RefCell::new(Vec::new());
        let run = |answers: &[bool], create: Option<&Slug>, args: &ReleaseArgs| {
            asked.borrow_mut().clear();
            let ask = |_: &str, q: &str| {
                let mut asked = asked.borrow_mut();
                asked.push(q.to_owned());
                Ok(answers[asked.len() - 1])
            };
            approvals(create, &v, Bump::Patch, args, Some(&ask)).unwrap()
        };
        assert!(run(&[true, true], Some(&slug), &args()));
        assert!(asked.borrow()[0].contains("ada/clock"));
        assert!(asked.borrow()[1].contains("0.0.2"));
        // One yes is not the other.
        assert!(!run(&[true, false], Some(&slug), &args()));
        assert!(!run(&[false], Some(&slug), &args()));
        assert_eq!(asked.borrow().len(), 1);
        assert!(run(&[true], None, &args()));
        // A flag answers its own question only.
        let repository = ReleaseArgs {
            approve_repository: Some("ada/clock".into()),
            ..args()
        };
        assert!(!run(&[false], Some(&slug), &repository));
        assert!(asked.borrow()[0].contains("0.0.2"));
        let release = ReleaseArgs {
            approve_release: Some(v.clone()),
            ..args()
        };
        assert!(!run(&[false], Some(&slug), &release));
        assert!(asked.borrow()[0].contains("ada/clock"));
    }

    #[test]
    fn without_a_terminal_each_missing_approval_is_named() {
        let slug = Slug::parse("ada/clock").unwrap();
        let v = Version::new(0, 0, 2);
        let e = approvals(Some(&slug), &v, Bump::Patch, &args(), None).unwrap_err();
        assert!(e.contains("--approve-repository ada/clock"), "{e}");
        assert!(e.contains("--approve-release 0.0.2"), "{e}");
        let release = ReleaseArgs {
            approve_release: Some(v.clone()),
            ..args()
        };
        let e = approvals(Some(&slug), &v, Bump::Patch, &release, None).unwrap_err();
        assert!(!e.contains("--approve-release"), "{e}");
        assert!(approvals(None, &v, Bump::Patch, &release, None).unwrap());
    }

    #[test]
    fn decklys_own_plugins_only_go_up_by_a_patch() {
        assert!(own_versions(Bump::Patch, true).is_ok());
        assert!(own_versions(Bump::Current, true).is_ok());
        assert!(own_versions(Bump::Minor, true).is_err());
        assert!(own_versions(Bump::Major, true).is_err());
        assert!(own_versions(Bump::Major, false).is_ok());
    }

    #[test]
    fn a_failed_connection_says_what_helps() {
        let refused = "refusing to allow an OAuth App to create or update workflow \
                       `.github/workflows/release.yml` without `workflow` scope";
        assert!(login_help(refused).contains("gh auth refresh -s workflow"));
        assert!(login_help("fatal: Authentication failed").contains("gh auth setup-git"));
        assert_eq!(login_help("no route to host"), "no route to host");
    }
}
