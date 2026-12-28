//! Installing plugins: `.streamDeckPlugin` archives (zip files holding one
//! `<uuid>.sdPlugin` folder), `.decklyPlugin` archives (zip files holding
//! one `<id>` folder with a `deckly-plugin.json`), zip downloads holding
//! either, and plain plugin folders, including Deckly plugin folders.
//!
//! Archives are untrusted: entry names must stay inside the target folder and
//! sizes and counts are bounded. Files are unpacked into a staging folder
//! next to the plugins and only moved into place once the manifest reads.
//!
//! Replacing an installed plugin is safe to interrupt at any point, because
//! each step is one rename and the folders alone say how far it got:
//!
//! 1. the new copy is complete and on disk in `.staging-*`;
//! 2. the installed folder is renamed to `.<folder>.previous`;
//! 3. the new copy is renamed to `<folder>`;
//! 4. once the new copy has started, `.<folder>.previous` is renamed to
//!    `.trash-*` and deleted ([`Replacement::confirm`]).
//!
//! So a `.<folder>.previous` found at a start means that a replacement did
//! not get to its end, and [`Replacement::undo`] puts that copy back.
//!
//! When a Marketplace release replaces an earlier one, step 4 renames
//! `.<folder>.previous` to `.<folder>.kept` instead ([`Replacement::keep`]).
//! That is no unfinished replacement: the copy stays there until the user
//! goes back to it, which installs a copy of it by the steps above, or until
//! the next release takes its place.

use crate::manifest::{Manifest, ManifestError};
use std::fmt;
use std::fs::File;
use std::io::{self, Read};
use std::path::{Path, PathBuf};

pub const MAX_TOTAL_BYTES: u64 = 1024 * 1024 * 1024;
pub const MAX_FILES: usize = 50_000;
pub(crate) const MAX_DEPTH: usize = 32;

#[derive(Debug)]
pub enum InstallError {
    Io(io::Error),
    NotAPlugin(String),
    TooLarge,
    Manifest(ManifestError),
}

impl fmt::Display for InstallError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            InstallError::Io(e) => write!(f, "{e}"),
            InstallError::NotAPlugin(why) => write!(f, "not a plugin: {why}"),
            InstallError::TooLarge => write!(f, "the plugin is too large"),
            InstallError::Manifest(e) => write!(f, "{e}"),
        }
    }
}

impl std::error::Error for InstallError {}

impl From<io::Error> for InstallError {
    fn from(e: io::Error) -> Self {
        InstallError::Io(e)
    }
}

/// A plugin unpacked into the staging folder, ready to be moved into place.
#[derive(Debug)]
pub struct Staged {
    pub manifest: Manifest,
    /// The `<uuid>.sdPlugin` folder inside the staging folder.
    pub dir: PathBuf,
    _root: TempDir,
}

impl Staged {
    pub(crate) fn check_destination(&self, plugins: &Path) -> Result<(), InstallError> {
        let id = &self.manifest.uuid;
        let other = if self.manifest.deckly.is_some() {
            format!("{id}.sdPlugin")
        } else {
            id.clone()
        };
        if exists(&plugins.join(&other))? || exists(&plugins.join(format!(".{other}.previous")))? {
            return Err(InstallError::NotAPlugin(format!(
                "another plugin uses the same id in {other}"
            )));
        }
        let replacement = Replacement {
            plugins_dir: plugins.to_owned(),
            folder: self.manifest.folder_name(),
        };
        let (target, previous) = (replacement.target(), replacement.previous());
        let mut installed = target.clone();
        if exists(&previous)? {
            // Placing this copy first puts the previous one back.
            if exists(&target)? {
                check_owned(&target, &replacement.folder)?;
            }
            installed = previous;
        }
        if exists(&installed)? {
            check_copy(&installed, &replacement.folder)?;
        }
        Ok(())
    }
}

/// A staging folder, removed with whatever is left in it when dropped.
#[derive(Debug)]
struct TempDir(PathBuf);

impl Drop for TempDir {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}

fn staging_root(plugins_dir: &Path) -> io::Result<TempDir> {
    let root = plugins_dir.join(format!(".staging-{}", uuid::Uuid::new_v4().simple()));
    std::fs::create_dir_all(&root)?;
    Ok(TempDir(root))
}

fn load(dir: &Path) -> Result<Manifest, InstallError> {
    if crate::pipe::is_plugin_dir(dir) {
        crate::pipe::load(dir).map_err(InstallError::NotAPlugin)
    } else {
        Manifest::load(dir).map_err(InstallError::Manifest)
    }
}

fn staged(root: TempDir, dir: PathBuf) -> Result<Staged, InstallError> {
    let manifest = load(&dir)?;
    if manifest.deckly.is_none() && manifest.offers_nothing() {
        return Err(InstallError::NotAPlugin(
            "it has no actions and no code Deckly can use".into(),
        ));
    }
    let expected = manifest.folder_name();
    if manifest.deckly.is_some() && expected.to_ascii_lowercase().ends_with(".sdplugin") {
        return Err(InstallError::NotAPlugin(
            "the .sdPlugin suffix is reserved for Stream Deck plugin folders".into(),
        ));
    }
    if dir.file_name().and_then(|n| n.to_str()) != Some(expected.as_str()) {
        return Err(InstallError::NotAPlugin(format!(
            "the plugin folder should be named {expected}"
        )));
    }
    // Archives and backups made on Windows carry no executable bit.
    #[cfg(unix)]
    if let Ok(crate::manifest::Entry::Native(program)) = manifest.entry(&dir) {
        use std::os::unix::fs::PermissionsExt;
        std::fs::set_permissions(program, std::fs::Permissions::from_mode(0o755))?;
    }
    // A full disk may show only here. After this, nothing about the new
    // copy can fail but the renames.
    sync_tree(&dir)?;
    Ok(Staged {
        manifest,
        dir,
        _root: root,
    })
}

/// Unpacks a `.streamDeckPlugin` archive into a staging folder. Plain zip
/// downloads work too: the plugin folder may sit inside other folders, or
/// the zip may hold one `.streamDeckPlugin` file.
pub fn stage_archive(archive: &Path, plugins_dir: &Path) -> Result<Staged, InstallError> {
    unpack(File::open(archive)?, plugins_dir, true)
}

