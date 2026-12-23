//! The simulated Marketplace. Pure state: no network, files, processes or
//! devices. Every variant draws the same `Model`.

use crate::fixtures::{self, PLUGINS};

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Badge {
    Deckly,
    Community,
}

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Category {
    Utilities,
    Fun,
    Streaming,
    Productivity,
    System,
}

impl Category {
    pub const ALL: [Self; 5] = [
        Self::Utilities,
        Self::Fun,
        Self::Streaming,
        Self::Productivity,
        Self::System,
    ];

    pub fn name(self) -> &'static str {
        match self {
            Self::Utilities => "Utilities",
            Self::Fun => "Fun",
            Self::Streaming => "Streaming",
            Self::Productivity => "Productivity",
            Self::System => "System",
        }
    }
}

pub struct Action {
    pub name: &'static str,
    pub about: &'static str,
    pub glyph: &'static str,
}

pub struct Access {
    pub glyph: &'static str,
    pub what: &'static str,
    pub why: &'static str,
}

pub struct Notes {
    pub version: &'static str,
    pub date: &'static str,
    pub lines: &'static [&'static str],
}

/// Why an update is not routine and needs its own confirmation.
pub enum Review {
    NewAccess(Access),
    RemovesAction {
        name: &'static str,
        keys: &'static [&'static str],
    },
    NewPublisher {
        from: &'static str,
        to: &'static str,
    },
}

pub struct Systems {
    pub wayland: bool,
    pub x11: bool,
    pub windows: bool,
    pub macos: bool,
    pub arm64: bool,
    /// What the missing system does not offer, in the publisher's words.
    pub why: &'static str,
}

pub struct Plugin {
    pub id: &'static str,
    pub name: &'static str,
    pub publisher: &'static str,
    pub badge: Badge,
    pub category: Category,
    pub tags: &'static [&'static str],
    pub tagline: &'static str,
    pub about: &'static str,
    /// Shown next to the publisher when it matters for trust.
    pub disclosure: Option<&'static str>,
    /// A paid service the plugin cannot work without.
    pub paid: Option<&'static str>,
    pub version: &'static str,
    pub kilobytes: u32,
    pub license: &'static str,
    pub source: &'static str,
    pub credits: Option<&'static str>,
    pub glyph: &'static str,
    pub color: [u8; 3],
    pub actions: &'static [Action],
    pub access: &'static [Access],
    pub notes: &'static [Notes],
    pub systems: Systems,
    pub min_deckly: &'static str,
    pub protocol: u32,
    /// Revoked release and the reason.
    pub revoked: Option<(&'static str, &'static str)>,
    pub review: &'static [Review],
    /// The first update attempt does not start.
    pub flaky: bool,
    /// In the catalog. Manual installs are not.
    pub listed: bool,
}

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Computer {
    LinuxWayland,
    LinuxX11,
    Windows,
    MacOs,
}

impl Computer {
    pub const ALL: [Self; 4] = [
        Self::LinuxWayland,
        Self::LinuxX11,
        Self::Windows,
        Self::MacOs,
    ];

    pub fn name(self) -> &'static str {
        match self {
            Self::LinuxWayland => "Linux (Wayland)",
            Self::LinuxX11 => "Linux (X11)",
            Self::Windows => "Windows",
            Self::MacOs => "macOS (Apple silicon)",
        }
    }

    pub fn short(self) -> &'static str {
        match self {
            Self::LinuxWayland => "Wayland",
            Self::LinuxX11 => "X11",
            Self::Windows => "Windows",
            Self::MacOs => "macOS",
        }
    }
}

pub const DECKLY: &str = "0.0.6";
pub const PROTOCOL: u32 = 1;

impl Systems {
    fn runs_on(&self, computer: Computer) -> bool {
        match computer {
            Computer::LinuxWayland => self.wayland,
            Computer::LinuxX11 => self.x11,
            Computer::Windows => self.windows,
            Computer::MacOs => self.macos,
        }
    }

