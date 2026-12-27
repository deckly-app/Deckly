//! The page of a link whose plugin cannot be shown.

use super::super::link::Missing;
use super::*;
use crate::link::Link;

impl Window {
    pub(super) fn not_found(&mut self, ui: &mut Ui) {
        let Some(link) = self.linked.clone() else {
            return;
        };
        let id = match &link {
            Link::Plugin(id) => id.as_str(),
            Link::Bad => "",
        };
        let missing = self.missing_linked();
        let (glyph, title, mut body) = match missing {
            Missing::BadLink => (
                Some(icon::LINK_BREAK),
                "Deckly can't open that link",
                "It does not name a plugin.".to_owned(),
            ),
            Missing::Looking => (None, "Looking for the plugin", String::new()),
            Missing::NotListed => (
                Some(icon::MAGNIFYING_GLASS),
                "This plugin is not in the Marketplace",
                format!("The link names {id}."),
            ),
            Missing::Offline => (
                Some(icon::WIFI_SLASH),
                "The Marketplace can't be reached",
                format!("Check your internet connection to see {id}."),
            ),
            Missing::Refused => (
                Some(icon::SHIELD_WARNING),
                "The catalog could not be verified",
                format!("Deckly can't show {id} until it can check the catalog."),
            ),
            Missing::NoMarketplace => (
                Some(icon::STOREFRONT),
                "The Marketplace is not available yet",
                format!("This version of Deckly can't show {id}."),
            ),
        };
        let here = self.copies.iter().any(|c| c.id.eq_ignore_ascii_case(id));
        if here && missing != Missing::Looking {
            body.push_str(" It is installed on this computer.");
        }
        let (mut again, mut browse, mut installed) = (false, false, false);
        page_frame().show(ui, |ui| {
            placeholder(ui, glyph, title, &body, |ui| {
                if matches!(missing, Missing::Offline | Missing::Refused) {
                    again = button(ui, "", "Try again").clicked();
                    ui.add_space(6.0);
                }
                if here && missing != Missing::Looking {
                    installed = button(ui, icon::PUZZLE_PIECE, "Show installed").clicked();
                    ui.add_space(6.0);
                }
                if matches!(
                    missing,
                    Missing::BadLink | Missing::NotListed | Missing::Offline
                ) {
                    browse = button(ui, icon::STOREFRONT, "Browse plugins").clicked();
                }
            });
        });
        if again {
            self.follow(ui.ctx(), link);
        } else if installed {
            self.select(None);
            self.view = View::Installed;
        } else if browse {
            self.show_category(None);
        }
    }
}
