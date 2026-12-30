//! The Windows clipboard, read and written as a whole. Most formats are
//! blocks of memory; the metafiles of Office are copied through their bits.
//! What Windows makes from another format by itself is left to it. A format
//! that is tied to the program that copied it cannot be kept, and then
//! nothing is replaced.

use crate::os::paste::{Clipboard, MAX_BYTES};
use std::time::Duration;
use windows::Win32::Foundation::{GlobalFree, HANDLE, HGLOBAL, HWND};
use windows::Win32::Graphics::Gdi::{
    DeleteEnhMetaFile, GetEnhMetaFileBits, HENHMETAFILE, SetEnhMetaFileBits,
};
use windows::Win32::System::DataExchange::{
    CloseClipboard, CountClipboardFormats, EmptyClipboard, EnumClipboardFormats, GetClipboardData,
    GetClipboardFormatNameW, GetClipboardSequenceNumber, OpenClipboard, RegisterClipboardFormatW,
    SetClipboardData,
};
use windows::Win32::System::Memory::{
    GMEM_MOVEABLE, GlobalAlloc, GlobalLock, GlobalSize, GlobalUnlock,
};
use windows::Win32::UI::WindowsAndMessaging::{
    CreateWindowExW, DestroyWindow, HWND_MESSAGE, WINDOW_EX_STYLE, WINDOW_STYLE,
};
use windows::core::{PCWSTR, w};

const CF_BITMAP: u32 = 2;
const CF_METAFILEPICT: u32 = 3;
const CF_PALETTE: u32 = 9;
const CF_UNICODETEXT: u32 = 13;
const CF_ENHMETAFILE: u32 = 14;
/// More formats than any program offers.
const MAX_FORMATS: i32 = 256;
/// Another program may hold the clipboard for a moment.
const TRIES: u32 = 20;
const TRY_AGAIN: Duration = Duration::from_millis(10);
/// Windows' own names for content that histories and other devices skip.
const PASSING: [PCWSTR; 3] = [
    w!("ExcludeClipboardContentFromMonitorProcessing"),
    w!("CanIncludeInClipboardHistory"),
    w!("CanUploadToCloudClipboard"),
];

pub struct System;

/// The formats in the order the program offered them, best first.
pub type Content = Vec<(u32, Vec<u8>)>;

#[derive(Debug, PartialEq, Eq)]
enum Kind {
    Memory,
    Metafile,
    /// Windows, or OLE, makes it again from the rest.
    Derived,
    /// Belongs to the program that copied it.
    Tied,
}

fn kind(format: u32, name: &str) -> Kind {
    match format {
        CF_BITMAP | CF_METAFILEPICT | CF_PALETTE => Kind::Derived,
        CF_ENHMETAFILE => Kind::Metafile,
        // Drawn by the owner, for display only, private, or a GDI handle.
        0x80 | 0x82 | 0x83 | 0x8E | 0x200..=0x3FF => Kind::Tied,
        // These name the window of the program that copied; without them OLE
        // reads the other formats.
        _ if matches!(name, "DataObject" | "Ole Private Data") => Kind::Derived,
        _ => Kind::Memory,
    }
}

/// The open clipboard, with a window of its own: Windows lets nobody write
/// without one. A message-only window is never shown.
struct Open(HWND);

impl Open {
    fn new() -> Result<Self, String> {
        // SAFETY: a static system class and no pointers; the window is
        // destroyed by the drop below on this thread.
        let window = unsafe {
            CreateWindowExW(
                WINDOW_EX_STYLE::default(),
                w!("STATIC"),
                PCWSTR::null(),
                WINDOW_STYLE::default(),
                0,
                0,
                0,
                0,
                Some(HWND_MESSAGE),
                None,
                None,
                None,
            )
        }
        .map_err(|e| e.to_string())?;
        for _ in 0..TRIES {
            // SAFETY: the window is alive; the drop closes the clipboard.
            if unsafe { OpenClipboard(Some(window)) }.is_ok() {
                return Ok(Self(window));
            }
            std::thread::sleep(TRY_AGAIN);
        }
        // SAFETY: made above on this thread and not used again.
        let _ = unsafe { DestroyWindow(window) };
        Err("another program is using the clipboard".into())
    }

