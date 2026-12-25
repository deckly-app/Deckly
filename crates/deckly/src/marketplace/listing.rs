//! What the Marketplace window lists: which release of each plugin to show,
//! why one does not work here, and the local search. No I/O.

use deckly_catalog::{
    Badge, Catalog, Host, Image, Listing, Offer, Package, Release, Revocations, Session, Withheld,
};
use semver::Version;
use std::borrow::Cow;
use std::collections::{BTreeMap, HashSet};
use std::sync::Arc;

/// This computer and this Deckly.
pub fn this_host() -> Host {
    Host {
        target: deckly_plugin_host::proto::current_target(),
        session: match deckly_plugin_host::session() {
            "wayland" => Some(Session::Wayland),
            "x11" => Some(Session::X11),
            // Build servers have no desktop, and what the window's tests
            // see must not depend on that.
            _ if cfg!(all(test, target_os = "linux")) => Some(Session::X11),
            _ => None,
        },
        deckly: Version::parse(env!("CARGO_PKG_VERSION")).unwrap_or(Version::new(0, 0, 0)),
        protocol: deckly_plugin_host::proto::PROTOCOL,
    }
}

/// One plugin as the window shows it, at the release that works here or, if
/// none does, at its newest. The texts are ready to draw.
#[derive(Debug)]
pub struct Listed {
    pub id: String,
    pub name: String,
    pub publisher: String,
    pub publisher_id: String,
    pub badge: Badge,
    pub summary: String,
    pub license: String,
    pub categories: Vec<String>,
    /// Name and ID.
    pub actions: Vec<(String, String)>,
    pub version: String,
    pub systems: Vec<String>,
    /// Size of the package for this computer.
    pub download: Option<u64>,
    /// Why no release works here. Empty: this one does.
    pub reasons: Vec<Reason>,
    /// Why the maintainers let nobody install or update it for now.
    pub suspended: Option<String>,
    /// Why it is offered only to those who have it already.
    pub unlisted: Option<String>,
    /// Why the maintainers advise against it, and the ID of a plugin to use
    /// instead.
    pub deprecated: Option<(String, Option<String>)>,
    /// A newer release than the one shown, and why it does not work here.
    pub newer: Option<(String, Vec<Reason>)>,
    pub icon: Image,
    pub repository: String,
    pub revision: String,
    listing: Listing,
    release: Release,
    package: Package,
    name_key: String,
    category_keys: Vec<String>,
    /// Everything the search looks at, lowercase, one text per line.
    texts: String,
}

impl Listed {
    fn new(listing: &Listing, host: &Host) -> Option<Self> {
        let offer = listing.offer(host);
        let newest = listing.releases.iter().max_by_key(|r| &r.version)?;
        let release = offer.as_ref().map_or(newest, |o| o.release);
        // A release always has a package; without one it cannot be shown.
        let package = offer.as_ref().map(|o| o.package);
        let package = package.or_else(|| release.packages.first())?;
        let why = |release: &Release| {
            let mut why = reasons(release, host);
            if why.is_empty() {
                why.push(Reason::Unknown);
            }
            why
        };
        let texts = [
            &listing.id,
            &listing.publisher.name,
            &release.name,
            &release.summary,
        ]
        .into_iter()
        .chain(&release.categories)
        .chain(&release.tags)
        .chain(release.actions.iter().map(|a| &a.name))
        .map(|t| t.to_lowercase())
        .collect::<Vec<_>>()
        .join("\n");
        let or_id = |text: String| match text.trim() {
            "" => listing.id.clone(),
            _ => text,
        };
        Some(Self {
            id: listing.id.clone(),
            name: or_id(clean(&release.name)),
            publisher: clean(&listing.publisher.name),
            publisher_id: listing.publisher.id.clone(),
            badge: listing.badge,
            summary: clean(&release.summary),
            license: clean(&release.license),
            categories: release.categories.iter().map(|c| capital(c)).collect(),
            actions: release
                .actions
                .iter()
                .map(|a| (clean(&a.name), a.id.clone()))
                .collect(),
            version: release.version.to_string(),
            systems: systems(release),
            download: offer.as_ref().map(|o| o.package.bytes),
            reasons: match offer {
                Some(_) => Vec::new(),
                None => why(release),
            },
            suspended: None,
            unlisted: None,
            deprecated: listing
                .deprecated
                .as_ref()
                .map(|d| (clean(&d.reason), d.replacement.clone())),
            newer: (newest.version > release.version)
                .then(|| (newest.version.to_string(), why(newest))),
            icon: release.icon.clone(),
            repository: release.source.repository.clone(),
            revision: release.source.revision.clone(),
            package: package.clone(),
            name_key: release.name.to_lowercase(),
            category_keys: release
                .categories
                .iter()
                .map(|c| c.to_lowercase())
                .collect(),
            texts,
            release: release.clone(),
            listing: Listing {
                releases: Vec::new(),
                ..listing.clone()
            },
        })
    }

