//! `deckly://install/<plugin id>` links, as the "Install in Deckly" button on
//! a plugin's web page has them.
//!
//! Any web page or program can open such a link, so it is untrusted: it can
//! only name a plugin, and Deckly only shows that plugin's Marketplace page.
//! Installing stays the user's own step there. A link never carries an
//! address or any other source to install from.

use serde::{Deserialize, Serialize};
use std::ffi::{OsStr, OsString};

/// The scheme, without `:`.
pub const SCHEME: &str = "deckly";
const INSTALL: &str = "deckly://install/";

/// Said when a link is not one that Deckly knows.
pub const BAD_LINK: &str = "Deckly can't open that link: it does not name a plugin";

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Link {
    /// The Marketplace page of the plugin with this ID.
    Plugin(String),
    /// A `deckly:` link that says nothing Deckly understands.
    Bad,
}

impl Link {
    /// The link in one of the program's arguments; systems pass it as one.
    pub fn from_args(args: &[OsString]) -> Option<Self> {
        args.iter().find_map(|a| Self::from_arg(a))
    }

    fn from_arg(arg: &OsStr) -> Option<Self> {
        // The scheme is plain ASCII, so an argument that is no text cannot
        // hide one here.
        let start = arg.as_encoded_bytes().get(..=SCHEME.len())?;
        let ours = start.strip_suffix(b":")?;
        ours.eq_ignore_ascii_case(SCHEME.as_bytes())
            .then(|| arg.to_str().map_or(Self::Bad, Self::parse))
    }

    /// Reads a `deckly:` address. Exactly one form is known; everything else
    /// is [`Link::Bad`], also a valid ID with anything around it.
    pub fn parse(url: &str) -> Self {
        url.strip_prefix(INSTALL)
            .map_or(Self::Bad, |id| Self::Plugin(id.to_owned()))
            .checked()
    }

    /// The same link, with an ID that cannot be one taken out. `valid_id`
    /// also limits the length.
    pub fn checked(self) -> Self {
        match self {
            Self::Plugin(id) if deckly_catalog::valid_id(&id) => Self::Plugin(id),
            _ => Self::Bad,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn args(list: &[&str]) -> Vec<OsString> {
        list.iter().map(OsString::from).collect()
    }

    #[test]
    fn a_link_names_a_plugin() {
        for id in ["com.auuruum.dice", "com.example.My-Plugin_2", "x"] {
            let link = Link::parse(&format!("deckly://install/{id}"));
            assert_eq!(link, Link::Plugin(id.into()));
        }
        let longest = "a".repeat(128);
        assert_eq!(
            Link::parse(&format!("{INSTALL}{longest}")),
            Link::Plugin(longest)
        );
    }

    #[test]
    fn nothing_but_a_valid_id_is_accepted() {
        let too_long = format!("{INSTALL}{}", "a".repeat(129));
        let huge = format!("{INSTALL}{}", "a".repeat(5_000_000));
        for bad in [
            "",
            "deckly:",
            "deckly://",
            "deckly://install",
            "deckly://install/",
            "deckly://install//com.example.a",
            "deckly://install/com.example.a/",
            "deckly://install/com.example.a?from=https://example.com/x",
            "deckly://install/com.example.a#x",
            "deckly://install/https://example.com/x.decklyPlugin",
            "deckly://install/../../etc/passwd",
            "deckly://install/..",
            "deckly://install/.hidden",
            "deckly://install/com.example.",
            "deckly://install/com%2eexample.a",
            "deckly://install/com.example.a b",
            "deckly://install/com.example.a\n",
            "deckly://install/com.example.a\0",
            "deckly://install/com.exämple.a",
            "deckly://remove/com.example.a",
            "deckly:install/com.example.a",
            "https://example.com/deckly://install/com.example.a",
            &too_long,
            &huge,
        ] {
            let shown: String = bad.chars().take(80).collect();
            assert_eq!(Link::parse(bad), Link::Bad, "{shown}");
        }
    }

    #[test]
    fn links_are_found_among_the_arguments() {
        let link = "deckly://install/com.example.a";
        let found = Some(Link::Plugin("com.example.a".into()));
        assert_eq!(Link::from_args(&args(&[link])), found);
        assert_eq!(Link::from_args(&args(&["--other", link])), found);
        assert_eq!(Link::from_args(&args(&["DECKLY:x"])), Some(Link::Bad));
        for other in ["", "deckly", "--start-in-tray", "decklyx:", "/a/deckly:x"] {
            assert_eq!(Link::from_args(&args(&[other])), None, "{other}");
        }
        assert_eq!(Link::from_args(&[]), None);
    }

    #[cfg(unix)]
    #[test]
    fn a_link_that_is_no_text_is_a_bad_one() {
        use std::os::unix::ffi::OsStringExt;
        let odd = OsString::from_vec(b"deckly://install/\xff".to_vec());
        assert_eq!(Link::from_args(&[odd]), Some(Link::Bad));
    }

    #[test]
    fn a_link_from_another_process_is_checked_again() {
        let link = |id: &str| Link::Plugin(id.into()).checked();
        assert_eq!(link("com.example.a"), Link::Plugin("com.example.a".into()));
        assert_eq!(link("../x"), Link::Bad);
        assert_eq!(Link::Bad.checked(), Link::Bad);
    }
}
