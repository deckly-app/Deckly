//! How the system smooths text.

/// Whether the system smooths letters over the red, green and blue stripes of
/// a pixel, in this order. Displays with blue first count as gray.
#[cfg(windows)]
pub fn lcd() -> bool {
    use windows::Win32::UI::WindowsAndMessaging::{
        FE_FONTSMOOTHINGCLEARTYPE, FE_FONTSMOOTHINGORIENTATIONRGB, SPI_GETFONTSMOOTHING,
        SPI_GETFONTSMOOTHINGORIENTATION, SPI_GETFONTSMOOTHINGTYPE, SYSTEM_PARAMETERS_INFO_ACTION,
        SYSTEM_PARAMETERS_INFO_UPDATE_FLAGS, SystemParametersInfoW,
    };
    let get = |what: SYSTEM_PARAMETERS_INFO_ACTION| {
        let mut value = 0u32;
        // SAFETY: each of the three writes one 32-bit value to `value`, which
        // outlives the call.
        let done = unsafe {
            SystemParametersInfoW(
                what,
                0,
                Some((&raw mut value).cast()),
                SYSTEM_PARAMETERS_INFO_UPDATE_FLAGS(0),
            )
        };
        done.is_ok().then_some(value)
    };
    get(SPI_GETFONTSMOOTHING).is_some_and(|on| on != 0)
        && get(SPI_GETFONTSMOOTHINGTYPE) == Some(FE_FONTSMOOTHINGCLEARTYPE)
        && get(SPI_GETFONTSMOOTHINGORIENTATION) == Some(FE_FONTSMOOTHINGORIENTATIONRGB)
}

/// Desktops on X11 and Wayland keep it in fontconfig, whose tool prints 1 for
/// red, green, blue. Without the tool, text is gray.
#[cfg(target_os = "linux")]
pub fn lcd() -> bool {
    std::process::Command::new("fc-match")
        .args(["--format=%{rgba}", "sans"])
        .stdin(std::process::Stdio::null())
        .stderr(std::process::Stdio::null())
        .output()
        .is_ok_and(|out| out.status.success() && out.stdout.trim_ascii() == b"1")
}

/// macOS smooths all text in gray.
#[cfg(not(any(windows, target_os = "linux")))]
pub fn lcd() -> bool {
    false
}
