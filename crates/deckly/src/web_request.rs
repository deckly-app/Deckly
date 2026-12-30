//! The Website action's background request: a plain GET, sent by the system's
//! `curl` as Deckly's downloads are, whose answer is thrown away. Each runs
//! on a thread of its own, so neither a key nor the editor waits for it.
//!
//! The address may hold a secret, as webhooks do. It reaches curl through a
//! pipe, not on a command line that other programs can read, and no error
//! repeats it.

use std::io::{Read, Write};
use std::process::Stdio;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::time::Duration;

/// Requests under way at once. A key pressed again and again must not pile
/// them up.
const MAX_REQUESTS: usize = 8;
const MAX_REDIRECTS: &str = "5";
/// curl's exit code for an answer that reports an error.
const HTTP_ERROR: i32 = 22;

struct Limits {
    connect: Duration,
    total: Duration,
    /// Past this the rest of the answer is not fetched.
    body: u64,
}

const LIMITS: Limits = Limits {
    connect: Duration::from_secs(10),
    total: Duration::from_secs(30),
    body: 1024 * 1024,
};

static RUNNING: AtomicUsize = AtomicUsize::new(0);

/// One request under way, for as long as it lives.
struct Slot;

impl Slot {
    fn take() -> Option<Self> {
        let running = RUNNING.fetch_add(1, Ordering::Relaxed);
        // Dropped at once, and counted down again, when there were enough.
        let slot = Self;
        (running < MAX_REQUESTS).then_some(slot)
    }
}

impl Drop for Slot {
    fn drop(&mut self) {
        RUNNING.fetch_sub(1, Ordering::Relaxed);
    }
}

/// Sends the request and returns at once; `done` hears how it went, on
/// another thread or on this one when it cannot even start.
pub fn start(url: String, done: impl Fn(Result<(), String>) + Clone + Send + 'static) {
    let Some(slot) = Slot::take() else {
        done(Err(
            "Too many background requests are still waiting for an answer".into(),
        ));
        return;
    };
    let report = done.clone();
    let run = move || {
        let _slot = slot;
        report(get(&url, &LIMITS));
    };
    let thread = std::thread::Builder::new().name("deckly-request".into());
    if let Err(e) = thread.spawn(run) {
        done(Err(format!("Cannot send the request: {e}")));
    }
}

fn get(url: &str, limits: &Limits) -> Result<(), String> {
    let failed = |e: std::io::Error| format!("Cannot send the request: {e}");
    let mut curl = crate::update::system_tool("curl");
    // `-q` has to be first: curl's own settings file is not read. The address
    // is taken as it is, without patterns.
    curl.args(["-q", "-sS", "-f", "-g", "-L", "-A", "Deckly"])
        .args(["--proto", "=http,https", "--proto-redir", "=http,https"])
        .args(["--max-redirs", MAX_REDIRECTS])
        .args(["--connect-timeout", &seconds(limits.connect)])
        .args(["--max-time", &seconds(limits.total)])
        .args(["-K", "-"])
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped());
    crate::ffmpeg::process::no_window(&mut curl);
    let mut curl = curl.spawn().map_err(failed)?;
    let asked = match curl.stdin.take() {
        Some(mut stdin) => stdin.write_all(config(url).as_bytes()).map_err(failed),
        None => Ok(()),
    };
    // Read and dropped; curl ends by itself after `limits.total`.
    let mut body = 0;
    if let Some(out) = curl.stdout.take() {
        body = std::io::copy(&mut out.take(limits.body + 1), &mut std::io::sink()).unwrap_or(0);
    }
    if body > limits.body {
        // Only an answer without an error has a body here, so it worked.
        let _ = curl.kill();
        let _ = curl.wait();
        return Ok(());
    }
    let mut words = String::new();
    if let Some(err) = curl.stderr.take() {
        let _ = err.take(4096).read_to_string(&mut words);
    }
    let status = curl.wait().map_err(failed)?;
    asked?;
    if status.success() {
        Ok(())
    } else {
        Err(reason(status.code(), &words))
    }
}

fn seconds(time: Duration) -> String {
    format!("{:.3}", time.as_secs_f64())
}

/// One line of curl's settings. The address has no control characters
/// (`actions::run` refuses them), and inside quotes only these two are special.
fn config(url: &str) -> String {
    let url = url.replace('\\', "\\\\").replace('"', "\\\"");
    format!("url = \"{url}\"\n")
}

