//! Local, author-supplied fields from the Marketplace registry release record.
//! Identity comes from the plugin. No remote, release or review is implied.
//! `publish` completes them to the whole record with `Listing::record`.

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

fn exists(path: &Path) -> Result<bool, String> {
    match unlinked(path) {
        Ok(_) => Ok(true),
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(false),
        Err(e) => Err(format!("cannot inspect {}: {e}", path.display())),
    }
}

pub fn init(project: &crate::project::Project) -> Result<(), String> {
    let workspace = project
        .workspace_root
        .canonicalize()
        .map_err(|e| format!("cannot resolve workspace: {e}"))?;
    let package = project
        .dir
        .canonicalize()
        .map_err(|e| format!("cannot resolve package: {e}"))?;
    if !package.starts_with(workspace) {
        return Err("refusing to create a listing outside the Cargo workspace".into());
    }
    let dir = package.join("marketplace");
    let media = dir.join("media");
    let path = dir.join("listing.json");
    // Check every existing entry before making even a missing directory.
    if exists(&dir)? {
        directory(&dir)?;
        warn_staged_drafts(&dir).map_err(|e| format!("cannot inspect marketplace/: {e}"))?;
    }
    let keep = exists(&path)?;
    if keep {
        read_listing(&path)
            .map_err(|e| format!("{e}; repair the existing draft before retrying"))?;
    }
    if exists(&media)? {
        directory(&media)?;
    }
    for folder in [&dir, &media] {
        if let Err(e) = fs::create_dir(folder)
            && e.kind() != std::io::ErrorKind::AlreadyExists
        {
            return Err(format!("cannot create {}: {e}", folder.display()));
        }
        directory(folder)?;
    }
    if keep {
        println!("Kept existing marketplace/listing.json.");
    } else {
        install_draft(&dir, &path)
            .map_err(|e| format!("cannot create marketplace/listing.json: {e}"))?;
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

#[derive(Deserialize, serde::Serialize)]
#[serde(deny_unknown_fields)]
pub struct Listing {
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

#[derive(Deserialize, serde::Serialize)]
#[serde(deny_unknown_fields)]
struct Range {
    min: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    below: Option<String>,
}

#[derive(Deserialize, serde::Serialize)]
#[serde(deny_unknown_fields)]
struct Access {
    what: String,
    why: String,
}

#[derive(Deserialize, serde::Serialize)]
#[serde(deny_unknown_fields)]
struct Package {
    #[serde(deserialize_with = "targets")]
    targets: Vec<Target>,
}

#[derive(Deserialize, serde::Serialize)]
#[serde(deny_unknown_fields)]
struct Target {
    target: String,
    #[serde(
        default,
        deserialize_with = "sessions",
        skip_serializing_if = "Vec::is_empty"
    )]
    sessions: Vec<String>,
}

#[derive(Deserialize, serde::Serialize)]
#[serde(deny_unknown_fields)]
struct Media {
    icon: Image,
    #[serde(
        default,
        deserialize_with = "screenshots",
        skip_serializing_if = "Vec::is_empty"
    )]
    screenshots: Vec<Image>,
    #[serde(skip_serializing_if = "Option::is_none")]
    banner: Option<Image>,
}

#[derive(Deserialize, serde::Serialize)]
#[serde(deny_unknown_fields)]
struct Image {
    file: String,
    redistributable: bool,
}

