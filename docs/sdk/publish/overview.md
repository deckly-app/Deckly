# Publish a plugin

You have a plugin that works on your computer. This page helps you choose
where it should go, and says what becomes public on the way.

> **The Deckly Marketplace is not open yet.** Nobody can submit a plugin or
> install one from it. You can release on GitHub today, and prepare a listing
> so that it is ready.
>
> Some commands on these pages are **not in deckly-cli 0.0.2**, the version
> that `cargo install deckly-cli` gives you: `marketplace init`,
> `validate --marketplace`, `release` and `publish`. The pages also say how to
> do it by hand. See [Not released yet](../reference/cli-unreleased.md).

## Where should it go?

| Who should have it | Do this |
| --- | --- |
| Only you | Nothing. `deckly-cli link` or **Add File…** is enough. |
| A few people | `deckly-cli pack`, and send them the file. See [Packaging and installing](../guide/packaging.md). |
| Anyone who finds it | [Release it on GitHub](release.md). People install the file by hand. |
| Everybody who uses Deckly | Release it on GitHub, then [submit it to the Marketplace](submit.md). |

A plugin never has to be public. `create`, `validate`, `pack` and `link`
publish nothing.

## The way to the Marketplace

| Step | Becomes public | Who decides |
| --- | --- | --- |
| 1. Build and test it | Nothing | You |
| 2. [Prepare a listing](listing.md) | Nothing yet | You |
| 3. Create the public repository | Your source, its whole history, names and e-mail addresses in it | You |
| 4. [Release a version](release.md) | A tag and one file for Windows, Linux and macOS | You |
| 5. [Submit it](submit.md) | A pull request with the listing and its images | You |
| 6. Review | The report and the answer | A Marketplace maintainer |

Steps 3, 4 and 5 are three separate decisions. A yes to one is not a yes to
the next, for you and for an AI agent that works for you. None of them can
be fully undone: other people may have copied what was public.

**Submitted is not listed.** After step 5 your plugin is a proposal. It is in
the Marketplace only after a maintainer approved exactly that version.

## What the Marketplace takes

- Deckly plugins, made with this SDK. [Stream Deck plugins](../stream-deck-plugins.md)
  run in Deckly, but are not listed.
- Free plugins. You may ask for donations, and the plugin may use a paid
  service of somebody else if the listing says so. No ads and no paid
  packages.
- A public GitHub repository with a licence file. The licence must be on the
  list of the [OSI](https://opensource.org/licenses) or the
  [FSF](https://www.gnu.org/licenses/license-list.html), and written in
  `Cargo.toml` as an [SPDX name](https://spdx.org/licenses/) such as `MIT`.
- Finished versions `x.y.z`, such as `0.0.1`. No `-beta`.
- A plugin ID of your own. `com.deckly.*` is for the Deckly project. A fork
  needs a new ID, and must name the original and keep its licence.
- At least one picture of the plugin's real keys. An icon that says what the
  plugin is, and keys that leave the user's wallpaper alone, unless a fill
  means something: [the rules](../guide/look.md).
- Your own name, texts and pictures. Do not look like another plugin, a
  company or the Deckly project.
- Code that people can check. Not accepted: a plugin that updates itself,
  downloads programs without saying so, runs code or rules from a server, or
  hides what it does.

The maintainers' exact checks are in the registry's
[records and checks](https://github.com/deckly-app/marketplace/blob/HEAD/docs/registry.md).

## What users are told, and what protects them

A plugin is a normal program with all the rights of the user's account. Keep
apart what you say and what Deckly checks:

| Only your word | Checked |
| --- | --- |
| What the plugin accesses, and why | The file is the one that was reviewed, byte for byte |
| Which paid services it needs | It was built from the public source by Deckly's shared build |
| That it works on a system | It has a program for that system |
| The name you give as author | The GitHub account behind the publisher |

Nothing stops a plugin from doing more than it declares. A review looks for
that and can miss it. Say so if somebody asks whether your plugin is "safe
because it is in the Marketplace".

## With an AI agent

Give it the skill
[`publish-deckly-plugin`](https://github.com/deckly-app/Deckly/blob/main/skills/publish-deckly-plugin/SKILL.md).
It shows you the files and where they go, and waits for your answer before
each public step.
