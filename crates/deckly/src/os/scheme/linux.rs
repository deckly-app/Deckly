//! Linux, the same on X11 and Wayland: a desktop entry of the user that says
//! `x-scheme-handler/deckly`, as the specifications of freedesktop.org
//! describe it. `update-desktop-database` puts it into the list that
//! browsers and `xdg-open` read; without that tool `xdg-mime` does.

use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};

const MIME: &str = "x-scheme-handler/deckly";
/// The entry that packages and `install.sh` bring.
const PACKAGED: &str = "deckly.desktop";
/// Deckly's own entry. It has another name, so that an install never finds
/// a file of the user in place of its own.
const OWN: &str = "deckly-links.desktop";
const PROGRAM_KEY: &str = "X-Deckly-Program=";
/// Desktop entries and lists are small; anything larger is not read.
const MAX_FILE_BYTES: u64 = 1024 * 1024;
const MAX_FILES: usize = 20_000;
const MAX_DEPTH: usize = 4;

/// The folders that say what opens what, the user's own first.
struct Places {
    data: Vec<PathBuf>,
    config: Vec<PathBuf>,
}

impl Places {
    fn from_env() -> Option<Self> {
        let var = |name: &str| std::env::var_os(name).filter(|v| !v.is_empty());
        let home = PathBuf::from(var("HOME")?);
        let list = |own: &str, default: &str, all: &str, others: &str| {
            let own = var(own).map_or_else(|| home.join(default), PathBuf::from);
            let others = var(all).unwrap_or_else(|| others.into());
            let others: Vec<_> = std::env::split_paths(&others).collect();
            std::iter::once(own).chain(others).collect()
        };
        Some(Self {
            data: list(
                "XDG_DATA_HOME",
                ".local/share",
                "XDG_DATA_DIRS",
                "/usr/local/share:/usr/share",
            ),
            config: list("XDG_CONFIG_HOME", ".config", "XDG_CONFIG_DIRS", "/etc/xdg"),
        })
    }

    fn own_folder(&self) -> Option<PathBuf> {
        Some(self.data.first()?.join("applications"))
    }
}

pub fn register(exe: &Path) -> Result<(), String> {
    if Path::new("/.flatpak-info").exists() {
        // The sandbox's own folders are not the desktop's; there the
        // package's entry counts.
        return Ok(());
    }
    let places = Places::from_env().ok_or("cannot find the home folder")?;
    let Some(folder) = update_entry(&places, exe)? else {
        return Ok(());
    };
    if run(Command::new("update-desktop-database").arg(&folder))
        || run(Command::new("xdg-mime").args(["default", OWN, MIME]))
    {
        Ok(())
    } else {
        Err("neither update-desktop-database nor xdg-mime works here".into())
    }
}

fn run(command: &mut Command) -> bool {
    let command = command.stdin(Stdio::null()).stdout(Stdio::null());
    command
        .stderr(Stdio::null())
        .status()
        .is_ok_and(|s| s.success())
}

/// Writes or removes Deckly's own entry. Returns the folder when that
/// changed something.
fn update_entry(places: &Places, exe: &Path) -> Result<Option<PathBuf>, String> {
    let folder = places.own_folder().ok_or("cannot find the data folder")?;
    let own = folder.join(OWN);
    let before = read(&own);
    let others = handlers(places);
    if !others.is_empty() {
        // An install came later; two entries would ask the user which.
        if before.is_some() && others.iter().any(|name| name == PACKAGED) {
            std::fs::remove_file(&own).map_err(|e| e.to_string())?;
            return Ok(Some(folder));
        }
        return Ok(None);
    }
    let program = exe.to_str().ok_or("the program's path is no text")?;
    if let Some(before) = &before {
        let named = before.lines().find_map(|l| l.strip_prefix(PROGRAM_KEY));
        // This one, or another copy that is still there.
        if named.is_some_and(|p| Path::new(p).is_file()) {
            return Ok(None);
        }
    }
    std::fs::create_dir_all(&folder).map_err(|e| e.to_string())?;
    std::fs::write(&own, entry(program)?).map_err(|e| e.to_string())?;
    Ok(Some(folder))
}

/// The names of the entries that open the links, without Deckly's own.
fn handlers(places: &Places) -> Vec<String> {
    let mut found = Vec::new();
    let applications: Vec<_> = places.data.iter().map(|d| d.join("applications")).collect();
    for folder in &applications {
        let mut left = MAX_FILES;
        entries(folder, MAX_DEPTH, &mut left, &mut found);
    }
    // The user's choice can also name an entry that does not say it itself.
    for folder in places.config.iter().chain(&applications) {
        let list = read(&folder.join("mimeapps.list")).unwrap_or_default();
        let mut removed = false;
        for line in list.lines().map(str::trim) {
            if line.starts_with('[') {
                removed = line == "[Removed Associations]";
            } else if let Some((key, names)) = line.split_once('=')
                && key.trim() == MIME
                && !removed
            {
                found.extend(names.split(';').map(|n| n.trim().to_owned()));
            }
        }
    }
    found.retain(|name| !name.is_empty() && name != OWN);
    found
}

fn entries(folder: &Path, depth: usize, left: &mut usize, found: &mut Vec<String>) {
    let Ok(files) = std::fs::read_dir(folder) else {
        return;
    };
    for file in files.flatten() {
        if *left == 0 {
            return;
        }
        *left -= 1;
        let path = file.path();
        if path.is_dir() {
            if depth > 0 {
                entries(&path, depth - 1, left, found);
            }
        } else if path.extension().is_some_and(|e| e == "desktop")
            && let Some(name) = path.file_name().and_then(|n| n.to_str())
            && read(&path).is_some_and(|text| opens_links(&text))
        {
            found.push(name.to_owned());
        }
    }
}

