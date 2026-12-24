//! Writes a made-up, signed Marketplace for trying the window:
//!
//! ```sh
//! cargo run -p deckly --example marketplace_fixtures -- /tmp/market 1000
//! DECKLY_CONFIG_DIR=/tmp/deckly-try DECKLY_TEST_MARKETPLACE=/tmp/market \
//!     cargo run -p deckly --features test-marketplace
//! ```
//!
//! Rename `/tmp/market/host` to take the Marketplace offline. A second number
//! says how many days ago the catalog was issued. Every run signs with new
//! keys, so use a new configuration folder with it.

#[path = "../src/marketplace/fixtures.rs"]
mod fixtures;

use deckly_trust::testing::Authority;
use std::error::Error;
use std::path::PathBuf;
use std::time::Duration;

const DAY: Duration = Duration::from_secs(24 * 60 * 60);

fn main() -> Result<(), Box<dyn Error + Send + Sync>> {
    let mut args = std::env::args_os().skip(1);
    let folder = PathBuf::from(args.next().ok_or("name a new folder to write to")?);
    let mut number = |default: u32| match args.next() {
        Some(n) => n.to_string_lossy().parse(),
        None => Ok(default),
    };
    let (count, days) = (number(12)?, number(0)?);
    // Never into a folder that already has something else in it.
    std::fs::create_dir(&folder)?;
    let authority = Authority::new()?;
    let files = fixtures::catalog(count as usize).publish(&authority, |edition| {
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
