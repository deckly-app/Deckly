# Timer action

Deckly's Timer action (`com.deckly.system.timer`): `timer.rs`,
`audio.rs`, `actions.rs`, `render.rs`, `runtime.rs`.

## Sources and method

- Date: 2026-11-27.
- Public web search for the official app's built-in Timer: Elgato's help
  center (Zendesk search API), Elgato Marketplace listings, search result
  snippets and tutorial video titles and thumbnails. No binary, profile or
  capture of the official app was inspected for this entry.
- Deckly's own behavior was checked on CachyOS, Hyprland 0.57.2 (Wayland),
  PipeWire 1.6, without a device (`DECKLY_NO_DEVICES=1`).

## Observed

- Elgato's help center has no article on a built-in Timer action. Searches
  for "Timer" return Sleep After, Multi Action delays and Wave Link pages.
- A third-party countdown plugin's page (seen in a search result snippet)
  says the official app ships with a Timer action, that its time can only be
  changed in the Property Inspector, and that it cannot be paused.
- Marketplace has many third-party timer and countdown plugins (start,
  pause, add time, reset), which suggests the built-in one is basic.

- Added 2026-12-28, from the [walk through 8.0](2026-12-28-app-8-audit.md): the
  official Timer's settings are the seconds (30 at first) and a sound: none,
  one of four built-in ones, or a file. Deckly offers the same choices.

## Inferred

- The built-in action is a countdown set in its settings and started from
  the key. This is what Deckly implements.

## Unknown

- The official action's settings in profile files, so importing it is not
  possible yet. Its UUID is `com.elgato.streamdeck.system.timer`
  ([seen later](2026-12-30-imported-key-settings.md)). Imported keys with an unknown official UUID stay
  unsupported, as before.
- Whether the official action plays a sound, which one, whether a second
  press pauses, resets or cancels, and what the key shows when it ends.
- Next step: put an official Timer key in a profile on the owner's machine,
  export it, and note its UUID, settings and behavior here.

## Deckly's behavior

Chosen by the project owner on 2026-12-29; not taken from the official app.

- Settings: `seconds` (1 s to 99:59:59, 5 minutes at first), `sound` (`none`,
  `chime`, `bell`, `digital`, `gentle`, or `file` with a path in `file`),
  `volume` (percent), `flash` and `smooth`. Values out of range are clamped, wrong
  types fall back to the default. Tests:
  `timer::tests::untrusted_settings_are_bounded_and_round_trip`,
  `timer::tests::typed_times_are_read_as_people_write_them`.
- A press starts, pauses or continues the countdown. Holding the key of a
  started timer for 0.6 s resets it. Tests:
  `timer::tests::a_press_pauses_and_goes_on_and_a_hold_resets`,
  `runtime::tests::a_timer_key_starts_pauses_and_resets_when_held`.
- Because the key tells its own presses apart, it cannot be protected, like
  Key Logic.
- The key shows the time left inside a ring that empties clockwise: blue
  while it runs, orange in the last 10 seconds, yellow when paused, green at
  the end. The time makes room for the title at the top, middle or bottom.
  Test: `render::tests::timer_draws_and_hashes_each_second_and_state`.
- At the end the key flashes twice a second until pressed, for at most
  5 minutes, then stays green, so a forgotten timer does not keep Deckly
  awake. With `flash` off it is green for 3 seconds. Test:
  `timer::tests::a_finished_timer_flashes_until_pressed_but_not_forever`.
- Time comes from a fixed deadline, so it does not drift with redraws. The
  runtime wakes once a second per running timer and not at all for a paused
  one. Test:
  `timer::tests::deadlines_do_not_drift_and_expiration_only_fires_once`.
- `smooth` (off at first, an experiment) moves the ring of a timer under
  4 minutes several times a second: about once per pixel of the ring, at most
  15 times, and only while the key is shown on an awake device. Measured on
  2026-12-29 with a 15 s timer, an optimized build and no device: 0.8% of one
  core instead of 0.07% for the runtime thread, without USB and the editor
  window. Test: `timer::tests::a_smooth_ring_moves_only_as_often_as_it_shows`.
- Switching pages or profiles does not stop a countdown. Test:
  `runtime::tests::a_timer_can_finish_on_another_page`.
- Deleting the key or changing its duration ends the countdown; changing
  only its sound, volume or flashing does not. Test:
  `runtime::tests::an_edited_timer_ends_unless_only_its_sound_changed`.
- Timers belong to one device: the same pinned key on two devices counts
  separately. Disconnecting or disabling a device ends its timers and sound.
  Test: `timer::tests::devices_and_edited_keys_have_their_own_timers`.
- Timer cannot go in a Multi Action or Key Logic list: it needs a key of its
  own. Delay covers pauses in a sequence.
- Built-in sounds are generated in code. Files are decoded in Rust
  (Symphonia, through `rodio`) while they play, once to the end. One sound
  plays at a time; timers ending together share one. A press on the key stops
  its sound. A file that cannot be played, or no output device, is a notice
  in the editor, not a failure of the timer. Tests: `audio::tests`.
- While the computer is locked, a press does not start a timer. A countdown
  already running still ends and plays its sound.

## Platforms

- Sound goes to the system's default output: WASAPI on Windows, CoreAudio on
  macOS, ALSA on Linux (which PipeWire and PulseAudio serve). The file dialog
  is the native one, on Linux the desktop portal.
- Linux: the built-in sounds and WAV, MP3, OGG, FLAC, M4A and AIFF files
  played through PipeWire (`plays_on_the_default_audio_output`, ignored by
  default). The editor was looked at as an X11 window (Xwayland); nothing in
  the Timer is specific to X11 or Wayland.
- Windows, macOS: type-checked only (`x86_64-pc-windows-msvc`,
  `aarch64-apple-darwin`); not built, run or heard there.
- Not run: a Timer key on a real device.
