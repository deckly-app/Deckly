//! `doctor`: what this computer has and lacks for making a plugin, each
//! line with what to do about it. It installs and changes nothing. Written
//! so that an AI agent can act on the output as well as a person can.

use crate::args::Common;
use crate::config::{Os, config_dir};
use crate::control::{self, Answer};
use crate::project::cargo;
use deckly_plugin_protocol::dev::Control;
use std::ffi::OsString;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};

/// The oldest Rust that builds a plugin: the SDK and this tool share it.
const MIN_RUST: &str = env!("CARGO_PKG_RUST_VERSION");

#[derive(Debug, PartialEq, Eq)]
enum Finding {
    Ok(String),
    /// Worth knowing; a plugin can still be built and tested.
    Note(String),
    /// No plugin can be built without it.
    Missing(String),
}

pub fn command(common: &Common) -> Result<(), String> {
    let mut findings = vec![
        Finding::Ok(format!(
            "deckly-cli {} (new projects use deckly-sdk {})",
            crate::VERSION,
            crate::SDK_VERSION
        )),
        rust(version_of(cargo()).as_deref()),
        git(version_of("git".into()).as_deref()),
    ];
    match config_dir(common.config_dir.as_deref()) {
        Ok(config) => {
            let answer = control::send(&config, &Control::Rescan);
            let app = installed(|name| std::env::var_os(name), Os::current(), Path::exists);
            findings.push(deckly(answer, app.as_deref()));
            findings.push(Finding::Ok(format!(
                "Deckly's settings folder: {}",
                config.display()
            )));
            findings.extend(links(&config));
        }
        Err(e) => findings.push(Finding::Note(e)),
    }

    let mut missing = 0;
    for finding in &findings {
        match finding {
            Finding::Ok(text) => println!("  ok      {text}"),
            Finding::Note(text) => println!("  note    {text}"),
            Finding::Missing(text) => {
                missing += 1;
                println!("  missing {text}");
            }
        }
    }
    if missing > 0 {
        return Err("a plugin cannot be built here yet; see the missing lines".into());
    }
    println!("Ready to build plugins. Start one with `deckly-cli create <name> --yes`.");
    Ok(())
}

/// The first line a program prints for `--version`.
fn version_of(program: OsString) -> Option<String> {
    let output = Command::new(program)
        .arg("--version")
        .stdin(Stdio::null())
        .stderr(Stdio::null())
        .output()
        .ok()
        .filter(|o| o.status.success())?;
    let text = String::from_utf8_lossy(&output.stdout);
    text.lines().next().map(|l| l.trim().to_owned())
}

fn rust(cargo_version: Option<&str>) -> Finding {
    let Some(line) = cargo_version else {
        return Finding::Missing(format!(
            "Rust {MIN_RUST} or newer: install it from https://rustup.rs, then open a new terminal"
        ));
    };
    // "cargo 1.95.0 (abc 2026-01-01)"
    let found = line.split_whitespace().nth(1).and_then(major_minor);
    match (found, major_minor(MIN_RUST)) {
        (Some(found), Some(min)) if found < min => Finding::Missing(format!(
            "Rust {MIN_RUST} or newer; this is {line}. Run `rustup update stable`"
        )),
        _ => Finding::Ok(line.to_owned()),
    }
}

fn major_minor(version: &str) -> Option<(u32, u32)> {
    let mut parts = version.split('.');
    Some((parts.next()?.parse().ok()?, parts.next()?.parse().ok()?))
}

fn git(version: Option<&str>) -> Finding {
    match version {
        Some(line) => Finding::Ok(line.to_owned()),
        None => {
            Finding::Note("git is not installed; projects are made without a repository".into())
        }
    }
}

fn deckly(answer: Result<Answer, String>, app: Option<&Path>) -> Finding {
    match (answer, app) {
        (Ok(Answer::Done(_)), _) => Finding::Ok("Deckly is running".into()),
        (Err(e), _) => Finding::Note(e),
        (Ok(Answer::NotRunning), Some(app)) => Finding::Note(format!(
            "Deckly is installed ({}) but not running; linked plugins start with it",
            app.display()
        )),
        (Ok(Answer::NotRunning), None) => Finding::Note(
            "Deckly was not found; plugins build and pass their tests without it, but keys need \
             it: https://github.com/deckly-app/Deckly#install"
                .into(),
        ),
    }
}

