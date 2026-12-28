//! Sounds on the system's default audio output: the built-in ones, made in
//! code, and the user's own files. One sound plays at a time.
//!
//! Only the audio thread opens the output and files; a slow or missing one
//! must not delay keys or the editor.

use deckly_device::Handle;
use rodio::cpal::StreamError;
use rodio::{
    Decoder, DeviceSinkBuilder, MixerDeviceSink, Player, buffer::SamplesBuffer,
    source::EmptyCallback,
};
use std::fs::File;
use std::io::BufReader;
use std::num::{NonZeroU16, NonZeroU32};
use std::path::{Path, PathBuf};
use std::sync::mpsc::{Sender, channel};
use std::time::Duration;

/// Extensions of the files that can be played.
pub const EXTENSIONS: [&str; 9] = [
    "wav", "mp3", "ogg", "oga", "flac", "m4a", "aac", "aif", "aiff",
];

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Sound {
    None,
    Chime,
    Bell,
    Digital,
    Gentle,
    File(PathBuf),
}

impl Sound {
    pub const BUILT_IN: [Sound; 5] = [
        Sound::None,
        Sound::Chime,
        Sound::Bell,
        Sound::Digital,
        Sound::Gentle,
    ];

    /// The sound's name in settings.
    pub fn id(&self) -> &'static str {
        match self {
            Sound::None => "none",
            Sound::Chime => "chime",
            Sound::Bell => "bell",
            Sound::Digital => "digital",
            Sound::Gentle => "gentle",
            Sound::File(_) => "file",
        }
    }

    pub fn read(id: &str, file: &str) -> Option<Self> {
        if id == "file" {
            return (!file.is_empty()).then(|| Sound::File(file.into()));
        }
        Self::BUILT_IN.into_iter().find(|s| s.id() == id)
    }

    pub fn label(&self) -> String {
        match self {
            Sound::None => "None".into(),
            Sound::Chime => "Chime".into(),
            Sound::Bell => "Bell".into(),
            Sound::Digital => "Digital".into(),
            Sound::Gentle => "Gentle".into(),
            Sound::File(path) => path
                .file_name()
                .unwrap_or(path.as_os_str())
                .to_string_lossy()
                .into_owned(),
        }
    }
}

/// Where the system keeps its own sounds, to start looking for a file.
pub fn system_sounds() -> Option<PathBuf> {
    let dir = if cfg!(windows) {
        PathBuf::from(std::env::var_os("SystemRoot")?).join("Media")
    } else if cfg!(target_os = "macos") {
        "/System/Library/Sounds".into()
    } else {
        "/usr/share/sounds".into()
    };
    dir.is_dir().then_some(dir)
}

/// Who plays a sound, and so can stop it.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Owner {
    /// A key, by its context, on a device.
    Key(Handle, String),
    /// The Test button in a key's settings.
    Test(String),
}

impl Owner {
    pub fn context(&self) -> &str {
        match self {
            Owner::Key(_, context) | Owner::Test(context) => context,
        }
    }
}

/// A sound ended by itself, or could not be played.
pub struct Ended {
    pub id: u64,
    pub error: Option<String>,
}

enum Command {
    Play {
        id: u64,
        sound: Sound,
        volume: u8,
    },
    Stop,
    /// From the output: everything was read, or the output is gone.
    Over(Ended),
}

/// The sound playing now. Without [`Sounds::start`] nothing is heard.
#[derive(Default)]
pub struct Sounds {
    worker: Option<Sender<Command>>,
    playing: Option<(u64, Owner)>,
    last: u64,
}

impl Sounds {
    pub fn start(&mut self, ended: impl Fn(Ended) + Send + 'static) {
        let (tx, rx) = channel();
        let output = tx.clone();
        let worker = std::thread::Builder::new()
            .name("deckly-audio".into())
            .spawn(move || {
                let mut current: Option<(u64, MixerDeviceSink, Player)> = None;
                while let Ok(command) = rx.recv() {
                    match command {
                        Command::Play { id, sound, volume } => {
                            current = None;
                            match play(id, &sound, volume, &output) {
                                Ok((sink, player)) => current = Some((id, sink, player)),
                                Err(e) => ended(Ended { id, error: Some(e) }),
                            }
                        }
                        Command::Stop => current = None,
                        Command::Over(over) => {
                            if current.as_ref().is_some_and(|(id, ..)| *id == over.id) {
                                if over.error.is_none() {
                                    // The output still plays what it buffered.
                                    std::thread::sleep(Duration::from_millis(250));
                                }
                                current = None;
                                ended(over);
                            }
                        }
                    }
                }
            });
        match worker {
            Ok(_) => self.worker = Some(tx),
            Err(e) => eprintln!("deckly: cannot start the audio thread: {e}"),
        }
    }

