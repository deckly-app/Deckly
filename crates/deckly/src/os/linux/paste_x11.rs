//! Pasting on X11, where a clipboard lives in the window that owns it. What is
//! there is read from its owner, Deckly takes its place with the text, the
//! paste key is pressed, and Deckly then offers what it read until something
//! else is copied. Terminals paste the primary selection on Shift+Insert, so
//! that is treated the same way, as on Wayland (`paste.rs`).

use super::Failure;
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};
use x11rb::connection::{Connection, RequestConnection};
use x11rb::protocol::Event;
use x11rb::protocol::xproto::{
    Atom, AtomEnum, ConnectionExt as _, CreateWindowAux, EventMask, GetPropertyReply, PropMode,
    Property, SELECTION_NOTIFY_EVENT, SelectionNotifyEvent, SelectionRequestEvent, WindowClass,
};
use x11rb::rust_connection::RustConnection;
use x11rb::wrapper::ConnectionExt as _;
use x11rb::{COPY_FROM_PARENT, CURRENT_TIME, NONE};

const CLIPBOARD: usize = 0;
const PRIMARY: usize = 1;
const MAX_TARGETS: usize = 64;
const MAX_BYTES: usize = 32 * 1024 * 1024;
/// How long reading both selections may hold up a key press.
const SAVE_TIME: Duration = Duration::from_millis(400);
/// How long a program gets to ask for the text.
const ANSWER_TIME: Duration = Duration::from_millis(400);
/// It may ask more than once; the old content returns after this.
const READ_GAP: Duration = Duration::from_millis(100);
const POLL: Duration = Duration::from_millis(2);

/// One paste at a time: a second would save the first one's text as the
/// user's clipboard.
static BUSY: Mutex<()> = Mutex::new(());

/// What an owner answers for one target.
#[derive(Clone)]
struct Answer {
    target: Atom,
    kind: Atom,
    format: u8,
    bytes: Arc<[u8]>,
}

type Content = Vec<Answer>;

fn unavailable(e: impl std::fmt::Display) -> Failure {
    Failure::Unavailable(e.to_string())
}

fn failed(e: impl std::fmt::Display) -> Failure {
    Failure::Failed(e.to_string())
}

struct Atoms {
    selections: [Atom; 2],
    targets: Atom,
    incr: Atom,
    /// The property answers come in.
    transfer: Atom,
    /// Targets that ask the owner to do something, or tell about the others.
    not_content: Vec<Atom>,
    utf8: Atom,
    /// Names programs ask for text by, besides `utf8`.
    text: Vec<Atom>,
    history_hint: Atom,
}

struct Selections {
    connection: RustConnection,
    window: u32,
    atoms: Atoms,
    /// The largest answer that fits in one property.
    most: usize,
    /// What Deckly offers, by selection; `None` when it is not the owner.
    offered: [Option<Content>; 2],
    asked: bool,
}

impl Selections {
    fn new() -> Result<Self, Failure> {
        let (connection, screen) = x11rb::connect(None).map_err(unavailable)?;
        let root = connection
            .setup()
            .roots
            .get(screen)
            .map(|s| s.root)
            .ok_or_else(|| unavailable("no X screen"))?;
        let window = connection.generate_id().map_err(unavailable)?;
        let aux = CreateWindowAux::new().event_mask(EventMask::PROPERTY_CHANGE);
        let class = WindowClass::INPUT_ONLY;
        // Never mapped, so never on screen.
        connection
            .create_window(
                0,
                window,
                root,
                -1,
                -1,
                1,
                1,
                0,
                class,
                COPY_FROM_PARENT,
                &aux,
            )
            .map_err(unavailable)?;
        let atom = |name: &str| -> Result<Atom, Failure> {
            let cookie = connection.intern_atom(false, name.as_bytes());
            Ok(cookie
                .map_err(unavailable)?
                .reply()
                .map_err(unavailable)?
                .atom)
        };
        let targets = atom("TARGETS")?;
        let atoms = Atoms {
            selections: [atom("CLIPBOARD")?, AtomEnum::PRIMARY.into()],
            targets,
            incr: atom("INCR")?,
            transfer: atom("DECKLY_SELECTION")?,
            not_content: vec![
                targets,
                atom("TIMESTAMP")?,
                atom("MULTIPLE")?,
                atom("SAVE_TARGETS")?,
                atom("DELETE")?,
                atom("INSERT_SELECTION")?,
                atom("INSERT_PROPERTY")?,
            ],
            utf8: atom("UTF8_STRING")?,
            text: vec![
                atom("text/plain;charset=utf-8")?,
                atom("text/plain")?,
                atom("TEXT")?,
            ],
            history_hint: atom("x-kde-passwordManagerHint")?,
        };
        let most = connection.maximum_request_bytes().saturating_sub(1024);
        Ok(Self {
            connection,
            window,
            atoms,
            most,
            offered: [None, None],
            asked: false,
        })
    }