    pub fn works_here(&self) -> bool {
        self.reasons.is_empty()
    }

    /// Whether it can be put in the place of an earlier version.
    pub fn available(&self) -> bool {
        self.works_here() && self.suspended.is_none()
    }

    /// Whether it can be installed anew.
    pub fn installable(&self) -> bool {
        self.available() && self.unlisted.is_none()
    }

    /// The release for the catalog client, to load its files. It says
    /// nothing about whether the release works here.
    pub fn files(&self) -> Offer<'_> {
        Offer {
            listing: &self.listing,
            release: &self.release,
            package: &self.package,
        }
    }

    /// Whether agreeing to install one is agreeing to the other: the same
    /// package of the same release, publisher and badge.
    pub fn same_offer(&self, other: &Self) -> bool {
        let (a, b) = (self.files(), other.files());
        self.id == other.id
            && self.badge == other.badge
            && a.listing.publisher == b.listing.publisher
            && a.listing.repository == b.listing.repository
            && a.release == b.release
            && a.package == b.package
    }

    /// The action that makes this a match when its name does not.
    pub fn matching_action(&self, query: &str) -> Option<&str> {
        let words = words(query);
        if words.is_empty() || words.iter().all(|w| self.name_key.contains(w)) {
            return None;
        }
        let found = self.actions.iter().find(|(name, _)| {
            let name = name.to_lowercase();
            words.iter().any(|w| name.contains(w))
        });
        found.map(|(name, _)| name.as_str())
    }
}

fn words(query: &str) -> Vec<String> {
    let query = query.to_lowercase();
    query.split_whitespace().map(String::from).collect()
}

/// Why a release does not work here.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Reason {
    /// The systems it runs on instead.
    System {
        here: String,
        runs_on: Vec<String>,
    },
    Session {
        here: Option<Session>,
        needs: Session,
    },
    DecklyTooOld {
        here: Version,
        min: Version,
    },
    DecklyTooNew {
        here: Version,
        below: Version,
    },
    Protocol {
        here: u32,
        needs: u32,
    },
    /// The catalog's own rules say no for a reason this window cannot name.
    Unknown,
}

impl std::fmt::Display for Reason {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::System { here, runs_on } => {
                write!(f, "It does not run on {here}, only on {}.", list(runs_on))
            }
            Self::Session { here, needs } => {
                write!(f, "On Linux it needs {}, and ", session_name(*needs))?;
                match here {
                    Some(here) => write!(f, "this session is {}.", session_name(*here)),
                    None => write!(f, "Deckly cannot tell which session this is."),
                }
            }
            Self::DecklyTooOld { here, min } => {
                write!(f, "It needs Deckly {min} or newer. This is Deckly {here}.")
            }
            Self::DecklyTooNew { here, below } => write!(
                f,
                "It was made for Deckly versions before {below}. This is Deckly {here}."
            ),
            Self::Protocol { here, needs } => write!(
                f,
                "It needs a newer Deckly: it uses plugin protocol {needs}, and this Deckly \
                 supports up to {here}."
            ),
            Self::Unknown => write!(f, "This release does not work on this computer."),
        }
    }
}