    pub fn list(&self) -> String {
        let mut names = Vec::new();
        if self.windows {
            names.push("Windows");
        }
        if self.macos {
            names.push("macOS");
        }
        match (self.x11, self.wayland) {
            (true, true) => names.push("Linux (X11 and Wayland)"),
            (true, false) => names.push("Linux (X11 only)"),
            (false, true) => names.push("Linux (Wayland only)"),
            (false, false) => {}
        }
        names.join(", ")
    }
}

/// Why this computer cannot run the plugin, or `None` when it can.
pub fn mismatch(plugin: &Plugin, computer: Computer) -> Option<String> {
    if let Some((version, why)) = plugin.revoked
        && version == plugin.version
    {
        return Some(format!("Version {version} was revoked. {why}"));
    }
    if !plugin.systems.runs_on(computer) {
        let why = plugin.systems.why;
        let space = if why.is_empty() { "" } else { " " };
        return Some(format!(
            "Made for {}. This computer runs {}.{space}{why}",
            plugin.systems.list(),
            computer.name()
        ));
    }
    if computer == Computer::MacOs && !plugin.systems.arm64 {
        return Some(
            "Built for Intel and AMD processors. This Mac has an Apple silicon processor.".into(),
        );
    }
    if newer(plugin.min_deckly, DECKLY) || plugin.protocol > PROTOCOL {
        return Some(format!(
            "Needs Deckly {} or newer. You have {DECKLY}. Update Deckly first.",
            plugin.min_deckly
        ));
    }
    None
}

fn newer(a: &str, b: &str) -> bool {
    match (semver::Version::parse(a), semver::Version::parse(b)) {
        (Ok(a), Ok(b)) => a > b,
        _ => false,
    }
}

/// How a plugin matches a search. `Some(Some(name))` when only an action
/// does, so the list can say why it is there.
pub fn search(plugin: &Plugin, query: &str) -> Option<Option<&'static str>> {
    let query = query.trim().to_lowercase();
    let has = |text: &str| text.to_lowercase().contains(&query);
    if query.is_empty()
        || has(plugin.name)
        || has(plugin.publisher)
        || plugin.tags.iter().any(|t| has(t))
    {
        return Some(None);
    }
    plugin
        .actions
        .iter()
        .find(|a| has(a.name))
        .map(|a| Some(a.name))
}

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Catalog {
    Fresh,
    Loading,
    /// Browsing the last snapshot; it cannot authorize an install.
    Offline,
    Failed,
    Empty,
}

impl Catalog {
    pub const ALL: [Self; 5] = [
        Self::Fresh,
        Self::Loading,
        Self::Offline,
        Self::Failed,
        Self::Empty,
    ];

    pub fn name(self) -> &'static str {
        match self {
            Self::Fresh => "Online",
            Self::Loading => "Loading",
            Self::Offline => "Offline",
            Self::Failed => "Error",
            Self::Empty => "Empty",
        }
    }
}

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Outcome {
    Succeeds,
    DownloadFails,
    VerifyFails,
    StartFails,
}

impl Outcome {
    pub const ALL: [Self; 4] = [
        Self::Succeeds,
        Self::DownloadFails,
        Self::VerifyFails,
        Self::StartFails,
    ];

    pub fn name(self) -> &'static str {
        match self {
            Self::Succeeds => "Works",
            Self::DownloadFails => "Drops",
            Self::VerifyFails => "Altered file",
            Self::StartFails => "Won't start",
        }
    }
}

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Source {
    Marketplace,
    Manual,
    Development,
}

pub struct Installed {
    pub id: &'static str,
    pub version: &'static str,
    pub previous: Option<&'static str>,
    pub enabled: bool,
    pub source: Source,
    /// Keys that use the plugin's actions.
    pub keys: &'static [&'static str],
}

#[derive(Clone, PartialEq, Debug)]
pub enum Stage {
    Queued,
    Downloading(f32),
    Verifying(f32),
    /// Verified, waiting for its turn: plugins restart one at a time.
    Waiting,
    Activating(f32),
    Done,
    Canceled,
    Failed(String),
}

pub struct Job {
    pub id: &'static str,
    pub update: bool,
    pub bulk: bool,
    pub stage: Stage,
    outcome: Outcome,
}

impl Job {
    pub fn active(&self) -> bool {
        !matches!(self.stage, Stage::Done | Stage::Canceled | Stage::Failed(_))
    }

