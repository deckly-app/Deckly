# Make a release

A release is a version of your plugin on your own GitHub repository, with one
file that works on Windows, Linux and macOS. It is public. It is **not** a
submission to the Marketplace.

## Before you start

- The plugin works, and everything is committed, also `Cargo.lock`.
- You have looked at what becomes public: every file **and every earlier
  version of it**, and the names and e-mail addresses in the commits.
  Deleting a password in a new commit does not remove it from the history.
- If it goes to the Marketplace later: the [listing](listing.md) is committed.
  A release without it cannot be submitted.

## Choose the version

A version is `x.y.z` in `Cargo.toml`.

| Change | Name | From 0.1.2 |
| --- | --- | --- |
| Something is fixed | patch | 0.1.3 |
| Something new, old keys keep working | minor | 0.2.0 |
| Users have to change something | major | 1.0.0 |

Never release a version twice. If a release is wrong, make the next one.

## With the published tool

With deckly-cli 0.0.2 you push a tag, and the workflow that `create` wrote,
`.github/workflows/release.yml`, does the rest.

1. Set the version in `Cargo.toml`. Run `cargo check`, which updates
   `Cargo.lock`, then `cargo test` and `deckly-cli validate`. Commit.
2. If there is no repository on GitHub yet, make a public one and push your
   branch. **From here your source and its history are public.**
3. Tag the same version, with a `v` in front, and push the tag. **This makes
   the release public.**

   ```sh
   git tag v0.0.1
   git push origin v0.0.1
   ```

4. Watch the Actions tab of your repository. After some minutes the file
   `<plugin id>-v0.0.1.decklyPlugin` is on the Releases page.

People can install that file with **Add File…**. The Marketplace does not take
it: it accepts only files from Deckly's shared build, see
[the workflow for the Marketplace](#the-workflow-for-the-marketplace).

## With deckly-cli release

[Not in deckly-cli 0.0.2.](../reference/cli-unreleased.md) You also need the
[GitHub CLI](https://cli.github.com), logged in once with `gh auth login`.
The tool never asks for a token.

Look first. This changes nothing:

```sh
deckly-cli release patch --dry-run
```

It tests and builds a clean copy, looks for likely secrets, and shows

- the version, the tag and the repository;
- the changes to your files: the version, and the workflow for the
  Marketplace in place of the one from `create`;
- every commit, file, name and e-mail address that becomes public.

Read the list yourself. The search knows common kinds of secrets only and
does not look inside images or archives.

Then run it without `--dry-run`. It shows the same and asks: once before it
creates a public repository, if you have none, and once before it releases.
Nothing happens until you said yes to both.

```sh
deckly-cli release patch
```

For a first release, `deckly-cli release current` takes the version that
`Cargo.toml` has now.

GitHub then builds for some minutes. Ask how it is going:

```sh
deckly-cli release current
```

"is released" with an address means done. If it was interrupted, the same
command continues.

A project with an ID `com.deckly.*`, or in the `deckly-app` organization, can
use `patch` only: the Deckly project decides about its own versions.

## The workflow for the Marketplace

The Marketplace has to know that a file was made from your public source. So
Deckly's [shared build](https://github.com/deckly-app/plugin-workflows) makes
the file, and GitHub signs where it came from. `deckly-cli release` sets this
up. Without it, replace `.github/workflows/release.yml` with this, put your
plugin ID at `ID:`, commit, and tag as above:

<!-- workflow: tested by crates/deckly-cli/src/bump.rs -->
```yaml
# Written by `deckly-cli release`, which replaces this file when it prepares a
# version. Keep steps of your own in another workflow.
#
# On a tag such as v0.0.1, Deckly's shared build tests and packs the plugin on
# Linux, Windows and macOS and has GitHub sign where the package came from. It
# is pinned to a full commit, as the Deckly Marketplace asks. Then the package
# is attached to the GitHub release of that tag. Nothing is submitted to the
# Marketplace.
name: Release

on:
  push:
    tags: ["v*"]
  # To start it again for a tag: gh workflow run release.yml --ref v0.0.1
  workflow_dispatch:

permissions: {}

jobs:
  build:
    if: startsWith(github.ref, 'refs/tags/v')
    permissions:
      contents: read
      id-token: write
      attestations: write
    uses: deckly-app/plugin-workflows/.github/workflows/build-plugin.yml@5b10a54fe1ebcda03845b64735ae68c61dfc2562

  release:
    name: Attach the package to the GitHub release
    needs: build
    if: needs.build.outputs.artifact-id != ''
    permissions:
      contents: write
    runs-on: ubuntu-24.04
    timeout-minutes: 10
    steps:
      - uses: actions/download-artifact@9000827ccba6bdab643e8b6fd33ac0654aef8333 # v8.0.2
        with:
          artifact-ids: ${{ needs.build.outputs.artifact-id }}
          path: package
          merge-multiple: true
          digest-mismatch: error
      - name: Attach it
        env:
          GH_TOKEN: ${{ github.token }}
          GH_REPO: ${{ github.repository }}
          TAG: ${{ github.ref_name }}
          ID: "com.example.clock"
        run: |
          version=$(unzip -p package/plugin.decklyPlugin "$ID/deckly-plugin.json" | jq -r .version)
          if [ "v$version" != "$TAG" ]; then
            echo "::error::The package is version $version, but the tag is $TAG"
            exit 1
          fi
          file="$ID-$version.decklyPlugin"
          mv package/plugin.decklyPlugin "$file"
          if gh release view "$TAG" > /dev/null 2>&1; then
            # Never replaces a package that is already there.
            gh release upload "$TAG" "$file"
          else
            gh release create "$TAG" "$file" --verify-tag --title "$TAG" --generate-notes
          fi
```

Keep the long number after `@`. It names one exact version of the build; with
a branch name instead, the file is refused. If your plugin is not at the top
of the repository, add `with:` and `project-dir: "folder"` below `uses:`.

## Check the result

The release is ready for the Marketplace when

- the Actions run is green;
- the release is neither a draft nor a pre-release;
- one file `<plugin id>-<version>.decklyPlugin` is attached. Do not
  replace it: a file you uploaded has no signature.

Install that file yourself with **Add File…** and press the keys, before you
tell others.

Next: [Submit to the Marketplace](submit.md), or stop here. A release is
complete without it.
