//! The files of the production Marketplace: the signed catalog, details and
//! images, as `docs/publishing.md` of the registry lays them out. They are
//! read like packages (`download`), one request for each file.
//!
//! Nothing here is trusted: `deckly-trust` and `deckly-catalog` check every
//! file. The limits keep a host that is broken or taken over from filling
//! the memory or holding Deckly up. A request says which file is wanted and
//! that Deckly asks, and nothing about the user or this computer.

use super::download::{self, Route};
use deckly_catalog::limits::{
    MAX_BANNER_BYTES, MAX_CATALOG_BYTES, MAX_DETAILS_BYTES, MAX_REVOCATIONS_BYTES,
};
use std::time::Duration;

/// Where the project publishes the Marketplace (GitHub Pages). It is part of
/// Deckly like the production root, and nothing that is downloaded can
/// change it.
const ADDRESS: &str = "https://deckly-app.github.io/marketplace/";

/// The plugin's page on the website, where every plugin of the catalog has one.
pub fn web_page(id: &str) -> String {
    format!("{ADDRESS}plugins/{id}/")
}

/// The longest one file may take. A connection has 20 seconds of it, and one
/// that hardly sends anything ends after 30.
const MAX_TIME: Duration = Duration::from_secs(3 * 60);
/// A signed document. `deckly-trust` allows no more either.
const MAX_DOCUMENT_BYTES: u64 = 64 * 1024;
const MAX_PATH_BYTES: usize = 200;

pub struct Site {
    route: Route,
    time: Duration,
}

impl Site {
    /// Only for a source with the production root: see
    /// [`super::Source::configured`].
    pub fn production() -> Self {
        Self {
            route: Route::Web,
            time: MAX_TIME,
        }
    }

    /// Reads a file by its path on the site. `Ok(None)`: the host says that
    /// it does not exist.
    pub fn read(&self, path: &str) -> Result<Option<Vec<u8>>, String> {
        let max = limit(path).ok_or("the Marketplace has no such file")?;
        let url = format!("{ADDRESS}{path}");
        download::small_file(&self.route, &url, max, self.time)
    }
}

/// The most bytes the file at `path` may have. `None`: the Marketplace has
/// no files of that form, so it is never asked for.
fn limit(path: &str) -> Option<u64> {
    let hash = |name: &str| {
        let hex = |b: u8| matches!(b, b'0'..=b'9' | b'a'..=b'f');
        name.len() == 64 && name.bytes().all(hex)
    };
    if path.len() > MAX_PATH_BYTES {
        return None;
    }
    if let Some(name) = path.strip_prefix("trust/") {
        let name = name.strip_suffix(".json")?;
        let role = |role: &str| {
            let plain = |b: u8| matches!(b, b'a'..=b'z' | b'0'..=b'9' | b'-');
            !role.is_empty() && role.bytes().all(plain)
        };
        let known = name == "timestamp"
            || name.split_once('.').is_some_and(|(version, name)| {
                !version.is_empty() && version.bytes().all(|b| b.is_ascii_digit()) && role(name)
            });
        return known.then_some(MAX_DOCUMENT_BYTES);
    }
    let (name, max) = if let Some(name) = path.strip_prefix("details/") {
        (name.strip_suffix(".json"), MAX_DETAILS_BYTES)
    } else if let Some(name) = path.strip_prefix("media/") {
        // The largest kind of image; the client knows the size of each.
        (name.strip_suffix(".png"), MAX_BANNER_BYTES)
    } else if let Some(name) = path.strip_suffix(".revocations.json") {
        (Some(name), MAX_REVOCATIONS_BYTES)
    } else {
        (path.strip_suffix(".catalog.json"), MAX_CATALOG_BYTES)
    };
    name.filter(|name| hash(name)).map(|_| max)
}

#[cfg(test)]
mod tests {
    use super::super::fixtures::{Serve, Server};
    use super::super::listing::this_host;
    use super::super::source::tests::TestHost;
    use super::super::source::{Problem, Source};
    use super::*;
    use std::time::Instant;

    const TIMESTAMP: &str = "trust/timestamp.json";

