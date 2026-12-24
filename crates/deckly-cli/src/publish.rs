//! `publish`: proposes a finished GitHub release to the Deckly Marketplace,
//! as a pull request from the author's own fork of the registry. It looks at
//! everything, shows exactly what would be submitted, and changes nothing
//! before its own approval; the one for `release` does not count.
//!
//! What is submitted comes from GitHub: the attached package, and the
//! listing at the released commit. The author's folder only says which
//! plugin and version. A rerun looks at GitHub first, so it continues after
//! an interruption and never opens a second pull request.

use crate::args::PublishArgs;
use crate::marketplace::{self, Facts};
use crate::project::Project;
use crate::registry::{self, Candidate, Known, Place, Publisher, Registry, Repository};
use crate::release::{self, count, plain};
use crate::repo::{Account, Answer, Gh, Git, Slug, clean, clean_line};
use crate::{bump, pack, prompt, term};
use deckly_plugin_protocol::{Manifest, PROTOCOL};
use semver::Version;
use serde_json::Value;
use std::collections::BTreeSet;
use std::path::Path;

/// The registry's own bounds for a package, packed and unpacked.
const MAX_PACKAGE: u64 = 100_000_000;
const MAX_UNPACKED: u64 = 300_000_000;
/// Commits and files listed as the changes since the published version.
const MAX_CHANGES: usize = 200;

/// The file that GitHub has for the release.
#[derive(Debug, PartialEq)]
struct Asset {
    id: u64,
    name: String,
    bytes: u64,
    /// `sha256:<hex>`; GitHub does not have it for old files.
    digest: Option<String>,
    url: String,
}

/// The release on GitHub, checked.
struct Released {
    repository: Repository,
    version: Version,
    tag: String,
    revision: String,
    asset: Asset,
    sha256: String,
    manifest: Manifest,
    /// What was found out about the build.
    evidence: String,
}

/// Everything that the preview shows and the approval is for.
struct Plan {
    me: Account,
    released: Released,
    publisher: Publisher,
    candidate: Candidate,
    place: Place,
    /// The versions that the open pull request proposes now.
    replaces: Vec<String>,
    /// The published version, and how the record differs from it.
    changes: Option<(Version, String)>,
}

