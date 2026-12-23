//! Local, author-supplied fields from the Marketplace registry release record.
//! Identity comes from the plugin. No remote, release or review is implied.

use deckly_plugin_protocol::Manifest;
use semver::Version;
use serde::Deserialize;
use std::collections::BTreeSet;
use std::fs;
use std::io::{Read, Write};
use std::path::Path;

const DRAFT: &str = r#"{
  "summary": "",
  "description": "",
  "categories": [],
  "tags": [],
  "deckly": { "min": "" },
  "packages": [{ "targets": [] }],
  "changelog": "",
  "access": [],
  "paid_services": [],
  "support_url": "",
  "media": {
    "icon": { "file": "icon.png", "redistributable": false },
    "screenshots": []
  }
}
"#;

// As in the registry, check a fixed checkout. On Windows also reject
// junctions, which can redirect a directory without being a symlink.
fn unlinked(path: &Path) -> std::io::Result<fs::Metadata> {
    let metadata = fs::symlink_metadata(path)?;
    #[cfg(windows)]
    {
        use std::os::windows::fs::MetadataExt;
        const FILE_ATTRIBUTE_REPARSE_POINT: u32 = 0x400;
        if metadata.file_attributes() & FILE_ATTRIBUTE_REPARSE_POINT != 0 {
            return Err(std::io::Error::other(
                "expected a regular file or directory, not a link",
            ));
        }
    }
    Ok(metadata)
}

fn directory(path: &Path) -> Result<(), String> {
    if unlinked(path).is_ok_and(|m| m.is_dir()) {
        Ok(())
    } else {
        Err(format!(
            "{} must be a real directory, not a link",
            path.display()
        ))
    }
}

pub fn init(project: &Path) -> Result<(), String> {
    let dir = project.join("marketplace");
    for path in [&dir, &dir.join("media")] {
        if let Err(e) = fs::create_dir(path)
            && e.kind() != std::io::ErrorKind::AlreadyExists
        {
            return Err(format!("cannot create {}: {e}", path.display()));
        }
        directory(path)?;
    }
    let path = dir.join("listing.json");
    match fs::File::create_new(&path) {
        Ok(mut f) => f
            .write_all(DRAFT.as_bytes())
            .map_err(|e| format!("cannot write marketplace/listing.json: {e}"))?,
        Err(e)
            if unlinked(&path).is_ok_and(|m| m.is_file())
                && e.kind() == std::io::ErrorKind::AlreadyExists =>
        {
            println!("Kept existing marketplace/listing.json.")
        }
        Err(e) => return Err(format!("cannot create marketplace/listing.json: {e}")),
    }
    println!(
        "Edit marketplace/listing.json, add PNGs to marketplace/media/, then run `deckly-cli validate --marketplace`."
    );
    Ok(())
}

macro_rules! bounded {
    ($field:ident, $max:literal) => {
        fn $field<'de, T: Deserialize<'de>, D: serde::Deserializer<'de>>(
            d: D,
        ) -> Result<Vec<T>, D::Error> {
            list(d, stringify!($field), $max)
        }
    };
}

bounded!(categories, 3);
bounded!(tags, 10);
bounded!(packages, 16);
bounded!(access, 32);
bounded!(paid_services, 16);
bounded!(targets, 32);
bounded!(sessions, 2);
bounded!(screenshots, 5);