    fn empty(&self) -> Result<(), String> {
        // SAFETY: the clipboard is open with a window of this thread.
        unsafe { EmptyClipboard() }.map_err(|e| e.to_string())
    }

    fn set(&self, format: u32, bytes: &[u8]) -> Result<(), String> {
        let memory = memory(bytes)?;
        // SAFETY: the clipboard is open and emptied by this window. It owns
        // the memory once the call succeeds, and only then.
        match unsafe { SetClipboardData(format, Some(HANDLE(memory.0))) } {
            Ok(_) => Ok(()),
            Err(e) => {
                // SAFETY: still ours, as the call failed.
                let _ = unsafe { GlobalFree(Some(memory)) };
                Err(e.to_string())
            }
        }
    }

    fn set_metafile(&self, bits: &[u8]) -> Result<(), String> {
        // SAFETY: the slice holds the bits of a metafile as Windows gave them.
        let file = unsafe { SetEnhMetaFileBits(bits) };
        if file.is_invalid() {
            return Err("a copied picture could not be made again".into());
        }
        // SAFETY: as in `set`.
        unsafe { SetClipboardData(CF_ENHMETAFILE, Some(HANDLE(file.0))) }
            .map(drop)
            .map_err(|e| {
                // SAFETY: still ours, as the call failed.
                let _ = unsafe { DeleteEnhMetaFile(Some(file)) };
                e.to_string()
            })
    }
}

impl Drop for Open {
    fn drop(&mut self) {
        // SAFETY: undoes what `new` did, on the same thread.
        unsafe {
            let _ = CloseClipboard();
            let _ = DestroyWindow(self.0);
        }
    }
}

/// A block of memory the clipboard can take over.
fn memory(bytes: &[u8]) -> Result<HGLOBAL, String> {
    // SAFETY: the block has at least `bytes.len()` bytes and is written only
    // while it is locked; it is freed here when it cannot be.
    unsafe {
        let memory = GlobalAlloc(GMEM_MOVEABLE, bytes.len().max(1)).map_err(|e| e.to_string())?;
        let to = GlobalLock(memory).cast::<u8>();
        if to.is_null() {
            let _ = GlobalFree(Some(memory));
            return Err("no memory for the clipboard".into());
        }
        std::ptr::copy_nonoverlapping(bytes.as_ptr(), to, bytes.len());
        // It reports an unlocked block as an error.
        let _ = GlobalUnlock(memory);
        Ok(memory)
    }
}

/// `None` when it is larger than `limit` or cannot be read.
fn read_memory(data: HANDLE, limit: usize) -> Option<Vec<u8>> {
    let memory = HGLOBAL(data.0);
    // SAFETY: a memory format's handle, owned by the clipboard, which stays
    // open for this call. The size is what Windows says the block has.
    unsafe {
        let size = GlobalSize(memory);
        if size > limit {
            return None;
        }
        let from = GlobalLock(memory).cast::<u8>();
        if from.is_null() {
            return None;
        }
        let bytes = std::slice::from_raw_parts(from, size).to_vec();
        let _ = GlobalUnlock(memory);
        Some(bytes)
    }
}

fn read_metafile(data: HANDLE, limit: usize) -> Option<Vec<u8>> {
    let file = HENHMETAFILE(data.0);
    // SAFETY: the clipboard owns the metafile and stays open; the second
    // call writes at most the size of the buffer.
    unsafe {
        let size = GetEnhMetaFileBits(file, None) as usize;
        if size == 0 || size > limit {
            return None;
        }
        let mut bits = vec![0; size];
        (GetEnhMetaFileBits(file, Some(&mut bits)) as usize == size).then_some(bits)
    }
}

fn format_name(format: u32) -> String {
    let mut name = [0; 128];
    // SAFETY: writes within the buffer; a system format has no name.
    let len = unsafe { GetClipboardFormatNameW(format, &mut name) };
    let name = usize::try_from(len).ok().and_then(|len| name.get(..len));
    String::from_utf16_lossy(name.unwrap_or_default())
}

