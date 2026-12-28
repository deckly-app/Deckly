//! The Marketplace registry as `publish` sees it: a temporary clone of it,
//! whom its maintainers trust, the files that a submission adds, and the
//! author's pull request and branch. Its rules are `docs/registry.md` there;
//! the registry checks all of them again.

use crate::marketplace::{self, Picture, RECORD_LIMIT};
use crate::release;
use crate::repo::{Account, Answer, Gh, Git, Slug, clean_line};
use semver::Version;
use serde::Deserialize;
use serde_json::Value;
use std::collections::{BTreeMap, BTreeSet};
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};

/// The registry's repository. It accepts submissions once maintainers have
/// put the registry itself there.
pub const REGISTRY: &str = "deckly-app/marketplace";

/// Entries on one page of GitHub's lists, the most it gives, and pages read.
const PAGE: usize = 100;
const MAX_PAGES: usize = 10;
/// Records of what maintainers decided about one plugin, as in the registry.
const MAX_STATES: usize = 1_000;

/// `policy.json`, as far as an author needs it.
#[derive(Deserialize)]
struct Policy {
    builders: Vec<String>,
    publishers: BTreeMap<String, Trusted>,
}

/// A publisher whom maintainers have confirmed.
#[derive(Deserialize)]
struct Trusted {
    account: u64,
    #[serde(default)]
    submitters: Vec<u64>,
    #[serde(default)]
    deckly: bool,
}

impl Trusted {
    fn has(&self, account: u64) -> bool {
        self.account == account || self.submitters.contains(&account)
    }
}

#[derive(Clone, Deserialize, serde::Serialize)]
struct Owner {
    id: String,
    name: String,
}

/// `plugin.json`: who owns a plugin ID.
#[derive(Deserialize, serde::Serialize)]
struct Plugin {
    id: String,
    badge: String,
    publisher: Owner,
    repository: String,
}

/// A release that the registry has.
pub struct Known {
    pub version: Version,
    review: String,
    pub revision: String,
}

/// `states/<n>.json`, as far as an author needs it.
#[derive(Default, Deserialize)]
#[serde(default)]
struct StateRecord {
    state: String,
    change: String,
    /// Public: users see it.
    reason: String,
    version: String,
}

/// What maintainers decided about a plugin after its approvals.
#[derive(Default)]
pub struct States {
    /// Each state in force with its reason, safe to print.
    in_force: BTreeMap<&'static str, String>,
    revoked: BTreeMap<Version, String>,
}

/// A clone of the registry at the tip of its default branch.
pub struct Registry {
    pub git: Git,
    pub slug: Slug,
    pub branch: String,
    pub tip: String,
    policy: Policy,
    plugins: Vec<Plugin>,
}

/// Whether the registry is there to take submissions, as its default branch.
pub fn open(gh: &Gh) -> Result<String, String> {
    let closed = || {
        "the Deckly Marketplace does not accept submissions yet. Nothing was changed. Your \
         release on GitHub stays as it is; people can install its file by hand"
            .to_owned()
    };
    let Answer::Found(repo) = gh.get(&format!("repos/{REGISTRY}"))? else {
        return Err(closed());
    };
    let slug = repo["full_name"].as_str().and_then(Slug::parse);
    if slug != Slug::parse(REGISTRY) {
        return Err(format!(
            "the Marketplace registry is no longer at {REGISTRY}; install a newer deckly-cli"
        ));
    }
    let Answer::Found(_) = gh.get(&format!("repos/{REGISTRY}/contents/policy.json"))? else {
        return Err(closed());
    };
    repo["default_branch"]
        .as_str()
        .map(str::to_owned)
        .ok_or_else(|| "cannot read GitHub's answer about the registry".into())
}

fn json<T: serde::de::DeserializeOwned>(top: &Path, file: &str) -> Result<T, String> {
    marketplace::read_file(&top.join(file), RECORD_LIMIT)
        .and_then(|bytes| serde_json::from_slice(&bytes).map_err(|e| e.to_string()))
        .map_err(|e| format!("cannot read {file} of the registry: {}", clean_line(&e)))
}

/// Real entries of a folder, sorted; none when it is not there.
fn names(dir: &Path) -> Vec<String> {
    let mut names: Vec<String> = std::fs::read_dir(dir)
        .into_iter()
        .flatten()
        .flatten()
        .filter_map(|e| e.file_name().into_string().ok())
        .collect();
    names.sort();
    names
}

impl Registry {
    /// Gets the registry's history, but only the files that are needed here.
    pub fn load(mut git: Git, branch: String, id: &str) -> Result<Self, String> {
        let slug = Slug::parse(REGISTRY).ok_or("the registry has no name")?;
        let url = address(&slug);
        git.network(&[
            "clone",
            "-q",
            "--filter=blob:none",
            "--no-checkout",
            "--single-branch",
            "--no-tags",
            "--template=",
            "--branch",
            &branch,
            "--",
            &url,
            "registry",
        ])
        .map_err(|e| release::login_help(&e))?;
        git.dir = git.dir.join("registry");
        let releases = format!("/plugins/{id}/releases/");
        let states = format!("/plugins/{id}/states/");
        git.run(&[
            "sparse-checkout",
            "set",
            "--no-cone",
            "/policy.json",
            "/plugins/*/plugin.json",
            &releases,
            &states,
        ])?;
        let tip = git.text(&["rev-parse", "HEAD^{commit}"])?;
        git.network(&["checkout", "-q", "--detach", &tip])?;
        let policy = json(&git.dir, "policy.json")?;
        let plugins = names(&git.dir.join("plugins"))
            .iter()
            .map(|name| json(&git.dir, &format!("plugins/{name}/plugin.json")))
            .collect::<Result<_, _>>()?;
        Ok(Self {
            git,
            slug,
            branch,
            tip,
            policy,
            plugins,
        })
    }

