//! Downloads one package from the address the signed catalog gives it, into
//! a file without a name. What arrives is counted and hashed on the way, and
//! nothing but the exact package is handed on. The small files of the
//! Marketplace itself (`site`) are read in the same way, into memory.
//!
//! Like Deckly's own updates this uses the system's `curl`, but its settings
//! file is not read and it follows no redirect by itself: each address is
//! checked here before it is asked. curl writes to a pipe, so it ends with
//! Deckly, and never writes more than was allowed.

use sha2::{Digest, Sha256};
use std::fs::File;
use std::io::{Read, Seek, Write};
use std::process::{Child, Stdio};
use std::sync::mpsc::{Receiver, RecvTimeoutError, sync_channel};
use std::time::{Duration, Instant};

/// Redirects followed. GitHub needs one from a release to its file, and one
/// more when the repository was renamed.
const MAX_HOPS: usize = 3;
/// A download that takes longer is given up.
const MAX_TIME: Duration = Duration::from_secs(30 * 60);
const MAX_HEAD_BYTES: usize = 64 * 1024;
const TOO_LARGE: &str = "The file is larger than Deckly allows.";
const CHUNK: usize = 64 * 1024;
/// How often a download that waits looks whether it was cancelled.
const POLL: Duration = Duration::from_millis(100);
const GITHUB: &str = "github.com";
/// Where GitHub keeps the files of releases.
const GITHUB_FILES: [&str; 2] = [
    "release-assets.githubusercontent.com",
    "objects.githubusercontent.com",
];

/// How packages are reached.
#[derive(Clone, Debug, Default)]
pub enum Route {
    /// At their own address.
    #[default]
    Web,
    /// Development and tests only: at the same path of this local server,
    /// `http://127.0.0.1:<port>`.
    #[cfg(any(test, feature = "test-marketplace"))]
    Local(String),
}

impl Route {
    fn start(&self, signed: &str) -> Result<String, String> {
        let (_, _path) = host_and_rest(signed)?;
        match self {
            Self::Web => Ok(signed.to_owned()),
            #[cfg(any(test, feature = "test-marketplace"))]
            Self::Local(server) => Ok(format!("{server}{_path}")),
        }
    }

    /// Whether the package at `signed` may come from `next`.
    pub(super) fn allows(&self, signed: &str, next: &str) -> Result<(), String> {
        match self {
            Self::Web => allowed(signed, next),
            #[cfg(any(test, feature = "test-marketplace"))]
            Self::Local(server) => next
                .strip_prefix(server.as_str())
                .filter(|path| path.starts_with('/'))
                .map(drop)
                .ok_or_else(|| "The test server sent Deckly somewhere else.".into()),
        }
    }

    fn protocol(&self) -> &'static str {
        match self {
            Self::Web => "=https",
            #[cfg(any(test, feature = "test-marketplace"))]
            Self::Local(_) => "=http",
        }
    }
}

/// The host of an https address, in lower case, and what follows it. Only
/// plain addresses: no user name, no other port.
fn host_and_rest(url: &str) -> Result<(String, &str), String> {
    let plain = url.bytes().all(|b| b.is_ascii_graphic() && b != b'\\');
    let rest = url.strip_prefix("https://").filter(|_| plain);
    let rest = rest.ok_or("The address of the package is not an https address.")?;
    let end = rest.find(['/', '?', '#']).unwrap_or(rest.len());
    let (host, path) = rest.split_at(end);
    let host = host.strip_suffix(":443").unwrap_or(host);
    let named = |b: u8| b.is_ascii_alphanumeric() || matches!(b, b'.' | b'-');
    if host.is_empty() || !host.bytes().all(named) {
        return Err("The address of the package names no plain host.".into());
    }
    Ok((host.to_ascii_lowercase(), path))
}

/// A redirect may stay on its host. From GitHub it may also go to where
/// GitHub keeps release files.
fn allowed(signed: &str, next: &str) -> Result<(), String> {
    let (home, _) = host_and_rest(signed)?;
    let (host, _) = host_and_rest(next)?;
    let github = home == GITHUB && GITHUB_FILES.contains(&host.as_str());
    if host == home || github {
        return Ok(());
    }
    Err(format!(
        "The download was sent on to {host}, which Deckly does not allow."
    ))
}

