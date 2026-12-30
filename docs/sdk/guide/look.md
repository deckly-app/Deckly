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

- **Start with [Phosphor](https://phosphoricons.com/)**, the set Deckly's own
  icons come from. Take the SVG of the icon that fits; its licence (MIT) goes
  into your project as a file. Draw your own only when the set has nothing for
  it, and then as clean as those: the same line width everywhere, even
  spacing, nothing cramped.
- **In the action list**, a plugin's icon and its actions' icons stand beside
  Deckly's own and take the list's grey. Make them plain white on nothing, in
  Phosphor's Regular weight, with no colours, no dark edge and no shadow, and
  crop the `viewBox` to the drawing: they are shown about 14 pixels wide, so an
  empty margin makes them tiny.
- **On a key** the same icon is a second file: Bold or Fill, with a thin dark
  edge so it stays readable on any wallpaper, and a colour only where the
  colour says something, such as red for "live".
- **One object**, a simple form, on a key two to four colours at most.
- Nothing that has no meaning: no stars, glows, shines or tiny details.
- Draw it as an SVG. No pictures from an image generator, and no logo of a
  company you do not belong to.
- Make two or three variants, look at each at 14, 32 and 512 pixels, the small
  ones beside Deckly's own icons, and let a person choose. One that looks
  muddy, tiny or uneven there is not finished. If you are an AI agent: show them to the user.

## Settings

- Show what most people change; put the rest in a
  [closed section](forms.md#settings-few-people-need).
- What people look up by name uses a
  [search field](forms.md#something-found-by-name).
