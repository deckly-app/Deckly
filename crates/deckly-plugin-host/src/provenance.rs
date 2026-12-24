//! Where each installed plugin came from, and the check before each start
//! that its files are still the ones Deckly installed.
//!
//! Every installed copy has a record in a folder of its own, outside the
//! plugins folder (`Config::provenance_dir`, one `<plugin id>.json` each).
//! A record names the copy's [`Origin`] (a Marketplace publisher, a copy
//! installed by hand, or a development link), its version, the SHA-256 of
//! the package it came from where there was one, and the files it came
//! with: path, size, modification time and SHA-256 of each.
//!
//! Before a copy starts, [`check`] reads the manifest and the program it
//! names in full and compares their SHA-256 with the record. Every other
//! file of the package is only looked at (size and modification time) and
//! read in full only when those differ, so a large Node.js tree does not
//! cost a full read on each start. A copy whose files differ is not
//! started and nothing of it reaches the app; the user can install it
//! again or keep it as it is, which records it as installed by hand.
//!
//! What the check does not catch, and why:
//! - Files added to the folder after it was installed are not looked at:
//!   plugins write logs and caches there. A program that loads extra files
//!   by name (a Windows program next to a new DLL) can be swayed by them.
//! - A file other than the manifest and the program that was changed while
//!   its size and modification time were put back passes.
//! - The record is as safe as the user's own files: a program running as
//!   the user can rewrite it along with the plugin.
//! - A file changed between the check and the start runs as changed.
//!
//! File names that are not valid text are left out of a record, and so are
//! symbolic links: neither comes from an install, which copies regular
//! files only.

use crate::manifest::{Entry, Manifest, valid_uuid};
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use std::fmt;
use std::io::{self, Read};
use std::path::{Path, PathBuf};
use std::time::UNIX_EPOCH;

/// Version of the record files.
const FORMAT: u32 = 1;
/// A record larger than this is not read.
const MAX_RECORD_BYTES: u64 = 32 * 1024 * 1024;
/// Copies one record keeps: the installed one, a replacement waiting to
/// start, and one spare for a replacement that was interrupted.
const MAX_COPIES: usize = 3;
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
    /// backup, or found in the plugins folder.
    Manual,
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

    /// The publisher of a Marketplace copy.
    pub fn publisher(&self) -> Option<&str> {
        match self {
            Origin::Marketplace { publisher } => Some(publisher),
            _ => None,
        }
    }

    /// A stable name for keeping in files: `manual`, `development` or
    /// `marketplace:<publisher>`.
    pub fn key(&self) -> String {
        match self {
            Origin::Marketplace { publisher } => format!("marketplace:{publisher}"),
            Origin::Manual => "manual".into(),
            Origin::Development => "development".into(),
        }
    }

    /// The origin a [`Origin::key`] names.
    pub fn from_key(key: &str) -> Option<Self> {
        match key {
            "manual" => Some(Origin::Manual),
            "development" => Some(Origin::Development),
            _ => Self::marketplace(key.strip_prefix("marketplace:")?),
        }
    }
}

/// Where a copy is from, in words: "the Marketplace publisher acme", "an
/// install by hand", "a development link".
impl fmt::Display for Origin {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Origin::Marketplace { publisher } => {
                write!(f, "the Marketplace publisher {publisher}")
            }
            Origin::Manual => write!(f, "an install by hand"),
            Origin::Development => write!(f, "a development link"),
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
}

/// What Deckly recorded about an installed copy.
#[derive(Clone, Debug, PartialEq)]
pub struct Provenance {
    pub origin: Origin,
    pub version: String,
    /// SHA-256 of the package it was installed from, in hex; `None` for a
    /// folder, or a copy installed before Deckly kept records.
    pub package_sha256: Option<String>,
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
    files: Vec<File>,
}

impl Copy {
    pub fn origin(&self) -> Option<Origin> {
        Origin::from_key(&self.origin)
    }

    pub fn provenance(&self) -> Option<Provenance> {
        Some(Provenance {
            origin: self.origin()?,
            version: self.version.clone(),
            package_sha256: self.package_sha256.clone(),
        })
    }
}

#[derive(Serialize, Deserialize)]
struct Record {
    format: u32,
    plugin: String,
    copies: Vec<Copy>,
}

/// The manifest file of a plugin folder.
fn manifest_file(manifest: &Manifest) -> &'static str {
    if manifest.deckly.is_some() {
        deckly_plugin_protocol::MANIFEST_FILE
    } else {
        "manifest.json"
    }
}

/// The program a start would run, as a path inside `dir`; `None` when
/// there is none to run here.
fn program_file(dir: &Path, manifest: &Manifest) -> Option<String> {
    let path = match &manifest.deckly {
        Some(m) => crate::pipe::program(dir, m).ok()?,
        None => match manifest.entry(dir).ok()? {
            Entry::Node(p) | Entry::Native(p) | Entry::Windows(p) | Entry::Html(p) => p,
        },
    };
    relative(dir, &path)
}