/// [`stage_archive`] for an archive already open, so what was checked
/// about the file (its SHA-256) is what is unpacked, even if the path
/// changes meanwhile.
pub fn stage_archive_file(archive: File, plugins_dir: &Path) -> Result<Staged, InstallError> {
    unpack(archive, plugins_dir, true)
}

fn unpack(mut file: File, plugins_dir: &Path, open_inner: bool) -> Result<Staged, InstallError> {
    use std::io::{Seek, SeekFrom};
    file.seek(SeekFrom::Start(0))?;
    let mut magic = [0u8; 6];
    if file.read_exact(&mut magic).is_ok() && &magic == b"ELGATO" {
        return Err(InstallError::Manifest(ManifestError::Encrypted));
    }
    file.seek(SeekFrom::Start(0))?;
    let mut zip =
        zip::ZipArchive::new(file).map_err(|e| InstallError::NotAPlugin(e.to_string()))?;
    if zip.len() > MAX_FILES {
        return Err(InstallError::TooLarge);
    }
    // The staging folder is removed again on any error.
    let root = staging_root(plugins_dir)?;
    // A Deckly plugin archive holds `<id>/deckly-plugin.json`.
    let deckly_top: Option<String> = zip.file_names().find_map(|n| {
        let n = n.ok()?;
        let (top, rest) = n.split_once('/')?;
        (rest == deckly_plugin_protocol::MANIFEST_FILE && crate::manifest::valid_uuid(top))
            .then(|| top.to_owned())
    });
    let mut total = 0u64;
    let mut top: Option<PathBuf> = None;
    let mut inner = None;
    for i in 0..zip.len() {
        let mut entry = zip
            .by_index(i)
            .map_err(|e| InstallError::NotAPlugin(e.to_string()))?;
        let Some(name) = entry.enclosed_name() else {
            return Err(InstallError::NotAPlugin(format!(
                "unsafe entry name {:?}",
                entry.name()
            )));
        };
        let Some(parts) = name
            .components()
            .map(|c| c.as_os_str().to_str())
            .collect::<Option<Vec<_>>>()
        else {
            continue;
        };
        // Archives made on a Mac carry a resource-fork folder.
        if parts.first() == Some(&"__MACOSX") {
            continue;
        }
        let at = parts
            .iter()
            .position(|p| p.ends_with(".sdPlugin"))
            .or_else(|| (deckly_top.as_deref() == parts.first().copied()).then_some(0));
        let Some(at) = at else {
            let packed = name
                .extension()
                .is_some_and(|e| e.eq_ignore_ascii_case("streamDeckPlugin"));
            if packed && !entry.is_dir() && inner.replace(i).is_some() {
                return Err(InstallError::NotAPlugin(
                    "more than one plugin in the archive".into(),
                ));
            }
            continue;
        };
        let folder: PathBuf = parts[..=at].iter().collect();
        match &top {
            None => top = Some(folder),
            Some(t) if *t != folder => {
                return Err(InstallError::NotAPlugin(
                    "more than one plugin folder in the archive".into(),
                ));
            }
            Some(_) => {}
        }
        if parts.len() - at > MAX_DEPTH {
            return Err(InstallError::NotAPlugin("folders nest too deep".into()));
        }
        let out: PathBuf = std::iter::once(root.0.as_os_str())
            .chain(parts[at..].iter().map(|p| p.as_ref()))
            .collect();
        if entry.is_dir() {
            std::fs::create_dir_all(&out)?;
            continue;
        }
        if let Some(parent) = out.parent() {
            std::fs::create_dir_all(parent)?;
        }
        let budget = MAX_TOTAL_BYTES - total;
        let mut dest = File::create(&out)?;
        let written = io::copy(&mut (&mut entry).take(budget + 1), &mut dest)?;
        if written > budget {
            return Err(InstallError::TooLarge);
        }
        total += written;
        #[cfg(unix)]
        if let Some(mode) = entry.unix_mode() {
            use std::os::unix::fs::PermissionsExt;
            // Keep the executable bits; never setuid or world-writable.
            std::fs::set_permissions(&out, std::fs::Permissions::from_mode(mode & 0o755))?;
        }
    }
    if top.is_none()
        && open_inner
        && let Some(i) = inner
    {
        let mut entry = zip
            .by_index(i)
            .map_err(|e| InstallError::NotAPlugin(e.to_string()))?;
        let path = root.0.join("inner.streamDeckPlugin");
        let written = io::copy(
            &mut (&mut entry).take(MAX_TOTAL_BYTES + 1),
            &mut File::create(&path)?,
        )?;
        if written > MAX_TOTAL_BYTES {
            return Err(InstallError::TooLarge);
        }
        // One level only, so nested archives cannot recurse.
        return unpack(File::open(&path)?, plugins_dir, false);
    }
    let dir = top
        .as_deref()
        .and_then(Path::file_name)
        .map(|n| root.0.join(n))
        .ok_or_else(|| InstallError::NotAPlugin("no plugin folder inside".into()))?;
    staged(root, dir)
}

/// Copies a `<uuid>.sdPlugin` folder, or the one such folder inside `src`
/// (an unpacked download), into a staging folder.
pub fn stage_folder(src: &Path, plugins_dir: &Path) -> Result<Staged, InstallError> {
    if crate::pipe::is_plugin_dir(src) {
        // A Deckly plugin folder is copied under its plugin id.
        let manifest = crate::pipe::load(src).map_err(InstallError::NotAPlugin)?;
        let root = staging_root(plugins_dir)?;
        let dir = root.0.join(manifest.folder_name());
        let mut budget = (MAX_TOTAL_BYTES, MAX_FILES);
        copy_dir(src, &dir, &mut budget, 0)?;
        return staged(root, dir);
    }
    let Some(name) = src
        .file_name()
        .and_then(|n| n.to_str())
        .filter(|n| n.ends_with(".sdPlugin"))
        .map(str::to_owned)
    else {
        let mut inner = std::fs::read_dir(src)?
            .flatten()
            .map(|e| e.path())
            .filter(|p| p.is_dir() && p.extension().is_some_and(|e| e == "sdPlugin"));
        return match (inner.next(), inner.next()) {
            (Some(dir), None) => stage_folder(&dir, plugins_dir),
            _ => Err(InstallError::NotAPlugin(
                "the folder must be a .sdPlugin folder or hold one".into(),
            )),
        };
    };
    // Check the manifest before copying anything.
    Manifest::load(src).map_err(InstallError::Manifest)?;
    let root = staging_root(plugins_dir)?;
    let dir = root.0.join(&name);
    let mut budget = (MAX_TOTAL_BYTES, MAX_FILES);
    copy_dir(src, &dir, &mut budget, 0)?;
    staged(root, dir)
}