    /// Approved build workflows, each `<owner>/<name>/<path>@<commit>`.
    pub fn builders(&self) -> &[String] {
        &self.policy.builders
    }

    /// Every release the registry has of a plugin.
    pub fn releases(&self, id: &str) -> Result<Vec<Known>, String> {
        let folder = format!("plugins/{id}/releases");
        let mut all = Vec::new();
        for name in names(&self.git.dir.join(&folder)) {
            let file = format!("{folder}/{name}");
            let record: Value = json(&self.git.dir, &file)?;
            let text = |v: &Value| v.as_str().unwrap_or_default().to_owned();
            all.push(Known {
                version: Version::parse(&text(&record["version"]))
                    .map_err(|e| format!("cannot read {file} of the registry: {e}"))?,
                review: text(&record["review"]),
                revision: text(&record["source"]["revision"]),
            });
        }
        Ok(all)
    }

    /// What maintainers decided about a plugin. Most plugins have nothing.
    pub fn states(&self, id: &str) -> Result<States, String> {
        States::read(&self.git.dir, &format!("plugins/{id}/states"))
    }
}

impl States {
    fn read(top: &Path, folder: &str) -> Result<Self, String> {
        let dir = top.join(folder);
        let mut states = Self::default();
        let wrong = |e: String| format!("cannot read {folder} of the registry: {e}");
        match std::fs::symlink_metadata(&dir) {
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(states),
            Err(e) => return Err(wrong(e.to_string())),
            Ok(found) if !found.is_dir() => return Err(wrong("it is not a folder".into())),
            Ok(_) => {}
        }
        let entries = std::fs::read_dir(&dir).map_err(|e| wrong(e.to_string()))?;
        let count = entries.take(MAX_STATES + 1).count();
        if count > MAX_STATES {
            return Err(wrong(format!("it has more than {MAX_STATES} records")));
        }
        // By number, and all of them: a missing one is an error.
        for n in 1..=count {
            let file = format!("{folder}/{n}.json");
            states
                .add(json(top, &file)?)
                .map_err(|e| format!("{file} of the registry {e}"))?;
        }
        Ok(states)
    }

    fn add(&mut self, record: StateRecord) -> Result<(), String> {
        let known = ["unlisted", "deprecated", "suspended", "revoked"];
        let state = known.into_iter().find(|s| *s == record.state);
        let (Some(state), "set" | "lift") = (state, record.change.as_str()) else {
            return Err(format!(
                "has a decision that this deckly-cli does not know ({} {}); install a newer one. \
                 Nothing was changed",
                clean_line(&record.change),
                clean_line(&record.state)
            ));
        };
        let reason = clean_line(&record.reason);
        if state == "revoked" {
            // For good, so nothing lifts it.
            let version =
                Version::parse(&record.version).map_err(|e| format!("revokes no version: {e}"))?;
            self.revoked.insert(version, reason);
        } else if record.change == "set" {
            self.in_force.insert(state, reason);
        } else {
            self.in_force.remove(state);
        }
        Ok(())
    }

    /// A suspended plugin takes no submissions. Other states only get a note.
    pub fn accepts(&self, id: &str) -> Result<Vec<String>, String> {
        if let Some(reason) = self.in_force.get("suspended") {
            return Err(format!(
                "the Marketplace has suspended {id} and takes no new release of it until a \
                 maintainer lifts that. The public reason: {reason}\nAsk about it at {}. Nothing \
                 was changed",
                issues()
            ));
        }
        let notes = self.in_force.iter();
        Ok(notes
            .map(|(state, reason)| format!("the plugin is {state} in the Marketplace: {reason}"))
            .collect())
    }
}

/// The newest approved release that is not revoked: what users have now.
pub fn published<'a>(releases: &'a [Known], states: &States) -> Option<&'a Known> {
    releases
        .iter()
        .filter(|r| r.review == "approved" && !states.revoked.contains_key(&r.version))
        .max_by(|a, b| a.version.cmp(&b.version))
}

/// Whether this version may still be proposed.
pub fn undecided(releases: &[Known], states: &States, version: &Version) -> Result<(), String> {
    if let Some(reason) = states.revoked.get(version) {
        return Err(format!(
            "the Marketplace has revoked version {version} for good. The public reason: \
             {reason}\nFix it, release a new version with `deckly-cli release patch`, then submit \
             that. Nothing was changed"
        ));
    }
    match releases.iter().find(|r| r.version == *version) {
        Some(r) if r.review == "approved" => Err(format!(
            "version {version} is published in the Marketplace already; there is nothing to \
             submit. For newer changes, run `deckly-cli release patch` first"
        )),
        Some(r) if r.review != "pending" => Err(format!(
            "the Marketplace has decided about version {version} already ({}), and a version is \
             not reviewed twice. Release a new one with `deckly-cli release patch`, then submit \
             that",
            clean_line(&r.review)
        )),
        _ => Ok(()),
    }
}

// ---------------------------------------------------------------------
// Who submits

/// The plugin's repository on GitHub.
pub struct Repository {
    pub slug: Slug,
    pub owner: Account,
}