// Stop parsing at the registry's list limits, before allocating for a
// hostile array of tiny items. The whole record is also bounded.
fn list<'de, T: Deserialize<'de>, D: serde::Deserializer<'de>>(
    d: D,
    field: &'static str,
    max: usize,
) -> Result<Vec<T>, D::Error> {
    struct Items<T> {
        field: &'static str,
        max: usize,
        item: std::marker::PhantomData<T>,
    }
    impl<'de, T: Deserialize<'de>> serde::de::Visitor<'de> for Items<T> {
        type Value = Vec<T>;
        fn expecting(&self, f: &mut std::fmt::Formatter) -> std::fmt::Result {
            write!(f, "at most {} {}", self.max, self.field)
        }
        fn visit_seq<A: serde::de::SeqAccess<'de>>(self, mut seq: A) -> Result<Vec<T>, A::Error> {
            let mut items = Vec::new();
            while let Some(item) = seq.next_element()? {
                if items.len() == self.max {
                    return Err(serde::de::Error::invalid_length(self.max + 1, &self));
                }
                items.push(item);
            }
            Ok(items)
        }
    }
    d.deserialize_seq(Items::<T> {
        field,
        max,
        item: std::marker::PhantomData,
    })
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Listing {
    summary: String,
    description: String,
    #[serde(deserialize_with = "categories")]
    categories: Vec<String>,
    #[serde(deserialize_with = "tags")]
    tags: Vec<String>,
    deckly: Range,
    #[serde(deserialize_with = "packages")]
    packages: Vec<Package>,
    changelog: String,
    #[serde(deserialize_with = "access")]
    access: Vec<Access>,
    #[serde(deserialize_with = "paid_services")]
    paid_services: Vec<String>,
    support_url: String,
    media: Media,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Range {
    min: String,
    below: Option<String>,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Access {
    what: String,
    why: String,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Package {
    #[serde(deserialize_with = "targets")]
    targets: Vec<Target>,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Target {
    target: String,
    #[serde(default, deserialize_with = "sessions")]
    sessions: Vec<String>,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Media {
    icon: Image,
    #[serde(default, deserialize_with = "screenshots")]
    screenshots: Vec<Image>,
    banner: Option<Image>,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Image {
    file: String,
    redistributable: bool,
}

fn read_file(path: &Path, max: u64) -> Result<Vec<u8>, String> {
    let metadata = unlinked(path).map_err(|e| e.to_string())?;
    if !metadata.is_file() {
        return Err("expected a regular file, not a link".into());
    }
    let mut bytes = Vec::new();
    fs::File::open(path)
        .and_then(|f| f.take(max + 1).read_to_end(&mut bytes))
        .map_err(|e| e.to_string())?;
    if bytes.len() as u64 > max {
        return Err(format!("file exceeds {max} bytes"));
    }
    Ok(bytes)
}

pub fn validate(project: &Path, manifest: &Manifest) -> Result<(), String> {
    println!(
        "Not checked (requires a published release): publisher identity, v<version> tag, source revision, package hashes, sizes and target coverage."
    );
    let dir = project.join("marketplace");
    let bytes = directory(&dir)
        .and_then(|()| read_file(&dir.join("listing.json"), 256 * 1024))
        .map_err(|e| format!(
            "error: marketplace/listing.json: {e}; run `deckly-cli marketplace init` for a new listing"
        ))?;
    let listing: Listing = serde_json::from_slice(&bytes).map_err(|e| {
        let message: String = e
            .to_string()
            .chars()
            .take(300)
            .flat_map(char::escape_default)
            .collect();
        format!("error: marketplace/listing.json: {message}")
    })?;
    let mut report = Report::default();
    report.metadata(&listing, manifest);
    report.targets(&listing.packages, manifest);
    report.media(&dir.join("media"), &listing.media);
    if listing.media.screenshots.is_empty() {
        eprintln!("warning: consider adding screenshots to show how the plugin works");
    }
    if listing.description.trim().is_empty() {
        eprintln!("warning: consider adding a description");
    }
    if report.errors > 0 {
        return Err(format!("fix {} local Marketplace error(s)", report.errors));
    }
    println!("Local Marketplace checks passed.");
    Ok(())
}

#[derive(Default)]
struct Report {
    errors: usize,
}

impl Report {
    fn error(&mut self, message: &str) {
        if self.errors < 100 {
            eprintln!("error: {message}");
        }
        self.errors += 1;
    }

    fn line(&mut self, field: &str, value: &str, max: usize) {
        if value.trim().is_empty()
            || value.contains(char::is_control)
            || value.chars().count() > max
        {
            self.error(&format!(
                "{field}: provide one nonempty line of at most {max} characters without controls"
            ));
        }
    }

    fn media(&mut self, dir: &Path, media: &Media) {
        if let Err(e) = directory(dir) {
            self.error(&e);
            return;
        }
        self.image(dir, "icon", &media.icon, 512_000);
        for image in &media.screenshots {
            self.image(dir, "screenshot", image, 3_000_000);
        }
        if let Some(banner) = &media.banner {
            self.image(dir, "banner", banner, 5_000_000);
        }
    }

    fn image(&mut self, dir: &Path, role: &str, image: &Image, max: u64) {
        if !image.redistributable {
            self.error(&format!("{role}: approval requires redistributable: true; confirm permission or replace the image"));
        }
        let name = &image.file;
        if name.len() > 128
            || !name.ends_with(".png")
            || name.starts_with('.')
            || !name
                .bytes()
                .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'.' | b'-' | b'_'))
        {
            self.error(&format!(
                "{role}: use a plain PNG name ending in .png in marketplace/media/"
            ));
            return;
        }
        if let Err(e) = read_file(&dir.join(name), max).and_then(|bytes| check_png(&bytes)) {
            self.error(&format!("{role} media/{name}: {e}"));
        }
    }

    fn targets(&mut self, packages: &[Package], manifest: &Manifest) {
        if packages.is_empty() || packages.iter().any(|p| p.targets.is_empty()) {
            self.error("packages: declare targets for each package");
        }
        // Registry allowlist, narrower than the catalog client's OS detection.
        const TARGETS: [&str; 10] = [
            "aarch64-apple-darwin",
            "aarch64-pc-windows-gnullvm",
            "aarch64-pc-windows-msvc",
            "aarch64-unknown-linux-gnu",
            "aarch64-unknown-linux-musl",
            "x86_64-apple-darwin",
            "x86_64-pc-windows-gnu",
            "x86_64-pc-windows-msvc",
            "x86_64-unknown-linux-gnu",
            "x86_64-unknown-linux-musl",
        ];
        let mut seen = BTreeSet::new();
        for (i, t) in packages.iter().flat_map(|p| &p.targets).enumerate() {
            if i >= 32 {
                self.error("packages: at most 32 targets in total");
                break;
            }
            let field = format!("target {}", i + 1);
            if !TARGETS.contains(&t.target.as_str()) {
                self.error(&format!("{field}: unknown target"));
                continue;
            }
            if !seen.insert(&t.target) {
                self.error(&format!("{field}: duplicate target"));
            }
            let linux = t.target.contains("-linux-");
            if linux && t.sessions.is_empty() {
                self.error(&format!("{field}: Linux requires sessions"));
            }
            if !linux && !t.sessions.is_empty() {
                self.error(&format!("{field}: only Linux accepts sessions"));
            }
            if t.sessions
                .iter()
                .any(|s| !matches!(s.as_str(), "x11" | "wayland"))
            {
                self.error(&format!("{field}: use x11 or wayland"));
            }
            if matches!(t.sessions.as_slice(), [a, b] if a == b) {
                self.error(&format!("{field}: duplicate session"));
            }
        }

        // A local build usually contains one program. Other declared targets
        // can only be verified against the published archives.
        for target in manifest.programs.keys() {
            if !TARGETS.contains(&target.as_str()) {
                self.error("manifest target is not accepted by the registry");
            } else if !seen.contains(target) {
                self.error(&format!("packages: missing manifest target {target}"));
            }
        }
    }

    fn metadata(&mut self, l: &Listing, m: &Manifest) {
        self.line("summary", &l.summary, 200);
        self.line("manifest name", &m.name, 200);
        self.line("manifest author", &m.author, 200);
        self.line("manifest license", &m.license, 200);
        if m.id.ends_with('.') || m.actions.iter().any(|a| a.id.ends_with('.')) {
            self.error("manifest: plugin and action IDs cannot end with a dot");
        }
        if m.actions.is_empty() {
            self.error("manifest: declare at least one action");
        }
        for a in &m.actions {
            self.line("action name", &a.name, 200);
        }
        if m.protocol == 0 {
            self.error("manifest: protocol must be positive");
        }
        if stable(&m.version).is_none() {
            self.error("manifest version must be stable (x.y.z)");
        }
        let min = stable(&l.deckly.min);
        if min.is_none() {
            self.error("deckly.min must be stable (x.y.z)");
        }
        if let Some(below) = &l.deckly.below
            && stable(below).is_none_or(|v| min.is_some_and(|min| v <= min))
        {
            self.error("deckly.below must be stable and above deckly.min");
        }
        for (field, text) in [("description", &l.description), ("changelog", &l.changelog)] {
            if text.chars().count() > 5000
                || text.contains(|c: char| c.is_control() && !matches!(c, '\n' | '\t'))
            {
                self.error(&format!(
                    "{field}: at most 5000 characters; only tab and newline controls allowed"
                ));
            }
        }
        if l.categories.is_empty() {
            self.error("categories: provide at least one category");
        }
        for (field, items) in [("categories", &l.categories), ("tags", &l.tags)] {
            let mut seen = BTreeSet::new();
            for item in items {
                self.line(field, item, 200);
                if !seen.insert(item) {
                    self.error(&format!("{field}: duplicate entry"));
                }
            }
        }
        for service in &l.paid_services {
            self.line("paid_services", service, 200);
        }
        for a in &l.access {
            self.line("access.what", &a.what, 500);
            self.line("access.why", &a.why, 500);
        }
        let url = &l.support_url;
        if url.len() > 2048
            || !url.bytes().all(|b| b.is_ascii_graphic())
            || !url
                .strip_prefix("https://")
                .is_some_and(|s| !s.is_empty() && !s.starts_with('/'))
        {
            self.error("support_url: supply an HTTPS address (at most 2048 bytes)");
        }
    }
}

fn stable(s: &str) -> Option<Version> {
    Version::parse(s)
        .ok()
        .filter(|v| v.pre.is_empty() && v.build.is_empty())
}

// Check dimensions before the decoder sizes its buffers. Decode rows rather
// than allocating a full frame; skip embedded text and colour profiles.
fn check_png(bytes: &[u8]) -> Result<(), String> {
    let mut decoder = png::Decoder::new_with_limits(
        std::io::Cursor::new(bytes),
        png::Limits {
            bytes: 8 * 1024 * 1024,
        },
    );
    decoder.set_ignore_text_chunk(true);
    decoder.set_ignore_iccp_chunk(true);
    let invalid = |_: png::DecodingError| "invalid PNG".to_string();
    let header = decoder.read_header_info().map_err(invalid)?;
    if !(1..=4096).contains(&header.width) || !(1..=4096).contains(&header.height) {
        return Err("PNG sides must be 1 to 4096 pixels".into());
    }
    let mut reader = decoder.read_info().map_err(invalid)?;
    if reader.info().animation_control.is_some() {
        return Err("use a static PNG".into());
    }
    while reader.next_row().map_err(invalid)?.is_some() {}
    reader.finish().map_err(invalid)
}