pub fn read_file(path: &Path, max: u64) -> Result<Vec<u8>, String> {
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

const STAGE_PREFIX: &str = ".deckly-listing-";
const STAGE_SUFFIX: &str = ".tmp";
const STAGE_CHARS: usize = 12;

fn warn_staged_drafts(dir: &Path) -> std::io::Result<()> {
    for entry in fs::read_dir(dir)? {
        let entry = entry?;
        let name = entry.file_name();
        let Some(name) = name.to_str() else { continue };
        if let Some(id) = name
            .strip_prefix(STAGE_PREFIX)
            .and_then(|s| s.strip_suffix(STAGE_SUFFIX))
            && id.len() == STAGE_CHARS
            && id.bytes().all(|b| b.is_ascii_alphanumeric())
            && entry.file_type().is_ok_and(|t| t.is_file())
        {
            eprintln!(
                "warning: temporary draft marketplace/{name} can be deleted when no marketplace init is running"
            );
        }
    }
    Ok(())
}

fn install_draft(dir: &Path, path: &Path) -> std::io::Result<()> {
    let mut staged = tempfile::Builder::new()
        .prefix(STAGE_PREFIX)
        .suffix(STAGE_SUFFIX)
        .rand_bytes(STAGE_CHARS)
        .tempfile_in(dir)?;
    staged.write_all(DRAFT.as_bytes())?;
    staged.as_file().sync_all()?;
    staged.persist_noclobber(path)?;
    Ok(())
}

pub const RECORD_LIMIT: u64 = 256 * 1024;

fn read_listing(path: &Path) -> Result<Listing, String> {
    let bytes =
        read_file(path, RECORD_LIMIT).map_err(|e| format!("marketplace/listing.json: {e}"))?;
    serde_json::from_slice(&bytes).map_err(|e| {
        let message: String = e
            .to_string()
            .chars()
            .take(300)
            .flat_map(char::escape_default)
            .collect();
        format!("marketplace/listing.json: {message}")
    })
}

pub fn validate(project: &Path, manifest: &Manifest) -> Result<(), String> {
    println!(
        "Not checked (requires a published release): publisher identity, v<version> tag, source revision, package hashes, sizes, target coverage and final release record size."
    );
    check(project, manifest)?;
    println!("Local Marketplace checks passed.");
    Ok(())
}

/// Reads and checks the listing in the folder of a project. Problems are
/// printed.
pub fn check(project: &Path, manifest: &Manifest) -> Result<Listing, String> {
    let dir = project.join("marketplace");
    let listing = directory(&dir)
        .and_then(|()| read_listing(&dir.join("listing.json")))
        .map_err(|e| format!("error: {e}; run `deckly-cli marketplace init` for a new listing"))?;
    let mut report = Report::default();
    report.metadata(&listing, manifest);
    report.targets(&listing.packages);
    report.media(&dir.join("media"), &listing.media);
    report.record_size(&listing, manifest)?;
    if listing.description.trim().is_empty() {
        eprintln!("warning: consider adding a description");
    }
    if report.errors > 0 {
        return Err(format!("fix {} local Marketplace error(s)", report.errors));
    }
    Ok(listing)
}

/// One image of a listing, as the registry records it.
pub struct Picture {
    /// Its name in the registry.
    pub file: String,
    pub bytes: Vec<u8>,
    pub sha256: String,
    pub width: u32,
    pub height: u32,
}

/// What a finished release adds to a listing.
pub struct Facts<'a> {
    pub manifest: &'a Manifest,
    pub repository: &'a str,
    pub revision: &'a str,
    /// The package's address, size and SHA-256.
    pub url: &'a str,
    pub bytes: u64,
    pub sha256: &'a str,
}

/// The lowercase SHA-256 of `bytes`.
pub fn sha256(bytes: &[u8]) -> String {
    use sha2::{Digest, Sha256};
    let hash = Sha256::digest(bytes);
    hash.iter().map(|b| format!("{b:02x}")).collect()
}

impl Listing {
    fn images(&self) -> impl Iterator<Item = &Image> {
        let media = &self.media;
        std::iter::once(&media.icon)
            .chain(&media.screenshots)
            .chain(&media.banner)
    }

    /// Every target, of all packages.
    pub fn targets(&self) -> BTreeSet<&str> {
        let targets = self.packages.iter().flat_map(|p| &p.targets);
        targets.map(|t| t.target.as_str()).collect()
    }