impl Repository {
    pub fn url(&self) -> String {
        format!("https://github.com/{}", self.slug)
    }
}

/// Who publishes the plugin, and what a maintainer has to do first.
pub struct Publisher {
    pub id: String,
    pub name: String,
    /// The plugin is not in the registry yet.
    pub new: bool,
    /// What to send to the maintainers when they have not confirmed it.
    pub ask: Option<String>,
}

impl Registry {
    /// Finds the publisher by the number of the account that owns the
    /// repository, and checks that `me` may submit for them.
    pub fn publisher(
        &self,
        id: &str,
        author: &str,
        repository: &Repository,
        me: &Account,
    ) -> Result<Publisher, String> {
        let owner = &repository.owner;
        let known = self.plugins.iter().find(|p| p.id == id);
        let reserved = reserved(id);
        if let Some(known) = known {
            if known.repository != repository.url() {
                return Err(format!(
                    "the Marketplace has {id} from {}, not from {}. Moving a plugin needs a \
                     maintainer; ask at {}",
                    clean_line(&known.repository),
                    repository.url(),
                    issues()
                ));
            }
        } else {
            if !id.contains('.') {
                return Err(format!(
                    "the Marketplace needs a reverse-DNS plugin ID such as com.example.clock, \
                     not {id}"
                ));
            }
            let lower = id.to_ascii_lowercase();
            if let Some(other) = self
                .plugins
                .iter()
                .find(|p| p.id.to_ascii_lowercase() == lower)
            {
                return Err(format!(
                    "the Marketplace has a plugin {} already, which differs only in case; the \
                     plugin needs another ID",
                    clean_line(&other.id)
                ));
            }
        }
        let (publisher, name) = match known {
            Some(p) => (p.publisher.id.clone(), p.publisher.name.clone()),
            None => {
                let mut of_owner = self
                    .policy
                    .publishers
                    .iter()
                    .filter(|(_, p)| p.account == owner.id && (!reserved || p.deckly));
                let first = of_owner.next().map(|(id, _)| id.clone());
                if first.is_some() && of_owner.next().is_some() {
                    return Err(format!(
                        "the Marketplace knows several publishers with the GitHub account {}, so \
                         this cannot tell which one {id} is for; ask at {}",
                        owner.login,
                        issues()
                    ));
                }
                let publisher = first.unwrap_or_else(|| {
                    let login = owner.login.to_ascii_lowercase();
                    // Somebody else may have had this name before.
                    if self.policy.publishers.contains_key(&login) {
                        format!("{login}-{}", owner.id)
                    } else {
                        login
                    }
                });
                // A publisher has one name in all its plugins.
                let name = self
                    .plugins
                    .iter()
                    .find(|p| p.publisher.id == publisher)
                    .map_or(author, |p| &p.publisher.name);
                (publisher, name.to_owned())
            }
        };
        self.namespace(id, &publisher)?;
        let confirmed = self
            .policy
            .publishers
            .get(&publisher)
            .filter(|p| p.account == owner.id && (!reserved || p.deckly));
        let ask = match confirmed {
            Some(p) if p.has(me.id) => None,
            Some(_) => Some(format!(
                "The GitHub account {} may not submit for the publisher {publisher}. Log in as {} \
                 with `gh auth login`, or have {} ask a Marketplace maintainer at\n{}\n\
                 to add this submitter to the registry's policy.json:\n\
                 \x20 Publisher ID    {publisher}\n\
                 \x20 GitHub account  {}, number {}",
                me.login,
                owner.login,
                owner.login,
                issues(),
                me.login,
                me.id
            )),
            None if reserved => {
                return Err(format!(
                    "com.deckly.* IDs are for Deckly's own plugins; {id} needs an ID of your own"
                ));
            }
            None => {
                let submitter = if me.id == owner.id {
                    String::new()
                } else {
                    format!("\n  Submitter       {}, number {}", me.login, me.id)
                };
                Some(format!(
                    "This publisher is new to the Marketplace. Before the first submission a \
                     maintainer has to\nadd it to the registry's policy.json, in a change of \
                     their own. Fill in this form with the\nlines below:\n{}\nSend this (it becomes public):\n\
                     \x20 Publisher ID    {publisher} (your choice; it stays for good)\n\
                     \x20 Publisher name  {}\n\
                     \x20 GitHub account  {}, number {}{submitter}\n\
                     \x20 First plugin    {id}, {}",
                    confirm_publisher(),
                    clean_line(&name),
                    owner.login,
                    owner.id,
                    repository.url()
                ))
            }
        };
        Ok(Publisher {
            id: publisher,
            name: clean_line(&name),
            new: known.is_none(),
            ask,
        })
    }

    /// Whether an open pull request of `account` counts for the plugin. As
    /// in the registry: a new ID is nobody's yet, so there any confirmed
    /// publisher counts, but never a stranger.
    fn counts(&self, publisher: &Publisher, account: u64) -> bool {
        self.policy
            .publishers
            .iter()
            .filter(|(id, _)| publisher.new || **id == publisher.id)
            .any(|(_, p)| p.has(account))
    }

