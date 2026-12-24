//! Writes a made-up, signed Marketplace for trying the window, and serves
//! its packages on this computer until it is stopped:
//!
//! ```sh
//! cargo run -p deckly --example marketplace_fixtures -- /tmp/market 1000
//! cargo run -p deckly --example marketplace_fixtures -- serve /tmp/market 100000
//! DECKLY_CONFIG_DIR=/tmp/deckly-try DECKLY_TEST_MARKETPLACE=/tmp/market \
//!     DECKLY_TEST_PACKAGES=http://127.0.0.1:<port it printed> \
//!     cargo run -p deckly --features test-marketplace
//! ```
//!
//! The number after `serve` is how many bytes a second it sends, to see a
//! download at work. The plugins are shell scripts that do nothing, so they
//! install but do not start on Windows.
//!
//! Rename `/tmp/market/host` to take the Marketplace offline. A second number
//! says how many days ago the catalog was issued. Every run signs with new
//! keys, so use a new configuration folder with it.

#[path = "../src/marketplace/fixtures.rs"]
mod fixtures;

use deckly_trust::testing::Authority;
use std::error::Error;
use std::path::{Path, PathBuf};
use std::time::Duration;

const DAY: Duration = Duration::from_secs(24 * 60 * 60);

fn main() -> Result<(), Box<dyn Error + Send + Sync>> {
    let mut args = std::env::args_os().skip(1);
    let first = args.next().ok_or("name a new folder to write to")?;
    if first == "serve" {
        let folder = PathBuf::from(args.next().ok_or("name the folder to serve")?);
        let rate = args.next().map(|n| n.to_string_lossy().parse());
        return serve(&folder.join("packages"), rate.transpose()?);
    }
    let folder = PathBuf::from(first);
    let mut number = |default: u32| match args.next() {
        Some(n) => n.to_string_lossy().parse(),
        None => Ok(default),
    };
    let (count, days) = (number(12)?, number(0)?);
    // Never into a folder that already has something else in it.
    std::fs::create_dir(&folder)?;
    let authority = Authority::new()?;
    let fixture = fixtures::catalog(count as usize);
    for (path, bytes) in &fixture.packages {
        let path = folder.join("packages").join(path.trim_start_matches('/'));
        if let Some(parent) = path.parent() {
            std::fs::create_dir_all(parent)?;
        }
        std::fs::write(path, bytes)?;
    }
    let files = fixture.publish(&authority, |edition| {
        edition.issued -= DAY * days;
        edition.expires += DAY * 28;
    });
    for (path, bytes) in files {
        let path = folder.join("host").join(path);
        if let Some(parent) = path.parent() {
            std::fs::create_dir_all(parent)?;
        }
        std::fs::write(path, bytes)?;
    }
    std::fs::write(folder.join("root.json"), authority.first_root())?;
    println!("wrote {count} made-up plugins to {}", folder.display());
    Ok(())
}

/// Serves every file in `folder`, `rate` bytes a second.
fn serve(folder: &Path, rate: Option<usize>) -> Result<(), Box<dyn Error + Send + Sync>> {
    let server = fixtures::Server::start()?;
    let mut folders = vec![folder.to_owned()];
    while let Some(next) = folders.pop() {
        for entry in std::fs::read_dir(next)? {
            let path = entry?.path();
            if path.is_dir() {
                folders.push(path);
                continue;
            }
            let parts = path.strip_prefix(folder)?.iter();
            let parts: Vec<_> = parts.map(|p| p.to_string_lossy()).collect();
            let bytes = std::fs::read(&path)?;
            let serve = match rate {
                Some(rate) => fixtures::Serve::Slow(bytes, rate),
                None => fixtures::Serve::File(bytes),
            };
            server.put(&format!("/{}", parts.join("/")), serve);
        }
    }
    println!("{}", server.address());
    loop {
        std::thread::park();
    }
}
