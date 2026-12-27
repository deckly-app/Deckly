//! Where each installed plugin came from, and the check before each start
//! that its files are still the ones Deckly installed.
//!
//! Every installed copy has a record in a folder of its own, outside the
//! plugins folder (`Config::provenance_dir`, one `<plugin id>.json` each).
//! A record names the copy's [`Origin`] (a Marketplace publisher, a copy
//! installed by hand, a changed copy the user kept, or a development link),
//! its version, the SHA-256 of the package it came from where there was
//! one, and the files it is bound to: path, size, modification time and
//! SHA-256 of each.
//!
//! Which files a copy is bound to:
//! - A Marketplace copy: every file of the package. Deckly knows that all
//!   of them were shipped.
//! - Any other copy: its manifest, its program, its settings pages, and
//!   every other file that is code ([`is_code`]: by its name, or because it
//!   starts like a program or a script). Such a copy may be recorded from a
//!   folder the plugin already ran in, where nothing tells a shipped data
//!   file from a log, a cache or a settings file of the plugin's own, so
//!   those are left out and may change.
//! - A development link: nothing. The linked folder is the source.
//!
//! Before a copy starts, [`Store::check`] reads the manifest and the
//! program it names in full and compares their SHA-256 with the record.
//! Every other recorded file is only looked at (size and modification time)
//! and read in full only when those differ, so a large Node.js tree does
//! not cost a full read on each start. A copy whose files differ is not
//! started and nothing of it reaches the app; the user can install it again
//! or keep it as it is, which records it as a changed copy the user kept.
//!
//! A record also keeps which packages of the plugin must not run
//! ([`Blocked`]), of those this computer has had. That outlives a restart
//! without a network, a damaged catalog and the copy itself; only a complete
//! new list of revoked packages ends it ([`Store::mark`]).
//!
//! What the check does not catch, and why:
//! - Files added to the folder after it was recorded are not looked at:
//!   plugins write logs and caches there. A program that loads extra files
//!   by name (a Windows program next to a new DLL) can be swayed by them.
//! - Data files of a copy that is not from the Marketplace: pictures,
//!   settings, archives, compiled Python (`.pyc`), .NET `.config` files. A
//!   program can be swayed by what it reads from them.
//! - What a program of such a copy keeps in its WebView2 folder
//!   (`<program>.exe.WebView2` next to it): the browser replaces scripts
//!   and libraries of its own in there.
//! - A file other than the manifest and the program that was changed while
//!   its size and modification time were put back passes.
//! - The record is as safe as the user's own files: a program running as
//!   the user can rewrite it along with the plugin.
//! - A file changed between the check and the start runs as changed.
//!
//! File names that are not valid text are left out of a record, and so are
//! symbolic links: neither comes from an install, which copies regular
//! files only.

use crate::manifest::{Entry, Manifest, find_file, valid_uuid};
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use std::collections::{BTreeSet, HashMap};
use std::fmt;
use std::io::{self, Read};
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::UNIX_EPOCH;

/// Version of the record files.
const FORMAT: u32 = 1;
/// A record larger than this is not read.
const MAX_RECORD_BYTES: u64 = 32 * 1024 * 1024;
/// Copies one record keeps: the installed one, a replacement waiting to
/// start, and one spare for a replacement that was interrupted.
const MAX_COPIES: usize = 3;
/// Blocked packages one record remembers; the oldest go first.
const MAX_BLOCKED: usize = 32;
/// Longest version text kept.
const MAX_VERSION_BYTES: usize = 128;

/// Who stands behind an installed copy of a plugin. Two copies with the
/// same plugin id but another origin are different plugins as far as their
/// saved secrets go.
#[derive(Clone, Debug, PartialEq, Eq, Hash)]
pub enum Origin {
    /// From the Marketplace, published by this publisher (its id, in lower
    /// case).
    Marketplace { publisher: String },
    /// Installed from a file or folder the user picked, restored from a
    /// backup, or found in the plugins folder. Nothing proves who made such
    /// a copy, so all of them with one plugin id count as one origin.
    Manual,
    /// An installed copy whose files changed and which the user kept as it
    /// was. Each one kept is an origin of its own: nobody vouches for what
    /// changed it.
    Kept { id: String },
    /// A folder linked by the plugin tool.
    Development,
}

impl Origin {
    /// A Marketplace publisher, by its id; `None` for an id that is not
    /// one. Publisher ids follow the rule of plugin ids and are compared
    /// ignoring case.
    pub fn marketplace(publisher: &str) -> Option<Self> {
        valid_uuid(publisher).then(|| Origin::Marketplace {
            publisher: publisher.to_ascii_lowercase(),
        })
    }

    /// A changed copy the user keeps now.
    pub(crate) fn kept() -> Self {
        Origin::Kept {
            id: uuid::Uuid::new_v4().simple().to_string(),
        }
    }

    /// The publisher of a Marketplace copy.
    pub fn publisher(&self) -> Option<&str> {
        match self {
            Origin::Marketplace { publisher } => Some(publisher),
            _ => None,
        }
    }

    /// A stable name for keeping in files: `manual`, `development`,
    /// `kept:<id>` or `marketplace:<publisher>`.
    pub fn key(&self) -> String {
        match self {
            Origin::Marketplace { publisher } => format!("marketplace:{publisher}"),
            Origin::Manual => "manual".into(),
            Origin::Kept { id } => format!("kept:{id}"),
            Origin::Development => "development".into(),
        }
    }

    /// The origin a [`Origin::key`] names.
    pub fn from_key(key: &str) -> Option<Self> {
        match key {
            "manual" => Some(Origin::Manual),
            "development" => Some(Origin::Development),
            _ => match key.strip_prefix("kept:") {
                Some(id) => {
                    let plain = id.len() == 32 && id.bytes().all(|b| b.is_ascii_hexdigit());
                    plain.then(|| Origin::Kept { id: id.to_owned() })
                }
                None => Self::marketplace(key.strip_prefix("marketplace:")?),
            },
        }
    }
}

/// The copy in words: "the copy from the Marketplace publisher acme", "the
/// copy installed by hand".
impl fmt::Display for Origin {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Origin::Marketplace { publisher } => {
                write!(f, "the copy from the Marketplace publisher {publisher}")
            }
            Origin::Manual => write!(f, "the copy installed by hand"),
            Origin::Kept { .. } => write!(f, "a changed copy you kept"),
            Origin::Development => write!(f, "the copy linked for development"),
        }
    }
}