    fn site(server: &Server, time: Duration) -> Site {
        Site {
            route: server.route(),
            time,
        }
    }

    fn served(path: &str) -> String {
        format!("/marketplace/{path}")
    }

    /// Reads the timestamp while the server answers with `serve`.
    fn get(serve: Serve) -> Result<Option<Vec<u8>>, String> {
        let server = Server::start().unwrap();
        server.put(&served(TIMESTAMP), serve);
        server.put("/marketplace/moved", Serve::File(b"moved".to_vec()));
        site(&server, Duration::from_secs(20)).read(TIMESTAMP)
    }

    #[track_caller]
    fn failed(result: Result<Option<Vec<u8>>, String>, wanted: &str) {
        let why = result.expect_err("an error");
        assert!(why.contains(wanted), "{why}");
    }

    #[test]
    fn only_a_missing_file_is_no_file() {
        assert_eq!(get(Serve::File(b"{}".to_vec())), Ok(Some(b"{}".to_vec())));
        assert_eq!(get(Serve::File(Vec::new())), Ok(Some(Vec::new())));
        assert_eq!(get(Serve::Missing), Ok(None));
        for status in ["500 Internal Server Error", "403 Forbidden", "410 Gone"] {
            let code = status.get(..3).unwrap();
            failed(get(Serve::Error(status)), &format!("error {code}"));
        }
        // Cut off, with and without a file that would look whole.
        failed(get(Serve::Broken(b"{}".to_vec())), "stopped");
        failed(get(Serve::Broken(Vec::new())), "stopped");
        // Nobody listens there any more.
        let gone = Server::start().unwrap().route();
        let site = Site {
            route: gone,
            time: Duration::from_secs(20),
        };
        assert!(site.read(TIMESTAMP).is_err());
    }

    #[test]
    fn a_file_has_at_most_its_size() {
        let most = MAX_DOCUMENT_BYTES as usize;
        let whole = get(Serve::File(vec![7; most])).unwrap().unwrap();
        assert_eq!(whole.len(), most);
        failed(get(Serve::File(vec![7; most + 1])), "larger");
        failed(get(Serve::File(vec![7; most * 50])), "larger");
        failed(get(Serve::Endless), "larger");
    }

    #[test]
    fn a_stalled_host_is_given_up() {
        for serve in [Serve::Silent, Serve::Slow(vec![7; 60_000], 1000)] {
            let server = Server::start().unwrap();
            server.put(&served(TIMESTAMP), serve);
            let started = Instant::now();
            let read = site(&server, Duration::from_secs(1)).read(TIMESTAMP);
            assert!(read.is_err());
            assert!(started.elapsed() < Duration::from_secs(15));
        }
    }

    #[test]
    fn redirects_stay_on_the_host_and_on_https() {
        let moved = get(Serve::Redirect("/marketplace/moved".into()));
        assert_eq!(moved, Ok(Some(b"moved".to_vec())));
        failed(get(Serve::Redirect(served(TIMESTAMP))), "too many times");
        let other = Server::start().unwrap();
        other.put("/x", Serve::File(b"x".to_vec()));
        let away = format!("{}/x", other.address());
        failed(get(Serve::Elsewhere(away)), "somewhere else");
        assert_eq!(other.most_at_once(), 0);
        // The same rule as it is on the web.
        let from = format!("{ADDRESS}{TIMESTAMP}");
        let allows = |next: &str| Route::Web.allows(&from, next).is_ok();
        assert!(allows("https://deckly-app.github.io/marketplace/moved"));
        for bad in [
            "http://deckly-app.github.io/marketplace/moved",
            "https://github.com/x",
            "https://objects.githubusercontent.com/x",
            "https://someone.github.io/marketplace/moved",
            "https://deckly-app.github.io.example.com/x",
            "/marketplace/moved",
        ] {
            assert!(!allows(bad), "{bad}");
        }
    }

