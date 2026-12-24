//! Explicit clipboard object reads; no file is opened. A bounded local thumbnail is optional.
use crate::host_input::{ImageFormat, ImageMetadata, MAX_FILE_COUNT, MAX_FILE_PATH_BYTES};
use std::convert::TryInto;

const DROPFILES_HEADER: usize = 20;
const MAX_DROP_BYTES: usize = 256 * 1024;
const MAX_PATH_UNITS: usize = MAX_FILE_PATH_BYTES;
const MAX_DIB_HEADER: usize = 124;
const PNG_HEADER: usize = 33;
// Bound the copy but leave input trimming, newline rules and selected range to
// the native edit control. The terminating NUL is not part of the returned text.
const MAX_CLIPBOARD_TEXT_UNITS: usize = 32 * 1024;

fn decode_unicode_text(data: &[u8]) -> Option<Vec<u16>> {
    let mut text = Vec::new();
    for pair in data.chunks_exact(2).take(MAX_CLIPBOARD_TEXT_UNITS + 1) {
        let unit = u16::from_le_bytes([pair[0], pair[1]]);
        if unit == 0 {
            return Some(text);
        }
        if text.len() == MAX_CLIPBOARD_TEXT_UNITS {
            return None;
        }
        text.push(unit);
    }
    None
}

fn with_current_clipboard<C, T>(
    expected: u32,
    mut sequence: impl FnMut() -> u32,
    open: impl FnOnce() -> Option<C>,
    read: impl FnOnce(&C) -> Option<T>,
) -> Option<T> {
    if expected == 0 || sequence() != expected {
        return None;
    }
    let clipboard = open()?;
    if sequence() != expected {
        return None; // Contents changed between scheduling/reading and opening.
    }
    // Never look at the sequence again: a valid read may materialize delayed
    // data and advance the sequence while this request holds the clipboard.
    read(&clipboard)
}

#[derive(Debug, PartialEq, Eq)]
struct IncompleteFileList;

fn read_launcher_formats<T>(
    files_offered: bool,
    read_files: impl FnOnce() -> Option<T>,
    read_image: impl FnOnce() -> Option<T>,
    read_text: impl FnOnce() -> Option<T>,
) -> Result<Option<T>, IncompleteFileList> {
    if files_offered {
        // An advertised file list is authoritative, even if its owner cannot
        // deliver it. Never substitute an image or text from that same paste.
        return read_files().map(Some).ok_or(IncompleteFileList);
    }
    Ok(read_image().or_else(read_text))
}

fn u16_le(data: &[u8], offset: usize) -> Option<u16> {
    Some(u16::from_le_bytes(
        data.get(offset..offset + 2)?.try_into().ok()?,
    ))
}
fn u32_le(data: &[u8], offset: usize) -> Option<u32> {
    Some(u32::from_le_bytes(
        data.get(offset..offset + 4)?.try_into().ok()?,
    ))
}

fn decode_dropfiles(
    data: &[u8],
    decode_ansi: impl Fn(&[u8]) -> Option<String>,
) -> Option<Vec<String>> {
    if !(DROPFILES_HEADER..=MAX_DROP_BYTES).contains(&data.len()) {
        return None;
    }
    let offset = usize::try_from(u32_le(data, 0)?).ok()?;
    if offset < DROPFILES_HEADER {
        return None;
    }
    let names = data.get(offset..)?;
    let wide = u32_le(data, 16)? != 0;
    let mut paths = Vec::new();
    if wide {
        if offset % 2 != 0 || names.len() < 4 {
            return None;
        }
        let mut name = Vec::new();
        for pair in names.chunks_exact(2) {
            let unit = u16::from_le_bytes([pair[0], pair[1]]);
            if unit == 0 {
                if name.is_empty() {
                    // One NUL ended the previous path; the next ends the whole list.
                    return (!paths.is_empty()).then_some(paths);
                }
                if paths.len() == MAX_FILE_COUNT {
                    return None;
                }
                paths.push(String::from_utf16(&name).ok()?);
                name.clear();
            } else {
                if name.len() == MAX_PATH_UNITS {
                    return None;
                }
                name.push(unit);
            }
        }
    } else {
        for name in names.split_inclusive(|&b| b == 0) {
            // A block without explicit final terminators must not yield a partial list.
            let name = name.strip_suffix(&[0])?;
            if name.is_empty() {
                return (!paths.is_empty()).then_some(paths);
            }
            if paths.len() == MAX_FILE_COUNT || name.len() > MAX_PATH_UNITS {
                return None;
            }
            paths.push(decode_ansi(name)?);
        }
    }
    None
}