fn opens_links(entry: &str) -> bool {
    let mut types = entry.lines().filter_map(|l| l.split_once('='));
    types.any(|(key, list)| {
        key.trim() == "MimeType" && list.split(';').any(|one| one.trim() == MIME)
    })
}

fn read(path: &Path) -> Option<String> {
    use std::io::Read;
    let meta = std::fs::metadata(path).ok()?;
    if !meta.is_file() || meta.len() > MAX_FILE_BYTES {
        return None;
    }
    let mut bytes = Vec::new();
    let file = std::fs::File::open(path).ok()?;
    file.take(MAX_FILE_BYTES).read_to_end(&mut bytes).ok()?;
    Some(String::from_utf8_lossy(&bytes).into_owned())
}

fn entry(program: &str) -> Result<String, String> {
    if program.contains(char::is_control) {
        return Err("the program's path cannot go into a desktop entry".into());
    }
    // Quoted for `Exec`, and then `\` once more, as for every value.
    let mut quoted = String::new();
    for c in program.chars() {
        match c {
            '"' | '`' | '$' => quoted.push_str("\\\\"),
            '\\' => quoted.push_str("\\\\\\"),
            '%' => quoted.push('%'),
            _ => {}
        }
        quoted.push(c);
    }
    Ok(format!(
        "[Desktop Entry]\n\
         Type=Application\n\
         Name=Deckly\n\
         Comment=Opens links to plugins; written by Deckly\n\
         Exec=\"{quoted}\" %u\n\
         Icon=deckly\n\
         Terminal=false\n\
         NoDisplay=true\n\
         StartupNotify=true\n\
         StartupWMClass=deckly\n\
         MimeType={MIME};\n\
         {PROGRAM_KEY}{program}\n"
    ))
}

#[cfg(test)]
mod tests {
    use super::*;

    struct Home {
        dir: tempfile::TempDir,
        places: Places,
    }

    impl Home {
        fn new() -> Self {
            let dir = tempfile::tempdir().unwrap();
            let at = |p: &str| dir.path().join(p);
            let places = Places {
                data: vec![at("home/share"), at("usr/share")],
                config: vec![at("home/config"), at("etc/xdg")],
            };
            Self { dir, places }
        }

        fn write(&self, path: &str, text: &str) -> PathBuf {
            let path = self.dir.path().join(path);
            std::fs::create_dir_all(path.parent().unwrap()).unwrap();
            std::fs::write(&path, text).unwrap();
            path
        }

        fn own(&self) -> Option<String> {
            read(&self.places.own_folder().unwrap().join(OWN))
        }

        fn update(&self, exe: &Path) -> bool {
            update_entry(&self.places, exe).unwrap().is_some()
        }
    }

    #[test]
    fn a_deckly_without_an_install_registers_itself_once() {
        let home = Home::new();
        home.write(
            "usr/share/applications/other.desktop",
            "MimeType=text/plain;\n",
        );
        let exe = home.write("unpacked/deckly", "");
        assert!(home.update(&exe));
        let entry = home.own().unwrap();
        assert!(opens_links(&entry), "{entry}");
        assert!(entry.contains(&format!("\nExec=\"{}\" %u\n", exe.display())));
        assert!(!home.update(&exe));
        // Another copy leaves it alone until this one is gone.
        let other = home.write("elsewhere/deckly", "");
        assert!(!home.update(&other));
        std::fs::remove_file(&exe).unwrap();
        assert!(home.update(&other));
        assert!(home.own().unwrap().contains("elsewhere"));
    }

    #[test]
    fn an_install_takes_the_place_of_the_own_entry() {
        let home = Home::new();
        let exe = home.write("unpacked/deckly", "");
        assert!(home.update(&exe));
        let packaged = include_str!("../../../../../assets/linux/deckly.desktop");
        home.write("usr/share/applications/deckly.desktop", packaged);
        assert!(home.update(&exe));
        assert_eq!(home.own(), None);
        assert!(!home.update(&exe));
    }

    #[test]
    fn links_of_another_program_stay_with_it() {
        let entry = format!("[Desktop Entry]\nMimeType=text/plain;{MIME};\n");
        let chosen = format!("[Default Applications]\n{MIME}=other.desktop\n");
        for (path, text) in [
            ("usr/share/applications/other.desktop", entry.as_str()),
            ("home/share/applications/sub/other.desktop", &entry),
            ("home/config/mimeapps.list", &chosen),
            ("usr/share/applications/mimeapps.list", &chosen),
        ] {
            let home = Home::new();
            let exe = home.write("unpacked/deckly", "");
            home.write(path, text);
            assert!(!home.update(&exe), "{path}");
            assert_eq!(home.own(), None, "{path}");
        }
        let home = Home::new();
        let exe = home.write("unpacked/deckly", "");
        let not = format!("[Removed Associations]\n{MIME}=other.desktop\n");
        home.write("home/config/mimeapps.list", &not);
        assert!(home.update(&exe));
    }

    #[test]
    fn odd_paths_are_quoted() {
        let text = entry(r#"/a "b"/$c/100%/d\e"#).unwrap();
        let exec = text.lines().find(|l| l.starts_with("Exec=")).unwrap();
        assert_eq!(exec, r#"Exec="/a \\"b\\"/\\$c/100%%/d\\\\e" %u"#);
        assert!(entry("/a\nExec=evil").is_err());
    }
}
