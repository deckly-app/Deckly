//! One Deckly at a time. A closed window leaves Deckly running in the tray,
//! so starting the program again must bring that window back instead of
//! opening the devices a second time.
//!
//! The first instance holds a lock on a file in the settings folder; the
//! system releases it however the process ends. It also listens on a local
//! port, which a later start connects to. That start sends one line: the
//! link it was opened with, if there is one, and what the desktop gave it to
//! bring a window to the front ([`Activation`]). A connection that carries no
//! data only shows the window.
//!
//! The plugin tool (`deckly-cli`) uses the same port to restart a plugin
//! after a build: it sends one control line (see
//! `deckly_plugin_host::proto::dev`) with the token Deckly writes at start
//! into a file only the user can read. Restarting plugins is more than
//! showing a window, so a line without that token is refused. The line of a
//! later start needs it too: web pages can reach local ports.

use super::activation::Activation;
use crate::link::Link;
use deckly_plugin_host::proto::dev::{self, Control};
use serde::{Deserialize, Serialize};
use std::fs::{self, File, TryLockError};
use std::io::{self, BufRead, BufReader, Read, Write};
use std::net::{Ipv4Addr, SocketAddr, TcpListener, TcpStream};
use std::path::Path;
use std::time::{Duration, Instant};

const LOCK: &str = "instance.lock";
/// The lock is mandatory on Windows, so the port has its own file.
const PORT: &str = dev::PORT_FILE;
/// How long a connection may take to send its control line; one that
/// sends nothing in time is a later start asking for the window.
const READ_TIMEOUT: Duration = Duration::from_secs(2);
/// The first word of a later start's line, with the format version.
const START_PREFIX: &str = "deckly-start 1 ";
/// Largest line of either kind. A start holds a plugin ID and two
/// activation tokens, all of them limited.
const MAX_LINE_BYTES: usize = 4096;
/// How long a link waits for a Deckly that is only just starting.
const LINK_WAIT: Duration = Duration::from_secs(5);
const LINK_RETRY: Duration = Duration::from_millis(200);

/// What a start of the program brings along.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct Start {
    pub link: Option<Link>,
    #[serde(default)]
    pub activation: Activation,
}

impl Start {
    fn line(&self, token: &str) -> Option<String> {
        let start = serde_json::to_string(self).ok()?;
        Some(format!("{START_PREFIX}{token} {start}\n"))
    }

    /// Reads what follows [`START_PREFIX`]: the token it carries, and the
    /// start with everything in it checked again.
    fn parse(rest: &str) -> Result<(&str, Self), String> {
        let (token, start) = rest.trim_end().split_once(' ').ok_or("no token")?;
        let start: Self = serde_json::from_str(start).map_err(|_| "not a start")?;
        let start = Self {
            link: start.link.map(Link::checked),
            activation: start.activation.checked(),
        };
        Ok((token, start))
    }
}

/// The held lock. It is released explicitly: a child process that is just
/// being started has a copy of the open file for a moment, and closing only
/// our own would leave the lock held until that copy is gone too.
struct Lock(File);

impl Drop for Lock {
    fn drop(&mut self) {
        let _ = self.0.unlock();
    }
}

pub struct Instance {
    lock: Lock,
    listener: TcpListener,
    token: String,
}

/// Returns `None` when another Deckly runs; it was asked to show its window
/// and got `start`.
///
/// A Deckly started by an update waits up to `wait` for the old one to
/// quit and release the lock, instead of showing the old window.
pub fn claim(dir: &Path, wait: Duration, start: &Start) -> io::Result<Option<Instance>> {
    fs::create_dir_all(dir)?;
    let lock = File::options()
        .create(true)
        .truncate(false)
        .write(true)
        .open(dir.join(LOCK))?;
    let deadline = Instant::now() + wait;
    loop {
        match lock.try_lock() {
            Ok(()) => break,
            Err(TryLockError::WouldBlock) if Instant::now() < deadline => {
                std::thread::sleep(Duration::from_millis(200));
            }
            Err(TryLockError::WouldBlock) => {
                show_first(dir, start);
                return Ok(None);
            }
            Err(TryLockError::Error(e)) => return Err(e),
        }
    }
    let lock = Lock(lock);
    let listener = TcpListener::bind((Ipv4Addr::LOCALHOST, 0))?;
    let token = uuid::Uuid::new_v4().simple().to_string();
    write_private(&dir.join(dev::TOKEN_FILE), &token)?;
    fs::write(dir.join(PORT), listener.local_addr()?.port().to_string())?;
    Ok(Some(Instance {
        lock,
        listener,
        token,
    }))
}