/// All reasons as one paragraph.
pub fn explain(reasons: &[Reason]) -> String {
    let texts: Vec<_> = reasons.iter().map(Reason::to_string).collect();
    texts.join(" ")
}

/// Why `release` does not work on `host`. Whether it does is decided by the
/// catalog crate; this only puts its rules into words.
fn reasons(release: &Release, host: &Host) -> Vec<Reason> {
    let mut out = Vec::new();
    let targets = || release.packages.iter().flat_map(|p| &p.targets);
    let system = arch_and_os(&host.target);
    let target = targets().find(|t| t.target == host.target).or_else(|| {
        targets()
            .filter(|t| system.is_some() && arch_and_os(&t.target) == system)
            .min_by_key(|t| &t.target)
    });
    match target {
        None => out.push(Reason::System {
            here: system_name(&host.target),
            runs_on: systems(release),
        }),
        Some(target) => {
            let fits = target.sessions.is_empty()
                || host.session.is_some_and(|s| target.sessions.contains(&s));
            if let (false, Some(needs)) = (fits, target.sessions.first()) {
                out.push(Reason::Session {
                    here: host.session,
                    needs: *needs,
                });
            }
        }
    }
    let here = || host.deckly.clone();
    if host.deckly < release.deckly.min {
        out.push(Reason::DecklyTooOld {
            here: here(),
            min: release.deckly.min.clone(),
        });
    }
    if let Some(below) = release.deckly.below.as_ref().filter(|b| host.deckly >= **b) {
        out.push(Reason::DecklyTooNew {
            here: here(),
            below: below.clone(),
        });
    }
    if release.protocol > host.protocol {
        out.push(Reason::Protocol {
            here: host.protocol,
            needs: release.protocol,
        });
    }
    out
}

/// The processor and system of a target triple.
fn arch_and_os(target: &str) -> Option<(&str, &str)> {
    let mut parts = target.split('-');
    let arch = parts.next()?;
    let os = parts.find(|p| ["linux", "windows", "darwin"].contains(p))?;
    Some((arch, os))
}

fn system_name(target: &str) -> String {
    let Some((arch, os)) = arch_and_os(target) else {
        return clean(target);
    };
    let arch = match (arch, os) {
        ("x86_64", "darwin") => "Intel",
        ("aarch64", "darwin") => "Apple silicon",
        ("x86_64", _) => "x86-64",
        ("aarch64", _) => "ARM64",
        (other, _) => other,
    };
    let os = match os {
        "linux" => "Linux",
        "windows" => "Windows",
        _ => "macOS",
    };
    format!("{os} ({arch})")
}

fn session_name(session: Session) -> &'static str {
    match session {
        Session::X11 => "X11",
        Session::Wayland => "Wayland",
    }
}

/// The systems a release runs on, by name.
fn systems(release: &Release) -> Vec<String> {
    let mut names: Vec<String> = release
        .packages
        .iter()
        .flat_map(|p| &p.targets)
        .map(|t| match t.sessions.as_slice() {
            [only] => format!("{} with {}", system_name(&t.target), session_name(*only)),
            _ => system_name(&t.target),
        })
        .collect();
    names.sort();
    names.dedup();
    names
}

/// `a, b and c`.
fn list(items: &[String]) -> String {
    match items.split_last() {
        Some((last, [])) => last.clone(),
        Some((last, rest)) => format!("{} and {last}", rest.join(", ")),
        None => "other systems".into(),
    }
}

/// A catalog text without invisible characters that reorder or hide other
/// text, so that a name cannot pose as another one.
pub fn clean(text: &str) -> String {
    let hidden = |c: char| {
        matches!(
            c,
            '\u{00AD}'
                | '\u{061C}'
                | '\u{180E}'
                | '\u{200B}'
                | '\u{200E}'
                | '\u{200F}'
                | '\u{2028}'..='\u{202E}'
                | '\u{2060}'..='\u{206F}'
                | '\u{FEFF}'
                | '\u{FFF9}'..='\u{FFFB}'
                | '\u{E0000}'..='\u{E007F}'
        )
    };
    text.chars().filter(|c| !hidden(*c)).collect()
}