/// Where Deckly's installers and packages put it, then the PATH.
fn installed(
    var: impl Fn(&str) -> Option<OsString>,
    os: Os,
    exists: impl Fn(&Path) -> bool,
) -> Option<PathBuf> {
    let env = |name: &str| var(name).filter(|v| !v.is_empty()).map(PathBuf::from);
    let mut places = Vec::new();
    match os {
        Os::Windows => {
            places.extend(env("LOCALAPPDATA").map(|d| d.join("Programs/Deckly/deckly.exe")));
        }
        Os::Mac => {
            places.extend(env("HOME").map(|h| h.join("Applications/Deckly.app")));
            places.push("/Applications/Deckly.app".into());
        }
        Os::Other => places.extend(env("HOME").map(|h| h.join(".local/bin/deckly"))),
    }
    let program = if os == Os::Windows {
        "deckly.exe"
    } else {
        "deckly"
    };
    if let Some(path) = var("PATH") {
        places.extend(std::env::split_paths(&path).map(|d| d.join(program)));
    }
    places.into_iter().find(|p| exists(p))
}

/// The linked plugins, and a note for each whose folder is gone.
fn links(config: &Path) -> Vec<Finding> {
    let links = match crate::link::read(config) {
        Ok(links) => links.plugins,
        Err(e) => return vec![Finding::Note(e)],
    };
    links
        .into_iter()
        .map(|(id, dir)| {
            if Path::new(&dir).is_dir() {
                Finding::Ok(format!("linked plugin {id}: {dir}"))
            } else {
                Finding::Note(format!(
                    "linked plugin {id}: {dir} is gone; build it again or run \
                     `deckly-cli unlink {id}`"
                ))
            }
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn an_old_or_absent_rust_is_missing() {
        assert!(matches!(rust(None), Finding::Missing(t) if t.contains("rustup.rs")));
        assert!(matches!(
            rust(Some("cargo 1.9.0 (abc 2016-05-26)")),
            Finding::Missing(t) if t.contains("rustup update")
        ));
        for new in [format!("cargo {MIN_RUST}.0"), "cargo 2.0.0-nightly".into()] {
            assert_eq!(rust(Some(&new)), Finding::Ok(new.clone()));
        }
        // A version this tool cannot read is not a reason to stop.
        assert!(matches!(rust(Some("cargo")), Finding::Ok(_)));
    }

    #[test]
    fn deckly_is_found_where_the_installers_put_it() {
        let find = |os, vars: &[(&str, &str)], there: &str| {
            installed(
                |name| {
                    vars.iter()
                        .find(|(n, _)| *n == name)
                        .map(|(_, v)| OsString::from(v))
                },
                os,
                |p| p == Path::new(there),
            )
        };
        let home = [("HOME", "/home/ada")];
        assert!(find(Os::Other, &home, "/home/ada/.local/bin/deckly").is_some());
        assert!(find(Os::Mac, &home, "/home/ada/Applications/Deckly.app").is_some());
        assert!(find(Os::Mac, &[], "/Applications/Deckly.app").is_some());
        let local = [("LOCALAPPDATA", "C:/Local")];
        assert!(find(Os::Windows, &local, "C:/Local/Programs/Deckly/deckly.exe").is_some());
        assert!(find(Os::Other, &[("PATH", "/opt/bin")], "/opt/bin/deckly").is_some());
        assert_eq!(find(Os::Other, &home, "/elsewhere"), None);
    }

    #[test]
    fn a_deckly_that_is_not_there_is_a_note_with_the_way_out() {
        let absent = deckly(Ok(Answer::NotRunning), None);
        assert!(matches!(absent, Finding::Note(t) if t.contains("#install")));
        let stopped = deckly(Ok(Answer::NotRunning), Some(Path::new("/bin/deckly")));
        assert!(matches!(stopped, Finding::Note(t) if t.contains("not running")));
        let running = deckly(Ok(Answer::Done("looking for plugins".into())), None);
        assert!(matches!(running, Finding::Ok(_)));
    }
}