fn dib_metadata(data: &[u8]) -> Option<ImageMetadata> {
    let header = usize::try_from(u32_le(data, 0)?).ok()?;
    // Windows core/info headers and known later packed-DIB variants only.
    if !matches!(header, 12 | 40 | 52 | 56 | 108 | 124) || data.len() < header {
        return None;
    }
    if header == 12 {
        if u16_le(data, 8)? != 1 || !matches!(u16_le(data, 10)?, 1 | 4 | 8 | 24) {
            return None;
        }
        return ImageMetadata::new(
            u32::from(u16_le(data, 4)?),
            u32::from(u16_le(data, 6)?),
            ImageFormat::Dib,
        )
        .ok();
    }
    let planes = u16_le(data, 12)?;
    let bits = u16_le(data, 14)?;
    let compression = u32_le(data, 16)?;
    if planes != 1
        || !(matches!(bits, 1 | 4 | 8 | 16 | 24 | 32)
            || (bits == 0 && matches!(compression, 4 | 5)))
    {
        return None;
    }
    let width = u32::try_from(u32_le(data, 4)? as i32).ok()?;
    let height = (u32_le(data, 8)? as i32).unsigned_abs(); // Top-down bitmaps have negative height.
    ImageMetadata::new(width, height, ImageFormat::Dib).ok()
}

fn png_metadata(data: &[u8]) -> Option<ImageMetadata> {
    if data.len() < PNG_HEADER || data.get(..16)? != b"\x89PNG\r\n\x1a\n\0\0\0\x0dIHDR" {
        return None;
    }
    let width = u32::from_be_bytes(data[16..20].try_into().ok()?);
    let height = u32::from_be_bytes(data[20..24].try_into().ok()?);
    let valid_depth = match data[25] {
        0 => matches!(data[24], 1 | 2 | 4 | 8 | 16),
        2 | 4 | 6 => matches!(data[24], 8 | 16),
        3 => matches!(data[24], 1 | 2 | 4 | 8),
        _ => false,
    };
    if !valid_depth || data[26] != 0 || data[27] != 0 || data[28] > 1 {
        return None;
    }
    // CRC is over the first chunk's type and data; no later chunks are read.
    let expected = u32::from_be_bytes(data[29..33].try_into().ok()?);
    if png_crc(&data[12..29]) != expected {
        return None;
    }
    ImageMetadata::new(width, height, ImageFormat::Png).ok()
}

fn png_crc(data: &[u8]) -> u32 {
    let mut crc = !0u32;
    for &byte in data {
        crc ^= u32::from(byte);
        for _ in 0..8 {
            crc = if crc & 1 != 0 {
                (crc >> 1) ^ 0xedb8_8320
            } else {
                crc >> 1
            };
        }
    }
    !crc
}

#[cfg(windows)]
pub(crate) use win32::read_drop_data;
#[cfg(windows)]
pub use win32::{
    launcher_clipboard_sequence, read_launcher_clipboard, read_question_clipboard_text,
    take_shell_drop, LauncherClipboard,
};
#[cfg(windows)]
pub(crate) use win32::{read_home_vision_clipboard, HomeVisionClipboard, PastedRaster};