pub fn command(args: &PublishArgs) -> Result<(), String> {
    let interactive = term::is_interactive();
    let project = Project::find(args.package.as_deref())?;
    let version = Version::parse(&project.version)
        .map_err(|e| format!("Cargo.toml has version {:?}: {e}", project.version))?;
    let version = bump::next(&version, crate::args::Bump::Current)?;
    if let Some(approved) = args.approve_submission.as_ref().filter(|v| **v != version) {
        return Err(format!(
            "--approve-submission is for {approved}, but Cargo.toml has version {version}. \
             Nothing was changed. Look at the preview, then approve {version}"
        ));
    }
    let gh = Gh::new(&project.dir);
    let me = gh.account()?;
    let branch = registry::open(&gh)?;

    let git = Git {
        dir: project.dir.clone(),
        interactive,
        config: Vec::new(),
    };
    let (repository, prefix) = repository(&git, &gh)?;

    let temporary = |e: std::io::Error| format!("cannot use a temporary folder: {e}");
    let temp = tempfile::Builder::new()
        .prefix("deckly-publish-")
        .tempdir()
        .map_err(temporary)?;
    let dir = std::path::PathBuf::from(plain(&temp.path().canonicalize().map_err(temporary)?));
    let hooks = dir.join("no-hooks");
    std::fs::create_dir(&hooks).map_err(temporary)?;
    let clean_git = || registry::temporary_git(dir.clone(), &hooks, interactive);

    // The release, as GitHub has it.
    let tag = format!("v{version}");
    let slug = repository.slug.clone();
    let revision = crate::step(&format!("find {tag} on GitHub"), || {
        tagged(&clean_git(), &slug, &tag)
    })?;
    let asset = finished(&gh, &slug, &tag, &version)?;
    let package = dir.join("package.decklyPlugin");
    let (sha256, manifest) = crate::step("download and check the package", || {
        download(&gh, &slug, &asset, &version, &package)
    })?;
    let id = manifest.id.clone();

    // The registry, and who may submit there.
    let registry = crate::step("read the Marketplace registry", || {
        Registry::load(clean_git(), branch, &id)
    })?;
    let releases = registry.releases(&id)?;
    let states = registry.states(&id)?;
    for note in states.accepts(&id)? {
        println!("  note    {note}");
    }
    registry::undecided(&releases, &states, &version)?;
    let publisher = registry.publisher(&id, &manifest.author, &repository, &me)?;
    let evidence = crate::step("check where the package was built", || {
        built(&gh, &package, &slug, &revision, registry.builders())
    })?;

    // The listing, from the released commit and nowhere else.
    let source = crate::step("read the listing at the released commit", || {
        source(clean_git(), &slug, &tag, &revision, &prefix)
    })?;
    let folder = source.dir.join(&prefix);
    let listing = marketplace::check(&folder, &manifest).map_err(|e| {
        format!(
            "{e}\nThat is the listing in the released commit {revision:.10}, which cannot change \
             any more. Correct marketplace/ in your project (`deckly-cli validate \
             --marketplace`), commit it, run `deckly-cli release patch`, then publish that \
             version. Nothing was changed"
        )
    })?;
    same_targets(&listing.targets(), &manifest)?;
    local_edits(&git, &project.dir, &folder)?;

    let mut pictures = listing.pictures(&folder)?;
    let kept = registry.name_pictures(&id, &mut pictures)?;
    let facts = Facts {
        manifest: &manifest,
        repository: &repository.url(),
        revision: &revision,
        url: &asset.url,
        bytes: asset.bytes,
        sha256: &sha256,
    };
    let record = listing.record(&facts, &pictures)?;
    let plugin = publisher.plugin_file(&id, &repository)?;
    let candidate = registry.candidate(&id, version.clone(), plugin, record, pictures, &kept)?;

    let place = crate::step("look for your pull request", || {
        registry.place(&gh, &me, &id, &publisher)
    })?;
    let mut replaces = Vec::new();
    if let (Some(pull), Some(head)) = (&place.pull, &place.head) {
        if registry.proposes(head, &candidate)? {
            for note in &place.notes {
                println!("  note    {note}");
            }
            println!(
                "\n{id} {version} is submitted already, exactly like this: {}\nNothing was \
                 changed. A maintainer reviews it there.",
                pull.url
            );
            return Ok(());
        }
        replaces = registry.proposed(head, &id)?;
    }
    let last = registry::published(&releases, &states);
    let changes = match last {
        Some(last) => Some((
            last.version.clone(),
            registry.record_changes(&id, last, &candidate)?,
        )),
        None => None,
    };
    let plan = Plan {
        me,
        released: Released {
            repository,
            version,
            tag,
            revision,
            asset,
            sha256,
            manifest,
            evidence,
        },
        publisher,
        candidate,
        place,
        replaces,
        changes,
    };
    preview(&registry, &plan);
    if let Some(last) = last {
        source_changes(&source, &plan.released, last)?;
    }
    if let Some(ask) = &plan.publisher.ask {
        println!("\n{ask}");
    }
    if args.dry_run {
        println!("\nNothing was changed (--dry-run).");
        return Ok(());
    }
    if plan.publisher.ask.is_some() {
        return Err(
            "nothing was changed: the Marketplace would refuse this until a maintainer has done \
             what is written above. Then run this again"
                .into(),
        );
    }
    let ask = |what: &str, question: &str| {
        println!("\n{what}");
        prompt::confirm(question, false).map_err(|e| e.to_string())
    };
    if !approved(&plan, args, interactive.then_some(&ask))? {
        println!("\nNothing was changed.");
        return Ok(());
    }
    println!();
    apply(&gh, &registry, &plan)
}

// ---------------------------------------------------------------------
// The release