/// A Marketplace release, as the catalog that approved it describes it.
/// The caller has verified the catalog; [`crate::Host::install_release`]
/// checks the package against this before anything of it is used.
#[derive(Clone, Debug)]
pub struct Release {
    pub plugin: String,
    /// The publisher the catalog confirms.
    pub publisher: String,
    pub version: String,
    /// SHA-256 of the package file, in hex.
    pub sha256: String,
    /// Size of the package file in bytes.
    pub size: u64,
    /// What the release says about itself, to compare a later one with.
    /// `None`: a later one counts as unlike it.
    pub declared: Option<Declared>,
}

/// What a Marketplace release said about itself when it was installed.
/// Kept with the copy, because a later catalog need not have that release
/// any more. Texts are the publisher's, unchanged.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct Declared {
    /// The publisher's name; its id is the copy's [`Origin`].
    pub publisher: String,
    /// The badge the catalog gave it.
    pub badge: String,
    pub repository: String,
    /// What it uses, and why.
    pub access: Vec<(String, String)>,
    pub paid_services: Vec<String>,
    /// Id and name of each action.
    pub actions: Vec<(String, String)>,
}

/// What Deckly recorded about an installed copy.
#[derive(Clone, Debug, PartialEq)]
pub struct Provenance {
    /// Names this one copy; another install of the same package has another.
    /// Empty for a copy without a record.
    pub copy: String,
    pub origin: Origin,
    pub version: String,
    /// SHA-256 of the package it was installed from, in hex; `None` for a
    /// folder, or a copy installed before Deckly kept records.
    pub package_sha256: Option<String>,
    /// What the release declared; `None` for a copy that is not a release,
    /// or was installed before Deckly kept this.
    pub declared: Option<Arc<Declared>>,
    /// The kept copy ([`Provenance::copy`]) this one was put back from.
    pub came_back: Option<String>,
    /// Why it must not run, for the user: its package was revoked.
    pub blocked: Option<String>,
}

/// A package that must not run, whoever installed it.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Revoked {
    /// SHA-256 of the package file, in hex.
    pub sha256: String,
    /// For the user.
    pub reason: String,
}

/// Why each revoked package was revoked, by its SHA-256 in lower case.
pub(crate) type Reasons = HashMap<String, String>;

/// A revoked package that this computer has had.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
struct Blocked {
    package_sha256: String,
    reason: String,
    /// SHA-256 of its manifest and program, to know it again when it comes
    /// back as a folder, which has no package.
    manifest: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    program: Option<String>,
}

impl Blocked {
    fn is(&self, copy: &Copy) -> bool {
        match &copy.package_sha256 {
            Some(package) => package.eq_ignore_ascii_case(&self.package_sha256),
            None => copy.contents() == Some((self.manifest.as_str(), self.program.as_deref())),
        }
    }
}

/// One file of a copy: path inside the plugin folder (`/` between parts),
/// size, modification time (nanoseconds since 1970) and SHA-256 in hex.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub(crate) struct File(String, u64, u64, String);

/// One recorded copy of a plugin.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub(crate) struct Copy {
    /// Names this record entry, to keep or drop it once a replacement ends.
    pub id: String,
    origin: String,
    version: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    package_sha256: Option<String>,
    /// The manifest file and the program, as paths in `files`.
    manifest: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    program: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub declared: Option<Declared>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub came_back: Option<String>,
    files: Vec<File>,
}

impl Copy {
    /// Whether the copy is bound to the file at `path` in its folder `dir`.
    pub fn holds(&self, dir: &Path, path: &Path) -> bool {
        named_on_disk(dir, path).is_some_and(|rel| self.files.iter().any(|f| f.0 == rel))
    }

    pub fn origin(&self) -> Option<Origin> {
        Origin::from_key(&self.origin)
    }

    pub fn version(&self) -> &str {
        &self.version
    }

    pub fn package_sha256(&self) -> Option<&str> {
        self.package_sha256.as_deref()
    }

    /// SHA-256 of the manifest and of the program.
    fn contents(&self) -> Option<(&str, Option<&str>)> {
        let hash = |rel: &String| {
            let file = self.files.iter().find(|f| f.0 == *rel);
            file.map(|f| f.3.as_str())
        };
        let program = match &self.program {
            Some(program) => Some(hash(program)?),
            None => None,
        };
        Some((hash(&self.manifest)?, program))
    }

    /// Notes the package of a copy that came as a folder, if one of `known`
    /// has the same manifest and program and still names its package.
    pub fn recognize(&mut self, known: &[Copy]) {
        if self.package_sha256.is_some() {
            return;
        }
        let same = |c: &&Copy| c.package_sha256.is_some() && c.contents() == self.contents();
        self.package_sha256 = known
            .iter()
            .find(same)
            .and_then(|c| c.package_sha256.clone());
    }

    pub fn provenance(&self) -> Option<Provenance> {
        Some(Provenance {
            blocked: None,
            copy: self.id.clone(),
            origin: self.origin()?,
            version: self.version.clone(),
            package_sha256: self.package_sha256.clone(),
            declared: self.declared.clone().map(Arc::new),
            came_back: self.came_back.clone(),
        })
    }

    /// Whether this is an earlier release of the same publisher as `newer`:
    /// what is worth keeping when `newer` takes its place.
    pub fn precedes(&self, newer: &Copy) -> bool {
        let release = matches!(self.origin(), Some(Origin::Marketplace { .. }));
        release && self.origin == newer.origin && self.version != newer.version
    }

    /// The record of `dir`, a fresh copy of the folder this one is kept in.
    /// An error when its files are not the recorded ones any more.
    pub fn put_back(&self, dir: &Path, manifest: &Manifest) -> Result<Copy, String> {
        let same = compare(dir, manifest, self)?;
        Ok(Copy {
            id: new_id(),
            came_back: Some(self.id.clone()),
            ..same.unwrap_or_else(|| self.clone())
        })
    }
}

#[derive(Serialize, Deserialize)]
struct Record {
    format: u32,
    plugin: String,
    copies: Vec<Copy>,
    /// The release before the installed one, kept to go back to. Never what
    /// the installed folder is compared with.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    kept: Option<Copy>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    blocked: Vec<Blocked>,
}

fn new_id() -> String {
    uuid::Uuid::new_v4().simple().to_string()
}

/// The manifest file of a plugin folder, as the folder names it.
fn manifest_file(dir: &Path, manifest: &Manifest) -> Option<String> {
    let name = if manifest.deckly.is_some() {
        deckly_plugin_protocol::MANIFEST_FILE
    } else {
        "manifest.json"
    };
    on_disk(dir, name)
}

