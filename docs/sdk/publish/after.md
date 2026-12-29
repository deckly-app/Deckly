# After it is published

> This describes Deckly's Marketplace window as it is in the source code now.
> Deckly 0.0.6 does not have it, and there is no public catalog yet.

## What users see

- **A badge.** Yours says **Community**. **Deckly** is only for plugins of
  the Deckly project. The registry sets it, not your plugin.
- **A question before installing** a Community plugin: who the publisher is,
  where the source is, that the plugin runs with all rights of the user's
  account, and that a review can miss things.
- **Your texts**: description, access, paid services and release notes.
- **A web page** at `https://deckly-app.github.io/marketplace/plugins/<plugin id>/`
  with your pictures and texts, and a card on the
  [Marketplace website](https://deckly-app.github.io/marketplace/). Both come
  with the catalog; you do nothing for them.

## Change the button in your README

Replace **Download for Deckly** with **Install in Deckly**. The line is on the
plugin's web page, under "The button for your README", and in
[README and pictures](pictures.md#the-button). Nobody else changes your README.

## Updates

Release and submit the next version as you did the first. When it is
approved, Deckly offers it to users who installed the plugin from the
Marketplace. It looks once a day and installs nothing by itself.

Usually one click is enough. Deckly shows the change and asks again when an
update

- adds access, or gives another reason for it;
- needs a new paid service;
- changes the publisher's name or the repository;
- removes an action that is on a key.

Users can also update all their plugins at once. An update that needs such a
question is not part of that: it waits until the user has looked at it.

If the new version does not start, Deckly puts the old one back. So answer
quickly at the start, and do slow work later (see
[Timers and threads](../guide/timers.md)).

## Going back

Deckly keeps one earlier version, and the user can go back to it. The
plugin's global settings go back too. The settings of keys and the secrets do
**not**: your old version may read what the new one saved. The SDK then uses
the default for a field that does not fit. So do not give an old field a new
meaning; add a new one.

You cannot take a version back from users who have it. Release a repaired
one.

## Keys whose plugin is missing

When a user removes your plugin, or opens a profile on another computer, the
keys stay with their settings and Deckly shows that the plugin is not
installed. After the same plugin is installed again they work as before.

They find each other by the plugin ID and the action IDs, which is why those
must never change. Deckly does not install a missing plugin by itself, and
does not follow a download link in a profile. Tell people who share profiles
with your plugin to name it.

## When maintainers step in

| State | New installs | Updates | Copies that people have |
| --- | --- | --- | --- |
| Unlisted | No | Yes | Keep working |
| Deprecated | Yes, with a notice | Yes | Keep working |
| Suspended | No | No | Keep working |
| Revoked, one exact version | No | To another version | Stopped and blocked |

Each has a public reason, and Deckly shows it to users. A suspended plugin
takes no submission until it is lifted.

Deckly looks for revoked versions when it starts and every few hours, also
when the user turned off looking for updates. It stops a copy of a revoked
version, however it was installed, and does not start it again, with or
without a network. Nobody can install it from a file, restore it or go back
to it. Keys, their settings and what your plugin saved stay, and work again
after an update to a good version. The user is told why, and what they can
change to. A plugin that you linked for development is not stopped.

A revoked version never comes back: repair the problem and submit a new
one. The rules are in the registry's
[reports page](https://github.com/deckly-app/marketplace/blob/HEAD/docs/reporting.md).

To have your own plugin unlisted, or marked as replaced by another, ask the
maintainers in the registry.

## Reports

| About | Goes to |
| --- | --- |
| The plugin does not work | Your repository. Keep `support_url` working |
| The listing breaks a rule | [An issue in the registry](https://github.com/deckly-app/marketplace/issues/new/choose), public |
| A security problem | [Privately to the maintainers](https://github.com/deckly-app/marketplace/blob/HEAD/SECURITY.md), never in an issue |

If you find a security problem in your own plugin, report it privately
first. A public commit "fix leak" tells everybody before they can update.