/// The plugin's repository as GitHub has it, and the project's folder in it.
fn repository(git: &Git, gh: &Gh) -> Result<(Repository, String), String> {
    let first = "release the plugin with `deckly-cli release` first";
    let prefix = git
        .text(&["rev-parse", "--show-prefix"])
        .map_err(|e| format!("the project is not in a git repository ({e}); {first}"))?;
    let slug = release::remote(git)?
        .ok_or_else(|| format!("the project has no git remote on GitHub; {first}"))?
        .slug;
    let Answer::Found(repo) = gh.get(&format!("repos/{slug}"))? else {
        return Err(format!(
            "the git remote names {slug}, which does not exist or which you cannot see; correct \
             it with `git remote set-url`"
        ));
    };
    if repo["private"] != false {
        return Err(format!(
            "{slug} is private, and the Marketplace lists only plugins with a public repository"
        ));
    }
    let name = repo["full_name"].as_str().and_then(Slug::parse);
    let owner = &repo["owner"];
    let (Some(name), Some(login), Some(id)) = (name, owner["login"].as_str(), owner["id"].as_u64())
    else {
        return Err(format!("cannot read GitHub's answer about {slug}"));
    };
    if name != slug {
        return Err(format!(
            "{slug} is now called {name}; run `git remote set-url origin \
             https://github.com/{name}.git`"
        ));
    }
    // GitHub's spelling, which the registry compares with.
    let repository = Repository {
        slug: name,
        owner: Account {
            login: clean_line(login),
            id,
        },
    };
    Ok((repository, prefix))
}

/// The commit of the version's tag on GitHub.
fn tagged(git: &Git, slug: &Slug, tag: &str) -> Result<String, String> {
    release::refs(git, &registry::address(slug))?
        .tags
        .remove(tag)
        .ok_or_else(|| {
            format!(
                "{tag}, the version in Cargo.toml, is not released on GitHub ({slug} has no such \
                 tag). Release it with `deckly-cli release current`, or a new version with \
                 `release patch`, wait for its build, then run this again"
            )
        })
}

/// The package of a release that is complete, or why it is not.
fn finished(gh: &Gh, slug: &Slug, tag: &str, version: &Version) -> Result<Asset, String> {
    let run = release::latest_run(gh, slug, tag)?;
    let Answer::Found(found) = gh.get(&format!("repos/{slug}/releases/tags/{tag}"))? else {
        // GitHub does not find a draft by its tag.
        let drafted = match gh.get(&format!("repos/{slug}/releases?per_page=30"))? {
            Answer::Found(Value::Array(list)) => list
                .iter()
                .any(|r| r["tag_name"] == tag && r["draft"] == true),
            _ => false,
        };
        return Err(if drafted {
            draft(slug, tag)
        } else {
            release::unfinished(slug, tag, &run)
        });
    };
    if found["draft"] != false {
        return Err(draft(slug, tag));
    }
    if found["prerelease"] != false {
        return Err(format!(
            "{tag} is marked as a pre-release on GitHub, which the Marketplace does not take. If \
             it is a finished version: gh release edit {tag} --prerelease=false -R {slug}"
        ));
    }
    let end = format!("-{version}.{}", pack::EXTENSION);
    let packages: Vec<&Value> = found["assets"]
        .as_array()
        .into_iter()
        .flatten()
        .filter(|a| a["state"] == "uploaded")
        .filter(|a| a["name"].as_str().is_some_and(|n| n.ends_with(&end)))
        .collect();
    let package = match packages.as_slice() {
        [] => return Err(release::unfinished(slug, tag, &run)),
        [one] => *one,
        _ => {
            return Err(format!(
                "the release {tag} has several files that end with {end}, and a version has one \
                 package. Release a new version with `deckly-cli release patch`"
            ));
        }
    };
    // GitHub forgets old runs; the signed evidence stays.
    if let Some(number) = run["id"].as_u64() {
        if run["status"] != "completed" {
            return Err(release::unfinished(slug, tag, &run));
        }
        if run["conclusion"] != "success" {
            return Err(format!(
                "{tag} has a package, but its newest build did not succeed ({}). See \
                 https://github.com/{slug}/actions/runs/{number}\nRun `gh run rerun {number} -R \
                 {slug}` if GitHub had a passing problem, else release a new version with \
                 `deckly-cli release patch`",
                clean_line(run["conclusion"].as_str().unwrap_or("unknown"))
            ));
        }
    }
    let text = |key: &str| package[key].as_str().map(str::to_owned);
    let (Some(id), Some(name), Some(bytes), Some(url)) = (
        package["id"].as_u64(),
        text("name"),
        package["size"].as_u64(),
        text("browser_download_url"),
    ) else {
        return Err(format!(
            "cannot read GitHub's answer about the release {tag}"
        ));
    };
    if url != format!("https://github.com/{slug}/releases/download/{tag}/{name}") {
        return Err(format!(
            "GitHub has the package at an address that the Marketplace does not take: {}",
            clean_line(&url)
        ));
    }
    if bytes == 0 || bytes > MAX_PACKAGE {
        return Err(format!(
            "the package is {bytes} bytes, and the Marketplace takes at most {MAX_PACKAGE}"
        ));
    }
    Ok(Asset {
        id,
        name,
        bytes,
        digest: text("digest"),
        url,
    })
}

