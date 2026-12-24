//! The plugin-wide settings that belong to the version of a plugin that an
//! update replaced, to put back when the user goes back to that version.
//!
//! One file for each such copy, `plugin-previous/<plugin id>/<copy>.json` in
//! the data folder, named after the copy in the plugin's install record. An
//! update writes it before anything changes, and again when the new version
//! has started, with what the old one saved until it was stopped: messages
//! of the two reach [`settle`]'s caller in that order. From then on it stays
//! as it is.
//!
//! It never holds a secret. Deckly keeps those in the system's store and
//! only references in the settings; the settings of keys are in the user's
//! profiles and are not copied either.

use crate::{plugins, secrets, store};
use deckly_plugin_host::manifest::valid_uuid;
use deckly_plugin_host::proto::Form;
use deckly_plugin_host::{Origin, Plugin};
use serde::{Deserialize, Serialize};
use serde_json::Value;
use std::io::{Read, Write};
use std::path::PathBuf;

const FOLDER: &str = "plugin-previous";
const FORMAT: u32 = 1;
const MAX_BYTES: u64 = 2 * 1024 * 1024;

#[derive(Serialize, Deserialize)]
struct Kept {
    format: u32,
    /// Whether the copy had stopped when this was written.
    settled: bool,
    /// `None` for a copy that ran without the plugin's saved settings.
    settings: Option<Value>,
}

fn folder(plugin: &str) -> Result<PathBuf, String> {
    let dir = store::data_dir().filter(|_| valid_uuid(plugin));
    // The suffix keeps a name whole that Windows would shorten.
    dir.map(|d| d.join(FOLDER).join(format!("{plugin}.d")))
        .ok_or_else(|| "there is no data folder".into())
}

fn file(plugin: &str, copy: &str) -> Result<PathBuf, String> {
    let known = copy.len() == 32 && copy.bytes().all(|b| b.is_ascii_hexdigit());
    if !known {
        return Err("the installed copy has no install record".into());
    }
    Ok(folder(plugin)?.join(format!("{copy}.json")))
}

fn read(plugin: &str, copy: &str) -> Option<Kept> {
    let mut bytes = Vec::new();
    let open = std::fs::File::open(file(plugin, copy).ok()?).ok()?;
    open.take(MAX_BYTES).read_to_end(&mut bytes).ok()?;
    let kept: Kept = serde_json::from_slice(&bytes).ok()?;
    (kept.format == FORMAT).then_some(kept)
}

/// Whether going back to `copy` puts settings back.
pub fn has(plugin: &str, copy: &str) -> bool {
    read(plugin, copy).is_some_and(|k| k.settings.is_some())
}

/// Saves the plugin's settings as they are now for its `copy`. `form` names
/// the fields that are secrets.
pub fn save(
    plugin: &str,
    copy: &str,
    origin: &Origin,
    form: Option<&Form>,
    settled: bool,
) -> Result<(), String> {
    let path = file(plugin, copy)?;
    let owner = secrets::Owner::new(plugin, Some(origin));
    let settings = secrets::withheld(owner).is_none().then(|| {
        let mut settings = plugins::load_global(owner);
        without_secrets(&mut settings, form);
        settings
    });
    let kept = Kept {
        format: FORMAT,
        settled,
        settings,
    };
    let text = serde_json::to_vec(&kept).map_err(|e| e.to_string())?;
    let dir = path.parent().ok_or("there is no data folder")?;
    std::fs::create_dir_all(dir)
        .and_then(|()| tempfile::NamedTempFile::new_in(dir))
        .and_then(|mut file| {
            file.write_all(&text)?;
            file.as_file().sync_all()?;
            file.persist(&path).map_err(|e| e.error)
        })
        .map(drop)
        .map_err(|e| e.to_string())
}

/// Only references to secrets are ever in the settings. Should a value have
/// got in there all the same, it goes no further.
pub(crate) fn without_secrets(settings: &mut Value, form: Option<&Form>) {
    let Some((form, map)) = form.zip(settings.as_object_mut()) else {
        return;
    };
    for key in form.secrets() {
        if map
            .get(key)
            .is_some_and(|v| secrets::reference_id(v).is_none())
        {
            map.remove(key);
        }
    }
}

/// Brings the saved files in line with the copy that is in place now: call
/// it before anything that this copy sends is handled. Returns whether the
/// plugin's settings were changed back.
pub fn settle(plugin: &Plugin, form: Option<&Form>) -> Result<bool, String> {
    let id = &plugin.id;
    let Some(now) = plugin.recorded.as_ref().filter(|_| plugin.source.is_none()) else {
        return Ok(false);
    };
    let mut result = Ok(false);
    let back = now.came_back.as_deref();
    if let Some(kept) = back.and_then(|copy| read(id, copy))
        && let Some(settings) = kept.settings
    {
        let owner = secrets::Owner::new(id, Some(&now.origin));
        // Not tried again later: by then this copy has saved its own.
        result = plugins::store_global(owner, &settings).map(|()| true);
    }
    let kept = plugin.kept.as_ref().map(|k| k.copy.as_str());
    if let Some(copy) = kept
        && read(id, copy).is_some_and(|k| !k.settled)
    {
        // If this fails, those from right before the update stay.
        let _ = save(id, copy, &now.origin, form, true);
    }
    // The installed copy has a file while an update is on its way.
    let stays = [Some(now.copy.as_str()), kept];
    for entry in folder(id)
        .and_then(|dir| std::fs::read_dir(dir).map_err(|e| e.to_string()))
        .into_iter()
        .flatten()
        .flatten()
    {
        let name = entry.file_name();
        let copy = name.to_str().and_then(|n| n.strip_suffix(".json"));
        if copy.is_none() || !stays.contains(&copy) {
            let _ = std::fs::remove_file(entry.path());
        }
    }
    result
}

/// Forgets what was saved for one copy, after an update that failed.
pub fn drop_copy(plugin: &str, copy: &str) {
    if let Ok(file) = file(plugin, copy) {
        let _ = std::fs::remove_file(file);
    }
}

/// Forgets everything saved here for a plugin.
pub fn forget(plugin: &str) {
    if let Ok(dir) = folder(plugin) {
        let _ = std::fs::remove_dir_all(dir);
    }
}