/// The program a start would run, as a path inside `dir`; `None` when
/// there is none to run here.
fn program_file(dir: &Path, manifest: &Manifest) -> Result<Option<String>, String> {
    let path = match &manifest.deckly {
        Some(m) => crate::pipe::program(dir, m).ok(),
        None => manifest.entry(dir).ok().map(|entry| match entry {
            Entry::Node(p) | Entry::Native(p) | Entry::Windows(p) | Entry::Html(p) => p,
        }),
    };
    let Some(path) = path else {
        return Ok(None);
    };
    let name = named_on_disk(dir, &path);
    name.map(Some)
        .ok_or_else(|| "its program is not a file Deckly can name".into())
}

/// The settings pages (HTML) the manifest names, as paths inside `dir`.
fn pages(dir: &Path, manifest: &Manifest) -> BTreeSet<String> {
    let named: BTreeSet<&str> = manifest
        .actions
        .iter()
        .map(|a| a.property_inspector.as_str())
        .chain([manifest.property_inspector.as_str()])
        .filter(|p| !p.is_empty())
        .collect();
    named
        .into_iter()
        .filter_map(|p| named_on_disk(dir, &find_file(dir, p)?))
        .collect()
}

/// `path`, inside `dir`, as a path in a record.
fn named_on_disk(dir: &Path, path: &Path) -> Option<String> {
    let rel = path.strip_prefix(dir).ok()?;
    let parts: Option<Vec<&str>> = rel.components().map(|c| c.as_os_str().to_str()).collect();
    on_disk(dir, &parts?.join("/"))
}

/// A path inside `dir` with every part named as the folder lists it. On the
/// disks of Windows and macOS `Bin/Plugin.exe` also opens `bin/plugin.exe`,
/// so a name that opens a file need not be the one a scan finds.
fn on_disk(dir: &Path, rel: &str) -> Option<String> {
    let mut at = dir.to_path_buf();
    let mut named: Vec<String> = Vec::new();
    for part in rel.split('/') {
        let mut found = None;
        let entries = std::fs::read_dir(&at).ok()?;
        for entry in entries.flatten().take(crate::install::MAX_FILES) {
            let Ok(name) = entry.file_name().into_string() else {
                continue;
            };
            if name == part {
                found = Some(name);
                break;
            }
            if found.is_none() && name.to_lowercase() == part.to_lowercase() {
                found = Some(name);
            }
        }
        let name = found?;
        at.push(&name);
        named.push(name);
    }
    Some(named.join("/"))
}

fn join(dir: &Path, rel: &str) -> PathBuf {
    rel.split('/')
        .fold(dir.to_path_buf(), |p, part| p.join(part))
}

pub(crate) fn sha256(path: &Path) -> io::Result<String> {
    sha256_reader(std::fs::File::open(path)?)
}

pub(crate) fn sha256_reader(mut reader: impl Read) -> io::Result<String> {
    let mut hasher = Sha256::new();
    io::copy(&mut reader, &mut hasher)?;
    Ok(hex(&hasher.finalize()))
}

fn hex(bytes: &[u8]) -> String {
    bytes.iter().map(|b| format!("{b:02x}")).collect()
}

/// Whether `text` is a SHA-256 in hex.
pub(crate) fn is_sha256(text: &str) -> bool {
    text.len() == 64 && text.bytes().all(|b| b.is_ascii_hexdigit())
}

fn modified(meta: &std::fs::Metadata) -> u64 {
    meta.modified()
        .ok()
        .and_then(|t| t.duration_since(UNIX_EPOCH).ok())
        .map_or(0, |d| u64::try_from(d.as_nanos()).unwrap_or(u64::MAX))
}

/// Extensions of files a program, Node.js, a web page or a script host
/// runs. Compiled Python (`pyc`) is not here: Python writes it by itself.
const CODE_EXTENSIONS: [&str; 36] = [
    "exe", "dll", "com", "scr", "so", "dylib", "node", "wasm", "js", "mjs", "cjs", "html", "htm",
    "xhtml", "jar", "class", "asar", "py", "pyw", "pyd", "sh", "bash", "zsh", "fish", "command",
    "bat", "cmd", "ps1", "psm1", "vbs", "ahk", "scpt", "lua", "rb", "pl", "php",
];

/// How programs and scripts start: Windows, Linux, macOS (both byte orders,
/// 32 and 64 bit, universal), and scripts that name their interpreter.
const CODE_STARTS: [&[u8]; 8] = [
    b"MZ",
    b"\x7FELF",
    b"#!",
    b"\xCF\xFA\xED\xFE",
    b"\xCE\xFA\xED\xFE",
    b"\xFE\xED\xFA\xCF",
    b"\xFE\xED\xFA\xCE",
    b"\xCA\xFE\xBA\xBE",
];

/// Whether a file is code by its name: its extension, or one of the files
/// that tell Node.js and .NET which code to load.
fn is_code_name(name: &str) -> bool {
    let name = name.to_lowercase();
    name == "package.json"
        || name.ends_with(".deps.json")
        || name.ends_with(".runtimeconfig.json")
        || Path::new(&name)
            .extension()
            .and_then(|e| e.to_str())
            .is_some_and(|e| CODE_EXTENSIONS.contains(&e))
}

/// Whether a file is code: by its name, or by how it starts (a Linux
/// library `libx.so.1`, a helper program without an extension). A file that
/// cannot be read, such as a log the plugin holds open, is not.
fn is_code(path: &Path, name: &str) -> bool {
    if is_code_name(name) {
        return true;
    }
    let mut start = Vec::new();
    let read = std::fs::File::open(path).and_then(|f| f.take(4).read_to_end(&mut start));
    read.is_ok() && CODE_STARTS.iter().any(|magic| start.starts_with(magic))
}

/// The files a scan records.
enum Bind<'a> {
    /// Every one: all of them were shipped.
    All,
    /// These, and every file that is code.
    Code(&'a BTreeSet<String>),
}

/// The regular files in a plugin folder that `bind` asks for, with their
/// SHA-256, within the limits of an install.
fn scan(dir: &Path, bind: &Bind<'_>) -> Result<Vec<File>, String> {
    let mut files = Vec::new();
    let mut seen = 0;
    walk(dir, "", 0, bind, &mut seen, &mut files)
        .map_err(|e| format!("cannot read its files: {e}"))?;
    files.sort_by(|a, b| a.0.cmp(&b.0));
    Ok(files)
}