fn draft(slug: &Slug, tag: &str) -> String {
    format!(
        "the release {tag} is still a draft, which nobody else can see. Look at it, then publish \
         it: gh release edit {tag} --draft=false -R {slug}"
    )
}

/// Downloads the package and checks that it is this version of the plugin.
fn download(
    gh: &Gh,
    slug: &Slug,
    asset: &Asset,
    version: &Version,
    file: &Path,
) -> Result<(String, Manifest), String> {
    let bytes = gh.download(&format!("repos/{slug}/releases/assets/{}", asset.id))?;
    let sha256 = marketplace::sha256(&bytes);
    let digest = format!("sha256:{sha256}");
    if bytes.len() as u64 != asset.bytes || asset.digest.as_ref().is_some_and(|d| *d != digest) {
        return Err(
            "the downloaded package is not the file that GitHub describes; it is changing, or \
             the connection broke. Run this again"
                .into(),
        );
    }
    std::fs::write(file, &bytes).map_err(|e| format!("cannot save the package: {e}"))?;
    let changed = "Release a new version with `deckly-cli release patch`";
    let contents = pack::contents(file, MAX_UNPACKED).map_err(|e| {
        format!(
            "the released package cannot be used: {}. {changed}",
            clean(&e)
        )
    })?;
    let m = contents.manifest;
    let named = format!("{}-{version}.{}", m.id, pack::EXTENSION);
    if m.version != version.to_string() || asset.name != named {
        return Err(format!(
            "the file {} holds {} {}, not version {version} of the plugin it is named after. \
             {changed}",
            clean_line(&asset.name),
            clean_line(&m.id),
            clean_line(&m.version)
        ));
    }
    if m.protocol > PROTOCOL {
        return Err(format!(
            "the package speaks protocol {}, which this deckly-cli does not know; install a \
             newer one",
            m.protocol
        ));
    }
    for (target, path) in &m.programs {
        let path = path.replace('\\', "/");
        if !contents.files.contains(path.trim_start_matches("./")) {
            return Err(format!(
                "the released package has no program for {}. {changed}",
                clean_line(target)
            ));
        }
    }
    Ok((sha256, m))
}

/// Has `gh` check GitHub's signed evidence that an approved build made the
/// package from this commit. The registry does the same again.
fn built(
    gh: &Gh,
    package: &Path,
    slug: &Slug,
    revision: &str,
    builders: &[String],
) -> Result<String, String> {
    let mut refusals = Vec::new();
    for builder in builders {
        let Some((workflow, commit)) = builder.split_once('@') else {
            continue;
        };
        let (package, slug) = (plain(package), slug.to_string());
        let out = gh.run(&[
            "attestation",
            "verify",
            &package,
            "--repo",
            &slug,
            "--source-digest",
            revision,
            "--signer-workflow",
            workflow,
            "--signer-digest",
            commit,
            "--predicate-type",
            "https://slsa.dev/provenance/v1",
            "--deny-self-hosted-runners",
            "--format",
            "json",
        ])?;
        if out.ok {
            return Ok(format!(
                "GitHub signed that {} made it from this commit",
                clean_line(builder)
            ));
        }
        let problem = out.problem();
        if problem.contains("unknown command") || problem.contains("unknown flag") {
            return Ok("not checked here, since this gh is too old for it; the \
                 Marketplace checks it"
                .into());
        }
        refusals.push(problem);
    }
    Err(format!(
        "there is no confirmed evidence that a build the Marketplace approves made this package \
         from {revision:.10}, and it would be refused:\n  {}\nIf that is a connection problem, \
         run this again. Otherwise install the newest deckly-cli and release a new version with \
         `deckly-cli release patch`, which uses Deckly's shared build",
        if refusals.is_empty() {
            "the registry approves no build at the moment".to_owned()
        } else {
            refusals.join("\n  ")
        }
    ))
}