/// Replaces `dst` with a copy of the plugin folder `src`, within the same
/// limits as an install. Development plugins run from such a copy.
pub(crate) fn copy_fresh(src: &Path, dst: &Path) -> Result<(), InstallError> {
    match std::fs::remove_dir_all(dst) {
        Ok(()) => {}
        Err(e) if e.kind() == io::ErrorKind::NotFound => {}
        // A just-stopped program can stay locked for a moment on Windows.
        Err(_) => retry(|| match std::fs::remove_dir_all(dst) {
            Err(e) if e.kind() == io::ErrorKind::NotFound => Ok(()),
            other => other,
        })?,
    }
    let mut budget = (MAX_TOTAL_BYTES, MAX_FILES);
    copy_dir(src, dst, &mut budget, 0)
}

fn copy_dir(
    src: &Path,
    dst: &Path,
    budget: &mut (u64, usize),
    depth: usize,
) -> Result<(), InstallError> {
    if depth > MAX_DEPTH {
        return Err(InstallError::NotAPlugin("folders nest too deep".into()));
    }
    std::fs::create_dir_all(dst)?;
    for entry in std::fs::read_dir(src)? {
        let entry = entry?;
        // Symbolic links could point outside the plugin; skip them.
        let kind = entry.file_type()?;
        let to = dst.join(entry.file_name());
        if kind.is_dir() {
            copy_dir(&entry.path(), &to, budget, depth + 1)?;
        } else if kind.is_file() {
            let len = entry.metadata()?.len();
            if len > budget.0 || budget.1 == 0 {
                return Err(InstallError::TooLarge);
            }
            budget.0 -= len;
            budget.1 -= 1;
            std::fs::copy(entry.path(), &to)?;
        }
    }
    Ok(())
}

/// Flush staged files before stopping the running copy. This can surface
/// delayed write errors; directory durability still depends on the OS.
fn sync_tree(dir: &Path) -> io::Result<()> {
    for entry in std::fs::read_dir(dir)? {
        let entry = entry?;
        let kind = entry.file_type()?;
        if kind.is_dir() {
            sync_tree(&entry.path())?;
        } else if kind.is_file() {
            // Windows flushes only files opened for writing. A virus scanner
            // may hold a new one for a moment.
            let mut options = File::options();
            options.read(true).write(cfg!(windows));
            let file = retry(|| match options.open(entry.path()) {
                // A read-only file on Windows, an unreadable one elsewhere:
                // left to the system to write out.
                Err(e) if e.kind() == io::ErrorKind::PermissionDenied => Ok(None),
                file => file.map(Some),
            })?;
            if let Some(file) = file {
                file.sync_all()?;
            }
        }
    }
    sync_dir(dir);
    Ok(())
}

/// Writes the names in a folder through to the disk, where the system can:
/// Windows has no such call for folders.
fn sync_dir(dir: &Path) {
    #[cfg(unix)]
    if let Ok(dir) = File::open(dir) {
        let _ = dir.sync_all();
    }
    #[cfg(not(unix))]
    let _ = dir;
}

/// An installed plugin being replaced: its previous copy waits next to it
/// until the new one is known to start.
#[derive(Clone, Debug)]
pub(crate) struct Replacement {
    plugins_dir: PathBuf,
    /// `<id>.sdPlugin` or `<id>`.
    folder: String,
}

impl Replacement {
    /// The plugin id.
    pub fn id(&self) -> &str {
        plugin_id(&self.folder)
    }

    /// The plugin's own folder.
    pub fn target(&self) -> PathBuf {
        self.plugins_dir.join(&self.folder)
    }

    fn previous(&self) -> PathBuf {
        self.plugins_dir.join(format!(".{}.previous", self.folder))
    }

    /// Keeps the new copy and deletes the previous one.
    pub fn confirm(&self) -> io::Result<()> {
        let previous = self.previous();
        if exists(&previous)? {
            discard(&self.plugins_dir, &previous)?;
        }
        Ok(())
    }

    fn kept(&self) -> PathBuf {
        kept_dir(&self.plugins_dir, &self.folder)
    }

    /// The manifest of the previous copy, if it can be read.
    pub fn previous_manifest(&self) -> Option<(PathBuf, Manifest)> {
        let dir = self.previous();
        let manifest = check_copy(&dir, &self.folder).ok()?;
        Some((dir, manifest))
    }

    /// Keeps the new copy, and the previous one next to it to go back to,
    /// in place of one kept earlier.
    pub fn keep(&self) -> io::Result<()> {
        let kept = self.kept();
        if exists(&kept)? {
            check_owned(&kept, &self.folder)?;
            discard(&self.plugins_dir, &kept)?;
        }
        rename(&self.previous(), &kept)
    }

    /// Puts the previous copy back and deletes the new one. Interrupted or
    /// failed, it can be done again.
    pub fn undo(&self) -> io::Result<()> {
        let (target, previous) = (self.target(), self.previous());
        let replaced = exists(&target)?;
        let candidate = if replaced {
            check_owned(&target, &self.folder)?
        } else {
            None
        };
        if let Err(e) = check_copy(&previous, &self.folder) {
            // A truncated previous manifest must not bless the candidate.
            // Recover it for repair only if the program is still in place.
            if e.kind() != io::ErrorKind::UnexpectedEof
                || !candidate
                    .as_ref()
                    .is_some_and(|m| has_program(&previous, m))
            {
                return Err(e);
            }
        }
        if replaced {
            discard(&self.plugins_dir, &target)?;
        }
        rename(&previous, &target)
    }
}

