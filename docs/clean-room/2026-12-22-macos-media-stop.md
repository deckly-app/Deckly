# Multimedia: Stop on macOS

2026-12-22, issue #4. Public Apple documentation and headers; no device or firmware involved.

## Observed

- Apple's [media key definitions](https://github.com/apple-oss-distributions/IOHIDFamily/blob/main/IOHIDSystem/IOKit/hidsystem/ev_keymap.h)
  include Play, Next and Previous but not Stop. In [IOHIDConsumer](https://github.com/apple-oss-distributions/IOHIDFamily/blob/main/IOHIDFamily/IOHIDConsumer.cpp),
  StopOrEject maps to Eject.
- [MPRemoteCommandCenter.stopCommand](https://developer.apple.com/documentation/mediaplayer/mpremotecommandcenter/stopcommand)
  registers a handler in the receiving player. It does not send Stop to the active player.
- [SBApplication](https://developer.apple.com/documentation/scriptingbridge/sbapplication)
  addresses a specific scriptable application. The player must support the requested command.

## Inferred

None of these routes reliably stops whichever player is active. Do not guess
a player or toggle playback. Disable Stop only in the macOS editor, not in
the profile format. Tests: `only_stop_is_disabled_on_macos_even_when_imported`,
`media_keys_follow_the_official_order`, `stop_fails_before_permission_checks_or_key_events`.

## Unknown

No live macOS playback or physical key press was tested.
