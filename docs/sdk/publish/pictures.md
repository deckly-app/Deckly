# README and pictures

People decide in a few seconds, and a good picture says more than a page.

![A banner made by deckly-cli](images/banner.jpg)

![A deck in 3D with the plugin's keys](images/desk.jpg)

## Make the pictures

`screenshot` is [not in deckly-cli 0.0.2](../reference/cli-unreleased.md).
With a build that has it, say which keys to show in
`marketplace/pictures.json`:

```json
{
  "tagline": "Roll, flip or pick with one key",
  "keys": [
    { "at": [1, 0], "action": "roll" },
    { "at": [2, 0], "action": "roll", "press": true },
    { "at": [3, 0], "action": "roll", "until": "NAT 20" }
  ],
  "pictures": [
    { "style": "banner", "file": "media/banner.png" },
    { "style": "desk", "file": "media/keys.png" }
  ]
}
```

Then run, in the project:

```sh
deckly-cli screenshot
```

It builds and runs your plugin and draws what the keys really show, with
Deckly's own code. It needs no Deckly, no device and no 3D program.

| Style | Shows | Good for |
| --- | --- | --- |
| `banner` | The icon, the name, the tagline and the keys, 1600 × 560 | The top of the README, the listing's banner |
| `desk` | A deck in 3D in coloured light, 1920 × 1080 | The README, a screenshot |
| `dark` | The same deck on black | The same, for dark keys |
| `grid` | The keys alone, 1600 × 1000 | A screenshot that shows details |
| `panel` | The keys on a drawn deck, 1600 × 1000 | The same |

| Field of a key | Means |
| --- | --- |
| `at` | Column and row, `[0, 0]` at the top left, `[4, 2]` at the bottom right |
| `action` | The action's ID, with or without the plugin's ID before it |
| `settings` | The key's settings, as saved |
| `title` | A title that the user typed |
| `press` | Press it once |
| `until` | Press it until it says this |

Beside `keys`: `settings` for the plugin-wide settings, `tagline` (otherwise
the plugin's description), and `wallpaper`, a PNG, JPEG or SVG file, or
`false` for black keys.

If your plugin needs an account or a device, let it show sample values while
the environment variable `DECKLY_SCREENSHOT` is set. Show nothing that the
plugin cannot do.

Fill six to ten keys and leave the rest empty. Then **look at each picture**,
small and large. Take none in which a word is cut, a key shows an error or a
private thing is visible.

## The README

At most **one screen**, in this order:

1. The banner.
2. One sentence: what a key does.
3. The deck picture.
4. The [button](#the-button).
5. How to install and use it, in three steps or fewer.
6. Licence, sources and credits.

Everything else, such as all settings, privacy, limits and how to build it,
goes to `docs/` with a link. No badges, no list of features with icons, no
table of contents.

## The button

There are two, and a plugin has one of them:

| Button | For | Leads to |
| --- | --- | --- |
| **Download for Deckly** | A plugin that is not in the Marketplace | The `.decklyPlugin` file of your GitHub release |
| **Install in Deckly** | A plugin that is in the Marketplace | A web page that opens the plugin in Deckly |

Start with **Download for Deckly**, once the first release is there. Copy
the file's address from the Releases page. Its name has the version in it, so
change the link with each release:

```html
<a href="https://github.com/OWNER/REPO/releases/download/v0.0.1/PLUGIN-ID-0.0.1.decklyPlugin"><picture><source media="(prefers-color-scheme: dark)" srcset="https://deckly-app.github.io/marketplace/buttons/download-for-deckly-dark.svg"><img src="https://deckly-app.github.io/marketplace/buttons/download-for-deckly.svg" alt="Download for Deckly"></picture></a>
```

Say below it how to go on: "In Deckly, open the **Plugins** tab, press
**Add File…** and choose the file." Dropping the file on Deckly's window works
too, but not on Linux with Wayland.

When the plugin is in the Marketplace, put this in its place. It never changes
again:

```markdown
[![Install in Deckly](https://deckly-app.github.io/marketplace/buttons/install-in-deckly.svg)](https://deckly-app.github.io/marketplace/install/PLUGIN-ID/)
```

You make no web page. Every listed plugin has one at
`https://deckly-app.github.io/marketplace/plugins/PLUGIN-ID/`, with this line
ready to copy. The button opens the plugin in Deckly, where the user presses
Install.
Never use this button for a plugin that is not listed; its page does not exist.

> The pictures and pages are not online yet, and Deckly 0.0.6 does not open
> such links.