    /// The registry keeps IDs inside another publisher's ID apart.
    fn namespace(&self, id: &str, publisher: &str) -> Result<(), String> {
        let id = id.to_ascii_lowercase();
        let inside = |a: &str, b: &str| a.strip_prefix(b).is_some_and(|r| r.starts_with('.'));
        let other = self.plugins.iter().find(|p| {
            let other = p.id.to_ascii_lowercase();
            p.publisher.id != publisher && (inside(&id, &other) || inside(&other, &id))
        });
        other.map_or(Ok(()), |p| {
            Err(format!(
                "the ID {id} shares a namespace with {} of another publisher; the plugin needs \
                 another ID",
                clean_line(&p.id)
            ))
        })
    }
}

/// IDs of Deckly's own plugins.
fn reserved(id: &str) -> bool {
    let id = id.to_ascii_lowercase();
    id == "com.deckly" || id.starts_with("com.deckly.")
}

fn issues() -> String {
    format!("https://github.com/{REGISTRY}/issues/new/choose")
}

/// The form for a publisher's first submission.
fn confirm_publisher() -> String {
    format!("https://github.com/{REGISTRY}/issues/new?template=confirm-publisher.yml")
}

/// Where git finds a repository. `gh`'s login goes with it.
pub fn address(slug: &Slug) -> String {
    format!("https://github.com/{slug}.git")
}

// ---------------------------------------------------------------------
// What is submitted

/// The files that a submission adds to the registry.
pub struct Candidate {
    pub version: Version,
    /// Path in the registry to the text, for `plugin.json` and the record.
    pub texts: Vec<(String, String)>,
    /// The images that the registry does not have yet, by path.
    pub images: Vec<(String, Picture)>,
    /// Images of this release that it has.
    pub kept: Vec<String>,
    /// The registry's contents with these files.
    pub tree: String,
}

impl Publisher {
    /// `plugin.json`, when the registry does not have it yet.
    pub fn plugin_file(&self, id: &str, repository: &Repository) -> Result<Option<String>, String> {
        if !self.new {
            return Ok(None);
        }
        let badge = if reserved(id) { "deckly" } else { "community" };
        let plugin = Plugin {
            id: id.to_owned(),
            badge: badge.to_owned(),
            publisher: Owner {
                id: self.id.clone(),
                name: self.name.clone(),
            },
            repository: repository.url(),
        };
        let text = serde_json::to_string_pretty(&plugin).map_err(|e| e.to_string())?;
        Ok(Some(text + "\n"))
    }
}

impl Registry {
    /// Gives images that would replace another one a name of their own: the
    /// other one may belong to a published release.
    pub fn name_pictures(&self, id: &str, pictures: &mut [Picture]) -> Result<Kept, String> {
        let folder = format!("plugins/{id}/media/");
        // Lowercase name to the name and its git object: in the registry,
        // and in this release.
        let mut there: BTreeMap<String, (String, String)> = BTreeMap::new();
        let mut ours = there.clone();
        let list = self
            .git
            .text(&["ls-tree", "-r", &self.tip, "--", &folder])?;
        for line in list.lines() {
            // "<mode> <type> <object>\t<path>"
            if let Some((meta, path)) = line.split_once('\t')
                && let Some(name) = path.strip_prefix(&folder)
                && let Some(object) = meta.rsplit(' ').next()
            {
                there.insert(name.to_ascii_lowercase(), (name.into(), object.into()));
            }
        }
        let mut kept = Kept::new();
        for picture in pictures {
            let object = self.object(&picture.bytes)?;
            let short: String = picture.sha256.chars().take(12).collect();
            let stem = picture.file.strip_suffix(".png").unwrap_or(&picture.file);
            let stem: String = stem.chars().take(100).collect();
            let names = [picture.file.clone(), format!("{stem}-{short}.png")];
            let free = names.into_iter().find(|name| {
                let (key, this) = (name.to_ascii_lowercase(), (name.clone(), object.clone()));
                [&there, &ours]
                    .iter()
                    .all(|taken| taken.get(&key).is_none_or(|other| *other == this))
            });
            let name = free.ok_or_else(|| {
                format!(
                    "the Marketplace has other images called {} already; rename it in the listing",
                    picture.file
                )
            })?;
            let key = name.to_ascii_lowercase();
            if there.contains_key(&key) {
                kept.insert(name.clone());
            }
            ours.insert(key, (name.clone(), object));
            picture.file = name;
        }
        Ok(kept)
    }

    /// Stores a file in the temporary clone.
    fn object(&self, bytes: &[u8]) -> Result<String, String> {
        let args = ["hash-object", "-w", "--stdin"];
        Ok(self.git.feed(&args, bytes.to_vec())?.text())
    }

    /// `plugin` is the text of a new plugin's `plugin.json`.
    pub fn candidate(
        &self,
        id: &str,
        version: Version,
        plugin: Option<String>,
        record: String,
        pictures: Vec<Picture>,
        kept: &Kept,
    ) -> Result<Candidate, String> {
        let folder = format!("plugins/{id}");
        let mut texts = Vec::new();
        if let Some(text) = plugin {
            texts.push((format!("{folder}/plugin.json"), text));
        }
        texts.push((format!("{folder}/releases/{version}.json"), record));
        let mut images: Vec<(String, Picture)> = Vec::new();
        for picture in pictures {
            let path = format!("{folder}/media/{}", picture.file);
            if !kept.contains(&picture.file) && images.iter().all(|(p, _)| *p != path) {
                images.push((path, picture));
            }
        }
        self.git.run(&["read-tree", &self.tip])?;
        let files = texts.iter().map(|(p, t)| (p, t.as_bytes()));
        for (path, bytes) in files.chain(images.iter().map(|(p, i)| (p, i.bytes.as_slice()))) {
            let entry = format!("100644,{},{path}", self.object(bytes)?);
            self.git
                .run(&["update-index", "--add", "--cacheinfo", &entry])?;
        }
        Ok(Candidate {
            version,
            texts,
            images,
            kept: kept.iter().cloned().collect(),
            // The clone does not have every file of the registry.
            tree: self.git.text(&["write-tree", "--missing-ok"])?,
        })
    }

