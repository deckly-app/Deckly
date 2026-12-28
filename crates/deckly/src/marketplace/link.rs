//! Follows a link to a plugin (`crate::link`): its page opens as soon as the
//! catalog that has it is there.

use super::{Phase, View, Window};
use crate::link::Link;
use eframe::egui;

/// What to say while the plugin of a link has no page to show.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum Missing {
    /// The link names no plugin.
    BadLink,
    /// The current catalog is on its way.
    Looking,
    /// The current catalog does not have it.
    NotListed,
    /// There is no current catalog to look in.
    Offline,
    Refused,
    /// This Deckly has no Marketplace.
    NoMarketplace,
}

impl Window {
    /// Shows the page of the plugin that the link names. When the catalog
    /// here does not have it, a newer one may.
    pub(super) fn follow(&mut self, ctx: &egui::Context, link: Link) {
        let bad = link == Link::Bad;
        self.select(None);
        self.view = View::Discover;
        self.linked = Some(link);
        self.find_linked();
        if self.linked.is_some() && !bad && self.updates.is_none() {
            self.problem = None;
            self.reload(ctx);
        }
    }

    pub(super) fn find_linked(&mut self) {
        let Some(Link::Plugin(id)) = &self.linked else {
            return;
        };
        let found = self.index.as_ref().and_then(|index| index.get(id));
        if let Some(plugin) = found.cloned() {
            self.select(Some(plugin));
        }
    }

    pub(super) fn missing_linked(&self) -> Missing {
        use super::Problem;
        if self.linked == Some(Link::Bad) {
            return Missing::BadLink;
        }
        match (self.phase(), &self.problem) {
            (Phase::NotYet, _) => Missing::NoMarketplace,
            _ if self.updates.is_some() => Missing::Looking,
            (_, Some(Problem::Offline(_))) => Missing::Offline,
            (_, Some(Problem::Refused(_))) => Missing::Refused,
            _ => Missing::NotListed,
        }
    }
}