/// Text as Windows keeps it: its own line ends, and a NUL at the end.
fn text_bytes(text: &str) -> Vec<u8> {
    text.replace("\r\n", "\n")
        .replace('\n', "\r\n")
        .encode_utf16()
        .filter(|unit| *unit != 0)
        .chain([0])
        .flat_map(u16::to_le_bytes)
        .collect()
}

impl Clipboard for System {
    type Content = Content;

    fn read(&mut self) -> Result<Content, String> {
        let _open = Open::new()?;
        // SAFETY: takes no arguments.
        if unsafe { CountClipboardFormats() } > MAX_FORMATS {
            return Err("the clipboard holds too many formats".into());
        }
        let mut content = Content::new();
        let mut left = MAX_BYTES;
        let mut format = 0;
        loop {
            // SAFETY: the clipboard is open; 0 starts, and ends, the list.
            format = unsafe { EnumClipboardFormats(format) };
            if format == 0 {
                return Ok(content);
            }
            let name = format_name(format);
            let kind = kind(format, &name);
            if kind == Kind::Derived {
                continue;
            }
            // SAFETY: the clipboard is open and keeps the handle its own.
            let data = unsafe { GetClipboardData(format) }.ok();
            let bytes = data.and_then(|data| match kind {
                Kind::Memory => read_memory(data, left),
                Kind::Metafile => read_metafile(data, left),
                Kind::Derived | Kind::Tied => None,
            });
            let bytes = bytes.ok_or("the clipboard holds something that cannot be put back")?;
            left -= bytes.len();
            content.push((format, bytes));
        }
    }

    fn write(&mut self, content: &Content) -> Result<(), String> {
        let open = Open::new()?;
        open.empty()?;
        let mut failed = Ok(());
        for (format, bytes) in content {
            let set = match kind(*format, "") {
                Kind::Metafile => open.set_metafile(bytes),
                _ => open.set(*format, bytes),
            };
            // The rest still goes back.
            failed = failed.and(set);
        }
        failed
    }

    fn write_text(&mut self, text: &str) -> Result<(), String> {
        let open = Open::new()?;
        open.empty()?;
        for name in PASSING {
            // SAFETY: a static, NUL-terminated name.
            let format = unsafe { RegisterClipboardFormatW(name) };
            if format != 0 {
                // The number 0, meaning no; the first only has to be there.
                let _ = open.set(format, &[0; 4]);
            }
        }
        open.set(CF_UNICODETEXT, &text_bytes(text))
    }

    fn version(&self) -> i64 {
        // SAFETY: takes no arguments and does not open the clipboard.
        i64::from(unsafe { GetClipboardSequenceNumber() })
    }
}

/// None of these touch the user's clipboard.
#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn formats_are_kept_by_what_they_are() {
        assert_eq!(kind(CF_UNICODETEXT, ""), Kind::Memory);
        assert_eq!(kind(8, ""), Kind::Memory);
        assert_eq!(kind(0xC123, "HTML Format"), Kind::Memory);
        assert_eq!(kind(CF_ENHMETAFILE, ""), Kind::Metafile);
        assert_eq!(kind(CF_BITMAP, ""), Kind::Derived);
        assert_eq!(kind(0xC001, "DataObject"), Kind::Derived);
        for tied in [0x80, 0x82, 0x200, 0x2FF, 0x3FF] {
            assert_eq!(kind(tied, ""), Kind::Tied, "{tied:#x}");
        }
    }

    #[test]
    fn text_gets_the_line_ends_and_the_end_windows_wants() {
        let units: Vec<u16> = text_bytes("a\nb\r\nc\0")
            .as_chunks::<2>()
            .0
            .iter()
            .map(|unit| u16::from_le_bytes(*unit))
            .collect();
        let wanted: Vec<u16> = "a\r\nb\r\nc\0".encode_utf16().collect();
        assert_eq!(units, wanted);
    }

    #[test]
    fn a_block_of_memory_keeps_its_bytes() {
        let block = memory(b"test").unwrap();
        let read = read_memory(HANDLE(block.0), 1024).unwrap();
        assert_eq!(read.get(..4), Some(&b"test"[..]));
        assert_eq!(read_memory(HANDLE(block.0), 2), None);
        // SAFETY: made above and given to nobody.
        let _ = unsafe { GlobalFree(Some(block)) };
    }
}