    fn next_event(&self, until: Instant) -> Result<Option<Event>, Failure> {
        loop {
            if let Some(event) = self.connection.poll_for_event().map_err(failed)? {
                return Ok(Some(event));
            }
            if Instant::now() >= until {
                return Ok(None);
            }
            std::thread::sleep(POLL);
        }
    }

    /// Reads and deletes the property an owner answers in.
    fn take(&self) -> Result<GetPropertyReply, Failure> {
        let limit = u32::try_from(MAX_BYTES / 4).unwrap_or(u32::MAX);
        self.connection
            .get_property(
                true,
                self.window,
                self.atoms.transfer,
                AtomEnum::ANY,
                0,
                limit,
            )
            .map_err(failed)?
            .reply()
            .map_err(failed)
    }

    /// Asks the owner of a selection for one target. `None` when it has no
    /// answer, or none in time or within the limit.
    fn ask(
        &self,
        selection: Atom,
        target: Atom,
        limit: usize,
        until: Instant,
    ) -> Result<Option<Answer>, Failure> {
        let transfer = self.atoms.transfer;
        self.connection
            .convert_selection(self.window, selection, target, transfer, CURRENT_TIME)
            .map_err(failed)?;
        self.connection.flush().map_err(failed)?;
        loop {
            match self.next_event(until)? {
                None => return Ok(None),
                Some(Event::SelectionNotify(e))
                    if e.selection == selection && e.target == target =>
                {
                    if e.property == NONE {
                        return Ok(None);
                    }
                    break;
                }
                Some(_) => {}
            }
        }
        let first = self.take()?;
        let mut answer = Answer {
            target,
            kind: first.type_,
            format: first.format,
            bytes: Arc::from(&[][..]),
        };
        let mut bytes = Vec::new();
        if first.type_ == self.atoms.incr {
            // Large content comes in pieces; an empty one ends it.
            loop {
                match self.next_event(until)? {
                    None => return Ok(None),
                    Some(Event::PropertyNotify(e))
                        if e.atom == transfer && e.state == Property::NEW_VALUE =>
                    {
                        let part = self.take()?;
                        if part.value.is_empty() {
                            break;
                        }
                        answer.kind = part.type_;
                        answer.format = part.format;
                        bytes.extend_from_slice(&part.value);
                        if bytes.len() > limit {
                            return Ok(None);
                        }
                    }
                    Some(_) => {}
                }
            }
        } else if first.bytes_after == 0 {
            bytes = first.value;
        } else {
            return Ok(None);
        }
        if bytes.len() > limit {
            return Ok(None);
        }
        answer.bytes = Arc::from(bytes);
        Ok(Some(answer))
    }

    /// What a selection holds: empty without an owner, `None` when it has an
    /// owner whose content could not be read.
    fn save(&self, which: usize, until: Instant) -> Result<Option<Content>, Failure> {
        let Some(&selection) = self.atoms.selections.get(which) else {
            return Ok(None);
        };
        let owner = self
            .connection
            .get_selection_owner(selection)
            .map_err(failed)?
            .reply()
            .map_err(failed)?
            .owner;
        if owner == NONE {
            return Ok(Some(Content::new()));
        }
        let Some(list) = self.ask(selection, self.atoms.targets, MAX_BYTES, until)? else {
            return Ok(None);
        };
        let mut left = MAX_BYTES;
        let mut content = Content::new();
        for target in in_saving_order(atoms(&list.bytes), &self.atoms) {
            if let Some(answer) = self.ask(selection, target, left.min(self.most), until)? {
                left -= answer.bytes.len();
                content.push(answer);
            }
        }
        Ok((!content.is_empty()).then_some(content))
    }