#[cfg(windows)]
mod win32 {
    use super::{
        decode_dropfiles, decode_unicode_text, dib_metadata, png_metadata, read_launcher_formats,
        with_current_clipboard, MAX_CLIPBOARD_TEXT_UNITS, MAX_DIB_HEADER, MAX_DROP_BYTES,
        PNG_HEADER,
    };
    use crate::{host_input::HostInput, image_thumbnail::Thumbnail};
    use std::{path::PathBuf, ptr::null_mut};
    use windows_sys::Win32::{
        Foundation::HGLOBAL,
        Globalization::{MultiByteToWideChar, CP_ACP, MB_ERR_INVALID_CHARS},
        System::{
            DataExchange::{
                CloseClipboard, EnumClipboardFormats, GetClipboardData, GetClipboardSequenceNumber,
                IsClipboardFormatAvailable, OpenClipboard, RegisterClipboardFormatW,
            },
            Memory::{GlobalLock, GlobalSize, GlobalUnlock},
        },
        UI::Shell::{DragFinish, DragQueryFileW, HDROP},
    };

    const CF_BITMAP: u32 = 2;
    const CF_DIB: u32 = 8;
    const CF_UNICODETEXT: u32 = 13;
    const CF_HDROP: u32 = 15;
    const CF_DIBV5: u32 = 17;
    const CF_PNG_NAME: &[u16] = &[b'P' as u16, b'N' as u16, b'G' as u16, 0];

    struct Clipboard;
    impl Clipboard {
        fn open() -> Option<Self> {
            // No owner window is needed to read. We never empty or write it.
            if unsafe { OpenClipboard(null_mut()) } != 0 {
                Some(Self)
            } else {
                None
            }
        }

        fn with_data<T>(
            &self,
            format: u32,
            limit: usize,
            allow_header_only: bool,
            read: impl FnOnce(&[u8]) -> Option<T>,
        ) -> Option<T> {
            let handle = unsafe { GetClipboardData(format) };
            with_global_bytes(handle, limit, allow_header_only, read)
        }

        fn first_dib_format(&self) -> Option<u32> {
            let mut previous = 0;
            // Enumerate a bounded number. Request only the first bitmap family
            // representation, not an alternate implicitly synthesized from it.
            for _ in 0..512 {
                let next = unsafe { EnumClipboardFormats(previous) };
                match next {
                    0 | CF_BITMAP => return None,
                    CF_DIB | CF_DIBV5 => return Some(next),
                    _ if next == previous => return None,
                    _ => previous = next,
                }
            }
            None
        }
    }
    impl Drop for Clipboard {
        fn drop(&mut self) {
            unsafe { CloseClipboard() };
        }
    }

    struct GlobalMemoryLock(HGLOBAL);
    impl Drop for GlobalMemoryLock {
        fn drop(&mut self) {
            unsafe { GlobalUnlock(self.0) };
        }
    }

    fn with_global_bytes<T>(
        handle: HGLOBAL,
        limit: usize,
        allow_header_only: bool,
        read: impl FnOnce(&[u8]) -> Option<T>,
    ) -> Option<T> {
        if handle.is_null() {
            return None;
        }
        let size = unsafe { GlobalSize(handle) };
        if size == 0 || (!allow_header_only && size > limit) {
            return None;
        }
        let ptr = unsafe { GlobalLock(handle) };
        if ptr.is_null() {
            return None;
        }
        let _locked = GlobalMemoryLock(handle);
        let bytes = unsafe { std::slice::from_raw_parts(ptr.cast::<u8>(), size.min(limit)) };
        read(bytes)
    }

    fn available(format: u32) -> bool {
        format != 0 && unsafe { IsClipboardFormatAvailable(format) } != 0
    }

    fn decode_ansi(name: &[u8]) -> Option<String> {
        // DROPFILES's legacy non-wide data uses the system ANSI code page.
        // Invalid conversions fail instead of changing the path silently.
        let len = i32::try_from(name.len()).ok()?;
        let required = unsafe {
            MultiByteToWideChar(
                CP_ACP,
                MB_ERR_INVALID_CHARS,
                name.as_ptr(),
                len,
                null_mut(),
                0,
            )
        };
        if required <= 0 || required > len {
            return None;
        }
        let mut wide = vec![0u16; required as usize];
        let used = unsafe {
            MultiByteToWideChar(
                CP_ACP,
                MB_ERR_INVALID_CHARS,
                name.as_ptr(),
                len,
                wide.as_mut_ptr(),
                required,
            )
        };
        if used == required {
            String::from_utf16(&wide).ok()
        } else {
            None
        }
    }