    /// Replacing files is the point of no return.
    pub fn cancelable(&self) -> bool {
        self.active() && !matches!(self.stage, Stage::Activating(_))
    }

    /// Progress over all steps, for a single bar.
    pub fn progress(&self) -> f32 {
        match self.stage {
            Stage::Queued | Stage::Canceled | Stage::Failed(_) => 0.0,
            Stage::Downloading(p) => p * 0.7,
            Stage::Verifying(p) => 0.7 + p * 0.1,
            Stage::Waiting => 0.8,
            Stage::Activating(p) => 0.8 + p * 0.2,
            Stage::Done => 1.0,
        }
    }

    pub fn label(&self) -> String {
        match &self.stage {
            Stage::Queued => "Waiting to download".into(),
            Stage::Downloading(p) => format!("Downloading, {:.0}%", p * 100.0),
            Stage::Verifying(_) => "Checking the package".into(),
            Stage::Waiting => "Waiting for its turn to start".into(),
            Stage::Activating(_) if self.update => "Restarting the plugin".into(),
            Stage::Activating(_) => "Starting the plugin".into(),
            Stage::Done if self.update => "Updated".into(),
            Stage::Done => "Ready to use".into(),
            Stage::Canceled => "Canceled, nothing changed".into(),
            Stage::Failed(why) => why.clone(),
        }
    }
}

/// The one thing a listing's button offers now.
#[derive(Clone, PartialEq, Debug)]
pub enum Offer {
    Install,
    Update,
    Review,
    Working,
    Failed(String),
    Installed,
    /// Linked from a project or added from a file.
    Own(Source),
    Revoked(&'static str),
    Unavailable(String),
}

/// What Update All would do.
#[derive(Default)]
pub struct Plan {
    pub routine: Vec<&'static str>,
    pub review: Vec<&'static str>,
    pub excluded: Vec<(&'static str, String)>,
}

#[derive(Default, PartialEq, Eq, Debug)]
pub struct Summary {
    pub updated: usize,
    pub failed: usize,
    pub canceled: usize,
    pub running: usize,
}

#[derive(PartialEq, Eq, Debug)]
pub enum Install {
    Started,
    /// Community plugins start only after an explicit confirmation.
    NeedsConsent,
    Refused(String),
}

pub struct Model {
    pub computer: Computer,
    pub catalog: Catalog,
    pub next: Outcome,
    pub installed: Vec<Installed>,
    pub jobs: Vec<Job>,
    pub log: Vec<String>,
    attempts: Vec<&'static str>,
}

const MAX_DOWNLOADS: usize = 3;
const MAX_LOG: usize = 40;

impl Model {
    pub fn new() -> Self {
        Self {
            computer: Computer::LinuxWayland,
            catalog: Catalog::Fresh,
            next: Outcome::Succeeds,
            installed: fixtures::installed(),
            jobs: Vec::new(),
            log: vec!["Fixture catalog loaded".into()],
            attempts: Vec::new(),
        }
    }

    pub fn note(&mut self, text: impl Into<String>) {
        if self.log.len() >= MAX_LOG {
            self.log.remove(0);
        }
        self.log.push(text.into());
    }

    pub fn installed(&self, id: &str) -> Option<&Installed> {
        self.installed.iter().find(|i| i.id == id)
    }

    pub fn job(&self, id: &str) -> Option<&Job> {
        self.jobs.iter().find(|j| j.id == id)
    }

    pub fn offer(&self, p: &Plugin) -> Offer {
        match self.job(p.id) {
            Some(job) if job.active() => return Offer::Working,
            Some(Job {
                stage: Stage::Failed(why),
                ..
            }) => return Offer::Failed(why.clone()),
            _ => {}
        }
        let Some(i) = self.installed(p.id) else {
            return match mismatch(p, self.computer) {
                Some(why) => Offer::Unavailable(why),
                None => Offer::Install,
            };
        };
        if let Some(why) = self.revoked(i) {
            Offer::Revoked(why)
        } else if i.source != Source::Marketplace {
            Offer::Own(i.source)
        } else if self.update_for(p.id).is_none() {
            Offer::Installed
        } else if p.review.is_empty() {
            Offer::Update
        } else {
            Offer::Review
        }
    }