/// Why there is no package.
#[derive(Debug, PartialEq, Eq)]
pub enum Stop {
    Cancelled,
    Failed(String),
}

impl From<String> for Stop {
    fn from(why: String) -> Self {
        Self::Failed(why)
    }
}

impl From<&str> for Stop {
    fn from(why: &str) -> Self {
        Self::Failed(why.into())
    }
}

/// Downloads the package at `url` into `file`, which is empty. It has
/// exactly `size` bytes and this SHA-256, or this is an error. `go_on` hears
/// how many bytes there are, several times a second, and says whether to go
/// on.
pub fn package(
    route: &Route,
    url: &str,
    size: u64,
    sha256: &str,
    file: &mut File,
    go_on: &mut dyn FnMut(u64) -> bool,
) -> Result<(), Stop> {
    let (mut answer, head) = ask(route, url, size, MAX_TIME, &[], go_on)?;
    match head.status {
        200 => answer.body(head.body, size, sha256, file, go_on),
        404 | 410 => Err("The package is no longer where the catalog says.".into()),
        status => Err(format!("The server answered with error {status}.").into()),
    }
}

/// Reads a file of at most `max` bytes, within `time`. `Ok(None)` only when
/// the server says that there is none; whatever else is not the whole file is
/// an error.
pub fn small_file(
    route: &Route,
    url: &str,
    max: u64,
    time: Duration,
) -> Result<Option<Vec<u8>>, String> {
    // The name of the app and nothing else, and no answer from a cache on
    // the way that has not asked the host again.
    let extra = ["-A", "Deckly", "-H", "Cache-Control: no-cache"];
    let failed = |stop| match stop {
        Stop::Cancelled => "The download was cancelled.".to_owned(),
        Stop::Failed(why) => why,
    };
    // The answer to a missing file is a page of its own, which can be larger.
    let most = max.max(MAX_HEAD_BYTES as u64);
    let (mut answer, head) = ask(route, url, most, time, &extra, &mut |_| true).map_err(failed)?;
    match head.status {
        200 => {}
        404 => return Ok(None),
        status => return Err(format!("The server answered with error {status}.")),
    }
    let mut bytes = Vec::new();
    let mut next = Some(head.body);
    while let Some(more) = next {
        bytes.extend(more);
        if bytes.len() as u64 > max {
            return Err(TOO_LARGE.into());
        }
        next = answer.next(0, &mut |_| true).map_err(failed)?;
    }
    match answer.curl.wait().ok().and_then(|s| s.code()) {
        Some(0) => Ok(Some(bytes)),
        Some(63) => Err(TOO_LARGE.into()),
        _ => Err(answer.failure()),
    }
}

/// Asks for `url` and follows the redirects that `route` allows. The answer
/// is any other one.
fn ask(
    route: &Route,
    url: &str,
    size: u64,
    time: Duration,
    extra: &[&str],
    go_on: &mut dyn FnMut(u64) -> bool,
) -> Result<(Answer, Head), Stop> {
    let deadline = Instant::now() + time;
    let mut at = route.start(url)?;
    for _ in 0..=MAX_HOPS {
        let mut answer = Answer::ask(route, &at, size, deadline, extra)?;
        let head = answer.head(go_on)?;
        match head.status {
            301 | 302 | 303 | 307 | 308 => {
                let next = head
                    .location
                    .ok_or("The server sent Deckly on without saying where.")?;
                route.allows(url, &next)?;
                at = next;
            }
            _ => return Ok((answer, head)),
        }
    }
    Err("The server sent Deckly on too many times.".into())
}

struct Head {
    status: u16,
    location: Option<String>,
    /// What came right after it.
    body: Vec<u8>,
}

/// The answer to one request: a running curl. Dropping it ends curl.
struct Answer {
    curl: Child,
    chunks: Receiver<Vec<u8>>,
    deadline: Instant,
}

