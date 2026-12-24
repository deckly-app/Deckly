# deckly-cli

The plugin tool. Install it once:

```sh
cargo install deckly-cli
```

It is also installed as `cargo-deckly`, so `cargo deckly <command>` works
the same. `deckly-cli help <command>` prints a command's options.

| Command | Does |
| --- | --- |
| `create [name]` | Asks a few questions and makes a new project in `./<name>`: the plugin with an example action and its tests, icons, a README, a licence, a release workflow and a git repository; builds it and links it into Deckly. Alias: `new`. |
| `dev` | Builds the plugin, links it and restarts it in the running Deckly; then builds and restarts it on every save of `src/`, `assets/` or `Cargo.toml`, and prints its log. A failed build leaves the running plugin alone. |
| `build` | Builds the program and assembles the plugin folder `target/deckly/<plugin id>/`. |
| `link` | Builds the plugin and links its folder into Deckly as a development plugin. |
| `unlink [id]` | Removes the link: this project's plugin, or the one with that id. |
| `list` | Lists the linked plugins and their folders. |
| `validate` | Builds, checks the plugin folder as Deckly will, then starts the plugin once as Deckly does. `--no-start` only checks. |
| `pack` | Builds with optimizations, validates, and writes `target/deckly/<id>-<version>-<target>.decklyPlugin`. `-o <file>` writes it elsewhere. |
| `pack --merge <files>...` | Joins files of one plugin and version, packed on different systems, into one with every system's program. |
| `log [id]` | Prints the plugin's log; `-f` keeps printing new lines. |
| `doctor` | Says whether Rust, git and Deckly are ready, where Deckly's settings folder is and which plugins are linked, with what to do about anything missing. Installs nothing; fails when a plugin cannot be built here. |

Every command except `create` and `doctor` works in the plugin's folder or any folder
inside it. In a Cargo workspace with several plugins, pick one with
`-p <package>`. `--release` builds with optimizations, and
`--config-dir <folder>` names Deckly's settings folder (otherwise
`DECKLY_CONFIG_DIR`, else the [usual folder](folders.md) of the system).

## create

| Flag | Answers |
| --- | --- |
| `--author <name>` | Author; default `git config user.name`, else the login name. |
| `--id <id>` | Plugin id, reverse-DNS; default `com.<author>.<name>`. |
| `--description <text>` | One line about the plugin. |
| `--example counter\|minimal` | The example action. |
| `--license mit\|apache-2.0\|mit-or-apache-2.0\|none` | The licence. |
| `--dir <folder>` | Where to make the project folder; default the current folder. |
| `-y`, `--yes` | Take the defaults for every question without a flag. |
| `--no-git`, `--no-ci`, `--no-build`, `--no-link` | Skip the git repository, the check and release workflows, the build, or the link. |
| `--sdk-path <folder>` | Use `deckly-sdk` from a local folder (also `DECKLY_SDK_PATH`): the SDK crate or a Deckly checkout. |
| `--sdk-git <url>`, `--sdk-branch <branch>` | Use `deckly-sdk` from a git repository (also `DECKLY_SDK_GIT`). |

Without a terminal (in a script or CI) `create` never waits for an answer:
without `--yes` it stops and names the flags it is missing. A folder that
exists and is not empty stops it before anything is written. Without
`cargo` it still writes the project and says what to install.

## Optional Marketplace preflight (development builds)

Check `deckly-cli help validate` for `--marketplace` first. The published CLI
may not have it. Private projects need no listing. Neither `create`, ordinary
`validate` nor `pack` requires one.

In a new or existing plugin project, run `deckly-cli marketplace init`. It
creates `marketplace/listing.json` and `marketplace/media/` without building,
linking or replacing files. It checks for conflicts first, then installs a
complete draft without overwriting an existing one. Repeating it preserves
your edits. If the file is malformed, repair it yourself and retry. A linked
workspace member must resolve inside the workspace. Fill in the draft
yourself: it makes no claims about compatibility or rights.

For example, a clock packaged for two systems might use:

```json
{
  "summary": "Show the local time on a key.",
  "description": "Choose a 12-hour or 24-hour clock.",
  "categories": ["information"],
  "tags": ["clock"],
  "deckly": { "min": "0.0.4" },
  "packages": [{
    "targets": [
      { "target": "x86_64-unknown-linux-gnu", "sessions": ["x11", "wayland"] },
      { "target": "aarch64-apple-darwin" }
    ]
  }],
  "changelog": "First release.",
  "access": [],
  "paid_services": [],
  "support_url": "https://example.org/clock/help",
  "media": {
    "icon": { "file": "icon.png", "redistributable": true },
    "screenshots": []
  }
}
```

- The listing contains the author-supplied fields of a registry release.
  The built manifest supplies ID, name, stable version, author, licence,
  actions and protocol. An author name does not verify publisher identity.
  Leave out release URLs, hashes, sizes, image dimensions and review fields.
- Use one to three categories, up to ten tags and an HTTPS support address
  with a host. Preflight checks syntax, not reachability.
  Declare access as entries like `{"what":"Network: example.org","why":"Load forecasts"}`.
  This describes behavior, not enforced permissions. List any paid services
  as strings. Use empty arrays only when none apply.
- Give the minimum supported Deckly version and optionally an exclusive
  `below` version. Both use stable `x.y.z`. Group targets by planned package;
  list each target once. Declare only the systems you plan to ship and have
  tested. You can leave out the computer running preflight. Linux needs
  `x11`, `wayland` or both. Omit sessions elsewhere. Actual coverage must
  be checked against the programs in the published packages.
- Put static PNGs in `marketplace/media/`, not the plugin's `assets/`.
  Match the spelling and case on disk. Use plain filenames ending in
  `.png`, not paths, links or Windows device names such as `CON.png`.
  Each side must be 1–4096 pixels. The icon (512,000 bytes), up to five screenshots
  (3,000,000 bytes each) and optional banner (5,000,000 bytes) use the
  same fields. Set `redistributable` to true only with permission for the
  Marketplace to copy and display that image.

The draft and the registry release record each have a 256 KiB limit.
Preflight counts the known fields, including manifest actions and image
metadata. Leave room for release URLs, hashes and other fields: the final
record size cannot be confirmed until the release exists.

Run `deckly-cli validate --marketplace` in a trusted checkout that isn't changing.
This runs ordinary validation first. Even with `--no-start`, it builds and
runs the plugin for its manifest. Fix local errors (exit 1); recommendations
are warnings and do not fail validation. Checks needing a published release,
including source and package verification, are reported separately and
**not run**. Neither command creates a release or submits anything.

## Release on GitHub (development builds)

Check `deckly-cli help release` first. The published CLI may not have the
command; then push a `v*` tag yourself, as the project's README says.