/// Whether the folder `name` in `dir` is where WebView2 keeps the browser
/// data of a program next to it: by default `<program>.exe.WebView2`
/// (learn.microsoft.com/microsoft-edge/webview2/concepts/user-data-folder).
/// The browser downloads and replaces scripts and libraries of its own in
/// there.
fn is_webview_data(dir: &Path, name: &str) -> bool {
    let name = name.to_lowercase();
    name.strip_suffix(".webview2")
        .filter(|program| program.ends_with(".exe"))
        .and_then(|program| on_disk(dir, program))
        .is_some_and(|program| dir.join(program).is_file())
}

fn walk(
    dir: &Path,
    prefix: &str,
    depth: usize,
    bind: &Bind<'_>,
    seen: &mut usize,
    files: &mut Vec<File>,
) -> io::Result<()> {
    if depth > crate::install::MAX_DEPTH {
        return Err(io::Error::other("folders nest too deep"));
    }
    // The plugin may run and tidy its logs meanwhile. A file it cannot do
    // without is missed by the caller.
    let entries = match std::fs::read_dir(dir) {
        Err(e) if depth > 0 && e.kind() == io::ErrorKind::NotFound => return Ok(()),
        entries => entries?,
    };
    for entry in entries {
        let entry = entry?;
        let Ok(name) = entry.file_name().into_string() else {
            continue;
        };
        let kind = entry.file_type()?;
        let path = entry.path();
        let rel = if prefix.is_empty() {
            name.clone()
        } else {
            format!("{prefix}/{name}")
        };
        if kind.is_dir() {
            if let Bind::Code(named) = bind
                && is_webview_data(dir, &name)
                && !named.iter().any(|n| n.starts_with(&format!("{rel}/")))
            {
                continue;
            }
            walk(&path, &rel, depth + 1, bind, seen, files)?;
        } else if kind.is_file() {
            *seen += 1;
            if *seen > crate::install::MAX_FILES {
                return Err(io::Error::other("too many files"));
            }
            let wanted = match bind {
                Bind::All => true,
                Bind::Code(named) => named.contains(&rel) || is_code(&path, &name),
            };
            if !wanted {
                continue;
            }
            let read = entry.metadata().and_then(|meta| {
                let hash = sha256(&path)?;
                Ok(File(rel, meta.len(), modified(&meta), hash))
            });
            match read {
                Ok(file) => files.push(file),
                Err(e) if e.kind() == io::ErrorKind::NotFound => {}
                Err(e) => return Err(e),
            }
        }
    }
    Ok(())
}

/// Records a plugin folder as it is now: every file of a Marketplace copy,
/// the code of any other.
pub(crate) fn record(
    dir: &Path,
    manifest: &Manifest,
    origin: &Origin,
    package_sha256: Option<String>,
) -> Result<Copy, String> {
    let manifest_rel = manifest_file(dir, manifest).ok_or("its manifest is missing")?;
    let program = program_file(dir, manifest)?;
    let mut named = pages(dir, manifest);
    named.insert(manifest_rel.clone());
    named.extend(program.clone());
    let bind = match origin {
        Origin::Marketplace { .. } => Bind::All,
        _ => Bind::Code(&named),
    };
    let files = scan(dir, &bind)?;
    let recorded = |rel: &String| files.iter().any(|f| f.0 == *rel);
    if !recorded(&manifest_rel) {
        return Err("its manifest is not a plain file".into());
    }
    // Without it, a replaced program would start unnoticed.
    if let Some(program) = program.as_ref().filter(|p| !recorded(p)) {
        return Err(format!("its program {program} is not a plain file"));
    }
    let version: String = manifest
        .version
        .chars()
        .take(MAX_VERSION_BYTES / 4)
        .collect();
    Ok(Copy {
        id: new_id(),
        declared: None,
        came_back: None,
        origin: origin.key(),
        version,
        package_sha256: package_sha256.filter(|h| is_sha256(h)),
        manifest: manifest_rel,
        program,
        files,
    })
}

/// How an installed copy compares with its record.
#[derive(Debug, PartialEq)]
pub(crate) enum Verdict {
    /// One of the recorded copies, and how many copies the record holds.
    Same(Box<Copy>, usize),
    /// Nothing recorded for this plugin.
    Unrecorded,
    /// The files differ from every recorded copy; why, in plain words.
    Changed(String),
}

/// The record files.
#[derive(Clone, Debug)]
pub(crate) struct Store {
    dir: PathBuf,
}

impl Store {
    pub fn new(dir: PathBuf) -> Self {
        Self { dir }
    }

    fn path(&self, id: &str) -> Option<PathBuf> {
        valid_uuid(id).then(|| self.dir.join(format!("{id}.json")))
    }

    /// There while the user keeps the plugin from running. Its name is no
    /// record's: those end in `.json`.
    fn off_mark(&self, id: &str) -> Option<PathBuf> {
        valid_uuid(id).then(|| self.dir.join(format!("{id}.disabled")))
    }

    /// Whether the user lets the plugin run. When that cannot be told, it
    /// stays off.
    pub fn enabled(&self, id: &str) -> bool {
        self.off_mark(id).is_some_and(
            |mark| matches!(mark.symlink_metadata(), Err(e) if e.kind() == io::ErrorKind::NotFound),
        )
    }

    pub fn set_enabled(&self, id: &str, enabled: bool) -> Result<(), String> {
        let mark = self.off_mark(id).ok_or("not a plugin id")?;
        let done = if enabled {
            match std::fs::remove_file(&mark) {
                Err(e) if e.kind() == io::ErrorKind::NotFound => Ok(()),
                other => other,
            }
        } else {
            std::fs::create_dir_all(&self.dir)
                .and_then(|()| std::fs::File::create(&mark))
                .and_then(|file| file.sync_all())
        };
        done.map_err(|e| format!("cannot write {}: {e}", mark.display()))
    }

    /// The recorded copies of a plugin, oldest first; none when there is no
    /// record.
    pub fn read(&self, id: &str) -> Result<Vec<Copy>, String> {
        Ok(self.load(id)?.map(|r| r.copies).unwrap_or_default())
    }

    /// The release kept to go back to.
    pub fn kept(&self, id: &str) -> Result<Option<Copy>, String> {
        Ok(self.load(id)?.and_then(|r| r.kept))
    }