    /// Plays a sound in place of the one playing now.
    pub fn play(&mut self, owner: Owner, sound: Sound, volume: u8) {
        if sound == Sound::None {
            return;
        }
        self.last += 1;
        let id = self.last;
        if let Some(worker) = &self.worker
            && worker.send(Command::Play { id, sound, volume }).is_ok()
        {
            self.playing = Some((id, owner));
        }
    }

    pub fn owner(&self) -> Option<&Owner> {
        self.playing.as_ref().map(|(_, owner)| owner)
    }

    /// Stops the sound if it is one of these; returns whether it was.
    pub fn stop_if(&mut self, which: impl FnOnce(&Owner) -> bool) -> bool {
        if !self.owner().is_some_and(which) {
            return false;
        }
        self.playing = None;
        if let Some(worker) = &self.worker {
            let _ = worker.send(Command::Stop);
        }
        true
    }

    pub fn ended(&mut self, id: u64) {
        if self.playing.as_ref().is_some_and(|(now, _)| *now == id) {
            self.playing = None;
        }
    }
}

fn play(
    id: u64,
    sound: &Sound,
    volume: u8,
    output: &Sender<Command>,
) -> Result<(MixerDeviceSink, Player), String> {
    // The file first: a bad one needs no output.
    let file = match sound {
        Sound::File(path) => Some(open(path)?),
        _ => None,
    };
    let lost = output.clone();
    let mut sink = DeviceSinkBuilder::from_default_device()
        .map_err(|e| e.to_string())?
        .with_error_callback(move |e: StreamError| {
            // Others, such as a late buffer, pass by themselves.
            if matches!(
                e,
                StreamError::DeviceNotAvailable | StreamError::StreamInvalidated
            ) {
                let error = Some(e.to_string());
                let _ = lost.send(Command::Over(Ended { id, error }));
            }
        })
        .open_stream()
        .map_err(|e| e.to_string())?;
    sink.log_on_drop(false);
    let player = Player::connect_new(sink.mixer());
    player.set_volume(gain(volume));
    match file {
        Some(file) => player.append(file),
        None => player.append(SamplesBuffer::new(
            NonZeroU16::MIN,
            SAMPLE_RATE,
            samples(sound),
        )),
    }
    let over = output.clone();
    player.append(EmptyCallback::new(Box::new(move || {
        let _ = over.send(Command::Over(Ended { id, error: None }));
    })));
    Ok((sink, player))
}

/// Loudness is heard roughly as the square of the amplitude's root, so half
/// the slider sounds like half.
fn gain(volume: u8) -> f32 {
    (f32::from(volume.min(100)) / 100.0).powi(2)
}

/// Opens a sound file. It is read while it plays, so its size does not
/// matter.
fn open(path: &Path) -> Result<Decoder<BufReader<File>>, String> {
    let name = path.display();
    // Opening a pipe would wait for its other end.
    let info = std::fs::metadata(path).map_err(|e| format!("{name}: {e}"))?;
    if !info.is_file() {
        return Err(format!("{name} is not a file"));
    }
    let file = File::open(path).map_err(|e| format!("{name}: {e}"))?;
    let mut decoder = Decoder::builder()
        .with_data(BufReader::new(file))
        .with_byte_len(info.len());
    if let Some(extension) = path.extension().and_then(|e| e.to_str()) {
        decoder = decoder.with_hint(&extension.to_lowercase());
    }
    decoder
        .build()
        .map_err(|_| format!("{name} is not a sound Deckly can play"))
}

const SAMPLE_RATE: NonZeroU32 = match NonZeroU32::new(48_000) {
    Some(rate) => rate,
    None => NonZeroU32::MIN,
};

/// One note of a built-in sound.
struct Note {
    /// Seconds from the start of the sound.
    at: f32,
    hz: f32,
    length: f32,
    /// How fast it dies away; 0 keeps it even.
    decay: f32,
    /// Overtones as multiples of `hz`, with their loudness.
    tones: &'static [(f32, f32)],
}