impl Drop for Answer {
    fn drop(&mut self) {
        let _ = self.curl.kill();
        let _ = self.curl.wait();
    }
}

impl Answer {
    fn ask(
        route: &Route,
        url: &str,
        size: u64,
        deadline: Instant,
        extra: &[&str],
    ) -> Result<Self, String> {
        // Rounded up: with 0, curl would wait for ever.
        let left = deadline.saturating_duration_since(Instant::now()).as_secs() + 1;
        let mut curl = crate::update::system_tool("curl");
        // `-q` has to be first. The address is taken as it is: no patterns,
        // no tidied path.
        curl.args(["-q", "--proto", route.protocol(), "-sS", "-i", "-N", "-g"])
            .args(["--path-as-is", "--suppress-connect-headers"])
            .args(["--connect-timeout", "20"])
            .args(["--speed-limit", "100", "--speed-time", "30"])
            .args(["--max-time", &left.to_string()])
            .args(["--max-filesize", &size.to_string()])
            .args(extra)
            .args(["--url", url])
            .stdin(Stdio::null())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped());
        crate::ffmpeg::process::no_window(&mut curl);
        let mut curl = curl
            .spawn()
            .map_err(|e| format!("Deckly cannot run curl to download it: {e}"))?;
        // A few chunks at most wait here, so the size is checked in time.
        let (send, chunks) = sync_channel(4);
        let out = curl.stdout.take();
        let answer = Self {
            curl,
            chunks,
            deadline,
        };
        std::thread::Builder::new()
            .name("deckly-download".into())
            .spawn(move || {
                let Some(mut out) = out else { return };
                let mut chunk = vec![0; CHUNK];
                loop {
                    let read = match out.read(&mut chunk) {
                        Err(e) if e.kind() == std::io::ErrorKind::Interrupted => continue,
                        read => read.unwrap_or(0),
                    };
                    let Some(bytes) = chunk.get(..read).filter(|b| !b.is_empty()) else {
                        return;
                    };
                    if send.send(bytes.to_vec()).is_err() {
                        return;
                    }
                }
            })
            .map_err(|e| format!("Deckly cannot start the download: {e}"))?;
        Ok(answer)
    }

    /// The next bytes; `None` at the end.
    fn next(
        &mut self,
        done: u64,
        go_on: &mut dyn FnMut(u64) -> bool,
    ) -> Result<Option<Vec<u8>>, Stop> {
        loop {
            if !go_on(done) {
                return Err(Stop::Cancelled);
            }
            if Instant::now() > self.deadline {
                return Err("The download took too long.".into());
            }
            match self.chunks.recv_timeout(POLL) {
                Ok(bytes) => return Ok(Some(bytes)),
                Err(RecvTimeoutError::Timeout) => {}
                Err(RecvTimeoutError::Disconnected) => return Ok(None),
            }
        }
    }

    fn head(&mut self, go_on: &mut dyn FnMut(u64) -> bool) -> Result<Head, Stop> {
        let mut bytes = Vec::new();
        loop {
            if let Some(end) = bytes.windows(4).position(|w| w == b"\r\n\r\n") {
                let body = bytes.split_off(end + 4);
                let (status, location) =
                    read_head(&bytes).ok_or("The server's answer cannot be read.")?;
                // Hints that come before the answer itself.
                if (100..200).contains(&status) {
                    bytes = body;
                    continue;
                }
                return Ok(Head {
                    status,
                    location,
                    body,
                });
            }
            if bytes.len() > MAX_HEAD_BYTES {
                return Err("The server's answer cannot be read.".into());
            }
            match self.next(0, go_on)? {
                Some(more) => bytes.extend(more),
                None => return Err(self.failure().into()),
            }
        }
    }

    fn body(
        &mut self,
        first: Vec<u8>,
        size: u64,
        sha256: &str,
        file: &mut File,
        go_on: &mut dyn FnMut(u64) -> bool,
    ) -> Result<(), Stop> {
        let unwritten = |e: std::io::Error| format!("The download cannot be saved: {e}");
        let mut hasher = Sha256::new();
        let mut done = 0u64;
        let mut next = Some(first);
        while let Some(bytes) = next {
            done += bytes.len() as u64;
            if done > size {
                return Err(
                    "The package is larger than the catalog says, so it was not used.".into(),
                );
            }
            hasher.update(&bytes);
            file.write_all(&bytes).map_err(unwritten)?;
            next = self.next(done, go_on)?;
        }
        if !self.curl.wait().is_ok_and(|status| status.success()) {
            return Err(self.failure().into());
        }
        if done < size {
            return Err("The package is smaller than the catalog says, so it was not used.".into());
        }
        let hash: String = hasher
            .finalize()
            .iter()
            .map(|b| format!("{b:02x}"))
            .collect();
        if !hash.eq_ignore_ascii_case(sha256) {
            return Err(
                "The package is not the one that was reviewed (its SHA-256 differs), so it was \
                 not used."
                    .into(),
            );
        }
        file.flush()
            .and_then(|()| file.rewind())
            .map_err(unwritten)?;
        Ok(())
    }

    /// What curl says went wrong, once it has ended.
    fn failure(&mut self) -> String {
        let status = self.curl.wait().ok().and_then(|s| s.code());
        if status == Some(63) {
            return "The package is larger than the catalog says, so it was not used.".into();
        }
        let mut text = Vec::new();
        if let Some(stderr) = self.curl.stderr.take() {
            let _ = stderr.take(4096).read_to_end(&mut text);
        }
        let text: String = String::from_utf8_lossy(&text)
            .trim()
            .chars()
            .map(|c| if c.is_control() { ' ' } else { c })
            .take(300)
            .collect();
        match text.as_str() {
            "" => "The download stopped early.".into(),
            text => format!("The download stopped: {text}"),
        }
    }
}

