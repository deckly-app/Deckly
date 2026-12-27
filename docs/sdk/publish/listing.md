# Prepare a listing

The listing is what people read about your plugin in the Marketplace. It is a
folder in your project, next to `Cargo.toml`:

```text
marketplace/
├── listing.json     texts, systems, access
└── media/           PNG images: an icon, screenshots, a banner
```

Nothing is sent anywhere. A plugin that you do not want to list needs none.

## Start it

`marketplace init` is [not in deckly-cli 0.0.2](../reference/cli-unreleased.md).
With a build that has it, run in the project:

```sh
deckly-cli marketplace init
```

It writes an empty draft and keeps one that is there.

### Without the tool

Make the two folders yourself and copy the example below into
`marketplace/listing.json`.

## Fill it in

A complete listing for a clock:

<!-- listing: tested by crates/deckly-cli/tests/publish.rs -->
```json
{
  "summary": "Show the local time on a key.",
  "description": "Choose a 12-hour or 24-hour clock.\n\nWorks without a network.",
  "categories": ["utilities"],
  "tags": ["clock", "time"],
  "deckly": { "min": "0.0.6" },
  "packages": [{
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
    "icon": { "file": "icon.png", "redistributable": true },
    "screenshots": [{ "file": "keys.png", "redistributable": true }]
  }
}
```

| Field | Write | Limit |
| --- | --- | --- |
| `summary` | One line: what a key does | 200 characters |
| `description` | More, in plain text. What it cannot do, too | 5,000 characters |
| `categories` | Where people look for it | 1 to 3 |
| `tags` | Other words they may search for | 10 |
| `deckly` | `min`: the oldest Deckly it works with. `below`, optional: the first that is too new | `x.y.z` |
| `packages` | The systems, see [below](#systems) | |
| `changelog` | [Release notes](#release-notes) for this version | 5,000 characters |
| `access` | What it reaches outside itself, see [below](#access-and-paid-services) | 32 |
| `paid_services` | Services that cost money, one line each | 16 |
| `support_url` | Where users get help, `https://` | 2,048 bytes |

ID, name, version, author, licence and actions are not here. They come from
your plugin, so there is one place to change them. The description in
`Cargo.toml` is a separate, shorter text (2,000 characters) for the Plugins
tab.

The whole file, and the final record made from it, may each have 256 KiB.

## Images

| Image | At most | Needed |
| --- | --- | --- |
| Icon | 512,000 bytes | Yes |
| Screenshots | 5, each 3,000,000 bytes | Yes, at least one |
| Banner | 5,000,000 bytes | No |

- Still PNG files, 1 to 4,096 pixels wide and high, directly in
  `marketplace/media/`. The icon on the keys (`assets/`) is another file.
- `file` is the plain file name with the same capital letters as on disk.
  Letters, digits, `.`, `-` and `_` only.
- Set `redistributable` to `true` only if you made the image or have
  permission: the Marketplace copies it and shows it to everybody.
- Show your plugin's real keys. [README and pictures](pictures.md) makes the
  screenshot and the banner for you. Leave out names, messages and other private things
  that are on your screen.
- A banner is written as
  `"banner": { "file": "banner.png", "redistributable": true }`.

**What reviewers look at.** A plugin can be sent back when the icon does not
say what it is, when keys hide the wallpaper for no reason, or when a picture
is unreadable or shows what the plugin cannot do. The rules are on
[How keys and icons should look](../guide/look.md).

**Names and logos.** Your plugin may say what it works with ("for OBS").
Do not use a logo, a name or a look that makes people think the company or
the Deckly project made it.

## Systems

Deckly's shared build always makes these three programs, and the listing must
name exactly the programs in the released file:

| Target | System |
| --- | --- |
| `x86_64-unknown-linux-gnu` | Linux, 64-bit Intel or AMD |
| `x86_64-pc-windows-msvc` | Windows, 64-bit Intel or AMD |
| `aarch64-apple-darwin` | macOS, Apple silicon |

Linux also needs `sessions`: `x11`, `wayland` or both. Name only a session
where the plugin works. The other two take no `sessions`.

A program for a system is not proof that the plugin works there. Say in
`description` where you tried it, and what does not work where: "Tried on
Windows 11 and Linux (Wayland). Not tried on macOS."

## Access and paid services

Name every server, folder, program or device that the plugin uses, and why:

```json
"access": [
  { "what": "Network: api.example.org", "why": "Loads the forecast for your city." }
],
"paid_services": ["Example Weather, from 5 euros a month"]
```

`[]` means that there is none. This is [your word](overview.md#what-users-are-told-and-what-protects-them):
Deckly shows it and does not enforce it. In an update, new access makes Deckly ask
the user again, so do not add it "for later".

## Licences

The Marketplace asks for two things about rights, and they differ:

- **The code**: `license` in `Cargo.toml` and a licence file in the
  repository. `create` writes both unless you choose "none".
- **Everything else** that you did not make: images, sounds, data from a
  service. Follow its terms, and name the source in the README and where the
  terms ask for it. A free service can still forbid some uses.

Third-party crates keep their own licences.

## Release notes

`changelog` is shown to people who decide about an update. Say what changed
for them, not what changed in the code:

```text
Adds a 12-hour clock.
Fixes the wrong time after the computer slept.
Needs Deckly 0.0.6 or newer.
```

Write the new text before each release. It is read from the released commit
and cannot change afterwards.

## Check it

`--marketplace` is [not in deckly-cli 0.0.2](../reference/cli-unreleased.md).
With a build that has it:

```sh
deckly-cli validate --marketplace
```

`error:` lines must be fixed. `warning:` lines are advice. The line
`Not checked (requires a published release)` names what only a release can
show. "Local Marketplace checks passed" means that the files are well formed,
not that the plugin is accepted.

Commit the folder. Only what is in the released commit counts.

Next: [Make a release](release.md).
