# Submit to the Marketplace

> **Not open yet.** The Marketplace accepts no submissions at the moment.
> `deckly-cli publish` says so and changes nothing, and a pull request opened
> by hand cannot be approved. This page describes how it will work, so that
> you can prepare.

A submission is a pull request to the public
[registry](https://github.com/deckly-app/marketplace). It proposes **one
version** of your plugin. A person reviews it. Until they approve it, your
plugin is not in the Marketplace.

You need a [listing](listing.md) in the released commit, and a
[release](release.md) made by the shared build.

## Before your first submission

A maintainer has to confirm you as a publisher once. That is a change of
their own; you cannot make it in your pull request. They need, in public:

| | Example |
| --- | --- |
| Publisher ID, your choice, for good | `ada` |
| Publisher name, shown to users | Ada Lovelace |
| GitHub account that owns the repository, with its number | `ada`, 200 |
| First plugin | `com.ada.clock`, `https://github.com/ada/clock` |

`gh api user --jq .id` prints your number. Send it with the form
[Confirm a publisher](https://github.com/deckly-app/marketplace/issues/new?template=confirm-publisher.yml).

Once the Marketplace takes submissions, `deckly-cli publish --dry-run` prints
all of it, ready for that form. Until then it stops earlier and says so.

## With deckly-cli publish

[Not in deckly-cli 0.0.2.](../reference/cli-unreleased.md) Look first. This
changes nothing:

```sh
deckly-cli publish --dry-run
```

It downloads the released file, checks it and where it was built, reads the
listing **from the released commit**, and shows

- the exact files and images for the registry;
- your GitHub account, and the fork and branch it would use;
- for an update, what changed since the last published version.

Changes in your folder that are not in the release are not used.

If all of it is right, run it without `--dry-run`. It shows the same and asks
`Submit 0.0.1?`. Your yes to the release does not count here. On yes it makes
a fork of the registry in your account, if you have none, pushes one branch
and opens the pull request. It prints the address.

```sh
deckly-cli publish
```

The pull request, its texts and images stay readable, also after you close
it.

## By hand

The same checks and the same review apply. Work in your own fork of the
registry, on a new branch.

1. Collect what GitHub knows about the release:

   ```sh
   git rev-parse "v0.0.1^{commit}"
   gh release view v0.0.1 --json assets --jq '.assets[] | .url, .size, .digest'
   ```

2. For a new plugin, add `plugins/<plugin id>/plugin.json`:

   ```json
   {
     "id": "com.example.clock",
     "badge": "community",
     "publisher": { "id": "ada", "name": "Ada Lovelace" },
     "repository": "https://github.com/ada/clock"
   }
   ```

3. Add `plugins/<plugin id>/releases/<version>.json`. It is your listing plus
   the facts of the release. `review` is always `pending`; only a maintainer's
   approval changes it.

   <!-- record: tested by crates/deckly-cli/tests/publish.rs -->
   ```json
   {
     "id": "com.example.clock",
     "version": "0.0.1",
     "review": "pending",
     "name": "Clock",
     "summary": "Show the local time on a key.",
     "description": "Choose a 12-hour or 24-hour clock.\n\nWorks without a network.",
     "license": "MIT",
     "categories": ["utilities"],
     "tags": ["clock", "time"],
     "actions": [{ "id": "com.example.clock.time", "name": "Time" }],
     "deckly": { "min": "0.0.6" },
     "protocol": 1,
     "source": {
       "repository": "https://github.com/ada/clock",
       "revision": "<the full commit from step 1>"
     },
     "packages": [{
       "url": "https://github.com/ada/clock/releases/download/v0.0.1/com.example.clock-0.0.1.decklyPlugin",
       "bytes": 1300000,
       "sha256": "<the digest from step 1, without sha256:>",
       "targets": [
         { "target": "x86_64-unknown-linux-gnu", "sessions": ["x11", "wayland"] },
         { "target": "x86_64-pc-windows-msvc" },
         { "target": "aarch64-apple-darwin" }
       ]
     }],
     "changelog": "First release.",
     "access": [],
     "paid_services": [],
     "support_url": "https://github.com/ada/clock/issues",
     "media": {
       "icon": {
         "file": "icon.png",
         "sha256": "<SHA-256 of the file>",
         "bytes": 4096,
         "width": 256,
         "height": 256,
         "redistributable": true
       },
       "screenshots": [{
         "file": "keys.png",
         "sha256": "<SHA-256 of the file>",
         "bytes": 90000,
         "width": 1280,
         "height": 720,
         "redistributable": true
       }]
     }
   }
   ```

   `name`, `license`, `actions` and `protocol` are those in the released
   `deckly-plugin.json`.
4. Copy the images to `plugins/<plugin id>/media/`. For an update, give a
   changed image a new name: the published version still uses the old one.
5. Change nothing else. Look at `git diff`, then push the branch and open the
   pull request, with the title `Submit <plugin id>`. **This is public.**

The rules for every field are in the registry's
[records and checks](https://github.com/deckly-app/marketplace/blob/HEAD/docs/registry.md).

## The review

A maintainer starts the checks and gets
[a report like this](https://github.com/deckly-app/marketplace/blob/HEAD/docs/submission-report.md)
in the pull request. The checks look at the publisher and ID, the licence,
the release and its signature, the file, the images, the declared access and
known security problems in your dependencies. Then a person reads the source,
for an update everything since the last **published** version.

| In the pull request | Means |
| --- | --- |
| Open, no report | Waiting for a maintainer |
| "Blockers" | It cannot be approved like this, see [When something fails](problems.md) |
| "No blockers" | The checks passed. **Still not approved.** |
| Merged | This exact version was approved |
| Closed | Not accepted, or withdrawn. The reason is in the comments |

An approved version appears in Deckly with the next catalog that the
maintainers publish. An approval says that people looked at this version. It
is no promise that the plugin is safe, and does not cover your next version.

Do not press "Update branch" or push small repairs while you wait: every
change needs a new check.

## Replace a submission

Found a mistake while it waits? Do not open a second pull request; a plugin
has one at a time.

1. Repair it, write new release notes, and [release a new version](release.md).
2. Run `deckly-cli publish` again. It asks again, and puts the new version in
   place of the old one in the same pull request.

By hand: in the same branch, remove the old
`plugins/<plugin id>/releases/<version>.json`, add the new one, and push.

The report then compares with the last published version, never with the one
you replaced, and lists what was replaced.

## Withdraw it

Close the pull request. It stays readable. Your GitHub release is not
touched.

Next: [After it is published](after.md).