/// A matching name alone does not make an existing path ours to move or
/// delete. A damaged manifest that names no other plugin is
/// `UnexpectedEof` when cut short, otherwise `InvalidData`.
fn check_copy(dir: &Path, folder: &str) -> io::Result<Manifest> {
    let error = |kind| {
        let why = format!("{} is not a matching plugin folder", dir.display());
        io::Error::new(kind, why)
    };
    let invalid = || error(io::ErrorKind::Other);
    let sdk = folder.ends_with(".sdPlugin");
    let file = if sdk {
        "manifest.json"
    } else {
        deckly_plugin_protocol::MANIFEST_FILE
    };
    let path = dir.join(file);
    // Only a missing folder is `NotFound`, not one without a manifest.
    if !dir.symlink_metadata()?.is_dir() || !exists(&path)? || !path.symlink_metadata()?.is_file() {
        return Err(invalid());
    }
    let mut bytes = Vec::new();
    let limit = crate::manifest::MAX_MANIFEST_BYTES;
    File::open(path)?.take(limit + 1).read_to_end(&mut bytes)?;
    if bytes.len() as u64 > limit {
        return Err(error(io::ErrorKind::InvalidData));
    }
    // SDK manifests may omit UUID. Even in .previous use the original name.
    let parsed = if sdk {
        Manifest::parse(&bytes, plugin_id(folder)).ok()
    } else {
        deckly_plugin_protocol::Manifest::parse(&bytes)
            .ok()
            .map(crate::pipe::describe)
    };
    let Some(manifest) = parsed else {
        let json = bytes.strip_prefix(b"\xEF\xBB\xBF").unwrap_or(&bytes);
        return Err(match serde_json::from_slice::<serde_json::Value>(json) {
            Err(e) if e.is_eof() => error(io::ErrorKind::UnexpectedEof),
            Err(_) => error(io::ErrorKind::InvalidData),
            Ok(v) => match v.get(if sdk { "UUID" } else { "id" }) {
                Some(id) if id == plugin_id(folder) => error(io::ErrorKind::InvalidData),
                None if sdk && v.is_object() => error(io::ErrorKind::InvalidData),
                _ => invalid(),
            },
        });
    };
    if manifest.folder_name() != folder {
        return Err(invalid());
    }
    if sdk && manifest.offers_nothing() {
        return Err(error(io::ErrorKind::InvalidData));
    }
    Ok(manifest)
}

/// Whether a copy may be deleted: a plugin with a damaged manifest still may,
/// anything else in its place may not.
fn check_owned(dir: &Path, folder: &str) -> io::Result<Option<Manifest>> {
    match check_copy(dir, folder) {
        Ok(manifest) => Ok(Some(manifest)),
        Err(e)
            if matches!(
                e.kind(),
                io::ErrorKind::UnexpectedEof | io::ErrorKind::InvalidData
            ) =>
        {
            Ok(None)
        }
        Err(e) => Err(e),
    }
}

fn has_program(dir: &Path, candidate: &Manifest) -> bool {
    let path = match &candidate.deckly {
        Some(m) => m.program_for(&deckly_plugin_protocol::current_target()),
        None => Some(candidate.code_path.as_str()),
    };
    path.and_then(|p| crate::manifest::safe_join(dir, p))
        .is_some_and(|p| p.symlink_metadata().is_ok_and(|m| m.is_file()))
}

fn plugin_id(folder: &str) -> &str {
    folder.strip_suffix(".sdPlugin").unwrap_or(folder)
}

/// Where the release before the installed one waits to be gone back to.
pub(crate) fn kept_dir(plugins_dir: &Path, folder: &str) -> PathBuf {
    plugins_dir.join(format!(".{folder}.kept"))
}

/// Deletes the kept copy of a Deckly plugin, if there is one. Something else
/// in its place stays.
pub(crate) fn drop_kept(plugins_dir: &Path, id: &str) -> io::Result<()> {
    let kept = kept_dir(plugins_dir, id);
    if exists(&kept)? && check_owned(&kept, id).is_ok() {
        discard(plugins_dir, &kept)?;
    }
    Ok(())
}

/// Whether there is something at `path`, a broken link included.
fn exists(path: &Path) -> io::Result<bool> {
    match std::fs::symlink_metadata(path) {
        Ok(_) => Ok(true),
        Err(e) if e.kind() == io::ErrorKind::NotFound => Ok(false),
        Err(e) => Err(e),
    }
}

/// The replacements that did not get to their end.
pub(crate) fn unfinished(plugins_dir: &Path) -> Vec<Replacement> {
    let Ok(entries) = std::fs::read_dir(plugins_dir) else {
        return Vec::new();
    };
    entries
        .flatten()
        .filter_map(|entry| {
            let name = entry.file_name().into_string().ok()?;
            let folder = name.strip_prefix('.')?.strip_suffix(".previous")?;
            crate::manifest::valid_uuid(plugin_id(folder)).then(|| Replacement {
                plugins_dir: plugins_dir.to_owned(),
                folder: folder.to_owned(),
            })
        })
        .collect()
}

/// Installs a staged copy offline, without checking startup. Use
/// [`crate::Host::install`] instead when the plugin host is running.
pub fn commit(staged: Staged, plugins: &Path) -> Result<String, InstallError> {
    staged.check_destination(plugins)?;
    let id = staged.manifest.uuid.clone();
    if let Some(replacement) = place(staged, plugins)? {
        replacement.confirm()?;
    }
    Ok(id)
}

/// Moves a staged plugin into `plugins_dir`. The running plugin must be
/// stopped first. When it replaces an installed copy, that copy is kept
/// until the returned [`Replacement`] is confirmed or undone; on an error
/// the installed copy is still in place, or [`unfinished`] lists it.
pub(crate) fn place(
    staged: Staged,
    plugins_dir: &Path,
) -> Result<Option<Replacement>, InstallError> {
    let replacement = Replacement {
        plugins_dir: plugins_dir.to_owned(),
        folder: staged.manifest.folder_name(),
    };
    let (target, previous) = (replacement.target(), replacement.previous());
    // The copy to go back to is the last one that started.
    if exists(&previous)? {
        replacement.undo()?;
    }
    if !exists(&target)? {
        rename(&staged.dir, &target)?;
        return Ok(None);
    }
    check_copy(&target, &replacement.folder)?;
    rename(&target, &previous)?;
    if let Err(e) = rename(&staged.dir, &target) {
        let _ = replacement.undo();
        return Err(e.into());
    }
    Ok(Some(replacement))
}