    /// The files that differ between two states: mode, object and path.
    fn changes(&self, old: &str, new: &str) -> Result<BTreeSet<String>, String> {
        let args = ["diff-tree", "-r", "-z", "--no-renames", old, new];
        let out = self.git.run(&args)?;
        let text = String::from_utf8_lossy(&out.stdout).into_owned();
        let mut parts = text.split('\0').filter(|p| !p.is_empty());
        let mut changes = BTreeSet::new();
        // ":<old mode> <new mode> <old object> <new object> <status>", path
        while let (Some(meta), Some(path)) = (parts.next(), parts.next()) {
            let meta: Vec<&str> = meta.split(' ').collect();
            let (mode, object) = (meta.get(1), meta.get(3));
            changes.insert(format!(
                "{} {}\t{path}",
                mode.unwrap_or(&""),
                object.unwrap_or(&"")
            ));
        }
        Ok(changes)
    }
}

/// Names of images that the registry has already.
pub type Kept = BTreeSet<String>;

// ---------------------------------------------------------------------
// Where it goes

#[derive(Clone, PartialEq)]
pub struct Pull {
    pub number: u64,
    pub url: String,
}

/// A fork that GitHub is still filling is not there for git at first.
const FORK_WAIT: Duration = Duration::from_secs(120);

/// The author's branch and pull request, as they are on GitHub.
#[derive(Clone, PartialEq)]
pub struct Place {
    /// The author's fork; none when it has to be created.
    pub fork: Option<Slug>,
    pub branch: String,
    /// The branch's commit, when there is one.
    pub head: Option<String>,
    pub pull: Option<Pull>,
    /// What else the author should know.
    pub notes: Vec<String>,
}

/// One branch per plugin. A name cannot end with ".lock", but an ID can.
fn branch(id: &str) -> String {
    format!("plugin-{id}-submission")
}

impl Registry {
    /// Finds the author's open pull request for the plugin, or else the
    /// fork and branch for one. Reads only.
    pub fn place(
        &self,
        gh: &Gh,
        me: &Account,
        id: &str,
        publisher: &Publisher,
    ) -> Result<Place, String> {
        let mut place = Place {
            fork: None,
            branch: branch(id),
            head: None,
            pull: None,
            notes: Vec::new(),
        };
        // An older one of somebody who may submit for the same publisher.
        let mut before = None;
        for pull in self.open_pulls(gh, id)? {
            let url = clean_line(pull["html_url"].as_str().unwrap_or_default());
            let by = clean_line(
                pull["user"]["login"]
                    .as_str()
                    .unwrap_or("a deleted account"),
            );
            let by_id = pull["user"]["id"].as_u64().unwrap_or_default();
            if by_id != me.id {
                if place.pull.is_none() && self.counts(publisher, by_id) {
                    before.get_or_insert_with(|| (by.clone(), url.clone()));
                }
                place.notes.push(format!(
                    "{by} also has an open pull request for {id}: {url}"
                ));
                continue;
            }
            if place.pull.is_some() {
                place.notes.push(format!(
                    "you have a second open pull request for {id}, which only the oldest one \
                     counts for: {url}. Close it"
                ));
                continue;
            }
            let from = pull["head"]["repo"]["full_name"]
                .as_str()
                .and_then(Slug::parse)
                .filter(|slug| slug.owner.eq_ignore_ascii_case(&me.login));
            let (Some(from), Some(branch)) = (from, pull["head"]["ref"].as_str()) else {
                return Err(format!(
                    "your open pull request {url} does not come from a repository of yours, or \
                     that one is gone, so it cannot be updated. Close it, then run this again"
                ));
            };
            place.fork = Some(from);
            place.branch = branch.to_owned();
            place.pull = Some(Pull {
                number: pull["number"].as_u64().unwrap_or_default(),
                url,
            });
        }
        if let Some((by, url)) = before {
            let mine = place.pull.map_or_else(String::new, |p| {
                format!(" Yours, {}, is newer and does not count.", p.url)
            });
            return Err(format!(
                "{by} has submitted {id} already, and a plugin has one submission at a time: \
                 {url}.{mine} Replace the candidate there, or have it closed first. Nothing was \
                 changed"
            ));
        }
        if place.fork.is_none() {
            place.fork = self.fork(gh, me)?;
        }
        if let Some(fork) = place.fork.clone() {
            place.head = self.head(&fork, &place.branch, id)?;
            if place.pull.is_none() {
                place.notes.extend(self.closed(gh, me, &place.branch)?);
            }
        }
        Ok(place)
    }

    /// The open pull requests that change the plugin's folder, oldest first.
    fn open_pulls(&self, gh: &Gh, id: &str) -> Result<Vec<Value>, String> {
        let folder = format!("plugins/{}/", id.to_ascii_lowercase());
        let mut found = Vec::new();
        for page in 1..=MAX_PAGES {
            let list = list(
                gh,
                &format!(
                    "repos/{}/pulls?state=open&base={}&sort=created&direction=asc\
                     &per_page={PAGE}&page={page}",
                    self.slug, self.branch
                ),
            )?;
            let last = list.len() < PAGE;
            for pull in list {
                let number = pull["number"].as_u64().unwrap_or_default();
                if self.touches(gh, number, &folder)? {
                    found.push(pull);
                }
            }
            if last {
                return Ok(found);
            }
        }
        Err("the registry has too many open pull requests to look through; try again later".into())
    }