    pub fn set_kept(&self, id: &str, kept: Option<Copy>) -> Result<(), String> {
        let Some(record) = self.load(id)? else {
            return Ok(());
        };
        if record.kept == kept {
            return Ok(());
        }
        self.save(id, record.copies, kept, record.blocked)
    }

    /// The plugins that have a record.
    pub fn ids(&self) -> Vec<String> {
        let entries = std::fs::read_dir(&self.dir).into_iter().flatten().flatten();
        entries
            .filter_map(|entry| {
                let name = entry.file_name().into_string().ok()?;
                let id = name.strip_suffix(".json")?;
                valid_uuid(id).then(|| id.to_owned())
            })
            .collect()
    }

    /// Remembers which of the plugin's packages are among `revoked`.
    /// `complete`: that is everything revoked now, so a package that is not
    /// among them may run again.
    pub fn mark(&self, id: &str, revoked: &Reasons, complete: bool) -> Result<(), String> {
        let Some(record) = self.load(id)? else {
            return Ok(());
        };
        let mut blocked = record.blocked.clone();
        if complete {
            blocked.retain(|b| revoked.contains_key(&b.package_sha256));
        }
        for old in &mut blocked {
            if let Some(reason) = revoked.get(&old.package_sha256) {
                old.reason.clone_from(reason);
            }
        }
        for copy in record.copies.iter().chain(&record.kept) {
            let package = copy.package_sha256.as_ref().map(|p| p.to_ascii_lowercase());
            let Some((package, reason)) = package.and_then(|p| revoked.get_key_value(&p)) else {
                continue;
            };
            let known = blocked.iter().any(|b| b.package_sha256 == *package);
            if let Some((manifest, program)) = copy.contents().filter(|_| !known) {
                blocked.push(Blocked {
                    package_sha256: package.clone(),
                    reason: reason.clone(),
                    manifest: manifest.to_owned(),
                    program: program.map(str::to_owned),
                });
            }
        }
        let extra = blocked.len().saturating_sub(MAX_BLOCKED);
        blocked.drain(..extra);
        if blocked == record.blocked {
            return Ok(());
        }
        self.save(id, record.copies, record.kept, blocked)
    }

    /// Why this copy must not run, as far as the record knows.
    pub fn why_blocked(&self, id: &str, copy: &Copy) -> Option<String> {
        let record = self.load(id).ok()??;
        let found = record.blocked.into_iter().find(|b| b.is(copy))?;
        Some(found.reason)
    }

    fn load(&self, id: &str) -> Result<Option<Record>, String> {
        let path = self.path(id).ok_or("not a plugin id")?;
        let file = match std::fs::File::open(&path) {
            Ok(f) => f,
            Err(e) if e.kind() == io::ErrorKind::NotFound => return Ok(None),
            Err(e) => return Err(format!("cannot read its install record: {e}")),
        };
        let mut bytes = Vec::new();
        file.take(MAX_RECORD_BYTES + 1)
            .read_to_end(&mut bytes)
            .map_err(|e| format!("cannot read its install record: {e}"))?;
        if bytes.len() as u64 > MAX_RECORD_BYTES {
            return Err("its install record is too large".into());
        }
        let record: Record = serde_json::from_slice(&bytes)
            .map_err(|_| "its install record is damaged".to_owned())?;
        if record.format != FORMAT || record.plugin != id {
            return Err("its install record is not one this Deckly can read".into());
        }
        Ok(Some(record))
    }

    /// Replaces the recorded copies of a plugin; the kept one stays.
    pub fn write(&self, id: &str, copies: &[Copy]) -> Result<(), String> {
        // A damaged record names no copy that could be used.
        let (kept, blocked) = match self.load(id) {
            Ok(Some(record)) => (record.kept, record.blocked),
            _ => Default::default(),
        };
        self.save(id, copies.to_vec(), kept, blocked)
    }

    /// Writes a record through a temporary file, so a reader never sees half
    /// of it.
    fn save(
        &self,
        id: &str,
        copies: Vec<Copy>,
        kept: Option<Copy>,
        blocked: Vec<Blocked>,
    ) -> Result<(), String> {
        let path = self.path(id).ok_or("not a plugin id")?;
        let fail = |e: &dyn fmt::Display| format!("cannot write its install record: {e}");
        if copies.is_empty() && blocked.is_empty() {
            return match std::fs::remove_file(&path) {
                Err(e) if e.kind() != io::ErrorKind::NotFound => Err(fail(&e)),
                _ => Ok(()),
            };
        }
        // Without an installed copy there is nothing to go back from.
        let kept = kept.filter(|_| !copies.is_empty());
        let record = Record {
            format: FORMAT,
            plugin: id.to_owned(),
            copies,
            kept,
            blocked,
        };
        let text = serde_json::to_vec(&record).map_err(|e| fail(&e))?;
        if text.len() as u64 > MAX_RECORD_BYTES {
            return Err("it has too many files to record".into());
        }
        std::fs::create_dir_all(&self.dir).map_err(|e| fail(&e))?;
        let temp = self
            .dir
            .join(format!(".{id}.{}.tmp", uuid::Uuid::new_v4().simple()));
        let written = std::fs::File::create(&temp).and_then(|mut f| {
            use std::io::Write;
            f.write_all(&text)?;
            f.sync_all()
        });
        written
            .and_then(|()| crate::install::retry(|| std::fs::rename(&temp, &path)))
            .map_err(|e| {
                let _ = std::fs::remove_file(&temp);
                fail(&e)
            })
    }

    /// Adds a copy, keeping only the newest few.
    pub fn push(&self, id: &str, copy: Copy) -> Result<(), String> {
        // A damaged record holds nothing worth keeping next to a new copy.
        let mut copies = self.read(id).unwrap_or_default();
        copies.push(copy);
        let extra = copies.len().saturating_sub(MAX_COPIES);
        copies.drain(..extra);
        self.write(id, &copies)
    }

    /// Keeps only the copy `keep`.
    pub fn keep_only(&self, id: &str, keep: &str) -> Result<(), String> {
        let copies = self.read(id)?;
        if copies.len() <= 1 {
            return Ok(());
        }
        let kept: Vec<Copy> = copies.into_iter().filter(|c| c.id == keep).collect();
        if kept.is_empty() {
            return Err("the copy to keep has no install record".into());
        }
        self.write(id, &kept)
    }

    /// Drops the copy `copy`.
    pub fn drop_copy(&self, id: &str, copy: &str) -> Result<(), String> {
        let copies = self.read(id)?;
        let kept: Vec<Copy> = copies.iter().filter(|c| c.id != copy).cloned().collect();
        if kept.len() == copies.len() {
            return Ok(());
        }
        self.write(id, &kept)
    }