/// The plugin's history up to the tag, with only the listing's files.
fn source(
    mut git: Git,
    slug: &Slug,
    tag: &str,
    revision: &str,
    prefix: &str,
) -> Result<Git, String> {
    git.network(&[
        "clone",
        "-q",
        "--filter=blob:none",
        "--no-checkout",
        "--single-branch",
        "--template=",
        "--branch",
        tag,
        "--",
        &registry::address(slug),
        "source",
    ])
    .map_err(|e| release::login_help(&e))?;
    git.dir = git.dir.join("source");
    if git.text(&["rev-parse", "HEAD^{commit}"])? != revision {
        return Err(format!(
            "the tag {tag} moved on GitHub just now; run this again"
        ));
    }
    // A pattern, in which these characters would mean something else.
    let mut listing = String::from("/");
    for c in prefix.chars() {
        if matches!(c, '*' | '?' | '[' | ']' | '\\') {
            listing.push('\\');
        }
        listing.push(c);
    }
    listing.push_str("marketplace/");
    git.run(&["sparse-checkout", "set", "--no-cone", &listing])?;
    git.network(&["checkout", "-q", "--detach", revision])?;
    Ok(git)
}

fn same_targets(listed: &BTreeSet<&str>, manifest: &Manifest) -> Result<(), String> {
    let packed: BTreeSet<&str> = manifest.programs.keys().map(String::as_str).collect();
    if *listed == packed {
        return Ok(());
    }
    let list = |set: BTreeSet<&str>| {
        let list: Vec<&str> = set.into_iter().collect();
        clean_line(&list.join(", "))
    };
    Err(format!(
        "the listing at the released commit and the released package are for different systems.\n\
         \x20 Listing:  {}\n  Package:  {}\nMake the targets in marketplace/listing.json match, \
         commit, run `deckly-cli release patch`, then publish that version. Nothing was changed",
        list(listed.clone()),
        list(packed)
    ))
}

/// Says when the author's folder has something newer than what is submitted.
fn local_edits(git: &Git, project: &Path, released: &Path) -> Result<(), String> {
    let status = git.run(&["status", "--porcelain=v1", "--untracked-files=normal"])?;
    if !status.stdout.is_empty() {
        println!("  note    there are changes here that are not committed; they are not used");
    }
    // Line endings may differ in a checkout, so not the bytes.
    let listing = |dir: &Path| {
        let file = dir.join("marketplace").join("listing.json");
        let bytes = marketplace::read_file(&file, marketplace::RECORD_LIMIT).ok()?;
        serde_json::from_slice::<Value>(&bytes).ok()
    };
    if listing(project) != listing(released) {
        println!(
            "  note    marketplace/listing.json here differs from the released one, which is \
             used; to submit the new text, release a new version"
        );
    }
    Ok(())
}

// ---------------------------------------------------------------------
// Showing and asking