fn capital(text: &str) -> String {
    let text = clean(text);
    let mut chars = text.chars();
    match chars.next() {
        Some(first) => first.to_uppercase().chain(chars).collect(),
        None => String::new(),
    }
}

/// A category that has plugins.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Category {
    /// Lowercase; what a search is limited to.
    pub key: String,
    pub label: String,
    /// Whether it has plugins that work here.
    pub available: bool,
}

/// `catalog` without the releases that are revoked: a stolen signer or a
/// mistake can list both, and those must not even be offered.
fn allowed<'a>(catalog: &'a Catalog, revocations: &Revocations) -> Cow<'a, Catalog> {
    let revoked = revocations.revocations.iter().flat_map(|r| &r.packages);
    let revoked: HashSet<&str> = revoked.map(String::as_str).collect();
    let is_revoked = |release: &Release| {
        let mut packages = release.packages.iter();
        packages.any(|p| revoked.contains(p.sha256.as_str()))
    };
    if !catalog.all().flat_map(|l| &l.releases).any(is_revoked) {
        return Cow::Borrowed(catalog);
    }
    let mut catalog = catalog.clone();
    let withheld = catalog.unlisted.iter_mut().chain(&mut catalog.suspended);
    let withheld = withheld.map(|w| &mut w.listing);
    for listing in catalog.listings.iter_mut().chain(withheld) {
        listing.releases.retain(|r| !is_revoked(r));
    }
    Cow::Owned(catalog)
}

/// The catalog made ready for browsing on one computer.
#[derive(Debug, Default)]
pub struct Index {
    /// By name, then by ID.
    rows: Vec<Arc<Listed>>,
    /// Only for those who have them.
    unlisted: Vec<Arc<Listed>>,
    /// Plugins of which nothing is left, by ID, and why.
    revoked: BTreeMap<String, String>,
    categories: Vec<Category>,
}

/// What a search finds.
#[derive(Debug, Default)]
pub struct Found {
    pub rows: Vec<Arc<Listed>>,
    /// Matching plugins that do not work here, whether or not they are in
    /// `rows`.
    pub unavailable: usize,
}

impl Index {
    pub fn new(catalog: &Catalog, host: &Host) -> Self {
        let withheld = |w: &Withheld| Some((Listed::new(&w.listing, host)?, clean(&w.reason)));
        let suspended = catalog.suspended.iter().filter_map(withheld);
        let suspended = suspended.map(|(row, why)| Listed {
            suspended: Some(why),
            ..row
        });
        let unlisted = catalog.unlisted.iter().filter_map(withheld);
        let unlisted = unlisted.map(|(row, why)| Listed {
            unlisted: Some(why),
            ..row
        });
        let unlisted = unlisted.map(Arc::new).collect();
        let listings = catalog.listings.iter();
        let mut rows: Vec<_> = listings
            .filter_map(|l| Listed::new(l, host))
            .chain(suspended)
            .map(Arc::new)
            .collect();
        rows.sort_by(|a, b| (&a.name_key, &a.id).cmp(&(&b.name_key, &b.id)));
        let mut categories = BTreeMap::<&String, Category>::new();
        for row in &rows {
            for (key, label) in row.category_keys.iter().zip(&row.categories) {
                let category = categories.entry(key).or_insert_with(|| Category {
                    key: key.clone(),
                    label: label.clone(),
                    available: false,
                });
                category.available |= row.works_here();
            }
        }
        let categories = categories.into_values().collect();
        Self {
            rows,
            unlisted,
            revoked: BTreeMap::new(),
            categories,
        }
    }

    /// What a snapshot offers, without the releases that it revokes.
    pub fn of(catalog: &Catalog, revocations: &Revocations, host: &Host) -> Self {
        let mut index = Self::new(&allowed(catalog, revocations), host);
        for revoked in &revocations.revocations {
            if index.get(&revoked.id).is_none() {
                let why = clean(&revoked.reason);
                index.revoked.insert(revoked.id.clone(), why);
            }
        }
        index
    }