    pub fn active_jobs(&self) -> usize {
        self.jobs.iter().filter(|j| j.active()).count()
    }

    /// The reason an installed copy is blocked by a revocation.
    pub fn revoked(&self, installed: &Installed) -> Option<&'static str> {
        plugin(installed.id)
            .and_then(|p| p.revoked)
            .filter(|(version, _)| *version == installed.version)
            .map(|(_, why)| why)
    }

    /// Listings that match, and how many more are hidden because they do
    /// not run here.
    pub fn listings(
        &self,
        query: &str,
        category: Option<Category>,
        unavailable: bool,
    ) -> (Vec<&'static Plugin>, usize) {
        if !matches!(self.catalog, Catalog::Fresh | Catalog::Offline) {
            return (Vec::new(), 0);
        }
        let mut hidden = 0;
        let list = PLUGINS
            .iter()
            .filter(|p| p.listed && search(p, query).is_some())
            .filter(|p| category.is_none_or(|c| c == p.category))
            .filter(|p| {
                let fits = mismatch(p, self.computer).is_none();
                hidden += usize::from(!fits);
                fits || unavailable
            })
            .collect();
        (list, hidden)
    }

    /// Categories with something to show.
    pub fn categories(&self, unavailable: bool) -> Vec<Category> {
        Category::ALL
            .into_iter()
            .filter(|c| !self.listings("", Some(*c), unavailable).0.is_empty())
            .collect()
    }

    /// Whether the catalog may authorize a new install or update now.
    pub fn catalog_block(&self) -> Option<&'static str> {
        match self.catalog {
            Catalog::Fresh => None,
            Catalog::Offline => {
                Some("You're offline. Installing needs a current catalog. Your keys keep working.")
            }
            Catalog::Loading => Some("The catalog is still loading."),
            Catalog::Failed | Catalog::Empty => Some("The catalog is not available."),
        }
    }

    pub fn install(&mut self, id: &'static str, consent: bool) -> Install {
        let Some(p) = plugin(id) else {
            return Install::Refused("This plugin is not in the catalog.".into());
        };
        if let Some(why) = self.catalog_block() {
            return Install::Refused(why.into());
        }
        if let Some(why) = mismatch(p, self.computer) {
            return Install::Refused(why);
        }
        if self.installed(id).is_some() || self.job(id).is_some_and(Job::active) {
            return Install::Refused(format!("{} is already here.", p.name));
        }
        if p.badge == Badge::Community && !consent {
            return Install::NeedsConsent;
        }
        self.start(id, false, false);
        Install::Started
    }