/// Whether there is anything in the places of a plugin's folder, also a copy
/// kept from a replacement that did not get to its end.
pub(crate) fn is_installed(plugins_dir: &Path, id: &str) -> bool {
    let sdk = format!("{id}.sdPlugin");
    let places = [
        id.to_owned(),
        format!(".{id}.previous"),
        format!(".{sdk}.previous"),
        sdk,
    ];
    // What cannot be looked at counts as there.
    places
        .iter()
        .any(|name| exists(&plugins_dir.join(name)).unwrap_or(true))
}

/// What uninstalling a plugin deletes: its folder, or the replacements that
/// did not get to their end. An error when anything there is not the plugin's.
fn removable(plugins_dir: &Path, uuid: &str) -> Result<(Vec<Replacement>, PathBuf), InstallError> {
    if !crate::manifest::valid_uuid(uuid) {
        return Err(InstallError::NotAPlugin(format!("bad plugin id {uuid}")));
    }
    let mut kept = unfinished(plugins_dir);
    kept.retain(|r| r.id() == uuid);
    for r in &kept {
        let (target, previous) = (r.target(), r.previous());
        if exists(&target)? {
            check_owned(&target, &r.folder)?;
        }
        // An empty folder holds nothing to lose.
        let empty =
            previous.symlink_metadata()?.is_dir() && std::fs::read_dir(&previous)?.next().is_none();
        if !empty {
            check_owned(&previous, &r.folder)?;
        }
    }
    let stream_deck = format!("{uuid}.sdPlugin");
    let folder = if !plugins_dir.join(&stream_deck).exists() && exists(&plugins_dir.join(uuid))? {
        uuid
    } else {
        &stream_deck
    };
    let dir = plugins_dir.join(folder);
    if kept.is_empty() {
        check_owned(&dir, folder)?;
    }
    Ok((kept, dir))
}

/// Whether [`remove`] would refuse because of files that are not the
/// plugin's. Files that are already gone are no reason to keep it running.
pub(crate) fn check_remove(plugins_dir: &Path, uuid: &str) -> Result<(), InstallError> {
    match removable(plugins_dir, uuid) {
        Err(InstallError::Io(e)) if e.kind() == io::ErrorKind::NotFound => Ok(()),
        result => result.map(|_| ()),
    }
}

/// Deletes an installed plugin folder, and the copy kept from a replacement
/// that did not get to its end.
pub fn remove(plugins_dir: &Path, uuid: &str) -> Result<(), InstallError> {
    let (kept, dir) = removable(plugins_dir, uuid)?;
    if kept.is_empty() {
        return Ok(discard(plugins_dir, &dir)?);
    }
    // Until both moves succeed, reopening must recover the previous copy,
    // never mistake the candidate for a confirmed installation.
    for r in kept {
        let target = r.target();
        if exists(&target)? {
            discard(plugins_dir, &target)?;
        }
        r.confirm()?;
    }
    Ok(())
}

/// Deletes a plugin folder. It is renamed first so a half-deleted folder
/// never looks like an installed plugin; what cannot be deleted after that
/// goes at the next start.
fn discard(plugins_dir: &Path, dir: &Path) -> io::Result<()> {
    let trash = plugins_dir.join(format!(".trash-{}", uuid::Uuid::new_v4().simple()));
    rename(dir, &trash)?;
    let _ = std::fs::remove_dir_all(&trash);
    Ok(())
}

/// Removes staging and trash folders left behind by an earlier crash.
pub fn clean(plugins_dir: &Path) {
    let Ok(entries) = std::fs::read_dir(plugins_dir) else {
        return;
    };
    for entry in entries.flatten() {
        let name = entry.file_name();
        let name = name.to_string_lossy();
        if !name.ends_with(".previous")
            && !name.ends_with(".kept")
            && (name.starts_with(".staging-") || name.starts_with(".trash-"))
        {
            let _ = std::fs::remove_dir_all(entry.path());
        }
    }
}

#[cfg(test)]
thread_local! {
    static DENY_MOVE: std::cell::RefCell<PathBuf> = std::cell::RefCell::default();
}

/// Renames within the plugins folder, flushing its directory where possible.
fn rename(from: &Path, to: &Path) -> io::Result<()> {
    #[cfg(test)]
    if DENY_MOVE.with(|path| path.borrow().as_path() == from) {
        return Err(io::ErrorKind::PermissionDenied.into());
    }
    retry(|| std::fs::rename(from, to)).map_err(|e| in_use(e, from))?;
    if let Some(dir) = to.parent() {
        sync_dir(dir);
    }
    Ok(())
}

/// A just-stopped plugin or a virus scanner can keep files locked for a
/// moment on Windows. Elsewhere a second try would only hold up the other
/// plugins.
pub(crate) fn retry<T>(mut op: impl FnMut() -> io::Result<T>) -> io::Result<T> {
    let mut result = op();
    for _ in 1..20 {
        if result.is_ok() || !cfg!(windows) {
            break;
        }
        std::thread::sleep(std::time::Duration::from_millis(100));
        result = op();
    }
    result
}