/// What went wrong, without the address. `words` are curl's own.
fn reason(code: Option<i32>, words: &str) -> String {
    let status = || {
        let last = words.split_ascii_whitespace().next_back()?;
        last.parse::<u16>().ok()
    };
    match code {
        Some(HTTP_ERROR) => match status() {
            Some(status) => format!("The server answered the request with error {status}"),
            None => "The server answered the request with an error".into(),
        },
        Some(1) => "The server sent the request on to something that is no web address".into(),
        Some(3) => "The web address of the request is not valid".into(),
        Some(6) => "The server of the request was not found".into(),
        Some(7) => "The server of the request cannot be reached".into(),
        Some(28) => "The server did not answer the request in time".into(),
        Some(35 | 51 | 58 | 60) => "No secure connection to the server of the request".into(),
        Some(47) => "The server sent the request on too many times".into(),
        Some(code) => format!("The request failed (curl error {code})"),
        None => "The request was interrupted".into(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::net::TcpListener;
    use std::sync::mpsc::{Receiver, channel};
    use std::time::Instant;

    /// A server on this computer that gives each connection the next answer
    /// and tells the first line of what it was asked.
    fn server(answers: Vec<Vec<u8>>) -> (String, Receiver<String>) {
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let address = format!("http://{}", listener.local_addr().unwrap());
        let (asked, lines) = channel();
        std::thread::spawn(move || {
            for answer in answers {
                let Ok((mut stream, _)) = listener.accept() else {
                    return;
                };
                let mut head = Vec::new();
                let mut byte = [0];
                while !head.ends_with(b"\r\n\r\n") && stream.read(&mut byte).unwrap_or(0) == 1 {
                    head.push(byte[0]);
                }
                let head = String::from_utf8_lossy(&head).into_owned();
                let _ = asked.send(head.lines().next().unwrap_or_default().to_owned());
                let _ = stream.write_all(&answer);
                if answer.is_empty() {
                    // Never answers.
                    std::thread::sleep(Duration::from_secs(5));
                }
            }
        });
        (address, lines)
    }

    fn answer(status: &str, more: &str, body: &[u8]) -> Vec<u8> {
        let length = body.len();
        let mut bytes = format!(
            "HTTP/1.1 {status}\r\nContent-Length: {length}\r\n{more}Connection: close\r\n\r\n"
        )
        .into_bytes();
        bytes.extend_from_slice(body);
        bytes
    }

    #[test]
    fn a_request_reaches_the_server_as_it_is_written() {
        let (address, asked) = server(vec![answer("200 OK", "", b"hello")]);
        let path = r"/hook?a=[1-3]&b={x}&c=\";
        assert_eq!(get(&format!("{address}{path}"), &LIMITS), Ok(()));
        assert_eq!(asked.recv().unwrap(), format!("GET {path} HTTP/1.1"));
    }

    #[test]
    fn a_quote_cannot_add_a_setting_of_curl() {
        assert_eq!(config(r#"http://a/"\"#), "url = \"http://a/\\\"\\\\\"\n");
    }

    #[test]
    fn an_error_is_told_without_the_address() {
        let (address, _asked) = server(vec![answer("404 Not Found", "", b"no")]);
        let error = get(&format!("{address}/?token=secret"), &LIMITS).unwrap_err();
        assert!(error.contains("404"), "{error}");
        assert!(
            !error.contains("secret") && !error.contains("127"),
            "{error}"
        );
        // Nobody listens there any more.
        let closed = TcpListener::bind("127.0.0.1:0").unwrap();
        let port = closed.local_addr().unwrap().port();
        drop(closed);
        assert!(get(&format!("http://127.0.0.1:{port}/"), &LIMITS).is_err());
    }

    #[test]
    fn a_redirect_is_followed_only_to_a_web_address() {
        let moved = |to: &str| answer("302 Found", &format!("Location: {to}\r\n"), b"");
        let (address, asked) = server(vec![moved("/next"), answer("200 OK", "", b"")]);
        assert_eq!(get(&address, &LIMITS), Ok(()));
        assert_eq!(asked.iter().take(2).last().unwrap(), "GET /next HTTP/1.1");
        let (address, _asked) = server(vec![moved("file:///etc/passwd")]);
        assert!(get(&address, &LIMITS).is_err());
    }

    #[test]
    fn a_silent_server_is_given_up() {
        let (address, _asked) = server(vec![Vec::new()]);
        let limits = Limits {
            total: Duration::from_millis(700),
            ..LIMITS
        };
        // Had it waited on, the server would have closed the connection and
        // the words were others. No clock here: a busy computer can take
        // seconds only to start curl.
        let error = get(&address, &limits).unwrap_err();
        assert!(error.contains("in time"), "{error}");
    }

    #[test]
    fn a_large_answer_is_not_fetched_whole() {
        let head = b"HTTP/1.1 200 OK\r\nContent-Length: 900000000\r\n\r\n";
        let mut bytes = head.to_vec();
        bytes.resize(200_000, b'x');
        let (address, _asked) = server(vec![bytes]);
        let limits = Limits {
            body: 1000,
            ..LIMITS
        };
        assert_eq!(get(&address, &limits), Ok(()));
    }

    #[test]
    fn a_request_does_not_hold_up_its_caller() {
        let (address, _asked) = server(vec![Vec::new()]);
        let (tell, told) = channel();
        let start_time = Instant::now();
        start(address, move |result| drop(tell.send(result)));
        assert!(start_time.elapsed() < Duration::from_secs(1));
        assert!(told.try_recv().is_err());
    }
}