    /// The images of a listing that passed `check`: the icon, the
    /// screenshots, the banner.
    pub fn pictures(&self, project: &Path) -> Result<Vec<Picture>, String> {
        let dir = project.join("marketplace").join("media");
        self.images()
            .map(|image| {
                let bytes = read_file(&dir.join(&image.file), 5_000_000)?;
                let (width, height) = check_png(&bytes)?;
                Ok(Picture {
                    file: image.file.clone(),
                    sha256: sha256(&bytes),
                    bytes,
                    width,
                    height,
                })
            })
            .collect()
    }

    /// The registry's release record, as its file. `pictures` are those of
    /// this listing, maybe with other names.
    pub fn record(&self, facts: &Facts, pictures: &[Picture]) -> Result<String, String> {
        #[derive(serde::Serialize)]
        struct Record<'a> {
            id: &'a str,
            version: &'a str,
            review: &'a str,
            name: &'a str,
            summary: &'a str,
            description: &'a str,
            license: &'a str,
            categories: &'a [String],
            tags: &'a [String],
            actions: Vec<Action<'a>>,
            deckly: &'a Range,
            protocol: u32,
            source: Source<'a>,
            packages: [Released<'a>; 1],
            changelog: &'a str,
            access: &'a [Access],
            paid_services: &'a [String],
            support_url: &'a str,
            media: Pictures<'a>,
        }
        #[derive(serde::Serialize)]
        struct Action<'a> {
            id: &'a str,
            name: &'a str,
        }
        #[derive(serde::Serialize)]
        struct Source<'a> {
            repository: &'a str,
            revision: &'a str,
        }
        #[derive(serde::Serialize)]
        struct Released<'a> {
            url: &'a str,
            bytes: u64,
            sha256: &'a str,
            targets: Vec<&'a Target>,
        }
        #[derive(serde::Serialize)]
        struct Pictures<'a> {
            icon: Recorded<'a>,
            screenshots: Vec<Recorded<'a>>,
            #[serde(skip_serializing_if = "Option::is_none")]
            banner: Option<Recorded<'a>>,
        }
        #[derive(serde::Serialize)]
        struct Recorded<'a> {
            file: &'a str,
            sha256: &'a str,
            bytes: usize,
            width: u32,
            height: u32,
            redistributable: bool,
        }

        let mut images = self.images().zip(pictures).map(|(image, p)| Recorded {
            file: &p.file,
            sha256: &p.sha256,
            bytes: p.bytes.len(),
            width: p.width,
            height: p.height,
            redistributable: image.redistributable,
        });
        let media = Pictures {
            icon: images.next().ok_or("the listing has no icon")?,
            screenshots: images.by_ref().take(self.media.screenshots.len()).collect(),
            banner: images.next(),
        };
        let m = facts.manifest;
        let record = Record {
            id: &m.id,
            version: &m.version,
            review: "pending",
            name: &m.name,
            summary: &self.summary,
            description: &self.description,
            license: &m.license,
            categories: &self.categories,
            tags: &self.tags,
            actions: m
                .actions
                .iter()
                .map(|a| Action {
                    id: &a.id,
                    name: &a.name,
                })
                .collect(),
            deckly: &self.deckly,
            protocol: m.protocol,
            source: Source {
                repository: facts.repository,
                revision: facts.revision,
            },
            // The shared build joins all systems into one file, however the
            // listing groups them.
            packages: [Released {
                url: facts.url,
                bytes: facts.bytes,
                sha256: facts.sha256,
                targets: self.packages.iter().flat_map(|p| &p.targets).collect(),
            }],
            changelog: &self.changelog,
            access: &self.access,
            paid_services: &self.paid_services,
            support_url: &self.support_url,
            media,
        };
        let text = serde_json::to_string_pretty(&record).map_err(|e| e.to_string())? + "\n";
        if text.len() as u64 > RECORD_LIMIT {
            return Err(format!(
                "the release record is {} bytes, and the Marketplace takes at most \
                 {RECORD_LIMIT}; shorten the listing's texts and release a new version",
                text.len()
            ));
        }
        Ok(text)
    }
}

