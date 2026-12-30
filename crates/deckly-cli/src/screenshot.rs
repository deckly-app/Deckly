//! `screenshot`: pictures of the plugin's keys. A file in the project says
//! which keys to show; the plugin runs as in Deckly, and what it really
//! shows is drawn with the app's own code. Plugin authors need no Deckly, no
//! device and no 3D program.

mod pictures;

use crate::args::Common;
use crate::project::Project;
use crate::{build, validate};
use deckly_draw::image::RgbaImage;
use deckly_draw::{Shown, decode_plugin_image, draw_key, render_svg};
use deckly_plugin_protocol::{
    Device, Face, HostMessage, KeyInfo, Manifest, ManifestState, PluginMessage, Reader, Received,
    Writer, current_target,
};
use pictures::{COLUMNS, KEY_SIZE, KEYS, ROWS, Style, Texts};
use serde::Deserialize;
use serde_json::{Value, json};
use std::collections::BTreeMap;
use std::path::{Path, PathBuf};
use std::process::{Child, ChildStdin, Command, Stdio};
use std::sync::mpsc::{Receiver, RecvTimeoutError, channel};
use std::time::{Duration, Instant};

pub const HELP: &str = "deckly-cli screenshot [file] [options]

Makes pictures of the plugin's keys for its README and Marketplace page. The
file (default: marketplace/pictures.json) says which keys to show. The plugin
runs as in Deckly, and its keys are drawn with Deckly's own code. No Deckly
and no device are needed.

  {
    \"keys\": [
      { \"at\": [1, 0], \"action\": \"roll\" },
      { \"at\": [2, 0], \"action\": \"roll\", \"settings\": { \"dice\": \"2d6\" }, \"press\": true },
      { \"at\": [3, 0], \"action\": \"roll\", \"until\": \"NAT 20\" }
    ],
    \"tagline\": \"Roll, flip or pick with one key\",
    \"pictures\": [
      { \"style\": \"banner\", \"file\": \"media/banner.png\" },
      { \"style\": \"desk\", \"file\": \"media/keys.png\" }
    ]
  }

  at         Column and row, from [0, 0] at the top left to [4, 2]
  action     The action's id, with or without the plugin's id before it
  settings   The key's settings; `settings` beside `keys` are the plugin's own
  title      The title the user gave the key
  press      Press the key once
  until      Press it again until it says this
  wallpaper  A PNG, JPEG or SVG file beside `keys`, or false for black keys

Styles: grid (the keys alone), panel (on a drawn deck), banner (wide, with the
plugin's icon and name), desk and dark (a deck in 3D).

A plugin that needs an account or a device can show sample values while the
variable DECKLY_SCREENSHOT is set.
";

const DEFAULT_FILE: &str = "marketplace/pictures.json";
const MAX_FILE: u64 = 256 * 1024;
/// The keys are done when the plugin has sent nothing for this long.
const QUIET: Duration = Duration::from_millis(2500);
/// The same between two presses.
const BETWEEN: Duration = Duration::from_millis(1200);
/// A key that never rests, such as a clock, is taken as it is then.
const LONGEST: Duration = Duration::from_secs(15);
/// Presses until a key says what it should.
const MOST_PRESSES: usize = 150;
/// The colour Deckly's keys have without a wallpaper.
const BLACK: [u8; 4] = [0, 0, 0, 255];

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Scene {
    keys: Vec<Wanted>,
    #[serde(default = "nothing")]
    settings: Value,
    #[serde(default)]
    wallpaper: Option<Wallpaper>,
    #[serde(default)]
    tagline: Option<String>,
    pictures: Vec<Output>,
}

#[derive(Deserialize)]
#[serde(untagged)]
enum Wallpaper {
    File(PathBuf),
    Shown(bool),
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Wanted {
    at: [u8; 2],
    action: String,
    #[serde(default = "nothing")]
    settings: Value,
    #[serde(default)]
    title: String,
    #[serde(default)]
    press: bool,
    #[serde(default)]
    until: Option<String>,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Output {
    style: Style,
    file: PathBuf,
}

fn nothing() -> Value {
    json!({})
}

pub fn command(common: &Common, file: Option<PathBuf>) -> Result<(), String> {
    let project = Project::find(common.package.as_deref())?;
    let file = file.unwrap_or_else(|| project.dir.join(DEFAULT_FILE));
    let folder = file.parent().unwrap_or(Path::new("")).to_owned();
    let scene = read(&file)?;
    let built = build::build(&project, common.release)?;
    let keys = scene
        .keys
        .iter()
        .map(|key| place(key, &built.manifest))
        .collect::<Result<Vec<_>, _>>()?;
    let wall = match &scene.wallpaper {
        None | Some(Wallpaper::Shown(true)) => Some(pictures::wallpaper()?),
        Some(Wallpaper::Shown(false)) => None,
        Some(Wallpaper::File(path)) => Some(picture_file(&folder.join(path), 1500)?),
    };
    let shown = crate::step("run the plugin", || {
        run(&built.dir, &built.manifest, &scene, keys)
    })?;
    let icon = built.dir.join(&built.manifest.icon);
    let texts = Texts {
        name: &built.manifest.name,
        tagline: scene
            .tagline
            .as_deref()
            .unwrap_or(&built.manifest.description),
        icon: icon
            .is_file()
            .then(|| picture_file(&icon, 512))
            .transpose()?,
    };
    for output in &scene.pictures {
        let path = folder.join(&output.file);
        crate::step(&format!("draw {}", path.display()), || {
            let mut keys = Vec::new();
            for index in 0..KEYS {
                let tile = match &wall {
                    Some(wall) => pictures::tile(wall, output.style, index),
                    None => {
                        RgbaImage::from_pixel(KEY_SIZE, KEY_SIZE, deckly_draw::image::Rgba(BLACK))
                    }
                };
                keys.push(match shown.get(&index) {
                    Some(key) => key.draw(tile, &built.dir)?,
                    None => tile,
                });
            }
            let picture = pictures::draw(output.style, &keys, &texts)?;
            pictures::save(&picture, &path)
        })?;
    }
    println!("Look at each picture, small and large, before you use it.");
    Ok(())
}

fn read(file: &Path) -> Result<Scene, String> {
    let name = file.display();
    let bytes = crate::marketplace::read_file(file, MAX_FILE).map_err(|e| {
        format!("cannot read {name}: {e}. `deckly-cli help screenshot` shows what to write in it")
    })?;
    let scene: Scene = serde_json::from_slice(&bytes).map_err(|e| format!("{name}: {e}"))?;
    if scene.pictures.is_empty() {
        return Err(format!("{name}: `pictures` is empty"));
    }
    for output in &scene.pictures {
        if output.file.extension().is_none_or(|e| e != "png") {
            let picture = output.file.display();
            return Err(format!("{name}: the picture {picture} must be a .png file"));
        }
    }
    if !scene.settings.is_object() {
        return Err(format!("{name}: `settings` must be an object"));
    }
    Ok(scene)
}

/// Checks a key and says how the plugin gets to know it.
fn place(key: &Wanted, manifest: &Manifest) -> Result<(usize, KeyInfo), String> {
    let [column, row] = key.at;
    if usize::from(column) >= COLUMNS || usize::from(row) >= ROWS {
        return Err(format!(
            "there is no key at [{column}, {row}]: columns go from 0 to 4 and rows from 0 to 2"
        ));
    }
    let full = format!("{}.{}", manifest.id, key.action);
    let action = manifest
        .actions
        .iter()
        .find(|a| a.id == key.action || a.id == full)
        .ok_or_else(|| {
            let ids: Vec<&str> = manifest.actions.iter().map(|a| a.id.as_str()).collect();
            format!("no action {:?}; there are {}", key.action, ids.join(", "))
        })?;
    if !key.settings.is_object() {
        return Err(format!(
            "the settings of [{column}, {row}] must be an object"
        ));
    }
    let index = usize::from(row) * COLUMNS + usize::from(column);
    let info = KeyInfo {
        context: format!("screenshot.{index}"),
        action: action.id.clone(),
        device: DEVICE.into(),
        column,
        row,
        state: (action.states.len() > 1).then_some(0),
        settings: key.settings.clone(),
        in_multi_action: false,
    };
    Ok((index, info))
}

const DEVICE: &str = "screenshot";

/// A key and what the plugin has sent for it.
struct Key {
    info: KeyInfo,
    /// The title the user gave it.
    own_title: String,
    title: String,
    face: Option<Face>,
    image: Option<RgbaImage>,
    /// What the picture says in its `<title>`.
    said: String,
    /// The action's own picture, for each state.
    pictures: Vec<String>,
    states: Vec<ManifestState>,
}

impl Key {
    fn says(&self, text: &str) -> bool {
        let face = self
            .face
            .iter()
            .flat_map(|f| [&f.label, &f.value, &f.detail]);
        face.flatten().any(|part| part.contains(text))
            || self.title.contains(text)
            || self.said.contains(text)
    }

    fn draw(&self, tile: RgbaImage, dir: &Path) -> Result<RgbaImage, String> {
        let file = |path: &str| picture_file(&dir.join(path), KEY_SIZE);
        let state = usize::from(self.info.state.unwrap_or(0));
        // As in the app: what the face lacks comes from its state.
        let of_state = self.states.get(state);
        let of_state = of_state.filter(|s| !s.icon.is_empty() || s.background.is_some());
        let mut face = self.face.clone();
        if let Some(of_state) = of_state {
            let face = face.get_or_insert_default();
            face.background = face.background.or(of_state.background);
            if face.icon.is_none() && !of_state.icon.is_empty() {
                face.icon = Some(of_state.icon.clone());
            }
        }
        let own = match self.pictures.get(state).or(self.pictures.first()) {
            Some(path) if self.image.is_none() && face.is_none() => Some(file(path)?),
            _ => None,
        };
        let icon = face.as_ref().and_then(|face| face.icon.as_deref());
        let icon = icon.map(file).transpose()?;
        let title = if self.own_title.trim().is_empty() {
            &self.title
        } else {
            &self.own_title
        };
        let shown = Shown {
            image: self.image.as_ref().or(own.as_ref()),
            face: face.as_ref(),
            icon: icon.as_ref(),
            title,
        };
        Ok(draw_key(tile, &shown))
    }
}

fn picture_file(path: &Path, svg_size: u32) -> Result<RgbaImage, String> {
    let error = |e: String| format!("{}: {e}", path.display());
    let bytes = crate::marketplace::read_file(path, 32 * 1024 * 1024).map_err(error)?;
    if path.extension().is_some_and(|e| e == "svg") {
        return render_svg(&bytes, svg_size).map_err(error);
    }
    let picture = deckly_draw::image::load_from_memory(&bytes);
    picture
        .map(|p| p.into_rgba8())
        .map_err(|e| error(e.to_string()))
}

type Sent = Received<PluginMessage>;

/// The running plugin.
struct Session {
    child: Option<Child>,
    input: Option<Writer<ChildStdin>>,
    output: Receiver<Result<Sent, String>>,
    settings: Value,
    keys: BTreeMap<usize, Key>,
}

impl Drop for Session {
    fn drop(&mut self) {
        // Its input closes, as when Deckly quits; one that stays is stopped.
        self.input = None;
        if let Some(mut child) = self.child.take() {
            let deadline = Instant::now() + Duration::from_secs(1);
            while matches!(child.try_wait(), Ok(None)) && Instant::now() < deadline {
                std::thread::sleep(Duration::from_millis(20));
            }
            validate::stop(child);
        }
    }
}

/// Runs the plugin until its keys show what the file asks for.
fn run(
    dir: &Path,
    manifest: &Manifest,
    scene: &Scene,
    places: Vec<(usize, KeyInfo)>,
) -> Result<BTreeMap<usize, Key>, String> {
    let program = manifest
        .program_for(&current_target())
        .ok_or("there is no program for this system")?;
    let mut child = Command::new(dir.join(program))
        .current_dir(dir)
        .env("DECKLY_SCREENSHOT", "1")
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .spawn()
        .map_err(|e| format!("cannot start the plugin: {e}"))?;
    let (Some(stdin), Some(stdout)) = (child.stdin.take(), child.stdout.take()) else {
        validate::stop(child);
        return Err("no pipes to the plugin".into());
    };
    let (tx, output) = channel();
    std::thread::spawn(move || {
        let mut reader = Reader::new(stdout);
        loop {
            let sent = match reader.read::<PluginMessage>() {
                Ok(Some(sent)) => Ok(sent),
                Ok(None) => return,
                Err(e) => Err(e.to_string()),
            };
            let end = sent.is_err();
            if tx.send(sent).is_err() || end {
                return;
            }
        }
    });
    let mut session = Session {
        child: Some(child),
        input: Some(Writer::new(stdin)),
        output,
        settings: scene.settings.clone(),
        keys: BTreeMap::new(),
    };
    let mut hello = validate::hello();
    hello.devices = vec![Device {
        id: DEVICE.into(),
        name: "Stream Deck MK.2".into(),
        columns: COLUMNS as u8,
        rows: ROWS as u8,
    }];
    session.send(&HostMessage::Hello(hello))?;
    session.send(&HostMessage::GlobalSettings {
        settings: scene.settings.clone(),
    })?;
    for ((index, info), wanted) in places.into_iter().zip(&scene.keys) {
        let action = manifest.actions.iter().find(|a| a.id == info.action);
        let pictures = action.map_or_else(Vec::new, |action| {
            let states = action.states.iter().map(|s| s.image.clone());
            let own = std::iter::once(action.icon.clone());
            states.chain(own).filter(|p| !p.is_empty()).collect()
        });
        session.send(&HostMessage::KeyAppear { key: info.clone() })?;
        let key = Key {
            info,
            own_title: wanted.title.clone(),
            title: String::new(),
            face: None,
            image: None,
            said: String::new(),
            pictures,
            states: action.map_or_else(Vec::new, |a| a.states.clone()),
        };
        if session.keys.insert(index, key).is_some() {
            return Err(format!("two keys are at {:?}", wanted.at));
        }
    }
    session.settle(QUIET)?;
    for wanted in scene.keys.iter().filter(|key| key.press) {
        session.press(wanted.at)?;
    }
    if scene.keys.iter().any(|key| key.press) {
        session.settle(QUIET)?;
    }
    for round in 0.. {
        let missing: Vec<&Wanted> = scene
            .keys
            .iter()
            .filter(|w| {
                let key = session.keys.get(&index(w.at));
                let text = w.until.as_deref();
                text.is_some_and(|text| key.is_none_or(|key| !key.says(text)))
            })
            .collect();
        let Some(first) = missing.first() else { break };
        if round == MOST_PRESSES {
            let text = first.until.as_deref().unwrap_or_default();
            return Err(format!(
                "the key at {:?} did not say {text:?} after {MOST_PRESSES} presses",
                first.at
            ));
        }
        for wanted in missing {
            session.press(wanted.at)?;
        }
        session.settle(BETWEEN)?;
    }
    Ok(std::mem::take(&mut session.keys))
}

fn index([column, row]: [u8; 2]) -> usize {
    usize::from(row) * COLUMNS + usize::from(column)
}

impl Session {
    fn send(&mut self, message: &HostMessage) -> Result<(), String> {
        let input = self.input.as_mut().ok_or("the plugin stopped")?;
        input
            .write_message(message)
            .map_err(|e| format!("the plugin stopped: {e}"))
    }

    fn press(&mut self, at: [u8; 2]) -> Result<(), String> {
        let Some(key) = self.keys.get(&index(at)).map(|key| key.info.clone()) else {
            return Ok(());
        };
        self.send(&HostMessage::KeyDown { key: key.clone() })?;
        self.send(&HostMessage::KeyUp { key })
    }

    /// Takes what the plugin sends until it has been quiet for a while.
    fn settle(&mut self, quiet: Duration) -> Result<(), String> {
        let end = Instant::now() + LONGEST;
        loop {
            let left = end.saturating_duration_since(Instant::now()).min(quiet);
            match self.output.recv_timeout(left) {
                Ok(sent) => self.take(sent?)?,
                Err(RecvTimeoutError::Timeout) => return Ok(()),
                Err(RecvTimeoutError::Disconnected) => return Err("the plugin stopped".into()),
            }
            if Instant::now() >= end {
                return Ok(());
            }
        }
    }

    fn key(&mut self, context: &str) -> Option<&mut Key> {
        self.keys.values_mut().find(|k| k.info.context == context)
    }

    fn take(&mut self, sent: Sent) -> Result<(), String> {
        use PluginMessage as M;
        match sent.message {
            M::SetTitle { context, title, .. } => {
                if let Some(key) = self.key(&context) {
                    key.title = title.unwrap_or_default();
                }
            }
            M::SetState { context, state } => {
                if let Some(key) = self.key(&context) {
                    key.info.state = Some(state);
                }
            }
            M::SetFace { context, face } => {
                if let Some(key) = self.key(&context) {
                    key.face = face;
                }
            }
            M::SetImage {
                context, format, ..
            } => {
                let blob = sent.blob.unwrap_or_default();
                let said = svg_title(&blob);
                let image = format
                    .map(|format| decode_plugin_image(format, blob, KEY_SIZE))
                    .transpose()
                    .map_err(|e| format!("the plugin sent a broken picture: {e}"))?;
                if let Some(key) = self.key(&context) {
                    (key.image, key.said) = (image, said);
                }
            }
            M::SetSettings { context, settings } => {
                if let Some(key) = self.key(&context) {
                    key.info.settings = settings;
                }
            }
            M::SetGlobalSettings { settings } => self.settings = settings,
            M::GetGlobalSettings => {
                let settings = self.settings.clone();
                self.send(&HostMessage::GlobalSettings { settings })?;
            }
            _ => {}
        }
        Ok(())
    }
}

/// The `<title>` of an SVG picture, which says the key in words.
fn svg_title(svg: &[u8]) -> String {
    let text = String::from_utf8_lossy(svg);
    let title = text
        .split_once("<title>")
        .and_then(|(_, rest)| rest.split_once("</title>"));
    title.map(|(title, _)| title.to_owned()).unwrap_or_default()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_scene_says_what_is_wrong_with_it() {
        let folder = tempfile::tempdir().unwrap();
        let file = folder.path().join("pictures.json");
        let problem = |text: &str| {
            std::fs::write(&file, text).unwrap();
            read(&file).err().unwrap_or_default()
        };
        assert!(problem("{}").contains("keys"));
        assert!(problem(r#"{"keys":[],"pictures":[]}"#).contains("empty"));
        assert!(problem(r#"{"keys":[],"picture":[]}"#).contains("picture"));
        let style = r#"{"keys":[],"pictures":[{"style":"photo","file":"a.png"}]}"#;
        assert!(problem(style).contains("photo"));
        let kind = r#"{"keys":[],"pictures":[{"style":"grid","file":"a.jpg"}]}"#;
        assert!(problem(kind).contains(".png"));
        let good = r#"{"keys":[{"at":[4,2],"action":"a","until":"6"}],"wallpaper":false,
            "pictures":[{"style":"desk","file":"media/a.png"}]}"#;
        assert_eq!(problem(good), "");
        let missing = read(&folder.path().join("none.json")).err().unwrap();
        assert!(missing.contains("help screenshot"), "{missing}");
    }

    #[test]
    fn keys_are_found_by_what_they_say() {
        let mut key = Key {
            info: serde_json::from_value(json!({"context":"c","action":"a"})).unwrap(),
            own_title: String::new(),
            title: String::new(),
            face: Some(Face::new().value("42%")),
            image: None,
            said: svg_title(b"<svg><title>1D20 \xc2\xb7 20</title><path/></svg>"),
            pictures: Vec::new(),
            states: Vec::new(),
        };
        assert!(key.says("42") && key.says("1D20 · 20"));
        assert!(!key.says("path"));
        key.title = "On".into();
        assert!(key.says("On"));
        assert_eq!(svg_title(&[0xff, 0xfe]), "");
    }
}
