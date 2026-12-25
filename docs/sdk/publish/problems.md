# When something fails

`release` and `publish` stop before they change anything, say why, and name
the next step. Do that step, then run the **same command again**. It looks at
what is there and continues; it never releases or submits twice.

Both commands are [not in deckly-cli 0.0.2](../reference/cli-unreleased.md).

## One failure from start to end

The author of a clock released 0.0.2 and wants to submit it:

```text
$ deckly-cli publish
deckly-cli: the listing at the released commit and the released package are for different systems.
  Listing:  x86_64-unknown-linux-gnu
  Package:  aarch64-apple-darwin, x86_64-pc-windows-msvc, x86_64-unknown-linux-gnu
```

The listing names only Linux, but the file has three programs. Nothing was
sent. The released commit cannot change any more, so the repair needs a new
version:

1. Name all three [systems](listing.md#systems) in `marketplace/listing.json`,
   and add a line to `changelog`.
2. `deckly-cli validate --marketplace` says "Local Marketplace checks passed".
3. Commit.
4. `deckly-cli release patch` makes 0.0.3. It asks again.
5. When `deckly-cli release current` says that 0.0.3 is released, run
   `deckly-cli publish`. It asks again, for 0.0.3.

Version 0.0.2 stays on GitHub. That does no harm.

## deckly-cli

**"there is no command"**
Your version does not have it yet. See
[Not released yet](../reference/cli-unreleased.md).

**"no terminal to ask in"**
The command runs in a script or through an AI agent. It printed the preview
and the approval it needs. Read the preview, then add that flag.

## The release

**"is not logged in to github.com"**
Run `gh auth login` yourself. Never paste a token into the plugin's folder or
into a chat.

**"there are changes that are not committed"**
Commit them, or put them aside with `git stash -u`. The release takes only
what is committed.

**"these look like secrets and would become public"**
The list names files, and commits for older versions of a file. If it is a
real password or key: make it invalid at the service first, since a copy may
exist already. Then take it out of the files **and** the history, or start a
new repository without the old history. If it is no secret, such as a made-up
one in a test, change it so that it does not look like one.

**"Cargo.lock is not committed"**
Run `cargo check`, take `Cargo.lock` out of `.gitignore`, and commit it.

**"comes from a folder outside this repository"**
`Cargo.toml` has a `path = "../..."` that only your computer has. Use the
version from crates.io.

**"the tests fail on a clean checkout"**
They work in your folder but not in a fresh copy. Often a file is missing in
git, or a test needs something on your computer.

**"is private, and Deckly's shared build needs a public repository"**
The tool does not make a private repository public for you. Read its whole
history first, then change it on GitHub yourself.

**"GitHub has commits on"**
Someone, or you on another computer, pushed. Get those commits with the
command it prints, check, and run it again.

**"no build has started for it"**
Actions may be off, as they are in a new fork. Turn them on in the
repository's Actions tab.

**"its build ended without a package"**
Open the address it prints and read the red step. If GitHub had a passing
problem, start it again there. If your code was wrong, repair it and release
the next version. The failed version stays as it is.

**"is on GitHub already, and a version is never released twice"**
Choose the next version.

## The submission

**"the Deckly Marketplace does not accept submissions yet"**
Right: it is not open. Your release on GitHub works without it.

**"This publisher is new to the Marketplace"**
Send the text it prints, once. Wait for the maintainer's answer, then run it
again.

**"is not released on GitHub"**
The version in `Cargo.toml` has no tag there. Run `deckly-cli release current`.

**"there is no confirmed evidence"**
The file was not made by the shared build: it was uploaded by hand, or comes
from the workflow that `create` wrote. Release a new version with
`deckly-cli release patch`, or with
[the workflow for the Marketplace](release.md#the-workflow-for-the-marketplace).

**"That is the listing in the released commit"**
The errors above it are in the listing that was released. Correct yours,
commit, and release a new version.

**"a plugin has one submission at a time"**
Somebody else who may submit this plugin has a pull request open. Agree with
them.

**"has changes that are not a submission of"**
The branch in your fork has other work on it. Move that work to another
branch. The tool does not overwrite it.

**"the Marketplace has suspended"** or **"the Marketplace has revoked version"**
The maintainers' reason is in the message. See
[When maintainers step in](after.md#when-maintainers-step-in).

## The review

The report has a list of blockers. The most common ones:

| Blocker | Do this |
| --- | --- |
| Not an open licence, or no licence file | Correct `license` in `Cargo.toml`, add the file, release a new version |
| A known vulnerability | `cargo update`, test, release a new version |
| An image that differs | Submit the image from the release; give a changed one a new name |
| Publisher or account not allowed | Submit with the account that was confirmed |
| A check did not finish | Nothing. A maintainer runs it again |

A blocker in the code or the listing needs a new version, which
[replaces](submit.md#replace-a-submission) the old one in the same pull
request.

If a maintainer closes the pull request, read the reason first. You may
submit a repaired version. If you do not agree, answer there.
