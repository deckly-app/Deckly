# deckly-cli: not released yet

`cargo install deckly-cli` installs version 0.0.2. That version does **not**
have what is on this page; for its commands see [deckly-cli](cli.md). What is
here works in Deckly's source code and can still change before a release.

| Missing in 0.0.2 | What it is for | Until then |
| --- | --- | --- |
| `doctor` | Says what this computer lacks for making plugins | `cargo --version`, `git --version` |
| `marketplace init` | Starts a Marketplace listing | [Write the file yourself](../publish/listing.md#without-the-tool) |
| `screenshot` | Makes pictures of the keys for the README and the listing | Nothing else draws them |
| `validate --marketplace` | Checks the listing | Nothing checks it before a maintainer does |
| `release` | Releases a version on GitHub | [Push a tag yourself](../publish/release.md#with-the-published-tool) |
| `publish` | Submits a release to the Marketplace | [Open the pull request yourself](../publish/submit.md#by-hand) |

## Which one do I have?

The number does not tell: a build from the source also says 0.0.2. Ask for
the command instead.

```sh
deckly-cli help release
```

It prints the options, or `there is no command "release"`.

## Try it early

This builds the tool from Deckly's source and replaces the installed one. It
does not build Deckly itself.

```sh
cargo install --git https://github.com/deckly-app/Deckly deckly-cli --locked --force
```

To go back to the published version:

```sh
cargo install deckly-cli --locked --force
```

Projects made by either tool are built by both.

## create

It has the same questions and flags as the published version, and writes
three more files: `AGENTS.md` and `CLAUDE.md` with instructions for AI coding
agents, and `.github/workflows/check.yml`, which lints and tests on Linux,
Windows and macOS on every push. `--no-ci` leaves out both workflows.

## doctor

`deckly-cli doctor` checks for Rust, git and Deckly, shows where Deckly's
settings folder is (or the one from `--config-dir`) and lists the linked
plugins. Each line that is not ok says what to do. It installs nothing, and
fails when a plugin cannot be built on this computer. It works in any folder.

## marketplace init

`deckly-cli marketplace init` writes `marketplace/listing.json` as an empty
draft and makes `marketplace/media/`. It builds, links and publishes nothing,
and keeps a listing that is there. If that file is damaged it stops, so that
you can repair it. In a workspace, choose the plugin with `-p` (`--package`).

How to fill it in: [Prepare a listing](../publish/listing.md).

## validate --marketplace

`deckly-cli validate --marketplace` does the usual checks, then checks the
listing and its images on this computer. Errors end with exit code 1;
warnings do not. It also names what it could **not** check, because that
needs a release. It builds and runs the plugin, also with `--no-start`, so
use it only on code you trust.

## release

`deckly-cli release patch` (or `minor`, `major`) releases the next version on
your GitHub repository. `deckly-cli release current` releases the version
that `Cargo.toml` has now, finishes an interrupted release, or says how a
started one is doing: exit code 0 when it is released, 1 when it is still
building or failed.

| Flag | Does |
| --- | --- |
| `--dry-run` | Checks and shows the preview, then stops. |
| `--repository <owner/name>` | The name of the repository to create, when there is none; default `<you>/<package>`. |
| `--approve-repository <owner/name>` | Approves creating this public repository with the files and history in the preview. |
| `--approve-release <version>` | Approves committing, tagging and pushing this version. |
| `-p <package>`, `--package <package>` | The plugin, in a workspace with several. |

The steps, and what each question means: [Make a release](../publish/release.md).

## screenshot

`deckly-cli screenshot [file]` runs the plugin and draws its keys into PNG
pictures, as `marketplace/pictures.json` (or the named file) says. The file and
the styles: [README and pictures](../publish/pictures.md).

| Flag | Does |
| --- | --- |
| `--release` | Builds the plugin with optimizations first. |
| `-p <package>`, `--package <package>` | The plugin, in a workspace with several. |

## publish

`deckly-cli publish` proposes a finished release to the Marketplace, as a
pull request to its public registry. **The Marketplace is not open yet**:
until it is, the command says so and changes nothing.

| Flag | Does |
| --- | --- |
| `--dry-run` | Checks and shows the preview, then stops. |
| `--approve-submission <version>` | Approves submitting this version as in the preview. |
| `-p <package>`, `--package <package>` | The plugin, in a workspace with several. |

The steps: [Submit to the Marketplace](../publish/submit.md).

## Without a terminal

In a script or CI, `release` and `publish` never wait for an answer. They
print the preview, change nothing and name the approvals that are missing.
Each approval names what it approves, so it fits no other version or
repository. There is no flag that approves everything. If one is interrupted,
run the same command again: it looks at what is there and continues.