    /// Forgets the copies of a removed plugin, but not which of its packages
    /// must not run: they can come back from a file or a backup.
    pub fn remove(&self, id: &str) -> Result<(), String> {
        self.write(id, &[])
    }

    /// Compares the copy in `dir` with the recorded ones, newest first. A
    /// recorded file whose size and time changed but whose contents did
    /// not gets its new time recorded, so the next check is quick again.
    pub fn check(&self, id: &str, dir: &Path, manifest: &Manifest) -> Verdict {
        let copies = match self.read(id) {
            Ok(c) => c,
            Err(e) => return Verdict::Changed(e),
        };
        if copies.is_empty() {
            return Verdict::Unrecorded;
        }
        let mut first_why = None;
        for (i, copy) in copies.iter().enumerate().rev() {
            match compare(dir, manifest, copy) {
                Ok(None) => return Verdict::Same(Box::new(copy.clone()), copies.len()),
                Ok(Some(fresh)) => {
                    let mut updated = copies.clone();
                    if let Some(slot) = updated.get_mut(i) {
                        *slot = fresh.clone();
                    }
                    // Only a quicker next check depends on this.
                    let _ = self.write(id, &updated);
                    return Verdict::Same(Box::new(fresh), copies.len());
                }
                Err(why) => {
                    first_why.get_or_insert(why);
                }
            }
        }
        let why = first_why.unwrap_or_default();
        Verdict::Changed(format!(
            "its files changed since Deckly installed it ({why}); install it again, \
             or keep this copy as it is"
        ))
    }
}