    fn touches(&self, gh: &Gh, number: u64, folder: &str) -> Result<bool, String> {
        for page in 1..=MAX_PAGES {
            let files = list(
                gh,
                &format!(
                    "repos/{}/pulls/{number}/files?per_page={PAGE}&page={page}",
                    self.slug
                ),
            )?;
            if files.iter().any(|f| {
                f["filename"]
                    .as_str()
                    .is_some_and(|n| n.to_ascii_lowercase().starts_with(folder))
            }) {
                return Ok(true);
            }
            if files.len() < PAGE {
                break;
            }
        }
        Ok(false)
    }

    /// The author's fork, when it has the registry's name. GitHub finds one
    /// with another name when it is asked to create it.
    fn fork(&self, gh: &Gh, me: &Account) -> Result<Option<Slug>, String> {
        let path = format!("repos/{}/{}", me.login, self.slug.name);
        let Answer::Found(repo) = gh.get(&path)? else {
            return Ok(None);
        };
        let of = |key: &str| repo[key]["full_name"].as_str().and_then(Slug::parse);
        let ours = [of("parent"), of("source")].contains(&Some(self.slug.clone()));
        Ok((repo["fork"] == true && ours)
            .then(|| repo["full_name"].as_str().and_then(Slug::parse))
            .flatten())
    }

    /// Creates the author's fork, or finds the one they have under another
    /// name, and waits until git can use it.
    pub fn make_fork(&self, gh: &Gh, me: &Account) -> Result<Slug, String> {
        let made = gh.post(
            &format!("repos/{}/forks", self.slug),
            &["default_branch_only=true"],
        );
        let named = match &made {
            Ok(fork) => fork["full_name"].as_str().and_then(Slug::parse),
            // The answer may be lost, and the fork made.
            Err(_) => self.fork(gh, me)?,
        };
        let Some(fork) = named.filter(|f| f.owner.eq_ignore_ascii_case(&me.login)) else {
            return Err(made.err().unwrap_or_else(|| {
                "GitHub did not say what your fork of the registry is called".into()
            }));
        };
        let began = Instant::now();
        loop {
            match release::refs(&self.git, &address(&fork)) {
                Ok(refs) if !refs.heads.is_empty() => return Ok(fork),
                _ if began.elapsed() < FORK_WAIT => std::thread::sleep(Duration::from_secs(2)),
                Ok(_) => return Err(format!("GitHub is still copying the registry to {fork}")),
                Err(e) => return Err(format!("{fork} is not ready: {e}")),
            }
        }
    }

    /// The commit of the fork's branch, loaded here. Fails when the branch
    /// has more than a submission of this plugin: that is not ours.
    pub fn head(&self, fork: &Slug, branch: &str, id: &str) -> Result<Option<String>, String> {
        let Some(head) = self.remote_head(fork, branch)? else {
            return Ok(None);
        };
        self.git
            .network(&[
                "fetch",
                "-q",
                "--no-tags",
                "--no-write-fetch-head",
                &address(fork),
                &format!("+refs/heads/{branch}:refs/deckly/submission"),
            ])
            .map_err(|e| release::login_help(&e))?;
        let head_now = self.git.text(&["rev-parse", "refs/deckly/submission"])?;
        if head_now != head {
            return Err("your branch is changing right now; run this again".into());
        }
        let base = self.git.try_run(&["merge-base", &self.tip, &head])?;
        let folder = format!("plugins/{id}/");
        let foreign = if base.ok {
            self.changes(&base.text(), &head)?
                .into_iter()
                .filter_map(|c| c.split_once('\t').map(|(_, path)| path.to_owned()))
                .find(|path| !path.starts_with(&folder))
        } else {
            Some("another history".to_owned())
        };
        if let Some(what) = foreign {
            return Err(format!(
                "the branch {} of {fork} has changes that are not a submission of {id} ({}), and \
                 this tool does not write over them. Look at \
                 https://github.com/{fork}/tree/{branch}. Move them to another branch, delete this \
                 one, and run this again. Nothing was changed",
                clean_line(branch),
                clean_line(&what)
            ));
        }
        Ok(Some(head))
    }

    /// The commit of a branch on GitHub, and nothing more.
    pub fn remote_head(&self, fork: &Slug, branch: &str) -> Result<Option<String>, String> {
        let mut refs = release::refs(&self.git, &address(fork))?;
        Ok(refs.heads.remove(branch))
    }

    /// What became of the last pull request from this branch.
    fn closed(&self, gh: &Gh, me: &Account, branch: &str) -> Result<Option<String>, String> {
        let list = list(
            gh,
            &format!(
                "repos/{}/pulls?state=closed&head={}:{branch}&per_page=1",
                self.slug, me.login
            ),
        )?;
        Ok(list
            .first()
            .filter(|p| p["merged_at"].is_null())
            .and_then(|p| p["html_url"].as_str())
            .map(|url| {
                format!(
                    "your last pull request for this plugin was closed without publishing it: \
                     {}. Read why before you submit again; this opens a new one",
                    clean_line(url)
                )
            }))
    }