    /// Why the plugin was revoked, if it has no other release.
    pub fn revoked(&self, id: &str) -> Option<&str> {
        self.revoked.get(id).map(String::as_str)
    }

    /// Every plugin that [`Index::get`] knows.
    pub fn all(&self) -> impl Iterator<Item = &Arc<Listed>> {
        self.rows.iter().chain(&self.unlisted)
    }

    pub fn is_empty(&self) -> bool {
        self.rows.is_empty()
    }

    /// What copies on this computer can be updated to, as
    /// [`Catalog::update`] finds it. It may be the version they have.
    pub fn updates(&self) -> impl Iterator<Item = &Arc<Listed>> {
        self.all().filter(|r| r.available())
    }

    /// The plugin with this ID, also one that is not shown to everybody.
    pub fn get(&self, id: &str) -> Option<&Arc<Listed>> {
        self.all().find(|r| r.id == id)
    }

    /// The categories to offer. One without anything to show is left out.
    pub fn categories(&self, unavailable: bool) -> impl Iterator<Item = &Category> {
        let shown = move |c: &&Category| unavailable || c.available;
        self.categories.iter().filter(shown)
    }

    /// The plugins whose texts contain every word of `query`, matches in the
    /// name first, as [`Catalog::search`] does. `unavailable` adds those
    /// that do not work here.
    pub fn find(&self, query: &str, category: Option<&str>, unavailable: bool) -> Found {
        let words = words(query);
        let matching = self.rows.iter().filter(|r| {
            category.is_none_or(|c| r.category_keys.iter().any(|k| k == c))
                && words.iter().all(|w| r.texts.contains(w))
        });
        let mut found = Found::default();
        let mut elsewhere = Vec::new();
        for row in matching {
            if !row.works_here() {
                found.unavailable += 1;
                if !unavailable {
                    continue;
                }
            }
            if words.iter().all(|w| row.name_key.contains(w)) {
                found.rows.push(row.clone());
            } else {
                elsewhere.push(row.clone());
            }
        }
        found.rows.append(&mut elsewhere);
        found
    }
}

#[cfg(test)]
mod tests {
    use super::super::fixtures;
    use super::*;

    fn host(target: &str, session: Option<Session>) -> Host {
        Host {
            target: target.into(),
            session,
            deckly: Version::new(0, 0, 6),
            protocol: 1,
        }
    }

    fn linux() -> Host {
        host("x86_64-unknown-linux-gnu", Some(Session::X11))
    }

    fn ids(found: &Found) -> Vec<&str> {
        found.rows.iter().map(|r| r.id.as_str()).collect()
    }