/// Says in plain words what Windows calls "Access is denied".
fn in_use(e: io::Error, dir: &Path) -> io::Error {
    // ERROR_SHARING_VIOLATION has no kind of its own.
    let locked = e.kind() == io::ErrorKind::PermissionDenied || e.raw_os_error() == Some(32);
    if !cfg!(windows) || !locked {
        return e;
    }
    let why = format!(
        "a program still uses the folder {}; close it, or restart the computer ({e})",
        dir.display()
    );
    io::Error::new(e.kind(), why)
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::Write;
    use zip::write::SimpleFileOptions;

    fn temp(name: &str) -> PathBuf {
        let dir = std::env::temp_dir().join(format!("deckly-{name}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        dir
    }

    fn archive(path: &Path, entries: &[(&str, &[u8])]) {
        let mut zip = zip::ZipWriter::new(File::create(path).unwrap());
        for (name, data) in entries {
            zip.start_file(*name, SimpleFileOptions::default()).unwrap();
            zip.write_all(data).unwrap();
        }
        zip.finish().unwrap();
    }

    const MANIFEST: &[u8] = br#"{"UUID":"com.example.p","Name":"P","CodePath":"bin/p.js"}"#;

    #[test]
    fn installs_and_replaces_an_archive() {
        let dir = temp("install");
        let plugins = dir.join("plugins");
        std::fs::create_dir_all(&plugins).unwrap();
        let file = dir.join("p.streamDeckPlugin");
        archive(
            &file,
            &[
                ("com.example.p.sdPlugin/manifest.json", MANIFEST),
                ("com.example.p.sdPlugin/bin/p.js", b"// v1"),
                ("__MACOSX/junk", b"x"),
            ],
        );
        let staged = stage_archive(&file, &plugins).unwrap();
        assert_eq!(staged.manifest.name, "P");
        assert_eq!(commit(staged, &plugins).unwrap(), "com.example.p");
        let installed = plugins.join("com.example.p.sdPlugin");
        assert!(installed.join("bin/p.js").is_file());
        // A second install replaces the first.
        archive(
            &file,
            &[
                ("com.example.p.sdPlugin/manifest.json", MANIFEST),
                ("com.example.p.sdPlugin/bin/p.js", b"// v2"),
            ],
        );
        commit(stage_archive(&file, &plugins).unwrap(), &plugins).unwrap();
        assert_eq!(std::fs::read(installed.join("bin/p.js")).unwrap(), b"// v2");
        // Nothing is left in staging.
        let leftovers: Vec<_> = std::fs::read_dir(&plugins)
            .unwrap()
            .flatten()
            .map(|e| e.file_name())
            .collect();
        assert_eq!(leftovers, ["com.example.p.sdPlugin"]);
        remove(&plugins, "com.example.p").unwrap();
        assert!(!installed.exists());
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// Installs version 1, then puts version 2 in its place unconfirmed.
    fn replaced(name: &str) -> (PathBuf, PathBuf) {
        let dir = temp(name);
        let plugins = dir.join("plugins");
        let src = dir.join("com.example.p.sdPlugin");
        std::fs::create_dir_all(src.join("bin")).unwrap();
        std::fs::create_dir_all(&plugins).unwrap();
        std::fs::write(src.join("manifest.json"), MANIFEST).unwrap();
        std::fs::write(src.join("bin/p.js"), b"// v1").unwrap();
        commit(stage_folder(&src, &plugins).unwrap(), &plugins).unwrap();
        std::fs::write(src.join("bin/p.js"), b"// v2").unwrap();
        let staged = stage_folder(&src, &plugins).unwrap();
        assert!(place(staged, &plugins).unwrap().is_some());
        (dir, plugins)
    }

    fn names(dir: &Path) -> Vec<String> {
        let entries = std::fs::read_dir(dir).unwrap();
        entries
            .map(|e| e.unwrap().file_name().into_string().unwrap())
            .collect()
    }

    #[test]
    fn an_unfinished_replacement_is_found_and_undone() {
        let (dir, plugins) = replaced("undo");
        let program = plugins.join("com.example.p.sdPlugin/bin/p.js");
        assert_eq!(std::fs::read(&program).unwrap(), b"// v2");
        // Not a replacement: no plugin has such an id.
        std::fs::create_dir(plugins.join("...previous")).unwrap();
        let found = unfinished(&plugins);
        assert_eq!(found.len(), 1);
        assert_eq!(found[0].id(), "com.example.p");
        found[0].undo().unwrap();
        assert_eq!(std::fs::read(&program).unwrap(), b"// v1");
        assert!(unfinished(&plugins).is_empty());
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn a_manifest_error_does_not_confirm_a_replacement() {
        let (dir, plugins) = replaced("undo-broken");
        let previous = plugins.join(".com.example.p.sdPlugin.previous");
        std::fs::write(previous.join("manifest.json"), b"{").unwrap();
        unfinished(&plugins)[0].undo().unwrap();
        assert_eq!(names(&plugins), ["com.example.p.sdPlugin"]);
        let program = plugins.join("com.example.p.sdPlugin/bin/p.js");
        assert_eq!(std::fs::read(program).unwrap(), b"// v1");
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn interrupted_uninstall_recovers_the_working_copy() {
        for (name, blocked) in [
            ("deny-candidate", "com.example.p.sdPlugin"),
            ("deny-previous", ".com.example.p.sdPlugin.previous"),
        ] {
            let (dir, plugins) = replaced(name);
            DENY_MOVE.set(plugins.join(blocked));
            let result = remove(&plugins, "com.example.p");
            DENY_MOVE.take();
            assert!(result.is_err());
            // Reopen at either rename boundary.
            for replacement in unfinished(&plugins) {
                replacement.undo().unwrap();
            }
            assert_eq!(
                std::fs::read(plugins.join("com.example.p.sdPlugin/bin/p.js")).unwrap(),
                b"// v1"
            );
            std::fs::remove_dir_all(dir).unwrap();
        }
    }

    #[test]
    fn removing_a_plugin_removes_the_copy_it_replaced() {
        let (dir, plugins) = replaced("remove-kept");
        remove(&plugins, "com.example.p").unwrap();
        assert_eq!(names(&plugins), [""; 0]);
        // Stopped between the two moves, there is only the kept copy.
        let kept = plugins.join(".com.example.p.sdPlugin.previous");
        std::fs::create_dir(kept).unwrap();
        remove(&plugins, "com.example.p").unwrap();
        assert_eq!(names(&plugins), [""; 0]);
        assert!(remove(&plugins, "com.example.p").is_err());
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn refuses_bad_archives() {
        let dir = temp("bad-archive");
        let plugins = dir.join("plugins");
        std::fs::create_dir_all(&plugins).unwrap();
        let file = dir.join("p.streamDeckPlugin");
        // Escaping names never land outside the staging folder.
        archive(
            &file,
            &[
                ("com.example.p.sdPlugin/manifest.json", MANIFEST),
                ("../../evil.txt", b"x"),
            ],
        );
        assert!(stage_archive(&file, &plugins).is_err());
        assert!(!dir.join("evil.txt").exists());
        // Folder name must match the manifest id.
        archive(&file, &[("com.other.sdPlugin/manifest.json", MANIFEST)]);
        assert!(stage_archive(&file, &plugins).is_err());
        // Nothing in it that Deckly could use.
        archive(
            &file,
            &[(
                "com.example.p.sdPlugin/manifest.json",
                br#"{"UUID":"com.example.p","Name":"P"}"#,
            )],
        );
        assert!(stage_archive(&file, &plugins).is_err());
        // No plugin folder at all.
        archive(&file, &[("readme.txt", b"x")]);
        assert!(stage_archive(&file, &plugins).is_err());
        // Encrypted marketplace downloads.
        std::fs::write(&file, b"ELGATO\x01\x00rest").unwrap();
        assert!(matches!(
            stage_archive(&file, &plugins),
            Err(InstallError::Manifest(ManifestError::Encrypted))
        ));
        std::fs::write(&file, b"not a zip").unwrap();
        assert!(stage_archive(&file, &plugins).is_err());
        // Every failure cleaned up after itself.
        assert_eq!(std::fs::read_dir(&plugins).unwrap().count(), 0);
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn installs_a_folder() {
        let dir = temp("folder");
        let plugins = dir.join("plugins");
        let src = dir.join("src/com.example.p.sdPlugin");
        std::fs::create_dir_all(src.join("bin")).unwrap();
        std::fs::create_dir_all(&plugins).unwrap();
        std::fs::write(src.join("manifest.json"), MANIFEST).unwrap();
        std::fs::write(src.join("bin/p.js"), b"x").unwrap();
        let staged = stage_folder(&src, &plugins).unwrap();
        commit(staged, &plugins).unwrap();
        assert!(plugins.join("com.example.p.sdPlugin/bin/p.js").is_file());
        // A folder holding one plugin folder (an unpacked download).
        commit(stage_folder(&dir.join("src"), &plugins).unwrap(), &plugins).unwrap();
        std::fs::create_dir_all(dir.join("src/com.other.sdPlugin")).unwrap();
        assert!(stage_folder(&dir.join("src"), &plugins).is_err());
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn offline_commit_preserves_non_plugin_destinations() {
        let dir = temp("offline-collisions");
        let plugins = dir.join("plugins");
        let src = dir.join("src");
        std::fs::create_dir_all(&plugins).unwrap();
        std::fs::create_dir(&src).unwrap();
        let manifest = br#"{"id":"com.example.c","name":"C","version":"1","protocol":1,
            "programs":{"x86_64-unknown-linux-gnu":"c"}}"#;
        std::fs::write(src.join("deckly-plugin.json"), manifest).unwrap();
        let target = plugins.join("com.example.c");
        let refused = || {
            commit(stage_folder(&src, &plugins).unwrap(), &plugins).unwrap_err();
            assert_eq!(names(&plugins), ["com.example.c"]);
        };
        std::fs::write(&target, b"notes").unwrap();
        refused();
        assert_eq!(std::fs::read(&target).unwrap(), b"notes");
        std::fs::remove_file(&target).unwrap();

        std::fs::create_dir(&target).unwrap();
        std::fs::write(target.join("notes"), b"keep").unwrap();
        refused();
        std::fs::write(target.join("deckly-plugin.json"), b"{}").unwrap();
        refused();
        assert_eq!(std::fs::read(target.join("notes")).unwrap(), b"keep");
        #[cfg(unix)]
        {
            use std::os::unix::fs::symlink;
            std::fs::remove_file(target.join("deckly-plugin.json")).unwrap();
            symlink(
                src.join("deckly-plugin.json"),
                target.join("deckly-plugin.json"),
            )
            .unwrap();
            refused();
            assert!(target.join("deckly-plugin.json").is_symlink());
            std::fs::remove_dir_all(&target).unwrap();
            let linked = dir.join("linked");
            std::fs::create_dir(&linked).unwrap();
            std::fs::write(linked.join("deckly-plugin.json"), manifest).unwrap();
            symlink(&linked, &target).unwrap();
            refused();
            assert_eq!(std::fs::read_link(&target).unwrap(), linked);
            std::fs::remove_dir_all(&linked).unwrap();
            refused();
            assert!(target.is_symlink());
        }
        std::fs::remove_dir_all(dir).unwrap();
    }

    #[test]
    fn uninstall_preserves_unrelated_contents() {
        let (dir, plugins) = replaced("remove-unrelated");
        let target = plugins.join("com.example.p.sdPlugin");
        let previous = plugins.join(".com.example.p.sdPlugin.previous");
        let refused = || {
            let before = names(&plugins).len();
            remove(&plugins, "com.example.p").unwrap_err();
            assert_eq!(names(&plugins).len(), before);
        };
        // Not a plugin where the previous copy belongs: nothing is deleted.
        let kept = dir.join("kept");
        std::fs::rename(&previous, &kept).unwrap();
        std::fs::write(&previous, b"keep").unwrap();
        refused();
        assert_eq!(std::fs::read(&previous).unwrap(), b"keep");
        assert!(target.join("bin/p.js").is_file());
        std::fs::remove_file(&previous).unwrap();
        std::fs::create_dir(&previous).unwrap();
        std::fs::write(previous.join("notes"), b"keep").unwrap();
        refused();
        assert_eq!(std::fs::read(previous.join("notes")).unwrap(), b"keep");
        std::fs::remove_dir_all(&previous).unwrap();

        // Nor where the plugin itself belongs, with and without a previous copy.
        std::fs::remove_dir_all(&target).unwrap();
        std::fs::create_dir(&target).unwrap();
        std::fs::write(target.join("notes"), b"keep").unwrap();
        refused();
        std::fs::rename(&kept, &previous).unwrap();
        refused();
        assert!(previous.join("bin/p.js").is_file());
        std::fs::write(
            target.join("manifest.json"),
            br#"{"UUID":"com.example.other","Name":"Other","CodePath":"other"}"#,
        )
        .unwrap();
        refused();
        assert_eq!(std::fs::read(target.join("notes")).unwrap(), b"keep");
        #[cfg(unix)]
        {
            std::fs::remove_dir_all(&target).unwrap();
            std::fs::remove_dir_all(&previous).unwrap();
            let linked = dir.join("linked");
            std::fs::create_dir(&linked).unwrap();
            std::fs::write(linked.join("manifest.json"), MANIFEST).unwrap();
            std::os::unix::fs::symlink(&linked, &target).unwrap();
            refused();
            assert_eq!(std::fs::read_link(&target).unwrap(), linked);
            assert!(linked.join("manifest.json").is_file());
        }
        std::fs::remove_dir_all(dir).unwrap();
    }

    #[test]
    fn a_damaged_copy_can_be_undone_and_uninstalled() {
        let (dir, plugins) = replaced("damaged");
        let target = plugins.join("com.example.p.sdPlugin");
        // The previous copy proves that the damaged one is its replacement.
        std::fs::write(target.join("manifest.json"), b"{").unwrap();
        unfinished(&plugins)[0].undo().unwrap();
        assert_eq!(std::fs::read(target.join("bin/p.js")).unwrap(), b"// v1");

        for damaged in [&b""[..], b"{", b"ELGATO", br#"{"UUID":"com.example.p"}"#] {
            std::fs::create_dir_all(&target).unwrap();
            std::fs::write(target.join("manifest.json"), damaged).unwrap();
            remove(&plugins, "com.example.p").unwrap();
            assert_eq!(names(&plugins), [""; 0]);
        }
        std::fs::remove_dir_all(dir).unwrap();
    }

    #[test]
    fn installs_and_removes_a_deckly_plugin_folder() {
        let dir = temp("deckly-folder");
        let plugins = dir.join("plugins");
        // The source folder may have any name; it is installed by its id.
        let src = dir.join("build/counter");
        std::fs::create_dir_all(&src).unwrap();
        std::fs::create_dir_all(&plugins).unwrap();
        let manifest = br#"{"id":"com.example.c","name":"C","version":"1","protocol":1,
            "programs":{"x86_64-unknown-linux-gnu":"c"}}"#;
        std::fs::write(src.join("deckly-plugin.json"), manifest).unwrap();
        std::fs::write(src.join("c"), b"x").unwrap();
        let staged = stage_folder(&src, &plugins).unwrap();
        assert!(staged.manifest.deckly.is_some());
        assert_eq!(commit(staged, &plugins).unwrap(), "com.example.c");
        assert!(plugins.join("com.example.c/c").is_file());
        // Again, replacing the installed copy.
        commit(stage_folder(&src, &plugins).unwrap(), &plugins).unwrap();
        remove(&plugins, "com.example.c").unwrap();
        assert!(!plugins.join("com.example.c").exists());
        std::fs::write(src.join("deckly-plugin.json"), b"{\"id\":\"../x\"}").unwrap();
        assert!(stage_folder(&src, &plugins).is_err());
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn installs_a_deckly_plugin_file() {
        let dir = temp("deckly-file");
        let plugins = dir.join("plugins");
        std::fs::create_dir_all(&plugins).unwrap();
        let manifest: &[u8] = br#"{"id":"com.example.c","name":"C","version":"1","protocol":1,
            "programs":{"x86_64-unknown-linux-gnu":"c"}}"#;
        let file = dir.join("com.example.c-1.decklyPlugin");
        archive(
            &file,
            &[
                ("com.example.c/deckly-plugin.json", manifest),
                ("com.example.c/c", b"x"),
                ("com.example.c/assets/icon.svg", b"<svg/>"),
            ],
        );
        let staged = stage_archive(&file, &plugins).unwrap();
        assert!(staged.manifest.deckly.is_some());
        assert_eq!(commit(staged, &plugins).unwrap(), "com.example.c");
        assert!(plugins.join("com.example.c/assets/icon.svg").is_file());
        // A file whose folder is not named by the plugin id is refused.
        archive(
            &file,
            &[("other/deckly-plugin.json", manifest), ("other/c", b"x")],
        );
        assert!(stage_archive(&file, &plugins).is_err());
        // So is one that tries to leave its folder.
        archive(
            &file,
            &[
                ("com.example.c/deckly-plugin.json", manifest),
                ("com.example.c/../../evil", b"x"),
            ],
        );
        assert!(stage_archive(&file, &plugins).is_err());
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn installs_plain_zip_downloads() {
        let dir = temp("zip");
        let plugins = dir.join("plugins");
        std::fs::create_dir_all(&plugins).unwrap();
        // The plugin folder inside a release folder, with Mac leftovers.
        let file = dir.join("p.zip");
        archive(
            &file,
            &[
                ("p-1.0/com.example.p.sdPlugin/manifest.json", MANIFEST),
                ("p-1.0/com.example.p.sdPlugin/bin/p.js", b"x"),
                ("p-1.0/readme.txt", b"x"),
                (
                    "__MACOSX/p-1.0/com.example.p.sdPlugin/._manifest.json",
                    b"x",
                ),
            ],
        );
        commit(stage_archive(&file, &plugins).unwrap(), &plugins).unwrap();
        assert!(plugins.join("com.example.p.sdPlugin/bin/p.js").is_file());
        // A zip holding a .streamDeckPlugin file.
        let packed = dir.join("p.streamDeckPlugin");
        archive(
            &packed,
            &[("com.example.p.sdPlugin/manifest.json", MANIFEST)],
        );
        let bytes = std::fs::read(&packed).unwrap();
        archive(&file, &[("dl/p.streamDeckPlugin", &bytes)]);
        assert_eq!(stage_archive(&file, &plugins).unwrap().manifest.name, "P");
        // Archives nested twice are not opened.
        let twice = dir.join("twice.streamDeckPlugin");
        std::fs::copy(&file, &twice).unwrap();
        archive(
            &file,
            &[("twice.streamDeckPlugin", &std::fs::read(&twice).unwrap())],
        );
        assert!(stage_archive(&file, &plugins).is_err());
        // Two plugins in one zip are refused.
        archive(
            &file,
            &[
                ("a/com.example.p.sdPlugin/manifest.json", MANIFEST),
                ("b/com.example.p.sdPlugin/manifest.json", MANIFEST),
            ],
        );
        assert!(stage_archive(&file, &plugins).is_err());
        let staging: Vec<_> = std::fs::read_dir(&plugins)
            .unwrap()
            .flatten()
            .map(|e| e.file_name())
            .collect();
        assert_eq!(staging, ["com.example.p.sdPlugin"]);
        let _ = std::fs::remove_dir_all(&dir);
    }
}