/// A built-in sound, generated so that Deckly ships no recordings.
fn samples(sound: &Sound) -> Vec<f32> {
    const PURE: &[(f32, f32)] = &[(1.0, 0.5)];
    const BELL: &[(f32, f32)] = &[(1.0, 0.3), (2.0, 0.12), (2.76, 0.1), (5.4, 0.05)];
    const BEEP: &[(f32, f32)] = &[(1.0, 0.35), (3.0, 0.1)];
    let note = |at, hz, length, decay, tones| Note {
        at,
        hz,
        length,
        decay,
        tones,
    };
    let notes: Vec<Note> = match sound {
        Sound::None | Sound::File(_) => Vec::new(),
        Sound::Chime => vec![
            note(0.0, 660.0, 0.25, 2.0, PURE),
            note(0.2, 880.0, 0.6, 5.0, PURE),
        ],
        Sound::Bell => (0..2u8)
            .map(|i| note(f32::from(i) * 0.9, 784.0, 1.6, 3.5, BELL))
            .collect(),
        Sound::Digital => (0..8u8)
            .map(|i| {
                let at = f32::from(i) * 0.13 + f32::from(i / 4) * 0.35;
                note(at, 1760.0, 0.07, 0.0, BEEP)
            })
            .collect(),
        Sound::Gentle => [392.0, 494.0, 587.0, 784.0]
            .into_iter()
            .zip(0..4u8)
            .map(|(hz, i)| note(f32::from(i) * 0.35, hz, 1.4, 2.5, &[(1.0, 0.28)]))
            .collect(),
    };
    let rate = SAMPLE_RATE.get() as f32;
    let end = notes.iter().map(|n| n.at + n.length).fold(0.0, f32::max);
    let mut out = vec![0.0; (end * rate) as usize];
    for note in &notes {
        let start = (note.at * rate) as usize;
        let count = (note.length * rate) as usize;
        for (i, out) in out.iter_mut().skip(start).take(count).enumerate() {
            let t = i as f32 / rate;
            // Fades at both ends, so that a note does not click.
            let fade = (i.min(count - 1 - i) as f32 / 480.0).min(1.0);
            let wave: f32 = note
                .tones
                .iter()
                .map(|(k, loud)| (std::f32::consts::TAU * note.hz * k * t).sin() * loud)
                .sum();
            *out += wave * fade * (-note.decay * t).exp();
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::time::Instant;

    /// A second of silence as a WAV file.
    fn wav() -> Vec<u8> {
        let data = vec![0u8; 16_000];
        let mut out = b"RIFF".to_vec();
        out.extend((36 + data.len() as u32).to_le_bytes());
        out.extend(b"WAVEfmt ");
        out.extend(16u32.to_le_bytes());
        for field in [1u16, 1] {
            out.extend(field.to_le_bytes());
        }
        out.extend(8_000u32.to_le_bytes());
        out.extend(16_000u32.to_le_bytes());
        for field in [2u16, 16] {
            out.extend(field.to_le_bytes());
        }
        out.extend(b"data");
        out.extend((data.len() as u32).to_le_bytes());
        out.extend(data);
        out
    }

    #[test]
    fn built_in_sounds_are_short_bounded_and_fade_at_each_end() {
        for sound in Sound::BUILT_IN {
            let samples = samples(&sound);
            if sound == Sound::None {
                assert!(samples.is_empty());
                continue;
            }
            assert!(samples.len() < 3 * SAMPLE_RATE.get() as usize, "{sound:?}");
            assert!(samples.iter().all(|s| s.abs() <= 1.0), "{sound:?}");
            assert!(samples.iter().any(|s| s.abs() > 0.2), "{sound:?}");
            for end in [samples.first(), samples.last()] {
                assert!(end.unwrap().abs() < 0.01, "{sound:?}");
            }
        }
    }

    #[test]
    fn only_readable_sound_files_open() {
        let dir = tempfile::tempdir().unwrap();
        let path = |name: &str| dir.path().join(name);
        std::fs::write(path("good.wav"), wav()).unwrap();
        std::fs::write(path("bad.mp3"), b"not a sound").unwrap();
        std::fs::write(path("empty.ogg"), b"").unwrap();
        assert_eq!(open(&path("good.wav")).unwrap().count(), 8_000);
        for name in ["bad.mp3", "empty.ogg", "missing.wav", ""] {
            assert!(open(&path(name)).is_err(), "{name}");
        }
    }

    #[test]
    fn only_its_owner_stops_a_sound() {
        let (tx, _rx) = channel();
        let mut sounds = Sounds {
            worker: Some(tx),
            ..Sounds::default()
        };
        let owner = Owner::Key(1, "page.0".into());
        sounds.play(owner.clone(), Sound::None, 70);
        assert_eq!(sounds.owner(), None);
        sounds.play(owner.clone(), Sound::Bell, 70);
        assert!(!sounds.stop_if(|o| *o == Owner::Test("page.0".into())));
        // The end of an earlier sound is not the end of this one.
        sounds.ended(0);
        assert_eq!(sounds.owner(), Some(&owner));
        assert!(sounds.stop_if(|o| *o == owner));
        assert_eq!(sounds.owner(), None);
    }

    #[test]
    #[ignore = "plays sounds on the system's default audio output"]
    fn plays_on_the_default_audio_output() {
        let (tx, rx) = channel();
        let mut sounds = Sounds::default();
        sounds.start(move |ended| {
            let _ = tx.send(ended);
        });
        let mut list = Sound::BUILT_IN[1..].to_vec();
        if let Some(files) = std::env::var_os("DECKLY_TEST_SOUNDS") {
            list.extend(std::env::split_paths(&files).map(Sound::File));
        }
        for sound in list {
            let start = Instant::now();
            sounds.play(Owner::Test(String::new()), sound.clone(), 40);
            let ended = rx.recv_timeout(Duration::from_secs(20)).unwrap();
            assert_eq!(ended.error, None, "{sound:?}");
            println!("{sound:?}: {:?}", start.elapsed());
        }
    }
}