    fn shown<'a>(index: &'a Index, id: &str) -> &'a Listed {
        index.get(id).unwrap()
    }

    #[test]
    fn a_thousand_plugins_are_found_as_the_catalog_finds_them() {
        let catalog = fixtures::catalog(1000).catalog;
        for host in [
            linux(),
            host("x86_64-unknown-linux-gnu", Some(Session::Wayland)),
            host("x86_64-pc-windows-msvc", None),
            host("aarch64-apple-darwin", None),
            host("x86_64-apple-darwin", None),
            host("aarch64-unknown-linux-musl", None),
            host("riscv64gc-unknown-linux-gnu", Some(Session::X11)),
        ] {
            let index = Index::new(&catalog, &host);
            assert_eq!(index.rows.len(), 1000);
            for query in ["", "sample", "TIMER", "roll dice", "number 77", "zzz", "."] {
                let expected: Vec<_> = catalog
                    .search(query, &host)
                    .iter()
                    .map(|o| (o.listing.id.clone(), o.release.version.to_string()))
                    .collect();
                let found = index.find(query, None, false);
                let got: Vec<_> = found
                    .rows
                    .iter()
                    .map(|r| (r.id.clone(), r.version.clone()))
                    .collect();
                assert_eq!(got, expected, "{query:?} on {host:?}");
            }
        }
    }

    /// The catalog crate decides; every "no" comes with a reason in words.
    #[test]
    fn a_plugin_is_available_exactly_when_the_catalog_offers_it() {
        let catalog = fixtures::catalog(40).catalog;
        for host in [
            linux(),
            host("x86_64-unknown-linux-gnu", None),
            host("x86_64-pc-windows-msvc", None),
            host("aarch64-apple-darwin", None),
            host("", None),
        ] {
            let index = Index::new(&catalog, &host);
            for listing in &catalog.listings {
                let row = shown(&index, &listing.id);
                assert_eq!(row.available(), listing.offer(&host).is_some());
                assert_eq!(row.download.is_some(), row.available());
                assert!(!row.reasons.contains(&Reason::Unknown), "{}", row.id);
            }
        }
    }

    /// The catalog crate decides what an update is; the window must agree.
    #[test]
    fn updates_and_what_is_withheld_match_the_catalog() {
        let mut fixture = fixtures::catalog(12);
        fixture.add_updates();
        for host in [
            linux(),
            host("x86_64-pc-windows-msvc", None),
            host("aarch64-apple-darwin", None),
        ] {
            let index = Index::new(&fixture.catalog, &host);
            for listing in fixture.catalog.all() {
                let expected = fixture.catalog.update(&listing.id, &host);
                let expected = expected.map(|o| o.release.version.to_string());
                let found = index.updates().find(|r| r.id == listing.id);
                assert_eq!(found.map(|r| r.version.clone()), expected, "{}", listing.id);
            }
        }
        let index = Index::new(&fixture.catalog, &linux());
        let paused = shown(&index, "com.example.long");
        assert!(paused.works_here() && !paused.available() && !paused.installable());
        let old = shown(&index, "com.deckly.sample-clock");
        assert!(old.available() && !old.installable());
        let all = index.find("", None, true);
        assert!(all.rows.iter().any(|r| r.id == paused.id));
        assert!(all.rows.iter().all(|r| r.id != old.id));
    }

    #[test]
    fn a_listed_release_that_is_revoked_too_is_left_out() {
        let mut fixture = fixtures::catalog(12);
        let nothing = allowed(&fixture.catalog, &fixture.revocations);
        assert!(matches!(nothing, Cow::Borrowed(_)));
        let id = "com.example.dice";
        fixture.add_release(id, Version::new(0, 0, 2), |_| {});
        let listed = fixture.catalog.clone();
        fixture.revoke(id, &Version::new(0, 0, 2), "Bad.");
        let index = Index::of(&listed, &fixture.revocations, &linux());
        assert_eq!(shown(&index, id).version, "0.0.1");
        assert_eq!(index.revoked(id), None);
        fixture.revoke(id, &Version::new(0, 0, 1), "Bad too.");
        let index = Index::of(&listed, &fixture.revocations, &linux());
        assert!(index.get(id).is_none());
        assert!(index.revoked(id).is_some());
    }

    #[test]
    fn reasons_say_what_is_missing() {
        let catalog = fixtures::catalog(12).catalog;
        let index = Index::new(&catalog, &linux());
        let why = |id: &str| explain(&shown(&index, id).reasons);
        assert_eq!(
            why("com.example.mac-notes"),
            "It does not run on Linux (x86-64), only on macOS (Apple silicon) and macOS (Intel)."
        );
        assert_eq!(
            why("com.example.wayland-only"),
            "On Linux it needs Wayland, and this session is X11."
        );
        assert_eq!(
            why("com.example.future"),
            "It needs Deckly 0.0.99 or newer. This is Deckly 0.0.6. It needs a newer Deckly: it \
             uses plugin protocol 2, and this Deckly supports up to 1."
        );
        assert_eq!(
            why("com.example.retired"),
            "It was made for Deckly versions before 0.0.5. This is Deckly 0.0.6."
        );
        assert_eq!(why("com.example.dice"), "");

        let unknown = Index::new(&catalog, &host("x86_64-unknown-linux-gnu", None));
        assert_eq!(
            explain(&shown(&unknown, "com.example.wayland-only").reasons),
            "On Linux it needs Wayland, and Deckly cannot tell which session this is."
        );
    }

    #[test]
    fn an_older_release_that_works_is_shown_with_the_reason_for_the_newer_one() {
        let catalog = fixtures::catalog(12).catalog;
        let index = Index::new(&catalog, &linux());
        let sky = shown(&index, "com.example.sky");
        assert!(sky.available());
        assert_eq!(sky.version, "0.0.1");
        let (version, why) = sky.newer.as_ref().unwrap();
        assert_eq!(version, "0.0.2");
        assert_eq!(
            explain(why),
            "On Linux it needs Wayland, and this session is X11."
        );
        assert!(shown(&index, "com.example.dice").newer.is_none());
    }

    #[test]
    fn unavailable_plugins_are_hidden_and_counted() {
        let catalog = fixtures::catalog(12).catalog;
        let index = Index::new(&catalog, &linux());
        let hidden = index.find("mac notes", None, false);
        assert_eq!((hidden.rows.len(), hidden.unavailable), (0, 1));
        let shown = index.find("mac notes", None, true);
        assert_eq!(
            (ids(&shown), shown.unavailable),
            (vec!["com.example.mac-notes"], 1)
        );
        let all = index.find("", None, false);
        assert_eq!(all.rows.len() + all.unavailable, 12);
        assert_eq!(all.unavailable, 4);
    }

    #[test]
    fn categories_ignore_case_and_leave_out_empty_ones() {
        let catalog = fixtures::catalog(12).catalog;
        let index = Index::new(&catalog, &linux());
        let labels = |unavailable| -> Vec<String> {
            let categories = index.categories(unavailable);
            categories.map(|c| c.label.clone()).collect()
        };
        assert!(!labels(false).contains(&"Notes".to_owned()));
        assert!(labels(true).contains(&"Notes".to_owned()));
        let games = index.find("", Some("games"), false);
        assert!(ids(&games).contains(&"com.example.dice"));
        assert!(
            games
                .rows
                .iter()
                .all(|r| r.categories.contains(&"Games".into()))
        );
        // The search and the category apply together.
        assert!(index.find("sky", Some("games"), true).rows.is_empty());
    }

    #[test]
    fn a_match_in_an_action_is_named() {
        let catalog = fixtures::catalog(12).catalog;
        let index = Index::new(&catalog, &linux());
        let dice = shown(&index, "com.example.dice");
        assert_eq!(dice.matching_action("coin"), Some("Flip a Coin"));
        assert_eq!(dice.matching_action("dice"), None);
        assert_eq!(dice.matching_action("  "), None);
    }

    #[test]
    fn names_cannot_hide_or_reorder_text() {
        assert_eq!(clean("Dice\u{202E}yb\u{2066}\u{200B}"), "Diceyb");
        assert_eq!(clean("Zażółć Привет 日本\nx"), "Zażółć Привет 日本\nx");
        let mut catalog = fixtures::catalog(12).catalog;
        for release in catalog.listings.iter_mut().flat_map(|l| &mut l.releases) {
            release.name = "\u{202E}".into();
        }
        let index = Index::new(&catalog, &linux());
        assert!(index.rows.iter().all(|r| r.name == r.id));
    }

    #[test]
    fn a_plugin_without_releases_is_not_listed() {
        let mut catalog = fixtures::catalog(12).catalog;
        for listing in &mut catalog.listings {
            listing.releases.clear();
        }
        assert!(Index::new(&catalog, &linux()).is_empty());
    }

    #[test]
    fn this_computer_is_described_by_its_own_target() {
        let host = this_host();
        assert_eq!(host.deckly.to_string(), env!("CARGO_PKG_VERSION"));
        assert!(arch_and_os(&host.target).is_some(), "{}", host.target);
        if !cfg!(target_os = "linux") {
            assert_eq!(host.session, None);
        }
    }
}
