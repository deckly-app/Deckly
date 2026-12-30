//! Pasting text through the clipboard without losing what the user copied:
//! the content is read, the text takes its place, the paste key is pressed,
//! and the content goes back. When it cannot be read whole, the clipboard is
//! left alone and the text is typed.
//!
//! Windows and macOS share this; there the system keeps the clipboard. On
//! Linux it lives in the program that offers it (`linux/paste.rs` and
//! `linux/paste_x11.rs`).

use std::sync::Mutex;
use std::time::Duration;

/// How long the focused program gets to read the text. Nothing tells when it
/// has: a program that is slower pastes what the user had copied.
const READ_TIME: Duration = Duration::from_millis(400);

/// The most clipboard content that is held in memory meanwhile.
#[cfg_attr(test, allow(dead_code))]
pub const MAX_BYTES: usize = 64 * 1024 * 1024;

/// One paste at a time: a second would take the first one's text for the
/// user's clipboard.
static BUSY: Mutex<()> = Mutex::new(());

/// The system's clipboard, or a test's.
pub trait Clipboard {
    type Content;

    /// All of what is there; an error when any of it cannot be put back.
    fn read(&mut self) -> Result<Self::Content, String>;
    fn write(&mut self, content: &Self::Content) -> Result<(), String>;
    /// Marked as passing through, for clipboard histories.
    fn write_text(&mut self, text: &str) -> Result<(), String>;
    /// Changes with every change of the clipboard.
    fn version(&self) -> i64;
}

/// Pastes `text` with `press`, which sends the paste key, or types it.
pub fn paste_or_type<C: Clipboard>(
    clipboard: &mut C,
    text: &str,
    press: impl FnOnce() -> Result<(), String>,
    type_text: impl FnOnce(&str) -> Result<(), String>,
) -> Result<(), String> {
    paste(clipboard, text, press, READ_TIME).unwrap_or_else(|why| {
        eprintln!("deckly: typing the text instead of pasting it: {why}");
        type_text(text)
    })
}

/// The outer error means that nothing was pressed and the clipboard holds
/// what it held.
fn paste<C: Clipboard>(
    clipboard: &mut C,
    text: &str,
    press: impl FnOnce() -> Result<(), String>,
    wait: Duration,
) -> Result<Result<(), String>, String> {
    let _busy = BUSY.lock().unwrap_or_else(|e| e.into_inner());
    let saved = clipboard.read()?;
    if let Err(why) = clipboard.write_text(text) {
        // It may have been emptied before it failed.
        clipboard.write(&saved)?;
        return Err(why);
    }
    let ours = clipboard.version();
    let pressed = press();
    if pressed.is_ok() {
        std::thread::sleep(wait);
    }
    // Something copied in the meantime is newer than what was saved.
    let restored = if clipboard.version() == ours {
        clipboard
            .write(&saved)
            .map_err(|e| format!("the clipboard could not be put back: {e}"))
    } else {
        Ok(())
    };
    Ok(pressed.and(restored))
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::cell::RefCell;

    #[derive(Default)]
    struct Fake {
        content: String,
        version: i64,
        /// What a `read`, `write_text` or `write` answers instead.
        unreadable: bool,
        refuses_text: bool,
        refuses_content: bool,
    }

    impl Clipboard for RefCell<Fake> {
        type Content = String;

        fn read(&mut self) -> Result<String, String> {
            let fake = self.get_mut();
            if fake.unreadable {
                return Err("a format that cannot be kept".into());
            }
            Ok(fake.content.clone())
        }

        fn write(&mut self, content: &String) -> Result<(), String> {
            let fake = self.get_mut();
            if fake.refuses_content {
                return Err("busy".into());
            }
            fake.content.clone_from(content);
            fake.version += 1;
            Ok(())
        }

        fn write_text(&mut self, text: &str) -> Result<(), String> {
            let fake = self.get_mut();
            fake.content.clear();
            fake.version += 1;
            if fake.refuses_text {
                return Err("busy".into());
            }
            text.clone_into(&mut fake.content);
            Ok(())
        }

        fn version(&self) -> i64 {
            self.borrow().version
        }
    }

    fn holding(content: &str) -> RefCell<Fake> {
        RefCell::new(Fake {
            content: content.into(),
            ..Fake::default()
        })
    }

    #[test]
    fn the_users_clipboard_comes_back_after_a_paste() {
        let mut clipboard = holding("mine");
        let done = paste(&mut clipboard, "test", || Ok(()), Duration::ZERO);
        assert_eq!(done, Ok(Ok(())));
        assert_eq!(clipboard.borrow().content, "mine");
    }

    #[test]
    fn it_comes_back_also_when_the_key_cannot_be_pressed() {
        let mut clipboard = holding("mine");
        let done = paste(
            &mut clipboard,
            "test",
            || Err("blocked".into()),
            Duration::ZERO,
        );
        assert_eq!(done, Ok(Err("blocked".into())));
        assert_eq!(clipboard.borrow().content, "mine");
    }

    #[test]
    fn what_cannot_be_kept_is_never_replaced() {
        for refuses_text in [false, true] {
            let mut clipboard = holding("mine");
            clipboard.get_mut().unreadable = !refuses_text;
            clipboard.get_mut().refuses_text = refuses_text;
            let typed = RefCell::new(String::new());
            let press = || -> Result<(), String> { panic!("nothing was there to paste") };
            let done = paste_or_type(&mut clipboard, "test", press, |text| {
                typed.borrow_mut().push_str(text);
                Ok(())
            });
            assert_eq!(done, Ok(()));
            assert_eq!(*typed.borrow(), "test");
            assert_eq!(clipboard.borrow().content, "mine");
        }
    }

    #[test]
    fn a_clipboard_that_did_not_come_back_is_told() {
        let mut clipboard = holding("mine");
        clipboard.get_mut().refuses_content = true;
        let done = paste(&mut clipboard, "test", || Ok(()), Duration::ZERO).unwrap();
        assert!(done.unwrap_err().contains("could not be put back"));
    }

    /// The version moves on without a write of ours.
    #[test]
    fn something_copied_meanwhile_stays() {
        struct Shared<'a>(&'a RefCell<Fake>);
        impl Clipboard for Shared<'_> {
            type Content = String;
            fn read(&mut self) -> Result<String, String> {
                Ok(self.0.borrow().content.clone())
            }
            fn write(&mut self, content: &String) -> Result<(), String> {
                self.0.borrow_mut().content.clone_from(content);
                Ok(())
            }
            fn write_text(&mut self, text: &str) -> Result<(), String> {
                self.0.borrow_mut().content = text.into();
                Ok(())
            }
            fn version(&self) -> i64 {
                self.0.borrow().version
            }
        }
        let clipboard = holding("mine");
        let press = || {
            let mut fake = clipboard.borrow_mut();
            fake.content = "newer".into();
            fake.version += 1;
            Ok(())
        };
        let done = paste(&mut Shared(&clipboard), "test", press, Duration::ZERO);
        assert_eq!(done, Ok(Ok(())));
        assert_eq!(clipboard.borrow().content, "newer");
    }
}