    struct ShellDrop(HDROP);
    impl Drop for ShellDrop {
        fn drop(&mut self) {
            unsafe {
                DragFinish(self.0);
            }
        }
    }

    fn files_from_drop_bytes(bytes: &[u8]) -> Option<HostInput> {
        let paths = decode_dropfiles(bytes, decode_ansi)?;
        HostInput::files(paths.into_iter().map(PathBuf::from).collect()).ok()
    }

    /// Borrows the HGLOBAL from an OLE STGMEDIUM. Its owner releases it.
    pub(crate) fn read_drop_data(memory: HGLOBAL) -> Option<HostInput> {
        with_global_bytes(memory, MAX_DROP_BYTES, false, files_from_drop_bytes)
    }

    /// Consumes a shell drop handle, including on malformed input.
    pub fn take_shell_drop(handle: usize) -> Option<HostInput> {
        use std::os::windows::ffi::OsStringExt;
        let handle = handle as HDROP;
        if handle.is_null() {
            return None;
        }
        let _drop = ShellDrop(handle);
        let count = unsafe { DragQueryFileW(handle, u32::MAX, null_mut(), 0) } as usize;
        if count == 0 || count > super::MAX_FILE_COUNT {
            return None;
        }
        let mut files = Vec::with_capacity(count);
        for i in 0..count as u32 {
            let needed = unsafe { DragQueryFileW(handle, i, null_mut(), 0) } as usize;
            if needed == 0 || needed > super::MAX_PATH_UNITS {
                return None;
            }
            let mut value = vec![0u16; needed + 1];
            let copied =
                unsafe { DragQueryFileW(handle, i, value.as_mut_ptr(), value.len() as u32) }
                    as usize;
            if copied != needed || value[needed] != 0 || value[..needed].contains(&0) {
                return None;
            }
            files.push(PathBuf::from(std::ffi::OsString::from_wide(
                &value[..needed],
            )));
        }
        HostInput::files(files).ok()
    }
    /// Payload from a single explicit launcher clipboard read.
    pub enum LauncherClipboard {
        Object(HostInput, Option<Thumbnail>, Option<PastedRaster>),
        /// Exact UTF-16 without the trailing NUL; append one when passing to Win32.
        Text(Vec<u16>),
        IncompleteFileList,
    }

    /// Capture this on the UI thread when the user asks to paste/import.
    pub fn launcher_clipboard_sequence() -> u32 {
        unsafe { GetClipboardSequenceNumber() }
    }

    /// Read once on a worker thread; a delayed clipboard owner may block.
    /// File and image descriptors take precedence over optional Unicode text.
    pub fn read_launcher_clipboard(
        expected_sequence: u32,
        include_text: bool,
    ) -> Option<LauncherClipboard> {
        with_current_clipboard(
            expected_sequence,
            launcher_clipboard_sequence,
            Clipboard::open,
            |clipboard| {
                match read_launcher_formats(
                    available(CF_HDROP),
                    || {
                        clipboard
                            .with_data(CF_HDROP, MAX_DROP_BYTES, false, files_from_drop_bytes)
                            .map(|input| LauncherClipboard::Object(input, None, None))
                    },
                    || {
                        let (input, thumbnail, format) = clipboard_image(clipboard)?;
                        // Ordinary paste still accepts delayed rendering. Only the
                        // original unchanged sequence can authorize explicit reuse.
                        let raster = (launcher_clipboard_sequence() == expected_sequence)
                            .then_some(PastedRaster {
                                sequence: expected_sequence,
                                format,
                            });
                        Some(LauncherClipboard::Object(input, thumbnail, raster))
                    },
                    || {
                        // Do not check text availability on object-only import.
                        if !include_text || !available(CF_UNICODETEXT) {
                            return None;
                        }
                        clipboard
                            .with_data(
                                CF_UNICODETEXT,
                                (MAX_CLIPBOARD_TEXT_UNITS + 1) * 2,
                                true,
                                decode_unicode_text,
                            )
                            .map(LauncherClipboard::Text)
                    },
                ) {
                    Ok(result) => result,
                    Err(_) => Some(LauncherClipboard::IncompleteFileList),
                }
            },
        )
    }