    /// The newer release for an installed plugin, if Deckly may offer it.
    pub fn update_for(&self, id: &str) -> Option<&'static Plugin> {
        let i = self.installed(id)?;
        let p = plugin(id)?;
        (i.source == Source::Marketplace
            && matches!(self.catalog, Catalog::Fresh | Catalog::Offline)
            && newer(p.version, i.version)
            && mismatch(p, self.computer).is_none())
        .then_some(p)
    }

    pub fn plan(&self) -> Plan {
        let mut plan = Plan::default();
        for i in &self.installed {
            let Some(p) = plugin(i.id).filter(|p| newer(p.version, i.version)) else {
                continue;
            };
            if i.source != Source::Marketplace {
                let why = match i.source {
                    Source::Development => "Linked from your project folder",
                    _ => "Added from a file",
                };
                plan.excluded.push((i.id, why.into()));
            } else if self.update_for(i.id).is_none() {
                if let Some(why) = mismatch(p, self.computer) {
                    plan.excluded.push((i.id, why));
                }
            } else if p.review.is_empty() {
                plan.routine.push(i.id);
            } else {
                plan.review.push(i.id);
            }
        }
        plan
    }

    /// Updates waiting for the user, for the counts on Plugins and Updates.
    pub fn update_count(&self) -> usize {
        let plan = self.plan();
        plan.routine.len() + plan.review.len()
    }

    /// Starts one update. `reviewed` confirms the changes that need review.
    pub fn update(&mut self, id: &'static str, reviewed: bool) -> bool {
        let Some(p) = self.update_for(id) else {
            return false;
        };
        if self.catalog_block().is_some()
            || self.job(id).is_some_and(Job::active)
            || (!p.review.is_empty() && !reviewed)
        {
            return false;
        }
        self.start(id, true, false);
        true
    }

    pub fn update_all(&mut self) {
        if self.catalog_block().is_some() {
            return;
        }
        self.jobs.retain(|j| j.active() || !j.bulk);
        for id in self.plan().routine {
            if !self.job(id).is_some_and(Job::active) {
                self.start(id, true, true);
            }
        }
    }

    pub fn retry(&mut self, id: &'static str) {
        if self.catalog_block().is_some() {
            return;
        }
        let Some(job) = self.job(id).filter(|j| !j.active()) else {
            return;
        };
        let (update, bulk) = (job.update, job.bulk);
        self.start(id, update, bulk);
    }

    pub fn retry_failed(&mut self) {
        let failed: Vec<_> = self
            .jobs
            .iter()
            .filter(|j| j.bulk && matches!(j.stage, Stage::Failed(_)))
            .map(|j| j.id)
            .collect();
        for id in failed {
            self.retry(id);
        }
    }

    fn start(&mut self, id: &'static str, update: bool, bulk: bool) {
        let first = !self.attempts.contains(&id);
        let flaky = first && update && plugin(id).is_some_and(|p| p.flaky);
        self.attempts.push(id);
        let outcome = match std::mem::replace(&mut self.next, Outcome::Succeeds) {
            Outcome::Succeeds if flaky => Outcome::StartFails,
            other => other,
        };
        let job = Job {
            id,
            update,
            bulk,
            stage: Stage::Queued,
            outcome,
        };
        match self.jobs.iter_mut().find(|j| j.id == id) {
            Some(old) => *old = job,
            None => self.jobs.push(job),
        }
        self.note(format!("Queued {}", name(id)));
    }

    pub fn cancel(&mut self, id: &str) {
        if let Some(job) = self.jobs.iter_mut().find(|j| j.id == id && j.cancelable()) {
            job.stage = Stage::Canceled;
            self.note(format!("Canceled {}", name(id)));
        }
    }

    pub fn cancel_all(&mut self) {
        let ids: Vec<_> = self.jobs.iter().map(|j| j.id).collect();
        for id in ids {
            self.cancel(id);
        }
    }

    pub fn dismiss_finished(&mut self) {
        self.jobs.retain(Job::active);
    }

    /// The result of the last Update All, while it is listed.
    pub fn summary(&self) -> Option<Summary> {
        let mut summary = Summary::default();
        let mut any = false;
        for job in self.jobs.iter().filter(|j| j.bulk) {
            any = true;
            match job.stage {
                Stage::Done => summary.updated += 1,
                Stage::Failed(_) => summary.failed += 1,
                Stage::Canceled => summary.canceled += 1,
                _ => summary.running += 1,
            }
        }
        any.then_some(summary)
    }

    pub fn set_catalog(&mut self, catalog: Catalog) {
        self.catalog = catalog;
        self.note(format!("Catalog: {}", catalog.name()));
        if catalog == Catalog::Offline {
            for job in &mut self.jobs {
                if matches!(job.stage, Stage::Queued | Stage::Downloading(_)) {
                    job.stage = Stage::Failed(failure(Outcome::DownloadFails, job.update));
                }
            }
        }
    }

    pub fn set_enabled(&mut self, id: &str, enabled: bool) {
        let blocked = self.installed(id).is_none_or(|i| self.revoked(i).is_some());
        if blocked {
            return;
        }
        if let Some(i) = self.installed.iter_mut().find(|i| i.id == id) {
            i.enabled = enabled;
        }
        let state = if enabled { "on" } else { "off" };
        self.note(format!("Turned {} {state}", name(id)));
    }

    /// The version Go Back would restore. Never a revoked one.
    pub fn rollback_target(&self, id: &str) -> Option<&'static str> {
        let revoked = plugin(id).and_then(|p| p.revoked).map(|(v, _)| v);
        self.installed(id)?
            .previous
            .filter(|v| Some(*v) != revoked)
            .filter(|_| !self.job(id).is_some_and(Job::active))
    }

    pub fn roll_back(&mut self, id: &str) -> Option<&'static str> {
        let version = self.rollback_target(id)?;
        let i = self.installed.iter_mut().find(|i| i.id == id)?;
        i.version = version;
        i.previous = None;
        self.jobs.retain(|j| j.id != id);
        self.note(format!("{} is back on {version}", name(id)));
        Some(version)
    }

    pub fn uninstall(&mut self, id: &str) {
        if self.job(id).is_some_and(Job::active) {
            return;
        }
        self.installed.retain(|i| i.id != id);
        self.jobs.retain(|j| j.id != id);
        self.note(format!("Uninstalled {}", name(id)));
    }

    /// Moves the queue forward by `dt` seconds: up to three downloads at
    /// once, one activation at a time.
    pub fn tick(&mut self, dt: f32) {
        let mut slots = MAX_DOWNLOADS.saturating_sub(
            self.jobs
                .iter()
                .filter(|j| matches!(j.stage, Stage::Downloading(_) | Stage::Verifying(_)))
                .count(),
        );
        let mut activating = self
            .jobs
            .iter()
            .any(|j| matches!(j.stage, Stage::Activating(_)));
        let mut finished = Vec::new();
        for job in &mut self.jobs {
            job.stage = match std::mem::replace(&mut job.stage, Stage::Queued) {
                Stage::Queued if slots > 0 => {
                    slots -= 1;
                    Stage::Downloading(0.0)
                }
                Stage::Downloading(p) => {
                    let size = plugin(job.id).map_or(1000, |p| p.kilobytes) as f32;
                    let p = p + dt * 900.0 / size.max(400.0);
                    if job.outcome == Outcome::DownloadFails && p >= 0.62 {
                        Stage::Failed(failure(job.outcome, job.update))
                    } else if p >= 1.0 {
                        Stage::Verifying(0.0)
                    } else {
                        Stage::Downloading(p)
                    }
                }
                Stage::Verifying(p) if p + dt < 1.0 => Stage::Verifying(p + dt),
                Stage::Verifying(_) if job.outcome == Outcome::VerifyFails => {
                    Stage::Failed(failure(job.outcome, job.update))
                }
                Stage::Verifying(_) => Stage::Waiting,
                Stage::Waiting if !activating => {
                    activating = true;
                    Stage::Activating(0.0)
                }
                Stage::Activating(p) if p + dt * 0.6 < 1.0 => Stage::Activating(p + dt * 0.6),
                Stage::Activating(_) => {
                    // A plugin that is off is replaced without starting it.
                    let starts = self
                        .installed
                        .iter()
                        .find(|i| i.id == job.id)
                        .is_none_or(|i| i.enabled);
                    if job.outcome == Outcome::StartFails && starts {
                        Stage::Failed(failure(job.outcome, job.update))
                    } else {
                        finished.push((job.id, job.update));
                        Stage::Done
                    }
                }
                other => other,
            };
        }
        for (id, update) in finished {
            self.finish(id, update);
        }
    }

    fn finish(&mut self, id: &'static str, update: bool) {
        let Some(p) = plugin(id) else { return };
        if let Some(i) = self.installed.iter_mut().find(|i| i.id == id) {
            i.previous = Some(i.version);
            i.version = p.version;
        } else {
            self.installed.push(Installed {
                id,
                version: p.version,
                previous: None,
                enabled: true,
                source: Source::Marketplace,
                keys: &[],
            });
        }
        let verb = if update { "Updated" } else { "Installed" };
        self.note(format!("{verb} {} {}", p.name, p.version));
    }
}