`deckly-cli release patch` (or `minor`, `major`) releases the next version on
your own GitHub repository. `release current` releases the version that is in
`Cargo.toml` now. You need git, the [GitHub CLI](https://cli.github.com) with
your normal login (`gh auth login`), and everything committed. The tool never
asks for a token and stores none.

It works in this order:

1. **Look.** It checks the login, the branch, the tags and whether GitHub has
   commits that you do not.
2. **Scan.** It searches everything that would become public for likely
   secrets: the files, and in commits that GitHub does not have, every
   earlier file version, name and message. A finding stops the release and
   names the file and the rule, never the value. There is no flag to skip
   it. The scan knows common kinds only and does not look inside images or
   archives, so finding nothing is no proof.
3. **Test and build.** In a temporary checkout with the new version it runs
   `cargo test --locked`, a release build and `validate`. This finds what
   only works on your computer: a missing `Cargo.lock`, a file that git
   ignores, a dependency from a folder outside the repository. Only Cargo's
   target folder is written.
4. **Preview.** It prints the version, the exact file changes and the commits
   that become public. Without a git remote it lists every file and commit
   for the new public repository.
5. **Ask.** Creating the public repository and releasing are two questions,
   and nothing happens until you approve both. The default is no.
6. **Release.** It commits the version and `.github/workflows/release.yml`,
   makes the tag `v<version>`, creates the repository if you approved it, and
   pushes the branch and the tag together. Other branches and tags stay.

The workflow replaces the one from `create`. It calls Deckly's shared build at
a fixed commit, which packs the plugin on Linux, Windows and macOS and has
GitHub sign where the package came from. Then it attaches
`<id>-<version>.decklyPlugin` to the GitHub release. That takes some minutes
after the command ends. `deckly-cli release current` then says whether the
version is released (exit 0), still being built, or failed (exit 1), with
the next step.

| Flag | Does |
| --- | --- |
| `--dry-run` | Checks and previews, then stops. |
| `--repository <owner/name>` | Names the repository to create; default `<you>/<package>`. |
| `--approve-repository <owner/name>` | Approves creating this public repository with the previewed files and history. |
| `--approve-release <version>` | Approves committing, tagging and pushing this version. |

Without a terminal the tool never waits for an answer. It prints the preview,
changes nothing and names the approvals that are missing. Each approval names
what it approves, so it does not fit another version or repository. If a
release is interrupted, run the same command again, or `release current`: it
continues with the same version.

The repository must be public and on github.com, and you release from its
default branch. A version that comes from the Cargo workspace is not raised for
you: set it, commit, and use `release current`. A release submits nothing to
the Deckly Marketplace; `publish` is a separate step.

## Submit to the Marketplace (development builds)

Check `deckly-cli help publish` first. The published CLI may not have the
command. **The Marketplace is not open yet**: until it is, the command says so
and changes nothing.

`deckly-cli publish` proposes a release that is finished on GitHub to the
Deckly Marketplace, as a pull request to its public registry. You need a
[listing](#optional-marketplace-preflight-development-builds) in the released
commit, a release made with `deckly-cli release`, and `gh` logged in as the
publisher.

1. **Look.** It takes the version in `Cargo.toml` and downloads its package
   from GitHub. A build that is missing, running or failed, a draft or a
   pre-release is refused with the next step. It checks the package's ID,
   version, protocol, programs and hash, and GitHub's signed evidence that an
   approved build made it from the tagged commit. A suspended plugin takes no
   submissions, and a revoked version needs a new one; both are refused with
   the maintainers' public reason.
2. **Read the listing** at the tagged commit. Later edits and uncommitted
   files are never used; a different text needs a new version.
3. **Preview.** It prints the exact files, images, accounts and the pull
   request, and for an update how the record and the source differ from the
   last published version.
4. **Ask.** Approving a release is not approving this. The default is no.
5. **Submit.** It forks the registry into your account if needed, pushes to
   the branch `plugin-<plugin id>-submission` there and opens the pull
   request. Everything in it is public and stays readable.

A maintainer then reviews it. A plugin has one open submission: run `publish`
for a newer version, and it replaces the candidate in the same pull request.
Running it again for the same version only prints the address. After an
interruption run it again: it looks at what GitHub has and continues. It never
forces a push, and stops when the branch has changes that are not a submission
of this plugin. To withdraw a submission, close the pull request.

Before your first submission a maintainer has to confirm you as a publisher.
The command then says what to send: a publisher ID and name, and the number of
the GitHub account that owns the plugin's repository. `--dry-run` shows it
together with the whole preview.

| Flag | Does |
| --- | --- |
| `--dry-run` | Checks and previews, then stops. |
| `--approve-submission <version>` | Approves submitting this version as in the preview. |

Without a terminal the tool prints the preview, changes nothing and names the
missing approval. If git may not push because the registry's own workflows are
new to your fork, `gh auth refresh -s workflow` allows it.

## What dev and link change in Deckly

`link` writes the plugin's folder into `dev-plugins.json` in Deckly's
settings folder. Deckly runs a linked plugin from a fresh copy in
`dev-run/<plugin id>/`, shows it in the Plugins tab with a **Development**
mark and an **Unlink** entry, and prefers it over an installed copy with the
same id. To restart it after a build, the tool sends one line to the local
port the running Deckly listens on, with the token Deckly keeps in
`instance.token`, a file only you can read. If Deckly is not running, the
tool says so and the plugin starts with Deckly.

Ctrl+C stops `dev` and leaves the link, so the plugin keeps working in
Deckly; `deckly-cli unlink` (or **Unlink** in the Plugins tab) removes it.

## The plugin folder it builds

```text
target/deckly/<plugin id>/
├── deckly-plugin.json          from the program's --describe, written last
├── bin/<target>/<program>      the program, one folder per system
└── assets/                     a copy of the project's assets/
```

When the code names no icon, `build` uses `assets/plugin.svg` (or `.png`)
for the plugin and `assets/<action>.svg` for an action whose short id is
`<action>`.
