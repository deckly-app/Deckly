//! Makes the system open `deckly:` links ([`crate::link`]) with Deckly.
//!
//! The Windows setup, the Linux packages and `install.sh`, and the macOS app
//! bundle say that Deckly opens them. A Deckly without one of those, such as
//! an unpacked archive, or one that updated itself from a version before the
//! links, says it here at start: for this user only and without administrator
//! rights. It does nothing when any program opens these links already, and
//! never in a development build.
//!
//! On macOS the links also arrive here, as events instead of arguments.

use std::path::Path;

#[cfg(target_os = "linux")]
#[path = "scheme/linux.rs"]
mod imp;
#[cfg(target_os = "macos")]
#[path = "scheme/macos.rs"]
mod imp;
#[cfg(windows)]
#[path = "scheme/windows.rs"]
mod imp;
#[cfg(not(any(windows, target_os = "linux", target_os = "macos")))]
mod imp {
    pub fn register(_: &std::path::Path) -> Result<(), String> {
        Err("not supported on this system".into())
    }
}

#[cfg(target_os = "macos")]
pub use imp::listen;

/// Sees to it once at start, without holding the start up.
pub fn register() {
    let run = || {
        let result = match std::env::current_exe() {
            Ok(exe) if is_development(&exe) => return,
            Ok(exe) => imp::register(&exe),
            Err(e) => Err(e.to_string()),
        };
        if let Err(e) = result {
            eprintln!("deckly: links to plugins may not open Deckly: {e}");
        }
    };
    let thread = std::thread::Builder::new().name("deckly-links".into());
    if let Err(e) = thread.spawn(run) {
        eprintln!("deckly: links to plugins may not open Deckly: {e}");
    }
}

/// A build that is being worked on: a debug build, one of `cargo dev
/// install`, one in Cargo's target folder, or one with a throwaway settings
/// folder. It must not become what the user's links open.
fn is_development(exe: &Path) -> bool {
    cfg!(debug_assertions)
        || crate::update::LOCAL_BUILD.is_some()
        || std::env::var_os("DECKLY_CONFIG_DIR").is_some()
        || in_target_folder(exe)
}

/// Cargo marks its target folder with this file. The program is one or two
/// folders below it.
fn in_target_folder(exe: &Path) -> bool {
    let mut above = exe.ancestors().skip(2).take(2);
    above.any(|dir| dir.join("CACHEDIR.TAG").is_file())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn development_builds_register_nothing() {
        let exe = std::env::current_exe().unwrap();
        assert!(is_development(&exe));
        let dir = tempfile::tempdir().unwrap();
        let target = dir.path().join("target");
        let release = target.join("release/deckly");
        let cross = target.join("x86_64-unknown-linux-gnu/release/deckly");
        assert!(!in_target_folder(&release));
        std::fs::create_dir_all(&target).unwrap();
        std::fs::write(target.join("CACHEDIR.TAG"), "").unwrap();
        assert!(in_target_folder(&release));
        assert!(in_target_folder(&cross));
        assert!(!in_target_folder(&dir.path().join("deckly/deckly")));
        assert!(!in_target_folder(Path::new("deckly")));
    }
}