fn failure(outcome: Outcome, update: bool) -> String {
    match (outcome, update) {
        (Outcome::VerifyFails, _) => {
            "The package is not the approved one. Deckly deleted it and never ran it."
        }
        (Outcome::StartFails, true) => {
            "The new version didn't start. Deckly restored the previous one and its settings."
        }
        (Outcome::StartFails, false) => "The plugin didn't start, so Deckly removed it again.",
        _ => "The download was interrupted. Nothing was changed.",
    }
    .into()
}

/// Who published the copy on this computer. After a change of publisher that
/// is not who publishes the listing.
pub fn publisher(p: &Plugin, installed: Option<&Installed>) -> &'static str {
    if installed.is_some_and(|i| i.version != p.version) {
        for r in p.review {
            if let Review::NewPublisher { from, .. } = r {
                return from;
            }
        }
    }
    p.publisher
}

pub fn plugin(id: &str) -> Option<&'static Plugin> {
    PLUGINS.iter().find(|p| p.id == id)
}

pub fn name(id: &str) -> &'static str {
    plugin(id).map_or("Unknown plugin", |p| p.name)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::fixtures::{CLIP_RELAY, DICE, FOCUS_TIMER, KEY_NOTES, SCOREBOARD, WEATHER};

    fn finish_all(m: &mut Model) {
        for _ in 0..2000 {
            m.tick(0.05);
            let downloads = m
                .jobs
                .iter()
                .filter(|j| matches!(j.stage, Stage::Downloading(_) | Stage::Verifying(_)))
                .count();
            let activations = m
                .jobs
                .iter()
                .filter(|j| matches!(j.stage, Stage::Activating(_)))
                .count();
            assert!(downloads <= MAX_DOWNLOADS && activations <= 1);
        }
        assert_eq!(m.active_jobs(), 0);
    }

    #[test]
    fn deckly_installs_on_click_and_community_asks_first() {
        let mut m = Model::new();
        assert_eq!(m.install(WEATHER, false), Install::Started);
        assert_eq!(m.install(DICE, false), Install::NeedsConsent);
        assert!(m.job(DICE).is_none(), "asking must not start anything");
        assert_eq!(m.install(DICE, true), Install::Started);
        finish_all(&mut m);
        assert!(m.installed(WEATHER).is_some() && m.installed(DICE).is_some());
    }

    #[test]
    fn incompatible_and_revoked_releases_cannot_be_installed() {
        for computer in Computer::ALL {
            let mut m = Model::new();
            m.computer = computer;
            m.installed.clear();
            for p in PLUGINS.iter().filter(|p| mismatch(p, computer).is_some()) {
                assert!(matches!(m.install(p.id, true), Install::Refused(_)));
            }
            assert!(m.jobs.is_empty());
            assert!(matches!(m.install(CLIP_RELAY, true), Install::Refused(_)));
        }
    }

    #[test]
    fn unavailable_listings_are_hidden_but_counted() {
        let m = Model::new();
        let (shown, hidden) = m.listings("", None, false);
        assert!(shown.iter().all(|p| mismatch(p, m.computer).is_none()));
        assert_eq!(m.listings("", None, true).0.len(), shown.len() + hidden);
        assert!(hidden > 0);
    }

    #[test]
    fn search_covers_names_tags_and_actions() {
        let dice = plugin(DICE).unwrap();
        assert_eq!(search(dice, " DICE "), Some(None));
        assert_eq!(search(dice, "tabletop"), Some(None));
        assert_eq!(search(dice, "coin"), Some(Some("Coin Flip")));
        assert_eq!(search(dice, "barometer"), None);
    }

    #[test]
    fn canceling_changes_nothing_and_retry_starts_over() {
        let mut m = Model::new();
        m.install(WEATHER, false);
        m.tick(0.1);
        m.cancel(WEATHER);
        finish_all(&mut m);
        assert!(m.installed(WEATHER).is_none());
        m.retry(WEATHER);
        finish_all(&mut m);
        assert!(m.installed(WEATHER).is_some());
    }

    #[test]
    fn activation_cannot_be_canceled() {
        let mut m = Model::new();
        m.install(WEATHER, false);
        while !matches!(m.job(WEATHER).unwrap().stage, Stage::Activating(_)) {
            m.tick(0.05);
        }
        m.cancel(WEATHER);
        finish_all(&mut m);
        assert!(m.installed(WEATHER).is_some());
    }

    #[test]
    fn every_failure_leaves_the_installation_as_it_was() {
        for outcome in [
            Outcome::DownloadFails,
            Outcome::VerifyFails,
            Outcome::StartFails,
        ] {
            let mut m = Model::new();
            m.next = outcome;
            m.install(WEATHER, false);
            finish_all(&mut m);
            assert!(m.installed(WEATHER).is_none());
            assert!(matches!(m.job(WEATHER).unwrap().stage, Stage::Failed(_)));
            m.retry(WEATHER);
            finish_all(&mut m);
            assert!(m.installed(WEATHER).is_some());
        }
    }

    #[test]
    fn update_all_skips_reviews_and_keeps_going_after_a_failure() {
        let mut m = Model::new();
        let plan = m.plan();
        assert_eq!((plan.routine.len(), plan.review.len()), (3, 2));
        assert!(!plan.excluded.is_empty());
        m.update_all();
        finish_all(&mut m);
        let summary = m.summary().unwrap();
        assert_eq!((summary.updated, summary.failed), (2, 1));
        assert_eq!(m.installed(SCOREBOARD).unwrap().version, "0.0.4");
        assert_eq!(m.plan().review.len(), 2);
        m.retry_failed();
        finish_all(&mut m);
        assert_eq!(m.summary().unwrap().updated, 3);
        assert_eq!(m.installed(SCOREBOARD).unwrap().version, "0.0.5");
    }

    #[test]
    fn a_changed_publisher_or_removed_action_needs_its_own_review() {
        let mut m = Model::new();
        assert!(!m.update(KEY_NOTES, false));
        assert!(m.update(KEY_NOTES, true));
    }

    #[test]
    fn an_installed_copy_keeps_its_own_publisher_until_it_is_updated() {
        let mut m = Model::new();
        let p = plugin(KEY_NOTES).unwrap();
        assert_eq!(publisher(p, None), "Sample Notes Team");
        assert_eq!(publisher(p, m.installed(KEY_NOTES)), "Sample Studio");
        m.update(KEY_NOTES, true);
        finish_all(&mut m);
        assert_eq!(publisher(p, m.installed(KEY_NOTES)), "Sample Notes Team");
    }

    #[test]
    fn offline_browses_but_does_not_install() {
        let mut m = Model::new();
        m.install(WEATHER, false);
        m.tick(0.1);
        m.set_catalog(Catalog::Offline);
        assert!(matches!(m.job(WEATHER).unwrap().stage, Stage::Failed(_)));
        assert!(!m.listings("", None, false).0.is_empty());
        assert!(matches!(m.install(DICE, true), Install::Refused(_)));
        m.retry(WEATHER);
        assert_eq!(m.active_jobs(), 0);
    }

    #[test]
    fn rollback_restores_the_previous_version_but_never_a_revoked_one() {
        let mut m = Model::new();
        m.update(FOCUS_TIMER, false);
        finish_all(&mut m);
        assert_eq!(m.roll_back(FOCUS_TIMER), Some("0.0.2"));
        assert!(m.update_for(FOCUS_TIMER).is_some());
        let clip = m.installed.iter_mut().find(|i| i.id == CLIP_RELAY).unwrap();
        clip.previous = Some(clip.version);
        assert_eq!(m.roll_back(CLIP_RELAY), None);
        m.set_enabled(CLIP_RELAY, true);
        assert!(!m.installed(CLIP_RELAY).unwrap().enabled);
    }

    #[test]
    fn a_plugin_that_is_off_is_updated_without_starting_it() {
        let mut m = Model::new();
        m.set_enabled(FOCUS_TIMER, false);
        m.next = Outcome::StartFails;
        m.update(FOCUS_TIMER, false);
        finish_all(&mut m);
        let timer = m.installed(FOCUS_TIMER).unwrap();
        assert_eq!((timer.version, timer.enabled), ("0.0.3", false));
    }

    #[test]
    fn fixtures_are_consistent() {
        for (i, p) in PLUGINS.iter().enumerate() {
            assert!(PLUGINS[i + 1..].iter().all(|o| o.id != p.id));
            assert!(!p.actions.is_empty() && !p.notes.is_empty());
            assert!(semver::Version::parse(p.version).is_ok());
        }
        for i in fixtures::installed() {
            assert!(plugin(i.id).is_some());
        }
    }
}