fn relative(dir: &Path, path: &Path) -> Option<String> {
    let rel = path.strip_prefix(dir).ok()?;
    let parts: Option<Vec<&str>> = rel.components().map(|c| c.as_os_str().to_str()).collect();
    Some(parts?.join("/"))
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

/// Every regular file in a plugin folder, with its SHA-256, within the
/// limits of an install.
fn scan(dir: &Path) -> Result<Vec<File>, String> {
    let mut files = Vec::new();
    walk(dir, "", 0, &mut files).map_err(|e| format!("cannot read its files: {e}"))?;
    files.sort_by(|a, b| a.0.cmp(&b.0));
    Ok(files)
}

fn walk(dir: &Path, prefix: &str, depth: usize, files: &mut Vec<File>) -> io::Result<()> {
    if depth > crate::install::MAX_DEPTH {
        return Err(io::Error::other("folders nest too deep"));
    }
    for entry in std::fs::read_dir(dir)? {
        let entry = entry?;
        let Ok(name) = entry.file_name().into_string() else {
            continue;
        };
        let rel = if prefix.is_empty() {
            name
        } else {
            format!("{prefix}/{name}")
        };
        let kind = entry.file_type()?;
        if kind.is_dir() {
            walk(&entry.path(), &rel, depth + 1, files)?;
        } else if kind.is_file() {
            if files.len() >= crate::install::MAX_FILES {
                return Err(io::Error::other("too many files"));
            }
            let meta = entry.metadata()?;
            let hash = sha256(&entry.path())?;
            files.push(File(rel, meta.len(), modified(&meta), hash));
        }
    }
    Ok(())
}

/// Records a plugin folder as it is now.
pub(crate) fn record(
    dir: &Path,
    manifest: &Manifest,
    origin: &Origin,
    package_sha256: Option<String>,
) -> Result<Copy, String> {
    let files = scan(dir)?;
    let manifest_rel = manifest_file(manifest).to_owned();
    if !files.iter().any(|f| f.0 == manifest_rel) {
        return Err("its manifest is not a plain file".into());
    }
    let version: String = manifest
        .version
        .chars()
        .take(MAX_VERSION_BYTES / 4)
        .collect();
    Ok(Copy {
        id: uuid::Uuid::new_v4().simple().to_string(),
        origin: origin.key(),
        version,
        package_sha256: package_sha256.filter(|h| is_sha256(h)),
        manifest: manifest_rel,
        program: program_file(dir, manifest),
        files,
    })
}

/// How an installed copy compares with its record.
#[derive(Debug, PartialEq)]
pub(crate) enum Verdict {
    /// One of the recorded copies, and how many copies the record holds.
    Same(Copy, usize),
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

    /// The recorded copies of a plugin, oldest first; none when there is no
    /// record.
    pub fn read(&self, id: &str) -> Result<Vec<Copy>, String> {
        let path = self.path(id).ok_or("not a plugin id")?;
        let file = match std::fs::File::open(&path) {
            Ok(f) => f,
            Err(e) if e.kind() == io::ErrorKind::NotFound => return Ok(Vec::new()),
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
        Ok(record.copies)
    }

    /// Replaces a plugin's record, through a temporary file so a reader
    /// never sees half of it.
    pub fn write(&self, id: &str, copies: &[Copy]) -> Result<(), String> {
        let path = self.path(id).ok_or("not a plugin id")?;
        let fail = |e: &dyn fmt::Display| format!("cannot write its install record: {e}");
        if copies.is_empty() {
            return self.remove(id).map_err(|e| fail(&e));
        }
        let record = Record {
            format: FORMAT,
            plugin: id.to_owned(),
            copies: copies.to_vec(),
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
            .and_then(|()| std::fs::rename(&temp, &path))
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

    pub fn remove(&self, id: &str) -> io::Result<()> {
        let Some(path) = self.path(id) else {
            return Ok(());
        };
        match std::fs::remove_file(path) {
            Err(e) if e.kind() != io::ErrorKind::NotFound => Err(e),
            _ => Ok(()),
        }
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
                Ok(None) => return Verdict::Same(copy.clone(), copies.len()),
                Ok(Some(fresh)) => {
                    let mut updated = copies.clone();
                    if let Some(slot) = updated.get_mut(i) {
                        *slot = fresh.clone();
                    }
                    // Only a quicker next check depends on this.
                    let _ = self.write(id, &updated);
                    return Verdict::Same(fresh, copies.len());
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
fn compare(dir: &Path, manifest: &Manifest, copy: &Copy) -> Result<Option<Copy>, String> {
    if manifest_file(manifest) != copy.manifest {
        return Err("it is another kind of plugin".into());
    }
    let program = program_file(dir, manifest);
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
            Verdict::Same(copy.clone(), 1)
        );
        assert_eq!(
            copy.provenance().unwrap(),
            Provenance {
                origin,
                version: "1.0".into(),
                package_sha256: Some("ab".repeat(32)),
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