/// Whether the copy in `dir` is `copy`: `Ok(None)` when it is,
/// `Ok(Some(updated))` when it is but some times changed, and why not
/// otherwise.
pub(crate) fn compare(
    dir: &Path,
    manifest: &Manifest,
    copy: &Copy,
) -> Result<Option<Copy>, String> {
    if manifest_file(dir, manifest).as_ref() != Some(&copy.manifest) {
        return Err("it is another kind of plugin".into());
    }
    let program = program_file(dir, manifest)?;
    if program != copy.program {
        return Err("its manifest names another program".into());
    }
    let mut fresh: Option<Copy> = None;
    for (i, file) in copy.files.iter().enumerate() {
        let File(rel, len, time, hash) = file;
        let path = join(dir, rel);
        let meta = match path.symlink_metadata() {
            Ok(m) if m.is_file() => m,
            Ok(_) => return Err(format!("{rel} is no longer a plain file")),
            Err(e) if e.kind() == io::ErrorKind::NotFound => {
                return Err(format!("{rel} is missing"));
            }
            Err(e) => return Err(format!("cannot read {rel}: {e}")),
        };
        if meta.len() != *len {
            return Err(format!("{rel} changed"));
        }
        // What decides what runs is read in full every time.
        let launched = *rel == copy.manifest || Some(rel) == copy.program.as_ref();
        let same_time = modified(&meta) == *time;
        if same_time && !launched {
            continue;
        }
        let now = sha256(&path).map_err(|e| format!("cannot read {rel}: {e}"))?;
        if now != *hash {
            return Err(format!("{rel} changed"));
        }
        if !same_time {
            let updated = fresh.get_or_insert_with(|| copy.clone());
            if let Some(f) = updated.files.get_mut(i) {
                f.2 = modified(&meta);
            }
        }
    }
    Ok(fresh)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn temp(name: &str) -> PathBuf {
        let dir = std::env::temp_dir().join(format!("deckly-prov-{name}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        dir
    }

    const MANIFEST: &[u8] = br#"{"UUID":"com.example.p","Name":"P","Version":"1.0",
        "CodePath":"bin/p.js","Actions":[]}"#;

    fn plugin(root: &Path) -> (PathBuf, Manifest) {
        let dir = root.join("com.example.p.sdPlugin");
        std::fs::create_dir_all(dir.join("bin")).unwrap();
        std::fs::create_dir_all(dir.join("node_modules/x")).unwrap();
        std::fs::write(dir.join("manifest.json"), MANIFEST).unwrap();
        std::fs::write(dir.join("bin/p.js"), b"require('x')").unwrap();
        std::fs::write(dir.join("node_modules/x/index.js"), b"// x").unwrap();
        let manifest = Manifest::load(&dir).unwrap();
        (dir, manifest)
    }

    #[test]
    fn origins_have_stable_names() {
        for origin in [
            Origin::Manual,
            Origin::Development,
            Origin::kept(),
            Origin::marketplace("Acme.Tools").unwrap(),
        ] {
            assert_eq!(Origin::from_key(&origin.key()), Some(origin));
        }
        assert_eq!(
            Origin::marketplace("Acme").unwrap().key(),
            "marketplace:acme"
        );
        assert_eq!(Origin::marketplace("../x"), None);
        assert_eq!(Origin::marketplace(""), None);
        assert_eq!(Origin::from_key("marketplace:a/b"), None);
        assert_eq!(Origin::from_key("other"), None);
        assert_eq!(Origin::from_key("kept:../x"), None);
        assert_ne!(Origin::kept(), Origin::kept());
    }

    #[test]
    fn an_unchanged_copy_passes_and_a_changed_one_does_not() {
        let root = temp("check");
        let store = Store::new(root.join("records"));
        let (dir, manifest) = plugin(&root);
        let origin = Origin::marketplace("acme").unwrap();
        assert_eq!(
            store.check("com.example.p", &dir, &manifest),
            Verdict::Unrecorded
        );
        let copy = record(&dir, &manifest, &origin, Some("ab".repeat(32))).unwrap();
        assert_eq!(copy.program.as_deref(), Some("bin/p.js"));
        assert_eq!(copy.files.len(), 3);
        store.push("com.example.p", copy.clone()).unwrap();
        assert_eq!(
            store.check("com.example.p", &dir, &manifest),
            Verdict::Same(Box::new(copy.clone()), 1)
        );
        assert_eq!(
            copy.provenance().unwrap(),
            Provenance {
                copy: copy.id.clone(),
                origin,
                version: "1.0".into(),
                package_sha256: Some("ab".repeat(32)),
                declared: None,
                came_back: None,
                blocked: None,
            }
        );

        // Files the plugin writes for itself do not matter.
        std::fs::create_dir_all(dir.join("logs")).unwrap();
        std::fs::write(dir.join("logs/p.log"), b"started").unwrap();
        assert!(matches!(
            store.check("com.example.p", &dir, &manifest),
            Verdict::Same(..)
        ));

        // A file of the package with other contents does, even at the
        // same size.
        let module = dir.join("node_modules/x/index.js");
        std::fs::write(&module, b"// y").unwrap();
        let Verdict::Changed(why) = store.check("com.example.p", &dir, &manifest) else {
            panic!("a changed module passed");
        };
        assert!(why.contains("node_modules/x/index.js changed"), "{why}");
        std::fs::write(&module, b"// x").unwrap();
        // Same contents again, at a new time: it passes, and the new time
        // is kept for a quick next check.
        assert!(matches!(
            store.check("com.example.p", &dir, &manifest),
            Verdict::Same(..)
        ));
        let again = store.read("com.example.p").unwrap();
        let time = modified(&std::fs::metadata(&module).unwrap());
        assert!(
            again[0]
                .files
                .iter()
                .any(|f| f.0.ends_with("index.js") && f.2 == time)
        );

        std::fs::remove_file(&module).unwrap();
        let Verdict::Changed(why) = store.check("com.example.p", &dir, &manifest) else {
            panic!("a missing module passed");
        };
        assert!(why.contains("missing"), "{why}");
        std::fs::remove_dir_all(root).unwrap();
    }

    #[test]
    fn the_program_and_manifest_are_read_in_full_every_time() {
        let root = temp("launched");
        let store = Store::new(root.join("records"));
        let (dir, manifest) = plugin(&root);
        let copy = record(&dir, &manifest, &Origin::Manual, None).unwrap();
        store.push("com.example.p", copy).unwrap();
        let program = dir.join("bin/p.js");
        let time = std::fs::metadata(&program).unwrap().modified().unwrap();
        // Same size, same time, other contents.
        std::fs::write(&program, b"require('y')").unwrap();
        std::fs::File::options()
            .write(true)
            .open(&program)
            .unwrap()
            .set_modified(time)
            .unwrap();
        assert!(matches!(
            store.check("com.example.p", &dir, &manifest),
            Verdict::Changed(_)
        ));
        // A manifest that names another program.
        std::fs::write(&program, b"require('x')").unwrap();
        std::fs::write(dir.join("bin/q.js"), b"evil").unwrap();
        let other = Manifest::parse(
            br#"{"UUID":"com.example.p","Name":"P","CodePath":"bin/q.js"}"#,
            "com.example.p",
        )
        .unwrap();
        let Verdict::Changed(why) = store.check("com.example.p", &dir, &other) else {
            panic!("another program passed");
        };
        assert!(why.contains("another program"), "{why}");
        std::fs::remove_dir_all(root).unwrap();
    }

    /// Regression: every file in the folder was bound, so a copy recorded
    /// after it had run was refused once its log grew.
    #[test]
    fn what_a_plugin_writes_is_not_bound_but_its_code_is() {
        let root = temp("own-data");
        let store = Store::new(root.join("records"));
        let (dir, manifest) = plugin(&root);
        let put = |rel: &str, bytes: &[u8]| {
            let path = join(&dir, rel);
            std::fs::create_dir_all(path.parent().unwrap()).unwrap();
            std::fs::write(path, bytes).unwrap();
        };
        let data = ["logs/p.0.log", "cache/data_1", "settings.json", "x.pyc"];
        let code = [
            "node_modules/x/package.json",
            "Helper.DLL",
            "lib/libx.so.1",
            "ui/page.html",
            "run-helper",
        ];
        for rel in data {
            put(rel, b"before");
        }
        for rel in code {
            put(rel, b"#!before");
        }
        // Read only by how it starts.
        put("lib/libx.so.1", b"\x7FELFbefore");
        let copy = record(&dir, &manifest, &Origin::Manual, None).unwrap();
        store.push("com.example.p", copy).unwrap();
        for rel in data {
            put(rel, b"after, and longer");
        }
        std::fs::remove_dir_all(dir.join("logs")).unwrap();
        assert!(matches!(
            store.check("com.example.p", &dir, &manifest),
            Verdict::Same(..)
        ));
        for rel in code {
            let before = std::fs::read(join(&dir, rel)).unwrap();
            put(rel, b"after, and longer");
            let Verdict::Changed(why) = store.check("com.example.p", &dir, &manifest) else {
                panic!("a changed {rel} passed");
            };
            assert!(why.contains(rel), "{why}");
            put(rel, &before);
        }

        // Everything a verified package holds was shipped.
        let acme = Origin::marketplace("acme").unwrap();
        let copy = record(&dir, &manifest, &acme, None).unwrap();
        store.write("com.example.p", &[copy]).unwrap();
        put("settings.json", b"changed");
        assert!(matches!(
            store.check("com.example.p", &dir, &manifest),
            Verdict::Changed(_)
        ));
        std::fs::remove_dir_all(root).unwrap();
    }

    /// Regression: the browser's own scripts and libraries in there were
    /// bound, and its next update stopped the plugin.
    #[test]
    fn browser_data_next_to_a_program_is_not_bound() {
        let root = temp("webview");
        let (dir, manifest) = plugin(&root);
        std::fs::write(dir.join("bin/Tool.exe"), b"MZ").unwrap();
        for folder in ["bin/Tool.exe.WebView2", "Other.exe.WebView2"] {
            let folder = dir.join(folder).join("EBWebView/Component/1.0");
            std::fs::create_dir_all(&folder).unwrap();
            std::fs::write(folder.join("x.dll"), b"MZ").unwrap();
        }
        let holds = |origin: &Origin, folder: &str| {
            let copy = record(&dir, &manifest, origin, None).unwrap();
            copy.files.iter().any(|f| f.0.starts_with(folder))
        };
        assert!(holds(&Origin::Manual, "bin/Tool.exe"));
        assert!(!holds(&Origin::Manual, "bin/Tool.exe.WebView2/"));
        // Only next to its program, so the name alone hides no code.
        assert!(holds(&Origin::Manual, "Other.exe.WebView2/"));
        // A verified package is bound as it was shipped.
        let acme = Origin::marketplace("acme").unwrap();
        assert!(holds(&acme, "bin/Tool.exe.WebView2/"));
        std::fs::remove_dir_all(root).unwrap();
    }

    /// Regression: on a disk that ignores case, the manifest's own spelling
    /// was recorded, which no scanned file had: the program was not read in
    /// full, and `Manifest.json` could not be installed. Looking the names
    /// up works the same on a disk that tells case apart.
    #[test]
    fn names_are_recorded_as_the_folder_has_them() {
        let root = temp("case");
        let (dir, _) = plugin(&root);
        std::fs::rename(dir.join("manifest.json"), dir.join("Manifest.json")).unwrap();
        let other = br#"{"UUID":"com.example.p","Name":"P","CodePath":"BIN/P.js"}"#;
        let manifest = Manifest::parse(other, "com.example.p").unwrap();
        assert_eq!(on_disk(&dir, "BIN/P.js").as_deref(), Some("bin/p.js"));
        assert_eq!(on_disk(&dir, "bin/q.js"), None);
        assert!(named_on_disk(&dir, &dir.join("Bin/P.JS")).is_some_and(|n| n == "bin/p.js"));
        let copy = record(&dir, &manifest, &Origin::Manual, None).unwrap();
        assert_eq!(copy.manifest, "Manifest.json");
        assert_eq!(copy.program.as_deref(), Some("bin/p.js"));
        assert!(copy.files.iter().any(|f| f.0 == "bin/p.js"));
        assert!(copy.holds(&dir, &dir.join("BIN/p.js")));
        assert_eq!(compare(&dir, &manifest, &copy), Ok(None));
        std::fs::remove_dir_all(root).unwrap();
    }

    /// Regression: such a program was left out of the record, so a replaced
    /// one started.
    #[cfg(unix)]
    #[test]
    fn a_program_that_cannot_be_recorded_fails_the_record() {
        let root = temp("linked-program");
        let (dir, manifest) = plugin(&root);
        std::fs::rename(dir.join("bin/p.js"), root.join("p.js")).unwrap();
        std::os::unix::fs::symlink(root.join("p.js"), dir.join("bin/p.js")).unwrap();
        let why = record(&dir, &manifest, &Origin::Manual, None).unwrap_err();
        assert!(why.contains("bin/p.js"), "{why}");
        std::fs::remove_dir_all(root).unwrap();
    }

    #[test]
    fn records_keep_a_few_copies_and_refuse_damage() {
        let root = temp("records");
        let store = Store::new(root.join("records"));
        let (dir, manifest) = plugin(&root);
        let copies: Vec<Copy> = (0..4)
            .map(|_| record(&dir, &manifest, &Origin::Manual, None).unwrap())
            .collect();
        for c in &copies {
            store.push("com.example.p", c.clone()).unwrap();
        }
        let kept = store.read("com.example.p").unwrap();
        assert_eq!(kept, copies[1..]);
        store.drop_copy("com.example.p", &copies[3].id).unwrap();
        assert_eq!(store.read("com.example.p").unwrap(), copies[1..3]);
        store.keep_only("com.example.p", &copies[1].id).unwrap();
        assert_eq!(store.read("com.example.p").unwrap(), copies[1..2]);
        // Keeping a copy that is not recorded loses none that is.
        store.push("com.example.p", copies[2].clone()).unwrap();
        assert!(store.keep_only("com.example.p", "gone").is_err());
        assert_eq!(store.read("com.example.p").unwrap(), copies[1..3]);

        // A damaged record is not a copy that matches.
        let path = root.join("records/com.example.p.json");
        std::fs::write(&path, b"{").unwrap();
        assert!(matches!(
            store.check("com.example.p", &dir, &manifest),
            Verdict::Changed(_)
        ));
        // Nor is one written for another plugin.
        let text = serde_json::json!({"format": 1, "plugin": "com.other", "copies": []});
        std::fs::write(&path, text.to_string()).unwrap();
        assert!(store.read("com.example.p").is_err());
        assert!(store.read("../x").is_err());
        store.remove("com.example.p").unwrap();
        assert_eq!(store.read("com.example.p").unwrap(), []);
        std::fs::remove_dir_all(root).unwrap();
    }

    /// How long recording and checking take for a bundled plugin and for a
    /// large unbundled Node.js tree. Run with
    /// `cargo test --release -p deckly-plugin-host measure_check -- --ignored --nocapture`.
    #[test]
    #[ignore = "a measurement, not a check"]
    fn measure_check() {
        use std::time::Instant;
        for (name, modules, module_bytes, program_bytes) in [
            ("bundled", 50usize, 8 * 1024usize, 3 * 1024 * 1024usize),
            ("node tree", 20_000, 8 * 1024, 3 * 1024 * 1024),
            ("large program", 50, 8 * 1024, 100 * 1024 * 1024),
        ] {
            let root = temp(&format!("measure-{}", name.replace(' ', "-")));
            let (dir, manifest) = plugin(&root);
            std::fs::write(dir.join("bin/p.js"), vec![b'x'; program_bytes]).unwrap();
            for i in 0..modules {
                let sub = dir.join(format!("node_modules/m{}", i / 100));
                std::fs::create_dir_all(&sub).unwrap();
                std::fs::write(sub.join(format!("f{i}.js")), vec![b'y'; module_bytes]).unwrap();
            }
            let store = Store::new(root.join("records"));
            let at = Instant::now();
            let copy = record(&dir, &manifest, &Origin::Manual, None).unwrap();
            let recorded = at.elapsed();
            store.push("com.example.p", copy).unwrap();
            let record_bytes = std::fs::metadata(root.join("records/com.example.p.json"))
                .unwrap()
                .len();
            let at = Instant::now();
            assert!(matches!(
                store.check("com.example.p", &dir, &manifest),
                Verdict::Same(..)
            ));
            let quick = at.elapsed();
            // Every time changed (a restore from a backup): all read once.
            let later = std::time::SystemTime::now() + std::time::Duration::from_secs(5);
            for entry in store.read("com.example.p").unwrap()[0].files.iter() {
                std::fs::File::options()
                    .write(true)
                    .open(join(&dir, &entry.0))
                    .unwrap()
                    .set_modified(later)
                    .unwrap();
            }
            let at = Instant::now();
            assert!(matches!(
                store.check("com.example.p", &dir, &manifest),
                Verdict::Same(..)
            ));
            let slow = at.elapsed();
            let at = Instant::now();
            store.check("com.example.p", &dir, &manifest);
            let quick_again = at.elapsed();
            eprintln!(
                "{name}: {} files, {} MB, record {} KB: install-time hash {recorded:?}, \
                 check {quick:?}, check after all times changed {slow:?}, then {quick_again:?}",
                modules + 3,
                (program_bytes + modules * module_bytes) / (1024 * 1024),
                record_bytes / 1024,
            );
            std::fs::remove_dir_all(root).unwrap();
        }
    }
}
