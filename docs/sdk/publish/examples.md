# Two examples: Weather and Dice

Two real plugins are being prepared for the Marketplace. They show its two
badges.

> Neither is released or listed yet; their source is public.
> The listings below are drafts of the parts that differ.

| | Weather | Dice |
| --- | --- | --- |
| Repository | [deckly-app/weather](https://github.com/deckly-app/weather) | [auuruum/dice](https://github.com/auuruum/dice) |
| Plugin ID | `com.deckly.weather` | `com.auuruum.dice` |
| Badge | Deckly: made by the Deckly project | Community |
| Category | Utilities | Fun |
| Licence | MIT | MIT |
| Network | Yes | None |

**Both take the same way**: the same shared build, checks and report. The
badge skips nothing. It says who made the plugin, not that it is better or
safer.

## Dice: a Community plugin

Dice rolls dice, flips a coin and picks a random number on the user's
computer. So there is nothing to declare:

```json
"categories": ["fun"],
"access": [],
"paid_services": []
```

Its author also maintains Deckly. A reader should know that, so the
description says it, and the badge stays Community because it is a personal
project:

```json
"description": "Rolls dice, flips a coin or picks a random number. Works offline.\n\nA personal plugin by auuruum, who also maintains Deckly. It is not made by the Deckly project."
```

Nobody can review their own submission as if they were somebody else. When a
maintainer's own plugin is approved by the project's owner alone, the public
record says "owner authorization, no independent review".

Learn from it: say who you are when it matters, and use `[]` only when it is
true.

## Weather: a plugin that uses a service

Weather asks a server for forecasts, so it says which one, what it sends and
who pays:

```json
"categories": ["utilities"],
"access": [
  {
    "what": "Network: Open-Meteo (open-meteo.com)",
    "why": "Loads forecasts and searches for cities. Sends the city names you search for and rounded coordinates."
  },
  {
    "what": "Files: a cache folder of its own",
    "why": "Keeps the last forecasts, to show something without a connection."
  }
],
"paid_services": ["Open-Meteo subscription, optional"]
```

The code is MIT, but the forecasts are not: they have a licence of their own
that asks for a credit. Weather shows the credit on its keys and names the
sources in its README.

It is also an example of **not publishing yet**. Everything is built and
tested, but the service has not confirmed how the credit must look on a key,
nor how many users the free access allows. Until that is answered, there is
no release. If your plugin depends on somebody else's service, ask before you
submit.

## Two smaller examples to read now

- [`examples/hello-deckly`](https://github.com/deckly-app/Deckly/tree/main/examples/hello-deckly):
  the plugin from [Getting started](../getting-started.md).
- [`examples/counter-plugin`](https://github.com/deckly-app/Deckly/tree/main/examples/counter-plugin):
  settings, forms, a timer and tests.