fn preview(registry: &Registry, plan: &Plan) {
    let (released, candidate, place) = (&plan.released, &plan.candidate, &plan.place);
    let m = &released.manifest;
    println!(
        "\n{}\n",
        term::bold("Submission preview. Nothing has been changed yet.")
    );
    let row = |label: &str, value: String| {
        println!("  {}  {value}", term::dim(format!("{label:<10}")));
    };
    row("Plugin", format!("{} ({})", clean_line(&m.name), m.id));
    row(
        "Version",
        match &plan.changes {
            Some((last, _)) => format!("{} (published now: {last})", released.version),
            None if plan.publisher.new => {
                format!("{} (first in the Marketplace)", released.version)
            }
            None => format!("{} (no version is published now)", released.version),
        },
    );
    row(
        "Release",
        format!(
            "{}/releases/tag/{}",
            released.repository.url(),
            released.tag
        ),
    );
    row("Commit", released.revision.clone());
    row(
        "Package",
        format!("{}, {} bytes", released.asset.name, released.asset.bytes),
    );
    row("SHA-256", released.sha256.clone());
    row("Built by", released.evidence.clone());
    row(
        "Publisher",
        format!(
            "{} ({}){}",
            plan.publisher.name,
            plan.publisher.id,
            match (&plan.publisher.ask, plan.publisher.new) {
                (Some(_), _) => ", not confirmed for you yet",
                (None, true) => ", confirmed; the plugin is new",
                (None, false) => "",
            }
        ),
    );
    row(
        "Account",
        format!("{}, number {} (public)", plan.me.login, plan.me.id),
    );
    row(
        "Registry",
        format!("https://github.com/{} (public)", registry.slug),
    );
    row(
        "Through",
        match &place.fork {
            Some(fork) => format!("your fork {fork}, branch {}", clean_line(&place.branch)),
            None => format!(
                "a public fork in your account, to be created, branch {}",
                place.branch
            ),
        },
    );
    row(
        "Proposal",
        match &place.pull {
            Some(pull) => format!("updates your open pull request {}", pull.url),
            None => "opens a new pull request".into(),
        },
    );
    if !plan.replaces.is_empty() {
        row(
            "Replaces",
            format!("the candidate {} there", plan.replaces.join(", ")),
        );
    }
    for note in &place.notes {
        println!("\nNote: {note}.");
    }

    for (path, text) in &candidate.texts {
        println!("\n{path}:");
        for line in text.lines() {
            println!("  {}", clean_line(line));
        }
    }
    if candidate.images.is_empty() {
        println!("\nNew images: none");
    } else {
        println!("\nNew images, which anyone may then copy:");
    }
    for (path, image) in &candidate.images {
        println!(
            "  {path} ({} x {}, {} bytes)\n    SHA-256 {}",
            image.width,
            image.height,
            image.bytes.len(),
            image.sha256
        );
    }
    if !candidate.kept.is_empty() {
        println!(
            "Images that the Marketplace has already: {}",
            candidate.kept.join(", ")
        );
    }

    if let Some((last, diff)) = &plan.changes {
        println!("\nThe record compared with the published version {last}:");
        for line in diff.lines() {
            println!("  {}", clean_line(line));
        }
        if released.version < *last {
            println!("\nNote: this version is lower, so most users will not be offered it.");
        }
    }
    println!(
        "\nAll of this becomes public in the registry's pull request and its history, and stays \
         readable\nwhen it is closed. A maintainer reviews it; nothing is listed before that. \
         The Marketplace\nalso checks the license, the archive, the programs and the \
         dependencies."
    );
}

/// What changed in the plugin's source since the published version.
fn source_changes(source: &Git, released: &Released, last: &Known) -> Result<(), String> {
    let (old, new) = (last.revision.as_str(), released.revision.as_str());
    let known = old.len() == 40
        && old.bytes().all(|b| b.is_ascii_hexdigit())
        && source
            .try_run(&["merge-base", "--is-ancestor", old, new])?
            .ok;
    if !known {
        println!(
            "\nThe source of the published version {} ({:.10}) is not in the history of {}, so \
             its changes cannot be listed.",
            last.version,
            clean_line(old),
            released.tag
        );
        return Ok(());
    }
    let log = source.text(&[
        "log",
        "--no-color",
        "--format=%h %s",
        &format!("{old}..{new}"),
    ])?;
    let files = source.text(&["diff-tree", "-r", "--no-renames", "--name-status", old, new])?;
    println!(
        "\nThe source since {}: {}/compare/{old:.12}...{new:.12}",
        last.version,
        released.repository.url()
    );
    for (what, list) in [("commit", log), ("changed file", files)] {
        let total = list.lines().count();
        println!(" {}:", count(total, what));
        for line in list.lines().take(MAX_CHANGES) {
            println!("  {}", clean_line(&line.replacen('\t', "  ", 1)));
        }
        if total > MAX_CHANGES {
            println!("  and {} more", total - MAX_CHANGES);
        }
    }
    Ok(())
}

/// Asks a short question after saying what a yes does.
type Ask<'a> = &'a dyn Fn(&str, &str) -> Result<bool, String>;

/// The one approval, from its flag or its question.
fn approved(plan: &Plan, args: &PublishArgs, ask: Option<Ask>) -> Result<bool, String> {
    let version = &plan.released.version;
    if args.approve_submission.as_ref() == Some(version) {
        return Ok(true);
    }
    let what = match (&plan.place.pull, &plan.place.fork) {
        (Some(pull), _) => format!("replace the candidate in {}", pull.url),
        (None, Some(fork)) => format!("push to {fork} and open a public pull request"),
        (None, None) => "fork the registry and open a public pull request".into(),
    };
    let Some(ask) = ask else {
        return Err(format!(
            "nothing was changed: there is no terminal to ask in, and approval is missing. After \
             reading the preview, add to `deckly-cli publish`:\n  --approve-submission {version}  \
             \u{20}{what}"
        ));
    };
    ask(
        &format!("Approval: {what}, as {}.", plan.me.login),
        &format!("Submit {version}?"),
    )
}