/// The status and the `Location` of an HTTP answer.
fn read_head(bytes: &[u8]) -> Option<(u16, Option<String>)> {
    let text = String::from_utf8_lossy(bytes);
    let mut lines = text.split("\r\n");
    let status = lines.next()?.strip_prefix("HTTP/")?.split(' ').nth(1)?;
    let location = lines.find_map(|line| {
        let (name, value) = line.split_once(':')?;
        let found = name.eq_ignore_ascii_case("location");
        found.then(|| value.trim().to_owned())
    });
    Some((status.parse().ok()?, location))
}

#[cfg(test)]
mod tests {
    use super::super::fixtures::{Serve, Server};
    use super::*;

    const URL: &str = "https://github.com/someone/plugin/releases/download/v1/p.decklyPlugin";

    #[test]
    fn only_https_and_githubs_own_file_hosts_are_followed() {
        let from_github = |next: &str| allowed(URL, next);
        for ok in [
            "https://release-assets.githubusercontent.com/x?sig=a%2Fb",
            "https://objects.githubusercontent.com/x",
            "https://github.com/renamed/plugin/releases/download/v1/p.decklyPlugin",
            "https://GitHub.com:443/x",
        ] {
            from_github(ok).unwrap();
        }
        for bad in [
            "http://github.com/x",
            "http://release-assets.githubusercontent.com/x",
            "https://example.com/x",
            "https://githubusercontent.com/x",
            "https://raw.githubusercontent.com/x",
            "https://github.com.example.com/x",
            "https://github.com@example.com/x",
            "https://github.com\\@example.com/x",
            "https://github.com:8443/x",
            "https:///x",
            "https://",
            "https://github.com/a b",
            "/x",
            "//github.com/x",
            "file:///etc/passwd",
            "",
        ] {
            assert!(from_github(bad).is_err(), "{bad}");
        }
        // GitHub's file hosts are nothing special for another host.
        let elsewhere = "https://plugins.example.com/p.decklyPlugin";
        allowed(elsewhere, "https://plugins.example.com/q").unwrap();
        for bad in [
            "https://github.com/x",
            "https://objects.githubusercontent.com/x",
        ] {
            assert!(allowed(elsewhere, bad).is_err(), "{bad}");
        }
        assert_eq!(Route::Web.start(URL).unwrap(), URL);
        assert!(Route::Web.start("http://github.com/x").is_err());
        assert_eq!(Route::Web.protocol(), "=https");
    }

