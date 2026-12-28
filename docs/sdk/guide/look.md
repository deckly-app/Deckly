# How keys and icons should look

A key is 72 pixels wide on a desk, and people chose a wallpaper for it. These
rules are what reviewers of the Marketplace look at, too.

## Leave the background alone

- A key is transparent unless a fill **says something**, such as red for "on
  air", or the **user chose** the colour in a setting.
- The same goes for errors, loading and results: they are no reason to hide
  the wallpaper.
- White or light text with a dark edge reads on every wallpaper.
  [Faces](drawing.md#faces) have it. In your own SVG, use
  `stroke="#10131c" paint-order="stroke"`.

## Say one thing, large

- One value or one picture, and at most one short line above or below it.
- A picture instead of a word where everybody knows it: a die, not "ROLL".
- No provider names, plugin names or credits on keys. They belong in the
  settings and the README.
- Real letters: `Klaipėda`, not `KLAIPEDA`.

## Icons people understand

An icon is good when somebody who does not know the plugin's name can say what
it is, at 32 pixels.

- **One object**, a simple form, two to four colours.
- Nothing that has no meaning: no stars, glows, shines or tiny details.
- Draw it as an SVG. No pictures from an image generator, and no logo of a
  company you do not belong to.
- Make two or three variants, look at each at 32 and at 512 pixels, and let a
  person choose. If you are an AI agent: show them to the user.

## Settings

- Show what most people change; put the rest in a
  [closed section](forms.md#settings-few-people-need).
- What people look up by name uses a
  [search field](forms.md#something-found-by-name).