    /// Whether the branch proposes exactly this candidate.
    pub fn proposes(&self, head: &str, candidate: &Candidate) -> Result<bool, String> {
        let base = self.git.text(&["merge-base", &self.tip, head])?;
        Ok(self.changes(&base, head)? == self.changes(&self.tip, &candidate.tree)?)
    }

    /// How the record differs from the one of a published release.
    pub fn record_changes(
        &self,
        id: &str,
        last: &Known,
        candidate: &Candidate,
    ) -> Result<String, String> {
        let record =
            |tree: &str, version: &Version| format!("{tree}:plugins/{id}/releases/{version}.json");
        let diff = self.git.text(&[
            "diff",
            "--no-color",
            "--no-ext-diff",
            "--no-textconv",
            "--unified=0",
            &record(&self.tip, &last.version),
            &record(&candidate.tree, &candidate.version),
        ])?;
        // Without git's own lines about files and positions.
        let lines = diff.lines().skip_while(|l| !l.starts_with("@@"));
        let lines: Vec<&str> = lines.filter(|l| !l.starts_with("@@")).collect();
        Ok(lines.join("\n"))
    }

    /// Opens the pull request, unless there is one by now.
    pub fn open_pull(
        &self,
        gh: &Gh,
        me: &Account,
        fork: &Slug,
        branch: &str,
        id: &str,
        publisher: &Publisher,
    ) -> Result<String, String> {
        // Neither names the version: a later candidate replaces this one in
        // the same pull request.
        let made = gh.post(
            &format!("repos/{}/pulls", self.slug),
            &[
                &format!("title=Submit {id}"),
                &format!("head={}:{branch}", fork.owner),
                &format!("base={}", self.branch),
                &format!(
                    "body=Submits a release of {id} for review. The version, its source and its \
                     package are in the release record.\n\nMade with deckly-cli publish."
                ),
                // Whoever pushes counts as a submitter.
                "maintainer_can_modify=false",
            ],
        );
        if let Ok(pull) = &made
            && let Some(url) = pull["html_url"].as_str()
        {
            return Ok(clean_line(url));
        }
        // The answer may be lost, and the pull request open.
        if let Some(pull) = self.place(gh, me, id, publisher)?.pull {
            return Ok(pull.url);
        }
        Err(made
            .err()
            .unwrap_or_else(|| "GitHub did not say where the pull request is".into()))
    }

    /// The versions that the branch proposes now.
    pub fn proposed(&self, head: &str, id: &str) -> Result<Vec<String>, String> {
        let base = self.git.text(&["merge-base", &self.tip, head])?;
        let folder = format!("plugins/{id}/releases/");
        Ok(self
            .changes(&base, head)?
            .iter()
            .filter(|c| !c.starts_with("000000"))
            .filter_map(|c| c.split_once('\t')?.1.strip_prefix(&folder))
            .filter_map(|file| file.strip_suffix(".json"))
            .map(clean_line)
            .collect())
    }

    /// Makes the commit for the branch: the registry as it is now with the
    /// candidate, on top of whatever the branch has. So it is never forced,
    /// and earlier candidates stay in its history.
    pub fn commit(
        &self,
        head: Option<&str>,
        candidate: &Candidate,
        id: &str,
        me: &Account,
    ) -> Result<String, String> {
        let above = |a: &str, b: &str| -> Result<bool, String> {
            Ok(self.git.try_run(&["merge-base", "--is-ancestor", a, b])?.ok)
        };
        let tip = self.tip.as_str();
        let parents = match head {
            None => vec![tip],
            Some(head) if above(head, tip)? => vec![tip],
            Some(head) if above(tip, head)? => vec![head],
            Some(head) => vec![head, tip],
        };
        let now = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map_or(0, |d| d.as_secs());
        // Not the names in git's settings: this needs to say no more than
        // the account that everybody sees anyway.
        let who = format!("{} <{}> {now} +0000", me.login, mail(me));
        let mut text = format!("tree {}\n", candidate.tree);
        for parent in parents {
            text.push_str(&format!("parent {parent}\n"));
        }
        text.push_str(&format!(
            "author {who}\ncommitter {who}\n\nSubmit {id} {}\n\nMade with deckly-cli publish.\n",
            candidate.version
        ));
        let args = ["hash-object", "-t", "commit", "-w", "--stdin"];
        Ok(self.git.feed(&args, text.into_bytes())?.text())
    }
}

/// The address GitHub gives an account for commits.
pub fn mail(me: &Account) -> String {
    format!("{}+{}@users.noreply.github.com", me.id, me.login)
}

fn list(gh: &Gh, path: &str) -> Result<Vec<Value>, String> {
    match gh.get(path)? {
        Answer::Found(Value::Array(list)) => Ok(list),
        _ => Err("cannot read GitHub's list of pull requests; try again".into()),
    }
}

