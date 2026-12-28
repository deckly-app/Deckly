//! Windows: the user's part of the class registry, where the setup writes
//! the same values (`packaging/windows/deckly.iss`).

use std::path::Path;
use windows::Win32::Foundation::{ERROR_FILE_NOT_FOUND, ERROR_SUCCESS};
use windows::Win32::System::Registry::{
    HKEY_CLASSES_ROOT, HKEY_CURRENT_USER, REG_SZ, RRF_RT_REG_SZ, RegGetValueW, RegSetKeyValueW,
};
use windows::core::HSTRING;

/// In the merged view of all users and this one.
const CLASS: &str = "deckly";
const USER_CLASS: &str = r"Software\Classes\deckly";
const COMMAND: &str = r"\shell\open\command";
/// Longest command that is read, in UTF-16 units.
const MAX_COMMAND: usize = 32 * 1024;

pub fn register(exe: &Path) -> Result<(), String> {
    match read(&format!("{CLASS}{COMMAND}"), "")? {
        Some(command) if !is_left_over(&command) => return Ok(()),
        None if read(CLASS, "URL Protocol")?.is_some() => return Ok(()),
        _ => {}
    }
    let icon = exe.with_file_name("deckly.ico");
    let exe = exe.display();
    write(USER_CLASS, "", "URL:Deckly")?;
    write(
        &format!(r"{USER_CLASS}\DefaultIcon"),
        "",
        &icon.display().to_string(),
    )?;
    write(
        &format!("{USER_CLASS}{COMMAND}"),
        "",
        &format!("\"{exe}\" \"%1\""),
    )?;
    // Last: without it Windows takes none of the others for a link's.
    write(USER_CLASS, "URL Protocol", "")
}

/// Whether the command is of a Deckly that is not there any more.
fn is_left_over(command: &str) -> bool {
    let program = command.strip_prefix('"').and_then(|c| c.split('"').next());
    program.map(Path::new).is_some_and(|program| {
        let name = program.file_name().and_then(|n| n.to_str());
        name.is_some_and(|n| n.eq_ignore_ascii_case("deckly.exe")) && !program.exists()
    })
}

/// A text value; `None` when it is not there. The name of a key's own value
/// is empty.
fn read(key: &str, name: &str) -> Result<Option<String>, String> {
    let (key, name) = (HSTRING::from(key), HSTRING::from(name));
    let mut text = vec![0u16; MAX_COMMAND];
    let mut bytes = u32::try_from(text.len() * 2).map_err(|e| e.to_string())?;
    // SAFETY: the names are NUL-terminated wide strings and `text` has room
    // for `bytes` bytes; all outlive the call.
    let result = unsafe {
        RegGetValueW(
            HKEY_CLASSES_ROOT,
            &key,
            &name,
            RRF_RT_REG_SZ,
            None,
            Some(text.as_mut_ptr().cast()),
            Some(&mut bytes),
        )
    };
    match result {
        ERROR_SUCCESS => {
            let end = text.iter().position(|c| *c == 0).unwrap_or(text.len());
            Ok(Some(String::from_utf16_lossy(
                text.get(..end).unwrap_or_default(),
            )))
        }
        ERROR_FILE_NOT_FOUND => Ok(None),
        // It holds something else than a text, so it is not Deckly's.
        e => Err(format!("cannot read what opens the links: error {}", e.0)),
    }
}

fn write(key: &str, name: &str, value: &str) -> Result<(), String> {
    let (key, name) = (HSTRING::from(key), HSTRING::from(name));
    let value: Vec<u16> = value.encode_utf16().chain(Some(0)).collect();
    let bytes = u32::try_from(value.len() * 2).map_err(|e| e.to_string())?;
    // SAFETY: `value` is a NUL-terminated UTF-16 buffer of `bytes` bytes, the
    // names are NUL-terminated wide strings, and all outlive the call.
    let result = unsafe {
        RegSetKeyValueW(
            HKEY_CURRENT_USER,
            &key,
            &name,
            REG_SZ.0,
            Some(value.as_ptr().cast()),
            bytes,
        )
    };
    if result == ERROR_SUCCESS {
        Ok(())
    } else {
        Err(format!("cannot write to the registry: error {}", result.0))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_a_deckly_that_is_gone_is_replaced() {
        assert!(is_left_over(r#""C:\no\such\folder\deckly.exe" "%1""#));
        assert!(is_left_over(r#""C:\no\such\folder\Deckly.exe" "%1""#));
        let here = std::env::current_exe().unwrap();
        assert!(!is_left_over(&format!("\"{}\" \"%1\"", here.display())));
        for other in [
            "",
            "\"",
            r#""C:\no\such\folder\other.exe" "%1""#,
            r"C:\no\deckly.exe %1",
        ] {
            assert!(!is_left_over(other), "{other}");
        }
    }
}