// ---------------------------------------------------------------------
// Doing

fn apply(gh: &Gh, registry: &Registry, plan: &Plan) -> Result<(), String> {
    let (released, me) = (&plan.released, &plan.me);
    let (id, version) = (released.manifest.id.as_str(), &released.version);
    let slug = &released.repository.slug;
    // The approval was for what the preview showed.
    let place = crate::step("check that nothing changed since the preview", || {
        let tip = registry.remote_head(&registry.slug, &registry.branch)?;
        let place = registry.place(gh, me, id, &plan.publisher)?;
        let same = tip.as_ref() == Some(&registry.tip)
            && place == plan.place
            && gh.account()? == *me
            && tagged(&registry.git, slug, &released.tag)? == released.revision
            && finished(gh, slug, &released.tag, version)? == released.asset;
        if same {
            Ok(place)
        } else {
            Err(
                "the registry, the release or your pull request changed after the preview, so \
                 nothing was done; run this again"
                    .to_owned(),
            )
        }
    })?;

    let again = "Run `deckly-cli publish` again: it looks at what is there and continues";
    let (fork, head) = match place.fork {
        Some(fork) => (fork, place.head),
        None => crate::step(&format!("fork {}", registry.slug), || {
            let fork = registry.make_fork(gh, me)?;
            // One with another name may have the branch already.
            let head = registry.head(&fork, &place.branch, id)?;
            Ok((fork, head))
        })
        .map_err(|e| format!("{e}\nNothing was submitted. {again}"))?,
    };

    // Left by a run that was interrupted before the pull request.
    let there = match &head {
        Some(head) => registry.proposes(head, &plan.candidate)?,
        None => false,
    };
    if !there {
        crate::step(&format!("push to {fork}"), || {
            let commit = registry.commit(head.as_deref(), &plan.candidate, id, me)?;
            let to = format!("{commit}:refs/heads/{}", place.branch);
            // Never forced: GitHub refuses it when the branch has moved.
            let pushed =
                registry
                    .git
                    .network(&["push", "-q", "--", &registry::address(&fork), &to]);
            match pushed {
                Ok(_) => Ok(()),
                // The answer may be lost, and the push done.
                Err(_)
                    if registry
                        .remote_head(&fork, &place.branch)
                        .is_ok_and(|now| now.as_ref() == Some(&commit)) =>
                {
                    Ok(())
                }
                Err(e) => Err(release::login_help(&e)),
            }
        })
        .map_err(|e| format!("{e}\nNothing was submitted. {again}"))?;
    }

    let (done, url) = match place.pull {
        Some(pull) => ("The pull request now proposes", pull.url),
        None => {
            let url = crate::step("open the pull request", || {
                registry.open_pull(gh, me, &fork, &place.branch, id, &plan.publisher)
            })
            .map_err(|e| {
                format!(
                    "{e}\nThe branch {} is in {fork}, but there is no pull request, so nothing is \
                     submitted yet. {again}",
                    clean_line(&place.branch)
                )
            })?;
            ("Submitted", url)
        }
    };
    println!(
        "\n{done} {id} {version}: {url}\nA maintainer reviews it there; the Marketplace lists it \
         only after that. To replace it,\nrelease a new version and run `deckly-cli publish` \
         again: it uses the same pull request.\nTo withdraw it, close the pull request."
    );
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_listing_and_the_package_must_be_for_the_same_systems() {
        let m = Manifest::parse(
            br#"{"id":"com.example.a","name":"A","version":"0.0.1","protocol":1,
                "programs":{"x86_64-unknown-linux-gnu":"bin/a","aarch64-apple-darwin":"bin/b"}}"#,
        )
        .unwrap();
        let both = BTreeSet::from(["aarch64-apple-darwin", "x86_64-unknown-linux-gnu"]);
        assert!(same_targets(&both, &m).is_ok());
        for wrong in [
            BTreeSet::from(["aarch64-apple-darwin"]),
            BTreeSet::from([
                "aarch64-apple-darwin",
                "x86_64-pc-windows-msvc",
                "x86_64-unknown-linux-gnu",
            ]),
        ] {
            let e = same_targets(&wrong, &m).unwrap_err();
            assert!(e.contains("release patch"), "{e}");
        }
    }
}
