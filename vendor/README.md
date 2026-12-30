# Third-party code with changes

`epaint` is the text and shape part of [egui](https://github.com/emilk/egui),
version 0.36.2, MIT or Apache-2.0 (the licences are in its folder). The root
`Cargo.toml` puts it in place of the one on crates.io.

One thing is added, marked "Deckly" in the source: `FontData::lcd`, which
smooths letters over the red, green and blue stripes of an LCD pixel, as
Windows does with ClearType. egui can only smooth in gray, which looks blurred
beside other programs at 100% scale, and has no way to add it from outside.
The changes are in `src/text/fonts.rs` (the field) and `src/text/font.rs`
(`lcd`, `lcd_pixel`). The benchmarks, their dependencies and egui's own lint
settings are left out.

When egui is updated, copy the new version here and add the change again, or
remove this folder if egui has it by then.