/// Writes a file only its owner can read (on Unix; on Windows the settings
/// folder is the user's own).
fn write_private(path: &Path, text: &str) -> io::Result<()> {
    let _ = fs::remove_file(path);
    let mut options = File::options();
    options.write(true).create_new(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt;
        options.mode(0o600);
    }
    options.open(path)?.write_all(text.as_bytes())
}

/// A first instance still starting has no port yet. Its window opens anyway,
/// so only a link waits for it.
fn show_first(dir: &Path, start: &Start) {
    super::activation::allow_other_process();
    let deadline = Instant::now() + LINK_WAIT;
    while !hand_over(dir, start) {
        if start.link.is_none() {
            return;
        }
        if Instant::now() >= deadline {
            // The one that runs may be older than the links. It can at
            // least show its window.
            hand_over(dir, &Start::default());
            return;
        }
        std::thread::sleep(LINK_RETRY);
    }
}

/// Whether the first instance heard this start.
fn hand_over(dir: &Path, start: &Start) -> bool {
    let port = fs::read_to_string(dir.join(PORT))
        .ok()
        .and_then(|text| text.trim().parse::<u16>().ok());
    let Some(port) = port else {
        return false;
    };
    let address = SocketAddr::from((Ipv4Addr::LOCALHOST, port));
    let connect = || TcpStream::connect_timeout(&address, Duration::from_secs(1));
    let sent = fs::read_to_string(dir.join(dev::TOKEN_FILE))
        .ok()
        .and_then(|token| start.line(token.trim()))
        .and_then(|line| {
            let mut stream = connect().ok()?;
            stream.set_read_timeout(Some(READ_TIMEOUT)).ok()?;
            stream.write_all(line.as_bytes()).ok()?;
            let mut answer = String::new();
            let limit = dev::MAX_CONTROL_BYTES as u64;
            BufReader::new(stream.take(limit))
                .read_line(&mut answer)
                .ok()?;
            dev::parse_answer(&answer).ok()
        });
    // A Deckly from before an update knows no such line, but shows its
    // window for a connection without one.
    sent.is_some() || (start.link.is_none() && connect().is_ok())
}

/// What a connection asks for.
enum Request {
    Start(Start),
    Control(Control),
    /// A control line that cannot be served, with the answer.
    Refused(String),
}

/// Reads one connection: nothing, or the line of a later start or of the
/// plugin tool.
fn read_request(stream: &TcpStream, token: &str) -> Request {
    let _ = stream.set_read_timeout(Some(READ_TIMEOUT));
    let mut line = String::new();
    let limit = MAX_LINE_BYTES as u64 + 1;
    let read = BufReader::new(stream.take(limit)).read_line(&mut line);
    if line.is_empty() {
        // An older Deckly started again; a read error or timeout counts too.
        return Request::Start(Start::default());
    }
    if read.is_err() || !line.ends_with('\n') {
        return Request::Refused("the line was cut off".into());
    }
    let parsed = match line.strip_prefix(START_PREFIX) {
        Some(rest) => {
            Start::parse(rest).map(|(sent, start)| (sent.to_owned(), Request::Start(start)))
        }
        None => Control::parse(&line).map(|(sent, control)| (sent, Request::Control(control))),
    };
    match parsed {
        Ok((sent, request)) if same(sent.as_bytes(), token.as_bytes()) => request,
        Ok(_) => Request::Refused(format!(
            "wrong token; the tool reads it from {} in Deckly's settings folder",
            dev::TOKEN_FILE
        )),
        Err(e) => Request::Refused(e),
    }
}

/// Compares two tokens in time that does not depend on where they differ.
fn same(a: &[u8], b: &[u8]) -> bool {
    a.len() == b.len() && a.iter().zip(b).fold(0u8, |d, (x, y)| d | (x ^ y)) == 0
}