/// The same rule as the registry's `license` check, so that an author hears
/// of it before the release and not after it.
fn open_license(license: &str) -> Result<(), String> {
    let help = "correct `license` in Cargo.toml, for example to \"MIT\"";
    let parsed = spdx::Expression::parse(license).map_err(|e| {
        format!(
            "{license:?} is not an SPDX license expression: {}; {help}",
            e.reason
        )
    })?;
    let open = parsed.evaluate(|part| {
        let id = part.license.id();
        id.is_some_and(|id| id.is_osi_approved() || id.is_fsf_free_libre())
    });
    if open {
        Ok(())
    } else {
        Err(format!(
            "{license:?} is not an open license of the OSI or FSF lists; {help}"
        ))
    }
}

#[derive(Default)]
struct Report {
    errors: usize,
    image_fields: usize,
}

impl Report {
    // Compact JSON is a lower bound. Ignore draft whitespace and count only
    // registry fields (not the whole SDK manifest). Source and package
    // details, review state and formatting still need a final size check.
    fn record_size(&mut self, listing: &Listing, manifest: &Manifest) -> Result<(), String> {
        use serde_json::json;
        let actions: Vec<_> = manifest
            .actions
            .iter()
            .map(|a| json!({"id":a.id,"name":a.name}))
            .collect();
        let identity = json!({
            "id":manifest.id,"version":manifest.version,"name":manifest.name,
            "license":manifest.license,"protocol":manifest.protocol,"actions":actions
        });
        let draft = serde_json::to_vec(listing).map_err(|e| format!("cannot size listing: {e}"))?;
        // Joining two nonempty objects replaces '}{' with ','.
        let bytes = draft.len() + identity.to_string().len() - 1 + self.image_fields;
        if bytes as u64 > RECORD_LIMIT {
            self.error(&format!("release record needs at least {bytes} bytes; shorten it to fit {RECORD_LIMIT} bytes"));
        }
        Ok(())
    }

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
        if media.screenshots.is_empty() {
            self.error("screenshots: add at least one picture of the plugin's keys; `deckly-cli screenshot` makes it");
        }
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
        let stem = name
            .split('.')
            .next()
            .unwrap_or_default()
            .to_ascii_uppercase();
        if matches!(stem.as_str(), "CON" | "PRN" | "AUX" | "NUL")
            || matches!(
                stem.as_bytes(),
                [b'C', b'O', b'M', b'1'..=b'9'] | [b'L', b'P', b'T', b'1'..=b'9']
            )
        {
            self.error(&format!("{role}: {name} is reserved on Windows"));
            return;
        }
        // Opening the path alone can silently accept a different case.
        let exact = fs::read_dir(dir).is_ok_and(|mut entries| {
            entries.any(|entry| entry.is_ok_and(|e| e.file_name() == name.as_str()))
        });
        if !exact {
            self.error(&format!(
                "{role}: cannot find media/{name}; check exact spelling and case"
            ));
            return;
        }
        let result = read_file(&dir.join(name), max).and_then(|bytes| {
            let (width, height) = check_png(&bytes)?;
            // Digest contents are not needed to count its fixed-width field.
            let fields = serde_json::json!({
                "width":width, "height":height, "bytes":bytes.len(), "sha256":"0".repeat(64)
            });
            self.image_fields += fields.to_string().len() - 1;
            Ok(())
        });
        if let Err(e) = result {
            self.error(&format!("{role} media/{name}: {e}"));
        }
    }

    fn targets(&mut self, packages: &[Package]) {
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
    }

    fn metadata(&mut self, l: &Listing, m: &Manifest) {
        self.line("summary", &l.summary, 200);
        self.line("manifest name", &m.name, 200);
        self.line("manifest author", &m.author, 200);
        self.line("manifest license", &m.license, 200);
        if let Err(e) = open_license(&m.license) {
            self.error(&format!("manifest license: {e}"));
        }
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
            || !url.starts_with("https://")
            || url.starts_with("https:///")
            || url.contains('\\')
            || !url::Url::parse(url).is_ok_and(|parsed| parsed.has_host())
        {
            self.error("support_url: supply an HTTPS address with a host (at most 2048 bytes)");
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
fn check_png(bytes: &[u8]) -> Result<(u32, u32), String> {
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
    let dimensions = (header.width, header.height);
    let mut reader = decoder.read_info().map_err(invalid)?;
    if reader.info().animation_control.is_some() {
        return Err("use a static PNG".into());
    }
    // Identity decoding preserves packed sample widths, even for Adam7
    // passes. Each scanline also carries one filter byte.
    let mut expected = 0;
    while let Some(row) = reader.next_row().map_err(invalid)? {
        expected += 1 + row.data().len() as u64;
    }
    reader.finish().map_err(invalid)?;
    check_stream(bytes, expected).ok_or("invalid PNG image stream")?;
    Ok(dimensions)
}

// The PNG reader can stop at the last requested row without validating the
// zlib trailer or noticing extra pixels. Recheck just the IDAT stream, with
// at most one more copy of the bounded compressed file and a fixed scratch
// buffer. Stop on the first output block beyond the image.
fn check_stream(bytes: &[u8], expected: u64) -> Option<()> {
    use flate2::{Decompress, FlushDecompress, Status};
    let mut chunks = bytes.get(8..)?;
    let mut data = Vec::new();
    let mut last_idat = 0;
    loop {
        let (len, rest) = chunks.split_first_chunk::<4>()?;
        let (kind, rest) = rest.split_first_chunk::<4>()?;
        let (body, rest) = rest.split_at_checked(u32::from_be_bytes(*len) as usize)?;
        chunks = rest.get(4..)?; // CRC already checked by the PNG reader
        if kind == b"IEND" {
            if !chunks.is_empty() || !body.is_empty() {
                return None;
            }
            break;
        }
        if kind == b"IDAT" {
            last_idat = data.len() as u64;
            data.extend_from_slice(body);
        }
    }
    let mut stream = Decompress::new(true);
    let mut scratch = [0; 8192];
    loop {
        let before = (stream.total_in(), stream.total_out());
        let remaining = data.get(stream.total_in() as usize..)?;
        let status = stream
            .decompress(remaining, &mut scratch, FlushDecompress::None)
            .ok()?;
        if status == Status::StreamEnd {
            // PNG 3 §11.2.3 permits unused bytes at the end of the final IDAT.
            return (stream.total_in() >= last_idat && stream.total_out() == expected)
                .then_some(());
        }
        if stream.total_out() > expected || before == (stream.total_in(), stream.total_out()) {
            return None;
        }
    }
}

#[cfg(test)]
mod license_tests {
    use super::open_license;

    #[test]
    fn only_open_licenses_pass_as_in_the_registry() {
        for good in ["MIT", "MIT OR Apache-2.0", "GPL-3.0-or-later", "MPL-2.0"] {
            assert_eq!(open_license(good), Ok(()), "{good}");
        }
        for (bad, why) in [
            ("Proprietary-Foo", "not an SPDX"),
            ("MIT/Apache", "not an SPDX"),
            ("", "not an SPDX"),
            ("LicenseRef-Mine", "not an open license"),
            ("CC-BY-NC-4.0", "not an open license"),
            ("MIT AND CC-BY-NC-4.0", "not an open license"),
        ] {
            let e = open_license(bad).unwrap_err();
            assert!(e.contains(why) && e.contains("Cargo.toml"), "{bad}: {e}");
        }
    }
}