    /// Takes a selection with this content, or leaves it without an owner.
    fn offer(&mut self, which: usize, content: Content) -> Result<(), Failure> {
        let owner = if content.is_empty() {
            NONE
        } else {
            self.window
        };
        if let (Some(selection), Some(offered)) = (
            self.atoms.selections.get(which),
            self.offered.get_mut(which),
        ) {
            self.connection
                .set_selection_owner(owner, *selection, CURRENT_TIME)
                .map_err(failed)?;
            *offered = (owner != NONE).then_some(content);
        }
        self.connection.flush().map_err(failed)
    }

    fn text(&self, text: &str) -> Content {
        let bytes: Arc<[u8]> = Arc::from(text.as_bytes());
        let answer = |target, kind| Answer {
            target,
            kind,
            format: 8,
            bytes: bytes.clone(),
        };
        let utf8 = self.atoms.utf8;
        let mut content = vec![answer(utf8, utf8)];
        content.extend(self.atoms.text.iter().map(|&target| answer(target, utf8)));
        // This one is Latin-1 by definition.
        if text.is_ascii() {
            let string = AtomEnum::STRING.into();
            content.push(answer(string, string));
        }
        content.push(Answer {
            target: self.atoms.history_hint,
            kind: AtomEnum::STRING.into(),
            format: 8,
            bytes: Arc::from(&b"secret"[..]),
        });
        content
    }

    fn handle(&mut self, event: &Event) -> Result<(), Failure> {
        let place = |atoms: &Atoms, selection| {
            atoms
                .selections
                .iter()
                .position(|known| *known == selection)
        };
        match event {
            Event::SelectionClear(e) if e.owner == self.window => {
                let which = place(&self.atoms, e.selection);
                if let Some(offered) = which.and_then(|w| self.offered.get_mut(w)) {
                    *offered = None;
                }
                Ok(())
            }
            Event::SelectionRequest(e) => {
                let which = place(&self.atoms, e.selection);
                let content = which
                    .and_then(|w| self.offered.get(w))
                    .and_then(Option::as_ref);
                let given = match content {
                    Some(content) => self.answer(e, content)?,
                    None => false,
                };
                self.asked |= given && e.target != self.atoms.targets;
                Ok(())
            }
            _ => Ok(()),
        }
    }

    /// Whether the program got what it asked for.
    fn answer(&self, request: &SelectionRequestEvent, content: &Content) -> Result<bool, Failure> {
        // Old programs name no property and mean the target's name.
        let property = match request.property {
            NONE => request.target,
            property => property,
        };
        let to = request.requestor;
        let found = content.iter().find(|a| a.target == request.target);
        let given = if request.target == self.atoms.targets {
            let list: Vec<Atom> = std::iter::once(self.atoms.targets)
                .chain(content.iter().map(|a| a.target))
                .collect();
            self.connection
                .change_property32(PropMode::REPLACE, to, property, AtomEnum::ATOM, &list)
                .map_err(failed)?;
            true
        } else if let Some(answer) = found {
            let unit = usize::from(answer.format.max(8) / 8);
            let count = u32::try_from(answer.bytes.len() / unit).map_err(failed)?;
            self.connection
                .change_property(
                    PropMode::REPLACE,
                    to,
                    property,
                    answer.kind,
                    answer.format.max(8),
                    count,
                    &answer.bytes,
                )
                .map_err(failed)?;
            true
        } else {
            false
        };
        let notice = SelectionNotifyEvent {
            response_type: SELECTION_NOTIFY_EVENT,
            sequence: 0,
            time: request.time,
            requestor: to,
            selection: request.selection,
            target: request.target,
            property: if given { property } else { NONE },
        };
        self.connection
            .send_event(false, to, EventMask::NO_EVENT, notice)
            .map_err(failed)?;
        self.connection.flush().map_err(failed)?;
        Ok(given)
    }

    /// Answers programs until `done` or the deadline.
    fn serve(&mut self, until: Instant, done: impl Fn(&Self) -> bool) -> Result<(), Failure> {
        while !done(self) {
            match self.next_event(until)? {
                Some(event) => self.handle(&event)?,
                None => break,
            }
        }
        Ok(())
    }

