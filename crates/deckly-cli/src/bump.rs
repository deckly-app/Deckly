//! The text changes of a release: the version in `Cargo.toml` and
//! `Cargo.lock`, and the release workflow. Everything else in the files,
//! line endings included, stays as it is. What these make is checked
//! afterwards by Cargo itself, on a copy.

use crate::args::Bump;
use semver::Version;

/// The shared build, by a full commit: a branch or tag could move, and the
/// Marketplace would not accept its evidence.
pub const BUILDER: &str = "deckly-app/plugin-workflows/.github/workflows/build-plugin.yml@5b10a54fe1ebcda03845b64735ae68c61dfc2562";
/// Where the workflow lives, from the top of the repository.
pub const WORKFLOW: &str = ".github/workflows/release.yml";

/// The version after a bump.
pub fn next(current: &Version, bump: Bump) -> Result<Version, String> {
    if !current.pre.is_empty() || !current.build.is_empty() {
        return Err(format!(
            "version {current} is not a plain x.y.z version, which a release needs; set one \
             in Cargo.toml, commit it and run `deckly-cli release current`"
        ));
    }
    let up = |n: u64| n.checked_add(1).ok_or("the version number is too large");
    Ok(match bump {
        Bump::Patch => Version::new(current.major, current.minor, up(current.patch)?),
        Bump::Minor => Version::new(current.major, up(current.minor)?, 0),
        Bump::Major => Version::new(up(current.major)?, 0, 0),
        Bump::Current => current.clone(),
    })
}

/// The value of a `key = "value"` line, with either kind of quotes.
fn value<'a>(line: &'a str, key: &str) -> Option<&'a str> {
    let rest = line.trim_start().strip_prefix(key)?.trim_start();
    let rest = rest.strip_prefix('=')?.trim_start();
    let quote = rest.chars().next().filter(|c| matches!(c, '"' | '\''))?;
    rest[1..].split(quote).next()
}

/// The line with the version between its quotes replaced.
fn replaced(line: &str, old: &str, new: &str) -> String {
    line.replacen(&format!("\"{old}\""), &format!("\"{new}\""), 1)
        .replacen(&format!("'{old}'"), &format!("'{new}'"), 1)
}

/// `Cargo.toml` with the package's version changed.
pub fn cargo_toml(text: &str, old: &str, new: &str) -> Result<String, String> {
    let mut out = String::with_capacity(text.len() + 8);
    let mut section = "";
    let mut done = false;
    for line in text.split_inclusive('\n') {
        let trimmed = line.trim();
        if trimmed.starts_with('[') {
            section = trimmed.split(']').next().unwrap_or_default();
        }
        if !done && section == "[package" && value(line, "version") == Some(old) {
            out.push_str(&replaced(line, old, new));
            done = true;
        } else {
            out.push_str(line);
        }
    }
    if done {
        return Ok(out);
    }
    Err(format!(
        "the version is not a plain `version = \"{old}\"` line under [package] in Cargo.toml \
         (it may come from the workspace). Set it to {new} yourself, run `cargo check`, commit \
         Cargo.toml and Cargo.lock, and run `deckly-cli release current`"
    ))
}

/// `Cargo.lock` with the version of the package `name` in it changed.
pub fn cargo_lock(text: &str, name: &str, old: &str, new: &str) -> Result<String, String> {
    let mut lines: Vec<String> = text.split_inclusive('\n').map(str::to_owned).collect();
    let starts: Vec<usize> = lines
        .iter()
        .enumerate()
        .filter(|(_, l)| l.trim() == "[[package]]")
        .map(|(i, _)| i)
        .collect();
    let mut found = None;
    for (n, start) in starts.iter().enumerate() {
        let end = starts.get(n + 1).copied().unwrap_or(lines.len());
        let block = lines.get(*start..end).unwrap_or_default();
        let has = |key: &str, want: &str| block.iter().any(|l| value(l, key) == Some(want));
        // A package from a registry has a source; one of the project has none.
        let foreign = block.iter().any(|l| value(l, "source").is_some());
        if !foreign && has("name", name) && has("version", old) {
            found = block
                .iter()
                .position(|l| value(l, "version") == Some(old))
                .map(|i| start + i);
        }
    }
    let line = found
        .and_then(|i| lines.get_mut(i))
        .ok_or_else(|| format!("Cargo.lock does not list {name} {old}; run `cargo check`, commit Cargo.lock and run this again"))?;
    *line = replaced(line, old, new);
    Ok(lines.concat())
}