    #[test]
    fn only_paths_of_the_marketplace_are_asked_for() {
        let hash = "0123456789abcdef".repeat(4);
        let good = [
            (TIMESTAMP.to_owned(), MAX_DOCUMENT_BYTES),
            ("trust/12.root.json".into(), MAX_DOCUMENT_BYTES),
            ("trust/3.catalog-publisher.json".into(), MAX_DOCUMENT_BYTES),
            (format!("{hash}.catalog.json"), MAX_CATALOG_BYTES),
            (format!("{hash}.revocations.json"), MAX_REVOCATIONS_BYTES),
            (format!("details/{hash}.json"), MAX_DETAILS_BYTES),
            (format!("media/{hash}.png"), MAX_BANNER_BYTES),
        ];
        for (path, max) in good {
            assert_eq!(limit(&path), Some(max), "{path}");
        }
        let server = Server::start().unwrap();
        let site = site(&server, Duration::from_secs(20));
        for bad in [
            "",
            "/",
            "catalog.json",
            "index.html",
            "/trust/timestamp.json",
            "trust/../timestamp.json",
            "trust/1.../x.json",
            "trust/.root.json",
            "trust/1..json",
            "trust/x.root.json",
            "trust/1.root.json?x=1",
            "trust/1.ro%2fot.json",
            "https://example.com/x",
            "//example.com/x",
            "details/x.json",
            &format!("details/../{hash}.json"),
            &format!("details/{}.json", hash.to_uppercase()),
            &format!("media/{hash}.svg"),
            &format!("media/{hash}.png#x"),
            &format!("{hash}.catalog.json/.."),
            &format!("trust/{}.root.json", "1".repeat(300)),
        ] {
            assert!(site.read(bad).is_err(), "{bad}");
        }
        assert_eq!(server.most_at_once(), 0);
    }

    /// The app, the file and the host, and no word more.
    #[test]
    fn a_request_says_nothing_about_the_user() {
        let server = Server::start().unwrap();
        site(&server, Duration::from_secs(20))
            .read(TIMESTAMP)
            .unwrap();
        let asked = server.asked();
        let [request] = asked.as_slice() else {
            panic!("{asked:?}");
        };
        let mut lines: Vec<&str> = request.trim_end().split("\r\n").collect();
        assert_eq!(
            lines.remove(0),
            format!("GET /marketplace/{TIMESTAMP} HTTP/1.1")
        );
        lines.sort_unstable();
        let host = server.address().replace("http://", "Host: ");
        let wanted = [
            "Accept: */*",
            "Cache-Control: no-cache",
            &host,
            "User-Agent: Deckly",
        ];
        assert_eq!(lines, wanted);
    }

    /// Everything the window reads, from a signed catalog on a web server.
    #[test]
    fn a_whole_catalog_is_read_and_verified() {
        let host = TestHost::new(12);
        let server = Server::start().unwrap();
        let files = host.served.lock().unwrap().clone().unwrap();
        for (path, bytes) in &files {
            server.put(&served(path), Serve::File(bytes.clone()));
        }
        let mut source = host.source();
        source.open = Source::web(site(&server, Duration::from_secs(20)));
        let index = source.check(&this_host()).unwrap();
        let plugin = index.get("com.example.sky").unwrap().clone();
        let details = source.details(&plugin).unwrap();
        assert_eq!(details.version, plugin.files().release.version);
        source.authorize(&plugin).unwrap();
        // Again: nothing new, and what has its hash as a name is known.
        let before = server.asked().len();
        source.check(&this_host()).unwrap();
        let again = server.asked().split_off(before);
        assert!(again.iter().all(|r| r.contains("/trust/")), "{again:?}");

        // A file that was changed on the host is refused, and the catalog
        // that was read before stays.
        server.put(&served(TIMESTAMP), Serve::File(b"{}".to_vec()));
        assert!(matches!(
            source.check(&this_host()),
            Err(Problem::Refused(_))
        ));
        server.put(&served(TIMESTAMP), Serve::Error("503 Service Unavailable"));
        assert!(matches!(
            source.check(&this_host()),
            Err(Problem::Offline(_))
        ));
        assert!(source.saved(&this_host()).is_some());
        assert!(host.asked.lock().unwrap().is_empty());
    }
}