    /// Keeps offering the restored content from now on.
    fn keep_offering(mut self) -> Result<(), Failure> {
        if self.offered.iter().all(Option::is_none) {
            return Ok(());
        }
        std::thread::Builder::new()
            .name("deckly-clipboard".into())
            .spawn(move || {
                while self.offered.iter().any(Option::is_some)
                    && let Ok(event) = self.connection.wait_for_event()
                    && self.handle(&event).is_ok()
                {}
            })
            .map(|_| ())
            .map_err(failed)
    }
}

/// The atoms in a property of format 32.
fn atoms(bytes: &[u8]) -> Vec<Atom> {
    bytes
        .as_chunks::<4>()
        .0
        .iter()
        .take(MAX_TARGETS)
        .map(|atom| Atom::from_ne_bytes(*atom))
        .collect()
}

/// Text first: it is what the user is most likely to miss, and a large image
/// must not use up the time for it.
fn in_saving_order(mut targets: Vec<Atom>, atoms: &Atoms) -> Vec<Atom> {
    targets.retain(|target| !atoms.not_content.contains(target));
    targets.sort_by_key(|target| {
        let text = *target == atoms.utf8
            || *target == Atom::from(AtomEnum::STRING)
            || atoms.text.contains(target);
        !text
    });
    targets
}

/// Pastes `text` with `press`, which sends the key. `Unavailable` means the
/// clipboard was not touched and nothing was pressed.
pub fn paste(text: &str, press: impl FnOnce() -> Result<(), Failure>) -> Result<(), Failure> {
    let _busy = BUSY.lock().unwrap_or_else(|e| e.into_inner());
    let mut selections = Selections::new()?;
    let until = Instant::now() + SAVE_TIME;
    let read = |which| match selections.save(which, until) {
        Ok(content) => Ok(content),
        Err(Failure::Failed(e) | Failure::Unavailable(e)) => Err(unavailable(e)),
    };
    let clipboard =
        read(CLIPBOARD)?.ok_or_else(|| unavailable("the clipboard could not be saved"))?;
    // Only the text marked last: losing that is the lesser harm.
    let primary = read(PRIMARY)?.unwrap_or_default();

    let ours = selections.text(text);
    selections.offer(CLIPBOARD, ours.clone())?;
    selections.offer(PRIMARY, ours)?;
    selections.connection.sync().map_err(failed)?;
    let pressed = press();
    let served = if pressed.is_ok() {
        selections
            .serve(Instant::now() + ANSWER_TIME, |s| s.asked)
            .and_then(|()| selections.serve(Instant::now() + READ_GAP, |_| false))
    } else {
        selections.serve(Instant::now(), |_| false)
    };
    let mut restored = Ok(());
    for (which, content) in [(CLIPBOARD, clipboard), (PRIMARY, primary)] {
        // Something copied in the meantime is newer than what was saved.
        if selections.offered.get(which).is_some_and(Option::is_some) {
            restored = restored.and(selections.offer(which, content));
        }
    }
    pressed
        .and(served)
        .and(restored)
        .and(selections.keep_offering())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn known() -> Atoms {
        Atoms {
            selections: [1000, AtomEnum::PRIMARY.into()],
            targets: 1001,
            incr: 1002,
            transfer: 1003,
            not_content: vec![1001, 1004],
            utf8: 1005,
            text: vec![1006, 1007],
            history_hint: 1008,
        }
    }

    #[test]
    fn text_is_saved_first_and_requests_to_the_owner_never() {
        let string = Atom::from(AtomEnum::STRING);
        let targets = vec![2000, 1001, 1006, 1004, 2001, string, 1005];
        assert_eq!(
            in_saving_order(targets, &known()),
            [1006, string, 1005, 2000, 2001]
        );
    }

    #[test]
    fn a_damaged_list_of_targets_is_harmless() {
        let mut bytes = Vec::new();
        bytes.extend(7u32.to_ne_bytes());
        bytes.extend([1, 2]);
        assert_eq!(atoms(&bytes), [7]);
        assert!(atoms(&[]).is_empty());
        assert_eq!(atoms(&[0; 4096]).len(), MAX_TARGETS);
    }
}
