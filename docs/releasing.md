# Releasing Deckly

A release is a `vX.Y.Z` tag on `main`. GitHub Actions
(`.github/workflows/release.yml`) builds every archive and drafts the
release; a person checks the draft and publishes it.

## What a release holds

| Asset | Contents |
| --- | --- |
| `deckly-x86_64-unknown-linux-gnu.tar.gz` | `deckly`, `deckly-web`, menu entry, icon, udev rules |
| `deckly-x86_64-pc-windows-msvc.zip` | `deckly.exe`, `deckly-web.exe` |
| `deckly-setup-windows-x64.exe` | Inno Setup installer (per user, no admin); used by `install.ps1` and the updater |
| `deckly-aarch64-apple-darwin.tar.gz`, `deckly-x86_64-apple-darwin.tar.gz` | `Deckly.app` (ad-hoc signed) |
| `SHA256SUMS` | Checksums of the archives, read by the install scripts |
| `deckly.rb` | Homebrew formula for the `deckly-app/homebrew-tap` repository |
| `aur-deckly-bin.tar.gz` | `PKGBUILD`, `.SRCINFO` and install file for the `deckly-bin` AUR package |

Every archive also carries `LICENSE`, `README.md` and
`THIRD-PARTY-LICENSES.txt`, the license texts of the crates linked into
`deckly` and `deckly-web` for that target. Archive names carry no version,
so `releases/latest/download/<name>` always gives the newest release; the
install scripts rely on that.

Builds are not code-signed (no paid Apple Developer ID or Windows
certificate), so Gatekeeper and SmartScreen may warn on first start.

## Local commands

```sh
cargo dev dist                       # archive for this computer, in dist/
cargo dev dist --target <triple>     # archive for another installed target
cargo dev release-files --tag v0.0.1 --checksums dist/SHA256SUMS
```

`release-files` refuses a tag that does not match the workspace version in
`Cargo.toml`. Templates live in `packaging/`; edit those, never the
generated files.

To try an archive without publishing it:

```sh
DECKLY_ARCHIVE=dist/deckly-x86_64-unknown-linux-gnu.tar.gz DECKLY_PREFIX=/tmp/deckly-test DECKLY_NO_UDEV=1 sh install.sh
```

## Steps

1. On a branch `chore/release-X.Y.Z` cut from `origin/main`: set the new
   version in `[workspace.package]` in `Cargo.toml` and run `cargo check` so
   `Cargo.lock` follows. Write the version's section of `CHANGELOG.md`,
   headed `## X.Y.Z — <short title>`, from what reached `main` since the
   last tag (`git log --first-parent vPREVIOUS..origin/main`), in plain words
   and grouped by topic; fold any `Unreleased` section into it. The owner
   reads and approves the text, then the branch is merged into `main`.
2. Tag `main` and push the tag: `git tag v0.0.1 origin/main` and
   `git push origin v0.0.1`.
   The first release that opens `deckly:` links has to be the version named by
   `FIRST_DECKLY` in the registry's `crates/deckly-registry/src/pages.rs`.
3. Wait for the Release workflow. It first runs the CI checks (formatting,
   clippy and tests on Linux, Windows and macOS), builds only when they
   pass, and drafts the release only when every build succeeded. A failed
   run leaves no release: fix the problem, delete the tag
   (`git push origin :refs/tags/v0.0.1` and `git tag -d v0.0.1`) and tag
   again.
4. Download the archives for the systems at hand and check that Deckly
   starts and drives a device. Record what was tested in `docs/devices.md`.
5. The owner publishes the draft on GitHub (its notes are the version's
   `CHANGELOG.md` section) as a normal release, not a pre-release: the
   install scripts and Deckly's update check follow GitHub's latest
   release, which skips pre-releases. Running copies offer the update within
   a day.
6. Homebrew follows by itself: publishing the release runs the Homebrew
   workflow (`.github/workflows/homebrew.yml`), which puts the release's
   `deckly.rb` into `Formula/deckly.rb` of `deckly-app/homebrew-tap`. It
   needs the repository secret `HOMEBREW_TAP_KEY`, the private half of a
   deploy key of `deckly-app/homebrew-tap` with write access; the key does
   not expire. When the workflow fails, fix the cause and run it by hand
   with the tag.
7. AUR is not set up yet: there is no AUR account for Deckly. Each release
   still carries `aur-deckly-bin.tar.gz`; once the account exists, unpack it
   into a clone of `ssh://aur@aur.archlinux.org/deckly-bin.git`, commit and
   push, or automate it the way the Homebrew workflow does.

## winget (not set up yet)

Submit a manifest for the Windows zip to `microsoft/winget-pkgs`, for
example with `komac new` the first time and `komac update` for later
releases. winget installs zips as portable apps; Deckly's zip keeps both
programs in one folder, as `deckly.exe` expects.