impl Instance {
    /// Calls `started` for each later start, and `control` for each request
    /// from the plugin tool, for as long as the process runs. Requests are
    /// served one at a time.
    pub fn listen(
        self,
        started: impl Fn(Start) + Send + 'static,
        control: impl Fn(Control) -> Result<String, String> + Send + 'static,
    ) {
        let run = move || {
            let _lock = self.lock;
            for stream in self.listener.incoming() {
                let Ok(mut stream) = stream else {
                    continue;
                };
                let result = match read_request(&stream, &self.token) {
                    Request::Start(start) => {
                        started(start);
                        Ok("showing the window".into())
                    }
                    Request::Control(c) => control(c),
                    Request::Refused(e) => Err(e),
                };
                let _ = stream.write_all(dev::answer(&result).as_bytes());
            }
        };
        if let Err(e) = std::thread::Builder::new()
            .name("deckly-instance".into())
            .spawn(run)
        {
            eprintln!("deckly: cannot watch for later starts: {e}");
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::mpsc::channel;

    fn folder(name: &str) -> std::path::PathBuf {
        std::env::temp_dir().join(format!("deckly-{name}-{}", std::process::id()))
    }

    #[test]
    fn a_second_start_shows_the_first() {
        let dir = folder("second-start");
        let first = claim(&dir, Duration::ZERO, &Start::default())
            .unwrap()
            .unwrap();
        let (tx, rx) = channel();
        first.listen(
            move |start| {
                let _ = tx.send(start);
            },
            |_| Err("not here".into()),
        );
        assert!(
            claim(&dir, Duration::ZERO, &Start::default())
                .unwrap()
                .is_none()
        );
        rx.recv_timeout(Duration::from_secs(5)).unwrap();
    }

    #[test]
    fn a_second_start_hands_its_link_over() {
        let dir = folder("second-link");
        let first = claim(&dir, Duration::ZERO, &Start::default())
            .unwrap()
            .unwrap();
        let (tx, rx) = channel();
        let start = Start {
            link: Some(Link::Plugin("com.example.hello".into())),
            activation: Activation {
                wayland: Some("token".into()),
                x11: Some("a b/c_TIME123".into()),
            },
        };
        // It comes while the first one is only just starting.
        let port = fs::read(dir.join(PORT)).unwrap();
        fs::remove_file(dir.join(PORT)).unwrap();
        let second = {
            let (dir, start) = (dir.clone(), start.clone());
            std::thread::spawn(move || claim(&dir, Duration::ZERO, &start).unwrap().is_none())
        };
        std::thread::sleep(Duration::from_millis(300));
        fs::write(dir.join(PORT), port).unwrap();
        first.listen(
            move |start| {
                let _ = tx.send(start);
            },
            |_| Err("not here".into()),
        );
        assert_eq!(rx.recv_timeout(Duration::from_secs(5)).unwrap(), start);
        assert!(second.join().unwrap());
        // Once.
        assert!(rx.recv_timeout(Duration::from_millis(500)).is_err());
    }

    #[test]
    fn a_start_from_elsewhere_is_refused_or_cleaned() {
        let dir = folder("odd-starts");
        let first = claim(&dir, Duration::ZERO, &Start::default())
            .unwrap()
            .unwrap();
        let (tx, rx) = channel();
        first.listen(
            move |start| {
                let _ = tx.send(start);
            },
            |_| Err("not here".into()),
        );
        let token = fs::read_to_string(dir.join(dev::TOKEN_FILE)).unwrap();
        let good = r#"{"link":{"plugin":"com.example.a"}}"#;
        for bad in [
            format!("{START_PREFIX}wrong {good}\n"),
            format!("{START_PREFIX}{good}\n"),
            format!("{START_PREFIX}{token}\n"),
            format!("{START_PREFIX}{token} {{\"link\":7}}\n"),
            format!("{START_PREFIX}{token} {}\n", "[".repeat(3000)),
            format!("{START_PREFIX}{token} {}\n", "x".repeat(MAX_LINE_BYTES)),
            "GET / HTTP/1.1\n".into(),
        ] {
            assert!(ask(&dir, &bad).is_err(), "{bad}");
        }
        assert!(rx.try_recv().is_err());
        let odd = r#"{"link":{"plugin":"../x"},"activation":{"wayland":"a\nb"}}"#;
        ask(&dir, &format!("{START_PREFIX}{token} {odd}\n")).unwrap();
        let start = rx.recv_timeout(Duration::from_secs(5)).unwrap();
        assert_eq!(start.link, Some(Link::Bad));
        assert_eq!(start.activation, Activation::default());
    }

    /// Sends a line as the plugin tool does and reads the answer.
    fn ask(dir: &Path, line: &str) -> Result<String, String> {
        let port: u16 = fs::read_to_string(dir.join(PORT))
            .unwrap()
            .trim()
            .parse()
            .unwrap();
        let mut stream = TcpStream::connect((Ipv4Addr::LOCALHOST, port)).unwrap();
        stream.write_all(line.as_bytes()).unwrap();
        let mut answer = String::new();
        BufReader::new(stream).read_line(&mut answer).unwrap();
        dev::parse_answer(&answer)
    }

    #[test]
    fn the_plugin_tool_restarts_plugins_with_the_token() {
        let dir = folder("control");
        let first = claim(&dir, Duration::ZERO, &Start::default())
            .unwrap()
            .unwrap();
        let (tx, rx) = channel();
        first.listen(
            |_| panic!("a control line does not show the window"),
            move |c| {
                let _ = tx.send(c);
                Ok("restarted".into())
            },
        );
        let token = fs::read_to_string(dir.join(dev::TOKEN_FILE)).unwrap();
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            let mode = fs::metadata(dir.join(dev::TOKEN_FILE))
                .unwrap()
                .permissions()
                .mode();
            assert_eq!(mode & 0o077, 0, "{mode:o}");
        }
        let reload = Control::Reload("com.example.hello".into());
        assert_eq!(ask(&dir, &reload.line(&token)), Ok("restarted".into()));
        assert_eq!(rx.recv_timeout(Duration::from_secs(5)).unwrap(), reload);
        let wrong = ask(&dir, &reload.line("not-the-token")).unwrap_err();
        assert!(wrong.contains("token"), "{wrong}");
        assert!(ask(&dir, "deckly-control 1 x format c:\n").is_err());
        assert!(rx.try_recv().is_err());
    }

    #[test]
    fn a_released_lock_can_be_claimed_again() {
        let dir = folder("released");
        drop(
            claim(&dir, Duration::ZERO, &Start::default())
                .unwrap()
                .unwrap(),
        );
        assert!(
            claim(&dir, Duration::ZERO, &Start::default())
                .unwrap()
                .is_some()
        );
    }

    #[test]
    fn a_copy_of_the_open_file_does_not_keep_the_lock() {
        let dir = folder("copied");
        let first = claim(&dir, Duration::ZERO, &Start::default())
            .unwrap()
            .unwrap();
        // What a child process has between its start and its own program.
        let _copy = first.lock.0.try_clone().unwrap();
        drop(first);
        assert!(
            claim(&dir, Duration::ZERO, &Start::default())
                .unwrap()
                .is_some()
        );
    }

    #[test]
    fn an_updated_start_waits_for_the_old_one_to_quit() {
        let dir = folder("after-update");
        let first = claim(&dir, Duration::ZERO, &Start::default())
            .unwrap()
            .unwrap();
        let quit = std::thread::spawn(move || {
            std::thread::sleep(Duration::from_millis(300));
            drop(first);
        });
        assert!(
            claim(&dir, Duration::from_secs(10), &Start::default())
                .unwrap()
                .is_some()
        );
        quit.join().unwrap();
    }

    #[test]
    fn a_damaged_port_file_does_not_stop_the_second_start() {
        let dir = folder("damaged-port");
        let _first = claim(&dir, Duration::ZERO, &Start::default())
            .unwrap()
            .unwrap();
        fs::write(dir.join(PORT), "not a port").unwrap();
        assert!(
            claim(&dir, Duration::ZERO, &Start::default())
                .unwrap()
                .is_none()
        );
    }
}