    #[test]
    fn answers_are_read() {
        let head = b"HTTP/2 302 \r\nServer: x\r\nLOCATION:  https://a/b:c \r\n\r\n";
        let wanted = (302, Some("https://a/b:c".to_owned()));
        assert_eq!(read_head(head), Some(wanted));
        assert_eq!(read_head(b"HTTP/1.1 200 OK\r\n\r\n"), Some((200, None)));
        for bad in [
            &b""[..],
            b"HTTP/1.1\r\n\r\n",
            b"200 OK\r\n\r\n",
            b"\xFF\xFE\r\n\r\n",
        ] {
            assert_eq!(read_head(bad), None);
        }
    }

    /// Downloads `wanted` while the server answers with `serve`.
    fn get(wanted: &[u8], serve: Serve) -> (Result<(), Stop>, Vec<u8>) {
        let server = Server::start().unwrap();
        server.put("/someone/plugin/releases/download/v1/p.decklyPlugin", serve);
        server.put("/moved", Serve::File(wanted.to_vec()));
        let mut file = tempfile::tempfile().unwrap();
        let hash = deckly_catalog::sha256(wanted);
        let size = wanted.len() as u64;
        let result = package(&server.route(), URL, size, &hash, &mut file, &mut |_| true);
        file.rewind().unwrap();
        let mut got = Vec::new();
        file.read_to_end(&mut got).unwrap();
        (result, got)
    }

    fn failed(result: Result<(), Stop>, wanted: &str) {
        match result {
            Err(Stop::Failed(why)) => assert!(why.contains(wanted), "{why}"),
            other => panic!("{other:?}"),
        }
    }

    #[test]
    fn exactly_the_listed_package_is_accepted() {
        let wanted: Vec<u8> = (0..300_000u32).map(|n| (n % 251) as u8).collect();
        let (result, got) = get(&wanted, Serve::File(wanted.clone()));
        result.unwrap();
        assert_eq!(got, wanted);
        let (result, got) = get(&wanted, Serve::Redirect("/moved".into()));
        result.unwrap();
        assert_eq!(got, wanted);

        let mut changed = wanted.clone();
        changed[200_000] ^= 1;
        failed(get(&wanted, Serve::File(changed)).0, "SHA-256");
        let mut longer = wanted.clone();
        longer.push(0);
        failed(get(&wanted, Serve::File(longer)).0, "larger");
        failed(
            get(&wanted, Serve::File(wanted[..1000].to_vec())).0,
            "smaller",
        );
        failed(
            get(&wanted, Serve::Broken(wanted[..1000].to_vec())).0,
            "stopped",
        );
        failed(get(&wanted, Serve::Missing).0, "no longer where");
    }

    #[test]
    fn a_body_of_unknown_length_ends_at_the_listed_size() {
        let (result, got) = get(&[7; 200_000], Serve::Endless);
        failed(result, "larger");
        assert!(got.len() <= 200_000);
    }

    #[test]
    fn redirects_elsewhere_and_in_circles_are_refused() {
        let itself = "/someone/plugin/releases/download/v1/p.decklyPlugin";
        failed(
            get(b"x", Serve::Redirect(itself.into())).0,
            "too many times",
        );
        let away = Serve::Elsewhere("http://127.0.0.1:1/x".into());
        failed(get(b"x", away).0, "somewhere else");
    }

    #[test]
    fn cancelling_does_not_wait_for_the_server() {
        let server = Server::start().unwrap();
        server.put("/a", Serve::Silent);
        let mut file = tempfile::tempfile().unwrap();
        let started = Instant::now();
        let mut asked = 0;
        let mut go_on = |_| {
            asked += 1;
            asked < 5
        };
        let url = "https://github.com/a";
        let result = package(&server.route(), url, 10, "", &mut file, &mut go_on);
        assert_eq!(result, Err(Stop::Cancelled));
        assert!(started.elapsed() < Duration::from_secs(10));
    }
}