    // Only the explicit Home image-paste route uses this payload. It cannot
    // return text, paths, a thumbnail or transferable Clipboard handles.
    pub(crate) enum HomeVisionClipboard {
        Png(Vec<u8>),
        PlainDib(Vec<u8>),
    }

    #[derive(Clone, Copy, PartialEq, Eq)]
    enum RasterFormat {
        Png(u32),
        Dib(u32),
    }

    #[derive(Clone, Copy, PartialEq, Eq)]
    pub struct PastedRaster {
        sequence: u32,
        format: RasterFormat,
    }

    impl PastedRaster {
        pub(crate) fn is_current(self) -> bool {
            self.sequence != 0 && launcher_clipboard_sequence() == self.sequence
        }

        pub(crate) fn read(self, current: impl Fn() -> bool) -> Option<HomeVisionClipboard> {
            read_exact_vision_clipboard(self.sequence, Some(self.format), current)
        }
    }

    pub(crate) fn read_home_vision_clipboard(
        expected: u32,
        current: impl Fn() -> bool,
    ) -> Option<HomeVisionClipboard> {
        read_exact_vision_clipboard(expected, None, current)
    }

    fn read_exact_vision_clipboard(
        expected: u32,
        source: Option<RasterFormat>,
        current: impl Fn() -> bool,
    ) -> Option<HomeVisionClipboard> {
        const LIMIT: usize = 8 * 1024 * 1024;
        if !current() {
            return None;
        }
        with_current_clipboard(
            expected,
            launcher_clipboard_sequence,
            Clipboard::open,
            |clip| {
                if !current() {
                    return None;
                }
                let png = unsafe { RegisterClipboardFormatW(CF_PNG_NAME.as_ptr()) };
                let format = match source {
                    Some(RasterFormat::Png(actual)) if actual == png && available(png) => {
                        RasterFormat::Png(png)
                    }
                    Some(RasterFormat::Dib(actual)) if clip.first_dib_format() == Some(actual) => {
                        RasterFormat::Dib(actual)
                    }
                    Some(_) => return None,
                    None if available(png) => RasterFormat::Png(png),
                    None => RasterFormat::Dib(clip.first_dib_format()?),
                };
                // No substitution if the exact previously observed format fails.
                let data = match format {
                    RasterFormat::Png(png) => clip.with_data(png, LIMIT, false, |bytes| {
                        Some(HomeVisionClipboard::Png(bytes.to_vec()))
                    })?,
                    RasterFormat::Dib(dib) => clip.with_data(dib, LIMIT, false, |bytes| {
                        Some(HomeVisionClipboard::PlainDib(bytes.to_vec()))
                    })?,
                };
                // Stricter than ordinary paste: never attach across a sequence
                // transition, even when delayed rendering may have caused it.
                (current() && launcher_clipboard_sequence() == expected).then_some(data)
            },
        )
    }

    // This is a deliberate text paste, not a selection probe. Do not even
    // inspect image/file/HTML formats when importing a question's background.
    pub fn read_question_clipboard_text(expected_sequence: u32) -> Option<String> {
        with_current_clipboard(
            expected_sequence,
            launcher_clipboard_sequence,
            Clipboard::open,
            |clip| {
                if !available(CF_UNICODETEXT) {
                    return None;
                }
                let units = clip.with_data(
                    CF_UNICODETEXT,
                    (MAX_CLIPBOARD_TEXT_UNITS + 1) * 2,
                    true,
                    decode_unicode_text,
                )?;
                String::from_utf16(&units).ok()
            },
        )
    }