/// The release workflow for the plugin `id` whose project is in `folder`
/// (from the top of the repository, empty for the top itself).
pub fn workflow(id: &str, folder: &str) -> Result<String, String> {
    let folder = folder.trim_end_matches('/');
    // The name goes into YAML and into a GitHub expression's reach.
    let plain = |c: char| c.is_ascii_alphanumeric() || matches!(c, '.' | '-' | '_' | '/' | ' ');
    if !folder.chars().all(plain) || !id.chars().all(plain) {
        return Err(format!(
            "the project's folder {folder:?} has characters the release workflow cannot carry; \
             use letters, digits, '.', '-' and '_'"
        ));
    }
    let with = if folder.is_empty() {
        String::new()
    } else {
        format!("    with:\n      project-dir: \"{folder}\"\n")
    };
    Ok(include_str!("../templates/release/release.yml")
        .replace("\r\n", "\n")
        .replace("%%builder%%", BUILDER)
        .replace("%%with%%\n", &format!("{with}\n"))
        .replace("%%id%%", &format!("\"{id}\"")))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn versions_go_up_by_one_part() {
        let v = Version::new(1, 2, 3);
        assert_eq!(next(&v, Bump::Patch), Ok(Version::new(1, 2, 4)));
        assert_eq!(next(&v, Bump::Minor), Ok(Version::new(1, 3, 0)));
        assert_eq!(next(&v, Bump::Major), Ok(Version::new(2, 0, 0)));
        assert_eq!(next(&v, Bump::Current), Ok(v));
        assert!(next(&Version::new(0, 0, u64::MAX), Bump::Patch).is_err());
        let beta = Version::parse("1.0.0-beta.1").unwrap();
        assert!(next(&beta, Bump::Current).is_err());
    }

    #[test]
    fn only_the_packages_own_version_changes() {
        let toml = "[package]\r\nname = \"a\"\r\nversion = \"0.0.1\" # keep\r\n\r\n\
                    [dependencies]\r\nb = \"0.0.1\"\r\nversion = \"0.0.1\"\r\n";
        assert_eq!(
            cargo_toml(toml, "0.0.1", "0.0.2").unwrap(),
            toml.replacen("0.0.1", "0.0.2", 1)
        );
        assert_eq!(
            cargo_toml(
                "[ package ]\nversion='1.0.0'\n[package]\nversion='1.0.0'",
                "1.0.0",
                "2.0.0"
            )
            .unwrap(),
            "[ package ]\nversion='1.0.0'\n[package]\nversion='2.0.0'"
        );
        let inherited = "[package]\nversion.workspace = true\n";
        assert!(cargo_toml(inherited, "0.0.1", "0.0.2").is_err());

        let lock = "version = 4\n\n[[package]]\nname = \"a\"\nversion = \"0.0.1\"\nsource = \"registry\"\n\n\
                    [[package]]\nname = \"a\"\nversion = \"0.0.1\"\ndependencies = [\n \"b\",\n]\n\n\
                    [[package]]\nname = \"b\"\nversion = \"0.0.1\"\n";
        let changed = cargo_lock(lock, "a", "0.0.1", "0.0.2").unwrap();
        assert_eq!(changed.matches("0.0.2").count(), 1);
        assert!(changed.contains("name = \"a\"\nversion = \"0.0.2\"\ndependencies"));
        assert!(cargo_lock(lock, "c", "0.0.1", "0.0.2").is_err());
    }

    #[test]
    fn the_workflow_calls_the_shared_build_by_a_full_commit() {
        let top = workflow("com.example.a", "").unwrap();
        let (_, commit) = BUILDER.split_once('@').unwrap();
        assert!(commit.len() == 40 && commit.bytes().all(|b| b.is_ascii_hexdigit()));
        assert!(
            top.contains(&format!("    uses: {BUILDER}\n\n  release:")),
            "{top}"
        );
        assert!(top.contains("ID: \"com.example.a\"\n"));
        assert!(!top.contains("%%") && !top.contains("project-dir"));
        // Every action is pinned to a full commit too, and no secret is used.
        for line in top.lines().filter(|l| l.contains("uses: ")) {
            let pin = line.split('@').nth(1).unwrap().split(' ').next().unwrap();
            assert_eq!(pin.len(), 40, "{line}");
        }
        assert!(!top.contains("secrets."));
        let nested = workflow("com.example.a", "plugins/a b/").unwrap();
        assert!(nested.contains("    with:\n      project-dir: \"plugins/a b\"\n\n  release:"));
        assert!(workflow("com.example.a", "a${{ x }}").is_err());
    }

    /// The book shows this workflow to people who release without this tool.
    #[test]
    fn the_book_shows_this_workflow() {
        let crate_dir = std::env::var_os("CARGO_MANIFEST_DIR")
            .map(std::path::PathBuf::from)
            .unwrap_or_else(|| env!("CARGO_MANIFEST_DIR").into());
        let Some(page) = crate_dir
            .ancestors()
            .nth(2)
            .map(|root| root.join("docs/sdk/publish/release.md"))
            .filter(|page| page.is_file())
        else {
            return;
        };
        let text = std::fs::read_to_string(page).unwrap().replace("\r\n", "\n");
        let block = text.split("<!-- workflow:").nth(1).unwrap();
        let block = block.split("```yaml\n").nth(1).unwrap();
        assert_eq!(
            block.split("```").next().unwrap(),
            workflow("com.example.clock", "").unwrap(),
            "copy the workflow into docs/sdk/publish/release.md again"
        );
    }
}