/// The folder for temporary clones, with settings that keep the author's
/// hooks and other logins out of them.
pub fn temporary_git(dir: PathBuf, hooks: &Path, interactive: bool) -> Git {
    Git {
        dir,
        interactive,
        config: vec![
            format!("core.hooksPath={}", release::plain(hooks)),
            "core.autocrlf=false".into(),
            "submodule.recurse=false".into(),
            "gc.auto=0".into(),
            "maintenance.auto=false".into(),
            // Only gh's login, so that the account in the preview is the one
            // that pushes. gh hands it to git; this tool does not see it.
            "credential.helper=".into(),
            "credential.helper=!gh auth git-credential".into(),
        ],
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn known(version: &str, review: &str) -> Known {
        Known {
            version: Version::parse(version).unwrap(),
            review: review.into(),
            revision: String::new(),
        }
    }

    #[test]
    fn a_version_is_proposed_until_it_is_decided() {
        let all = [
            known("0.0.9", "approved"),
            known("0.0.10", "approved"),
            known("0.0.11", "rejected"),
            known("0.0.12", "pending"),
        ];
        let none = States::default();
        let newest = published(&all, &none).unwrap();
        assert_eq!(newest.version, Version::new(0, 0, 10));
        assert!(published(&all[2..], &none).is_none());
        for (patch, says) in [(10, "published"), (11, "rejected")] {
            let e = undecided(&all, &none, &Version::new(0, 0, patch)).unwrap_err();
            assert!(e.contains(says) && e.contains("release patch"), "{e}");
        }
        assert!(undecided(&all, &none, &Version::new(0, 0, 12)).is_ok());
        assert!(undecided(&all, &none, &Version::new(0, 0, 13)).is_ok());
    }

    #[test]
    fn states_are_read_by_number_and_never_guessed() {
        let top = tempfile::tempdir().unwrap();
        let folder = top.path().join("states");
        let read = || States::read(top.path(), "states");
        assert!(read().unwrap().accepts("a").unwrap().is_empty());
        std::fs::create_dir(&folder).unwrap();
        let write = |n: usize, text: &str| {
            std::fs::write(folder.join(format!("{n}.json")), text).unwrap();
        };
        // Set by odd records and lifted by even ones; by name, 9 is last.
        for n in 1..=10 {
            let change = if n % 2 == 1 { "set" } else { "lift" };
            write(
                n,
                &format!(r#"{{"state":"suspended","change":"{change}","reason":"No\u001b."}}"#),
            );
        }
        assert!(read().unwrap().accepts("a").unwrap().is_empty());
        write(
            11,
            r#"{"state":"suspended","change":"set","reason":"No\u001b."}"#,
        );
        let e = read().unwrap().accepts("a").unwrap_err();
        assert!(e.contains("No\u{fffd}.") && e.contains("issues/new"), "{e}");
        for (text, says) in [
            (
                r#"{"state":"frozen","change":"set"}"#,
                "install a newer one",
            ),
            (
                r#"{"state":"suspended","change":"pause"}"#,
                "install a newer one",
            ),
            (
                r#"{"state":"revoked","change":"set"}"#,
                "revokes no version",
            ),
            ("[", "cannot read states/12.json"),
        ] {
            write(12, text);
            let e = read().err().unwrap();
            assert!(e.contains(says), "{e}");
        }
        std::fs::remove_file(folder.join("3.json")).unwrap();
        assert!(read().err().unwrap().contains("cannot read states/3.json"));
    }

    fn registry(publishers: &str, plugins: &[(&str, &str, &str)]) -> Registry {
        let plugin = |(id, publisher, repository): &(&str, &str, &str)| Plugin {
            id: (*id).into(),
            badge: "community".into(),
            publisher: Owner {
                id: (*publisher).into(),
                name: format!("The {publisher}"),
            },
            repository: format!("https://github.com/{repository}"),
        };
        Registry {
            git: temporary_git(PathBuf::new(), Path::new("hooks"), false),
            slug: Slug::parse(REGISTRY).unwrap(),
            branch: "main".into(),
            tip: String::new(),
            policy: Policy {
                builders: Vec::new(),
                publishers: serde_json::from_str(publishers).unwrap(),
            },
            plugins: plugins.iter().map(plugin).collect(),
        }
    }

    #[test]
    fn a_publisher_is_an_account_and_not_a_name() {
        let account = |login: &str, id| Account {
            login: login.into(),
            id,
        };
        let r = registry(
            r#"{"ada": {"account": 1}, "team": {"account": 2, "submitters": [1]},
                "deckly": {"account": 3, "deckly": true}}"#,
            &[
                ("com.team.dice", "team", "team/dice"),
                ("com.old.sky", "team", "team/sky"),
            ],
        );
        let ask = |id: &str, owner: Account, me: Account| {
            let repository = Repository {
                slug: Slug::parse(&format!("{}/dice", owner.login)).unwrap(),
                owner,
            };
            r.publisher(id, "Somebody", &repository, &me)
        };
        // Known plugin, submitted by a member; its publisher keeps its name.
        let p = ask("com.team.dice", account("team", 2), account("ada", 1)).unwrap();
        assert!(p.ask.is_none() && !p.new);
        assert_eq!((p.id.as_str(), p.name.as_str()), ("team", "The team"));
        // Another account that now has the name ada.
        let p = ask("com.ada.x", account("Ada", 9), account("Ada", 9)).unwrap();
        assert_eq!(p.id, "ada-9");
        assert!(p.ask.unwrap().contains("number 9"));
        let refuses = |id: &str, owner: Account, says: &str| {
            let e = ask(id, owner.clone(), owner).err().unwrap();
            assert!(e.contains(says), "{e}");
        };
        refuses("com.team.dice", account("ada", 1), "Moving a plugin");
        refuses("com.Team.dice", account("ada", 1), "differs only in case");
        refuses("com.team.dice.more", account("ada", 1), "namespace");
        refuses("clock", account("ada", 1), "reverse-DNS");
        refuses("com.deckly.x", account("ada", 1), "Deckly's own");
        assert!(ask("com.deckly.x", account("d", 3), account("d", 3)).is_ok());
    }
}