    fn clipboard_image(
        clipboard: &Clipboard,
    ) -> Option<(HostInput, Option<Thumbnail>, RasterFormat)> {
        const PREVIEW_SOURCE_LIMIT: usize = 32 * 1024 * 1024;
        let png = unsafe { RegisterClipboardFormatW(CF_PNG_NAME.as_ptr()) };
        let dib = clipboard.first_dib_format();
        let (image, format) = if available(png) {
            clipboard
                .with_data(png, PNG_HEADER, true, png_metadata)
                .map(|image| (image, RasterFormat::Png(png)))
        } else {
            None
        }
        .or_else(|| {
            let dib = dib?;
            clipboard
                .with_data(dib, MAX_DIB_HEADER, true, dib_metadata)
                .map(|image| (image, RasterFormat::Dib(dib)))
        })?;
        // The thumbnail is derived only on explicit paste from an offered DIB
        // that agrees with the descriptor. No image bytes leave this window.
        let thumbnail = dib.and_then(|format| {
            clipboard.with_data(format, PREVIEW_SOURCE_LIMIT, false, |bytes| {
                Thumbnail::from_dib(bytes, Some((image.width(), image.height())))
            })
        });
        // If shown, use the precise format that supplied the thumbnail, not
        // another advertised PNG/DIB that happens to share its dimensions.
        let format = if thumbnail.is_some() {
            RasterFormat::Dib(dib?)
        } else {
            format
        };
        Some((HostInput::image(image), thumbnail, format))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn keeps_native_utf16_and_requires_a_terminator_within_the_limit() {
        let mut units: Vec<u16> = "  A😀\r\n第二行\t ".encode_utf16().collect();
        units.push(0xd800); // Preserve original UTF-16 units; do not re-encode via UTF-8.
        let mut bytes: Vec<u8> = units.iter().flat_map(|u| u.to_le_bytes()).collect();
        assert_eq!(decode_unicode_text(&bytes), None);
        bytes.extend([0, 0, 0xff]); // trailing allocation bytes are not part of the text.
        assert_eq!(decode_unicode_text(&bytes), Some(units));
        assert_eq!(decode_unicode_text(&[0, 0]), Some(vec![]));

        let mut full = vec![1; MAX_CLIPBOARD_TEXT_UNITS * 2];
        full.extend([0, 0]);
        assert_eq!(
            decode_unicode_text(&full).unwrap().len(),
            MAX_CLIPBOARD_TEXT_UNITS
        );
        full.push(0);
        full.push(0);
        full[MAX_CLIPBOARD_TEXT_UNITS * 2] = 1;
        assert_eq!(decode_unicode_text(&full), None);
    }

    #[test]
    fn stale_clipboard_never_reaches_read_and_rendering_may_advance_sequence() {
        use std::cell::Cell;
        let sequence = Cell::new(7);
        let calls = Cell::new(0);
        let sample = || {
            calls.set(calls.get() + 1);
            sequence.get()
        };
        let before_open = with_current_clipboard(
            6,
            sample,
            || -> Option<()> { panic!("must not open an already changed clipboard") },
            |_| Some(()),
        );
        assert_eq!(before_open, None);
        assert_eq!(calls.get(), 1);

        let changed_by_open = with_current_clipboard(
            7,
            sample,
            || {
                sequence.set(8);
                Some(())
            },
            |_| -> Option<()> { panic!("must not read a clipboard changed before opening") },
        );
        assert_eq!(changed_by_open, None);
        assert_eq!(calls.get(), 3);

        let delayed_render = with_current_clipboard(
            8,
            sample,
            || Some(()),
            |_| {
                sequence.set(9);
                Some("valid")
            },
        );
        assert_eq!(delayed_render, Some("valid"));
        assert_eq!(calls.get(), 5, "no sequence check after delayed rendering");
    }

    fn drop_header(wide: bool) -> Vec<u8> {
        let mut bytes = vec![0; DROPFILES_HEADER];
        bytes[0..4].copy_from_slice(&(DROPFILES_HEADER as u32).to_le_bytes());
        bytes[16..20].copy_from_slice(&u32::from(wide).to_le_bytes());
        bytes
    }

    fn drop_wide(paths: &[&str]) -> Vec<u8> {
        let mut bytes = drop_header(true);
        for path in paths {
            for word in path.encode_utf16().chain([0]) {
                bytes.extend(word.to_le_bytes());
            }
        }
        bytes.extend([0, 0]);
        bytes
    }

    #[test]
    fn advertised_file_list_is_all_or_nothing_without_reading_other_formats() {
        let paths = [r"C:\QingDock\带点目录.png", r"D:\资料\工作.txt"];
        let whole = drop_wide(&paths);
        let partial = &whole[..whole.len() - 2];
        let overflow = drop_wide(&vec![r"C:\QingDock\item"; MAX_FILE_COUNT + 1]);
        let paste = |block: Option<&[u8]>| {
            read_launcher_formats(
                true,
                || decode_dropfiles(block?, |_| None),
                || panic!("must not check a competing image format when files are advertised"),
                || panic!("must not check a competing text format when files are advertised"),
            )
        };
        assert_eq!(paste(None), Err(IncompleteFileList));
        assert_eq!(paste(Some(partial)), Err(IncompleteFileList));
        assert_eq!(paste(Some(&overflow)), Err(IncompleteFileList));
        assert_eq!(paste(Some(&whole)).unwrap().unwrap(), paths);
    }

    #[test]
    fn without_an_advertised_file_list_image_still_precedes_text() {
        let absent_files = || panic!("must not request a file list that was not advertised");
        let mut scanned_image = false;
        let text = read_launcher_formats(
            false,
            absent_files,
            || {
                scanned_image = true;
                None
            },
            || Some("text"),
        );
        assert!(scanned_image);
        assert_eq!(text, Ok(Some("text")));
        assert_eq!(
            read_launcher_formats(
                false,
                absent_files,
                || Some("image"),
                || panic!("image already won")
            ),
            Ok(Some("image")),
        );
        assert_eq!(
            read_launcher_formats(false, absent_files, || None, || None),
            Ok(None)
        );
    }

    #[cfg(windows)]
    #[test]
    fn native_drop_handle_returns_unicode_file_paths_without_clipboard_access() {
        use windows_sys::Win32::System::Memory::{
            GlobalAlloc, GlobalLock, GlobalUnlock, GMEM_MOVEABLE,
        };
        let value = r"C:\工作 区\fixture.txt";
        let data = drop_wide(&[value]);
        unsafe {
            let handle = GlobalAlloc(GMEM_MOVEABLE, data.len());
            assert!(!handle.is_null());
            let ptr = GlobalLock(handle);
            assert!(!ptr.is_null());
            std::ptr::copy_nonoverlapping(data.as_ptr(), ptr.cast::<u8>(), data.len());
            GlobalUnlock(handle);
            let got = super::take_shell_drop(handle as usize).unwrap();
            assert_eq!(got.as_files().unwrap()[0], std::path::Path::new(value));
        }
    }
    #[test]
    fn parses_unicode_dropfiles_without_touching_the_paths() {
        let paths = [r"C:\工作 区\😀.txt", r"Q:\肯定不存在\file.bin"];
        let blob = drop_wide(&paths);
        assert_eq!(
            decode_dropfiles(&blob, |_| panic!("UTF-16 must not use the ANSI decoder")).unwrap(),
            paths
        );
    }

    #[test]
    fn rejects_truncation_invalid_utf16_counts_and_bad_offsets() {
        let mut empty = drop_header(true);
        empty.extend([0, 0, 0, 0]);
        assert!(decode_dropfiles(&empty, |_| None).is_none());
        let list = drop_wide(&[r"C:\fake"]);
        for bytes in 0..list.len() {
            assert!(decode_dropfiles(&list[..bytes], |_| None).is_none());
        }
        for offset in [0u32, 19, 21, u32::MAX] {
            let mut altered = list.clone();
            altered[0..4].copy_from_slice(&offset.to_le_bytes());
            assert!(decode_dropfiles(&altered, |_| None).is_none());
        }
        let mut invalid = drop_header(true);
        invalid.extend([0x00, 0xd8, 0, 0, 0, 0]); // lone surrogate
        assert!(decode_dropfiles(&invalid, |_| None).is_none());
        let names = vec![r"C:\x"; MAX_FILE_COUNT + 1];
        assert!(decode_dropfiles(&drop_wide(&names), |_| None).is_none());
        let name = "X".repeat(MAX_PATH_UNITS + 1);
        assert!(decode_dropfiles(&drop_wide(&[&name]), |_| None).is_none());
        assert!(decode_dropfiles(&vec![0; MAX_DROP_BYTES + 1], |_| None).is_none());
    }

    #[test]
    fn ansi_dropfiles_need_explicit_terminators_and_successful_decoding() {
        let mut list = drop_header(false);
        list.extend(b"C:\\a\0D:\\b\0\0");
        let decode = |b: &[u8]| std::str::from_utf8(b).ok().map(str::to_owned);
        assert_eq!(decode_dropfiles(&list, decode).unwrap(), [r"C:\a", r"D:\b"]);
        assert!(decode_dropfiles(&list[..list.len() - 1], decode).is_none());
        assert!(decode_dropfiles(&list, |_| None).is_none());
    }

    fn dib(size: usize, width: i32, height: i32) -> Vec<u8> {
        let mut header = vec![0; size];
        header[..4].copy_from_slice(&(size as u32).to_le_bytes());
        header[4..8].copy_from_slice(&width.to_le_bytes());
        header[8..12].copy_from_slice(&height.to_le_bytes());
        header[12..14].copy_from_slice(&1u16.to_le_bytes());
        header[14..16].copy_from_slice(&32u16.to_le_bytes());
        header
    }

    #[test]
    fn reads_dib_and_v5_dimensions_without_pixel_data() {
        for header in [40, 124] {
            let bytes = dib(header, 1920, -1080);
            let metadata = dib_metadata(&bytes).unwrap();
            assert_eq!((metadata.width(), metadata.height()), (1920, 1080));
            assert_eq!(metadata.format(), ImageFormat::Dib);
            assert!(dib_metadata(&bytes[..header - 1]).is_none());
        }
        assert!(dib_metadata(&dib(40, -5, 4)).is_none());
        assert!(dib_metadata(&dib(40, 5, i32::MIN)).is_none());
        assert!(dib_metadata(&dib(40, 16_384, 16_384)).is_none());
        let mut no_planes = dib(40, 5, 4);
        no_planes[12] = 0;
        assert!(dib_metadata(&no_planes).is_none());
    }

    fn png(width: u32, height: u32) -> Vec<u8> {
        let mut bytes = b"\x89PNG\r\n\x1a\n\0\0\0\x0dIHDR".to_vec();
        bytes.extend(width.to_be_bytes());
        bytes.extend(height.to_be_bytes());
        bytes.extend([8, 6, 0, 0, 0]);
        bytes.extend(png_crc(&bytes[12..]).to_be_bytes());
        bytes
    }

    #[test]
    fn only_png_ihdr_is_needed_and_its_checksum_must_match() {
        let header = png(450, 300);
        let metadata = png_metadata(&header).unwrap();
        assert_eq!((metadata.width(), metadata.height()), (450, 300));
        assert_eq!(metadata.format(), ImageFormat::Png);
        assert!(png_metadata(&header[..PNG_HEADER - 1]).is_none());

        let mut invalid = header.clone();
        invalid[20] ^= 1;
        assert!(png_metadata(&invalid).is_none());
        assert!(png_metadata(&png(u32::MAX, 1)).is_none());
        assert!(png_metadata(&png(0, 1)).is_none());
    }
}
