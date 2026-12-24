//! Windows source boundary for one explicitly authorized Explorer text file.
//! No Launcher, clipboard, or model operations are available here.
//! The originating action owns a monotonic deadline and a single worker lease.
//! Windows I/O/COM can block despite cancellation; never promote a late result
//! and do not release the lease until this worker actually exits.

use crate::{
    anywhere_file_text::MAX_FILE_BYTES,
    anywhere_wic::{
        self, LocalCopyFormat, LocalImageCopy, MAX_ENCODED_JPEG_INPUT, MAX_ENCODED_PNG_INPUT,
    },
    core::Res,
    local_launch::LocalLaunchEntry,
};
use std::{
    fs::File,
    io::Read,
    mem::size_of,
    os::windows::io::{AsRawHandle, FromRawHandle},
    path::Path,
    sync::atomic::{AtomicBool, Ordering},
    time::{Duration, Instant},
};
use windows::{
    core::PWSTR,
    Wdk::{
        Foundation::OBJECT_ATTRIBUTES,
        Storage::FileSystem::{
            NtCreateFile, FILE_NON_DIRECTORY_FILE, FILE_OPEN, FILE_OPEN_REPARSE_POINT,
            FILE_SYNCHRONOUS_IO_NONALERT, NTCREATEFILE_CREATE_OPTIONS,
        },
    },
    Win32::{
        Foundation::{HANDLE, OBJ_CASE_INSENSITIVE, OBJ_DONT_REPARSE, UNICODE_STRING},
        Storage::FileSystem::{
            FILE_FLAGS_AND_ATTRIBUTES, FILE_READ_ATTRIBUTES, FILE_READ_DATA, FILE_SHARE_READ,
            SYNCHRONIZE,
        },
        System::IO::IO_STATUS_BLOCK,
    },
};
use windows_sys::Win32::{
    Foundation::HANDLE as WinHandle,
    Storage::FileSystem::{
        FileAttributeTagInfo, FileBasicInfo, FileIdInfo, FileStandardInfo,
        GetFileInformationByHandleEx, GetFileType, GetFinalPathNameByHandleW, QueryDosDeviceW,
        FILE_ATTRIBUTE_DEVICE, FILE_ATTRIBUTE_DIRECTORY, FILE_ATTRIBUTE_OFFLINE,
        FILE_ATTRIBUTE_PINNED, FILE_ATTRIBUTE_RECALL_ON_DATA_ACCESS, FILE_ATTRIBUTE_RECALL_ON_OPEN,
        FILE_ATTRIBUTE_REPARSE_POINT, FILE_ATTRIBUTE_TAG_INFO, FILE_ATTRIBUTE_UNPINNED,
        FILE_ATTRIBUTE_VIRTUAL, FILE_BASIC_INFO, FILE_ID_INFO, FILE_INFO_BY_HANDLE_CLASS,
        FILE_STANDARD_INFO, FILE_TYPE_DISK, VOLUME_NAME_NT,
    },
};

pub(crate) const FILE_TEXT_READ_WINDOW: Duration = Duration::from_millis(850);

#[derive(Clone, Copy, PartialEq, Eq)]
pub(crate) enum FileReadKind {
    Utf8Text,
    OfflineUtf8Text,
    Png,
    LocalPngCopy,
    LocalJpegCopy,
    Jpeg {
        allow_downsample: bool,
        allow_progressive: bool,
    },
}

impl FileReadKind {
    pub(crate) fn local_image_copy(format: LocalCopyFormat) -> Self {
        match format {
            LocalCopyFormat::Png => Self::LocalPngCopy,
            LocalCopyFormat::Jpeg => Self::LocalJpegCopy,
        }
    }

    pub(crate) fn window(self) -> Duration {
        match self {
            Self::Utf8Text | Self::OfflineUtf8Text => FILE_TEXT_READ_WINDOW,
            _ => Duration::from_millis(2600),
        }
    }

    fn max_bytes(self) -> usize {
        match self {
            Self::Utf8Text | Self::OfflineUtf8Text => MAX_FILE_BYTES,
            Self::Png | Self::LocalPngCopy => MAX_ENCODED_PNG_INPUT,
            Self::LocalJpegCopy | Self::Jpeg { .. } => MAX_ENCODED_JPEG_INPUT,
        }
    }

    fn matches_extension(self, extension: &str) -> bool {
        match self {
            Self::Utf8Text | Self::OfflineUtf8Text => {
                extension.eq_ignore_ascii_case("txt") || extension.eq_ignore_ascii_case("md")
            }
            Self::Png | Self::LocalPngCopy => extension.eq_ignore_ascii_case("png"),
            Self::LocalJpegCopy | Self::Jpeg { .. } => {
                extension.eq_ignore_ascii_case("jpg") || extension.eq_ignore_ascii_case("jpeg")
            }
        }
    }
}
const UNAVAILABLE: &str = "无法核实本地普通文件，未使用文件内容。";
const SOURCE_CHANGED: &str = "原文件选区已改变。未使用文件内容。";
const EXPIRED: &str = "读取已取消或超时，未使用文件内容。";
const LOCAL_DEVICE: &str = r"\Device\HarddiskVolume";
// Microsoft NtCreateFile documents this option. windows 0.62.2 does not
// generate a named binding for it; do not use the different Win32 flag.
const FILE_OPEN_NO_RECALL: NTCREATEFILE_CREATE_OPTIONS = NTCREATEFILE_CREATE_OPTIONS(0x0040_0000);

// Only the two offline preview surfaces share this lease. A canceled
// kernel/COM call owns it until its worker actually unwinds.
static OFFLINE_TEXT_READING: AtomicBool = AtomicBool::new(false);

pub(super) struct OfflineTextReadLease;

impl Drop for OfflineTextReadLease {
    fn drop(&mut self) {
        OFFLINE_TEXT_READING.store(false, Ordering::Release);
    }
}

pub(super) fn lease_offline_text_read() -> Res<OfflineTextReadLease> {
    OFFLINE_TEXT_READING
        .compare_exchange(false, true, Ordering::AcqRel, Ordering::Acquire)
        .map(|_| OfflineTextReadLease)
        .map_err(|_| "上次离线文本读取尚未结束，请稍后再试。".into())
}

pub(super) struct ReadWindow<'a> {
    pub(super) authorized_at: Instant,
    pub(super) cancel: &'a AtomicBool,
    pub(super) kind: FileReadKind,
}

impl ReadWindow<'_> {
    pub(super) fn check(&self) -> Res<()> {
        let elapsed = Instant::now().checked_duration_since(self.authorized_at);
        if self.cancel.load(Ordering::Acquire) || elapsed.is_none_or(|d| d >= self.kind.window()) {
            Err(EXPIRED.into())
        } else {
            Ok(())
        }
    }
}

fn direct_local_device(name: &str) -> bool {
    name.strip_prefix(LOCAL_DEVICE)
        .is_some_and(|n| !n.is_empty() && n.len() <= 10 && n.bytes().all(|b| b.is_ascii_digit()))
}

pub(super) fn drive_mapping(drive: [u16; 3]) -> Option<String> {
    let mut value = [0u16; 256];
    let count =
        unsafe { QueryDosDeviceW(drive.as_ptr(), value.as_mut_ptr(), value.len() as u32) } as usize;
    let current = value.get(..count)?.split(|&unit| unit == 0).next()?;
    let current = String::from_utf16(current).ok()?;
    direct_local_device(&current).then_some(current)
}

pub(super) fn literal_path(path: &Path, kind: FileReadKind) -> Option<([u16; 3], &str)> {
    literal_path_matching(path, |extension| kind.matches_extension(extension))
}

fn literal_path_matching(
    path: &Path,
    matches_extension: impl FnOnce(&str) -> bool,
) -> Option<([u16; 3], &str)> {
    let raw = path.to_str()?;
    let normalized = LocalLaunchEntry::new("文件正文", path).ok()?;
    let expected = normalized.path().to_str()?;
    // No slash conversion, lexical cleanup, trailing separators, ADS,
    // device names or short-name alias substitution. Fold only drive case.
    if raw.get(1..)? != expected.get(1..)? || expected.len() <= 3 {
        return None;
    }
    let tail = raw.get(2..)?;
    let (stem, extension) = tail.rsplit('\\').next()?.rsplit_once('.')?;
    if stem.is_empty() || !matches_extension(extension) {
        return None;
    }
    Some((
        [u16::from(expected.as_bytes()[0]), u16::from(b':'), 0],
        tail,
    ))
}

fn open_once(nt_path: &mut [u16]) -> Option<File> {
    let bytes = u16::try_from(nt_path.len() * size_of::<u16>()).ok()?;
    let name = UNICODE_STRING {
        Length: bytes,
        MaximumLength: bytes,
        Buffer: PWSTR(nt_path.as_mut_ptr()),
    };
    // A direct kernel volume name avoids treating even a concurrently changed
    // DOS alias as an open target. OBJ_DONT_REPARSE protects the *whole* path,
    // not only the last component. No attribute or permission changes.
    let attributes = OBJECT_ATTRIBUTES {
        Length: size_of::<OBJECT_ATTRIBUTES>() as u32,
        ObjectName: &name,
        Attributes: OBJ_CASE_INSENSITIVE | OBJ_DONT_REPARSE,
        ..Default::default()
    };
    let mut handle = HANDLE::default();
    let mut io = IO_STATUS_BLOCK::default();
    let status = unsafe {
        NtCreateFile(
            &mut handle,
            FILE_READ_DATA | FILE_READ_ATTRIBUTES | SYNCHRONIZE,
            &attributes,
            &mut io,
            None,
            FILE_FLAGS_AND_ATTRIBUTES(0),
            FILE_SHARE_READ,
            FILE_OPEN,
            FILE_NON_DIRECTORY_FILE
                | FILE_SYNCHRONOUS_IO_NONALERT
                | FILE_OPEN_REPARSE_POINT
                | FILE_OPEN_NO_RECALL,
            None,
            0,
        )
    };
    if handle.is_invalid() {
        return None;
    }
    // The returned kernel pointer is owned, even if a nonzero status is
    // rejected. File closes it precisely once in every path.
    let file = unsafe { File::from_raw_handle(handle.0) };
    (status.0 == 0).then_some(file)
}

fn file_info<T: Default>(file: WinHandle, what: FILE_INFO_BY_HANDLE_CLASS) -> Option<T> {
    let mut info = T::default();
    let ok = unsafe {
        GetFileInformationByHandleEx(
            file,
            what,
            (&mut info as *mut T).cast(),
            size_of::<T>() as u32,
        )
    };
    (ok != 0).then_some(info)
}

#[derive(PartialEq, Eq)]
struct FileShape {
    length: usize,
    change: i64,
    write: i64,
    attrs: u32,
    id: [u8; 16],
    volume: u64,
}

fn file_shape(file: WinHandle) -> Option<FileShape> {
    if unsafe { GetFileType(file) } != FILE_TYPE_DISK {
        return None;
    }
    let tag: FILE_ATTRIBUTE_TAG_INFO = file_info(file, FileAttributeTagInfo)?;
    let bad_attrs = FILE_ATTRIBUTE_REPARSE_POINT
        | FILE_ATTRIBUTE_OFFLINE
        | FILE_ATTRIBUTE_DIRECTORY
        | FILE_ATTRIBUTE_DEVICE
        | FILE_ATTRIBUTE_VIRTUAL
        | FILE_ATTRIBUTE_RECALL_ON_OPEN
        | FILE_ATTRIBUTE_RECALL_ON_DATA_ACCESS
        | FILE_ATTRIBUTE_PINNED
        | FILE_ATTRIBUTE_UNPINNED;
    if tag.ReparseTag != 0 || tag.FileAttributes & bad_attrs != 0 {
        return None;
    }
    let basic: FILE_BASIC_INFO = file_info(file, FileBasicInfo)?;
    let standard: FILE_STANDARD_INFO = file_info(file, FileStandardInfo)?;
    if basic.FileAttributes != tag.FileAttributes
        || standard.Directory
        || standard.DeletePending
        || standard.NumberOfLinks != 1
    {
        return None;
    }
    let length = usize::try_from(standard.EndOfFile).ok()?;
    let id: FILE_ID_INFO = file_info(file, FileIdInfo)?;
    if id.FileId.Identifier == [0; 16] {
        return None;
    }
    Some(FileShape {
        length,
        change: basic.ChangeTime,
        write: basic.LastWriteTime,
        attrs: tag.FileAttributes,
        id: id.FileId.Identifier,
        volume: id.VolumeSerialNumber,
    })
}

pub(super) fn opened_exact_name(file: WinHandle, nt_path: &[u16]) -> bool {
    // Do not grow on an ambiguous/oversize result, and never resolve an
    // alternative path. VOLUME_NAME_NT also uses FILE_NAME_NORMALIZED (0).
    let mut actual = vec![0u16; nt_path.len() + 1];
    let count = unsafe {
        GetFinalPathNameByHandleW(
            file,
            actual.as_mut_ptr(),
            actual.len() as u32,
            VOLUME_NAME_NT,
        )
    } as usize;
    count != 0 && actual.get(..count) == Some(nt_path)
}

/// Only the parent Explorer module can call this. Its closure reattests the
/// same focused Shell view and ordered exact selection before any file opens
/// and again while the *same* handle remains open, before and after reading its bytes.
/// The path and OS error strings never escape into the receipt or diagnostics.
pub(super) fn read_from_verified_view(
    path: &Path,
    window: &ReadWindow<'_>,
    same_focus: impl Fn() -> bool,
    exact_selection: impl Fn() -> Res<()>,
) -> Res<Vec<u8>> {
    read_attested(path, window, same_focus, exact_selection)
}

/// Explicit Home preview. The caller supplies the frozen singleton and a
/// guard for its originating HWND/input epoch; it must also recheck the
/// visible action on the native pump before publishing the result.
pub(crate) fn read_local_text_preview(
    frozen: &crate::host_input::HostInput,
    authorized_at: Instant,
    cancel: &AtomicBool,
    still_current: impl Fn() -> bool,
) -> Res<crate::anywhere_file_text::OfflineTextPreview> {
    let window = ReadWindow {
        authorized_at,
        cancel,
        kind: FileReadKind::OfflineUtf8Text,
    };
    window.check()?;
    let candidate = crate::anywhere_file_text::preview_candidate(frozen).ok_or(UNAVAILABLE)?;
    let _lease = lease_offline_text_read()?;
    let current = || {
        if still_current() {
            Ok(())
        } else {
            Err(SOURCE_CHANGED.into())
        }
    };
    let bytes = read_attested(candidate.path(), &window, &still_current, &current)?;
    let preview = crate::anywhere_file_text::OfflineTextPreview::from_bytes(bytes)?;
    window.check()?;
    current()?;
    Ok(preview)
}

pub(crate) const DROPPED_JPEG_KIND: FileReadKind = FileReadKind::Jpeg {
    allow_downsample: false,
    allow_progressive: false,
};

/// Path shape only; a native HDROP does not attest Shell type or contents.
pub(crate) fn dropped_jpeg_path(frozen: &crate::host_input::HostInput) -> Option<&Path> {
    let [path] = frozen.as_files()? else {
        return None;
    };
    literal_path(path, DROPPED_JPEG_KIND)?;
    Some(path)
}

/// Only the explicit Home action calls this with its frozen drop and guards.
pub(crate) fn read_dropped_jpeg_summary(
    frozen: &crate::host_input::HostInput,
    authorized_at: Instant,
    cancel: &AtomicBool,
    still_current: impl Fn() -> bool,
) -> Res<crate::offline_image::ImageSummary> {
    let window = ReadWindow {
        authorized_at,
        cancel,
        kind: DROPPED_JPEG_KIND,
    };
    let path = dropped_jpeg_path(frozen).ok_or(UNAVAILABLE)?;
    let current = || {
        window.check()?;
        if still_current() {
            Ok(())
        } else {
            Err(SOURCE_CHANGED.into())
        }
    };
    let bytes = read_attested(path, &window, &still_current, &current)?;
    current()?;
    let image =
        crate::anywhere_wic::normalize_jpeg(bytes).map_err(|_| "该文件不是受支持的本地 JPEG。")?;
    current()?;
    let summary = crate::offline_image::analyze(&image).map_err(|_| "未能在本机生成图片信息。")?;
    current()?;
    Ok(summary)
}

/// Discover by literal path shape only. A reported suffix is not source
/// attestation, a Windows shell item kind, or evidence of a readable image.
pub(crate) fn dropped_image_copy_format(
    input: &crate::host_input::HostInput,
) -> Option<LocalCopyFormat> {
    let [path] = input.as_files()? else {
        return None;
    };
    [LocalCopyFormat::Png, LocalCopyFormat::Jpeg]
        .into_iter()
        .find(|&format| literal_path(path, FileReadKind::local_image_copy(format)).is_some())
}

pub(super) fn compress_local_image(format: LocalCopyFormat, bytes: Vec<u8>) -> Res<LocalImageCopy> {
    match format {
        LocalCopyFormat::Png => anywhere_wic::compress_local_png(bytes)
            .map_err(|_| "只支持尺寸合规的 8 位普通 RGB/RGBA 单张 PNG；带色彩配置或无法安全转换的图片不处理。".into()),
        LocalCopyFormat::Jpeg => anywhere_wic::compress_local_jpeg(bytes)
            .map_err(|_| "无法压缩此 JPEG。只支持尺寸合规的 8 位基线 JPEG，不支持渐进式、CMYK 或带独立色彩配置的图片。".into()),
    }
}

/// A native drop freezes one literal path, not any file contents. Use the same
/// exact non-reparse held-handle check and codec as the verified Pick route.
pub(crate) fn read_dropped_image_copy(
    frozen: &crate::host_input::HostInput,
    format: LocalCopyFormat,
    authorized_at: Instant,
    cancel: &AtomicBool,
    still_current: impl Fn() -> bool,
) -> Res<LocalImageCopy> {
    if dropped_image_copy_format(frozen) != Some(format) {
        return Err(UNAVAILABLE.into());
    }
    let [path] = frozen.as_files().ok_or(UNAVAILABLE)? else {
        return Err(UNAVAILABLE.into());
    };
    let window = ReadWindow {
        authorized_at,
        cancel,
        kind: FileReadKind::local_image_copy(format),
    };
    let current = || {
        window.check()?;
        if still_current() {
            Ok(())
        } else {
            Err(SOURCE_CHANGED.into())
        }
    };
    let bytes = read_attested(path, &window, &still_current, &current)?;
    current()?;
    let copy = compress_local_image(format, bytes)?;
    current()?;
    Ok(copy)
}

pub(crate) const SHORTCUT_CONFIG_MAX_BYTES: usize = 2 * 1024 * 1024;

/// The independent Quick Commands settings picker returned this exact JSON
/// path. Retain the same held-file checks; do not manufacture Explorer capture.
pub(crate) fn read_shortcut_import_config(path: &Path, current: impl Fn() -> bool) -> Res<Vec<u8>> {
    let name = literal_path_matching(path, |extension| extension.eq_ignore_ascii_case("json"))
        .ok_or(UNAVAILABLE)?;
    read_held(
        name,
        SHORTCUT_CONFIG_MAX_BYTES,
        "配置文件超过 2 MiB，未导入。",
        || {
            if current() {
                Ok(())
            } else {
                Err(EXPIRED.into())
            }
        },
        || Ok(()),
    )
}

/// Verify only the current drive mapping, not the program or its contents.
pub(crate) fn shortcut_import_program_drive_is_local(path: &Path) -> bool {
    literal_path_matching(path, |extension| {
        extension.eq_ignore_ascii_case("ps1") || extension.eq_ignore_ascii_case("exe")
    })
    .is_some_and(|(drive, _)| drive_mapping(drive).is_some())
}

fn read_attested(
    path: &Path,
    window: &ReadWindow<'_>,
    same_focus: impl Fn() -> bool,
    exact_selection: impl Fn() -> Res<()>,
) -> Res<Vec<u8>> {
    let check = || -> Res<()> {
        window.check()?;
        if !same_focus() {
            return Err(SOURCE_CHANGED.into());
        }
        Ok(())
    };
    let name = literal_path(path, window.kind).ok_or(UNAVAILABLE)?;
    let too_large = match window.kind {
        FileReadKind::Utf8Text | FileReadKind::OfflineUtf8Text => {
            "选中文件超过 48 KiB，未使用其正文。"
        }
        FileReadKind::Png | FileReadKind::LocalPngCopy => "所选 PNG 超过 8 MiB，未使用图片。",
        FileReadKind::LocalJpegCopy | FileReadKind::Jpeg { .. } => {
            "所选 JPEG 超过 8 MiB，未使用图片。"
        }
    };
    read_held(
        name,
        window.kind.max_bytes(),
        too_large,
        check,
        exact_selection,
    )
}

fn read_held(
    (drive, tail): ([u16; 3], &str),
    max_bytes: usize,
    too_large: &'static str,
    check: impl Fn() -> Res<()>,
    exact_selection: impl Fn() -> Res<()>,
) -> Res<Vec<u8>> {
    check()?;
    exact_selection()?;
    check()?;
    let device = drive_mapping(drive).ok_or(UNAVAILABLE)?;
    let mut nt_path = format!("{device}{tail}").encode_utf16().collect::<Vec<_>>();
    check()?;
    let mut file = open_once(&mut nt_path).ok_or(UNAVAILABLE)?;
    check()?;
    let handle = file.as_raw_handle();
    let before = file_shape(handle).ok_or(UNAVAILABLE)?;
    if drive_mapping(drive).as_deref() != Some(device.as_str())
        || !opened_exact_name(handle, &nt_path)
    {
        return Err(UNAVAILABLE.into());
    }
    if before.length > max_bytes {
        return Err(too_large.into());
    }
    check()?;
    // Recheck the original source while this exact handle is held without
    // write/delete sharing, before reading any of its bytes.
    exact_selection()?;
    check()?;
    let mut body = vec![0u8; before.length];
    file.read_exact(&mut body)
        .map_err(|_| UNAVAILABLE.to_owned())?;
    check()?;
    exact_selection()?;
    check()?;
    if file_shape(handle) != Some(before)
        || !opened_exact_name(handle, &nt_path)
        || drive_mapping(drive).as_deref() != Some(device.as_str())
    {
        return Err("文件在读取时已改变，未使用文件内容。".into());
    }
    check()?;
    Ok(body)
}

#[test]
fn native_path_shape_never_converts_a_dos_alias_or_special_path() {
    assert!(direct_local_device(r"\Device\HarddiskVolume7"));
    for bad in [
        r"\Device\HarddiskVolume",
        r"\Device\HarddiskVolume7\another",
        r"\Device\Mup\server\share",
        r"\Device\LanmanRedirector",
        r"\??\C:\private",
    ] {
        assert!(!direct_local_device(bad));
    }
    for bad in [
        r"C:/Temp/notes.txt",
        r"C:\Temp\\notes.txt",
        r"C:\Temp\..\notes.txt",
        r"C:\Temp\notes.txt:ads",
        r"C:\Temp\notes.txt\",
        r"C:\Temp\CON.txt",
        r"C:\Temp\.txt",
        r"\\server\share\notes.txt",
        r"\\?\C:\Temp\notes.txt",
        r"C:\Temp\notes.png",
    ] {
        assert!(literal_path(Path::new(bad), FileReadKind::Utf8Text).is_none());
    }
    assert_eq!(
        literal_path(Path::new(r"c:\Temp\一.md"), FileReadKind::Utf8Text)
            .unwrap()
            .1,
        r"\Temp\一.md"
    );
    assert!(literal_path(Path::new(r"C:\Temp\photo.PNG"), FileReadKind::Png).is_some());
    assert!(literal_path(Path::new(r"C:\Temp\photo.jpg"), FileReadKind::Png).is_none());
    assert!(literal_path(Path::new(r"C:\Temp\photo.png:stream"), FileReadKind::Png).is_none());
    assert!(literal_path(Path::new(r"C:\Temp\notes.md"), FileReadKind::Png).is_none());
}

#[test]
fn budget_cannot_arm_after_cancellation_or_expiry() {
    let cancel = AtomicBool::new(false);
    let expired = ReadWindow {
        authorized_at: Instant::now() - FILE_TEXT_READ_WINDOW,
        cancel: &cancel,
        kind: FileReadKind::Utf8Text,
    };
    assert!(expired.check().is_err());
    let canceled = ReadWindow {
        authorized_at: Instant::now(),
        cancel: &cancel,
        kind: FileReadKind::Utf8Text,
    };
    cancel.store(true, Ordering::Release);
    assert!(canceled.check().is_err());
}

#[test]
fn owned_handle_reads_only_the_selected_exact_text() {
    use std::{
        cell::Cell,
        fs,
        path::{Component, PathBuf, Prefix},
        sync::atomic::AtomicU32,
    };

    struct Temp(PathBuf);
    impl Drop for Temp {
        fn drop(&mut self) {
            for name in [
                "exact.md",
                "alias.md",
                "exact.png",
                "exact.JpEg",
                "spoof.jpg",
                "corrupt.jpg",
            ] {
                let _ = fs::remove_file(self.0.join(name));
            }
            let _ = fs::remove_dir(self.0.join("directory.jpeg"));
            let _ = fs::remove_dir(&self.0);
        }
    }
    static NEXT: AtomicU32 = AtomicU32::new(0);
    let temp = std::env::temp_dir().join(format!(
        "qingdock-utf8-fixture-{}-{}",
        std::process::id(),
        NEXT.fetch_add(1, Ordering::Relaxed)
    ));
    fs::create_dir(&temp).unwrap();
    let temp = Temp(temp);
    // The hosted TEMP can use an 8.3 alias. Canonicalize only this newly
    // created fixture directory; the application must still refuse aliases.
    let canonical = fs::canonicalize(&temp.0).unwrap();
    assert!(
        canonical.is_absolute()
            && matches!(canonical.components().next(),
        Some(Component::Prefix(prefix)) if matches!(prefix.kind(), Prefix::VerbatimDisk(_))),
        "owned fixture directory is not an absolute verbatim DOS path"
    );
    let dos = canonical
        .to_str()
        .and_then(|path| path.strip_prefix(r"\\?\"))
        .expect("owned fixture directory has no canonical DOS path");
    let file = Path::new(dos).join("exact.md");
    let body = "\u{feff}  甲\t\r\n第二行 🦊\n末尾  \r\n";
    fs::write(&file, body).unwrap();

    let cancel = AtomicBool::new(false);
    let receipt = || ReadWindow {
        authorized_at: Instant::now(),
        cancel: &cancel,
        kind: FileReadKind::Utf8Text,
    };
    let checks = Cell::new(0);
    let attest = || {
        checks.set(checks.get() + 1);
        Ok(())
    };
    let result = read_from_verified_view(&file, &receipt(), || true, attest);
    let text = result.and_then(crate::anywhere_file_text::Utf8Text::from_bytes);
    assert_eq!(
        text.map(|text| text.body().to_owned()).as_deref(),
        Ok(body),
        "owned native file read: {} of 3 selection attestations reached",
        checks.get()
    );
    assert_eq!(checks.get(), 3);
    let home = crate::host_input::HostInput::files(vec![file.clone()]).unwrap();
    let preview = read_local_text_preview(&home, Instant::now(), &cancel, || true).unwrap();
    assert_eq!(preview.into_body(), body);
    assert_eq!(fs::read(&file).unwrap().as_slice(), body.as_bytes());
    {
        let _busy = lease_offline_text_read().unwrap();
        assert!(
            read_local_text_preview(&home, Instant::now(), &cancel, || panic!(
                "a busy preview must not enter the reader"
            ))
            .is_err()
        );
    }
    assert!(read_local_text_preview(&home, Instant::now(), &cancel, || false).is_err());
    assert!(read_local_text_preview(
        &home,
        Instant::now() - FILE_TEXT_READ_WINDOW,
        &cancel,
        || panic!("expired authorization must not read")
    )
    .is_err());
    assert!(read_from_verified_view(
        &file,
        &receipt(),
        || false,
        || panic!("stale source must not query")
    )
    .is_err());
    for revoked_at in 1..=3 {
        checks.set(0);
        let stale = || {
            checks.set(checks.get() + 1);
            if checks.get() == revoked_at {
                Err("stale".into())
            } else {
                Ok(())
            }
        };
        assert!(read_from_verified_view(&file, &receipt(), || true, stale).is_err());
        assert_eq!(checks.get(), revoked_at);
    }

    let png = Path::new(dos).join("exact.png");
    fs::write(&png, crate::anywhere_wic::PNG_FIXTURE).unwrap();
    let png_window = ReadWindow {
        authorized_at: Instant::now(),
        cancel: &cancel,
        kind: FileReadKind::Png,
    };
    let png_bytes = read_from_verified_view(&png, &png_window, || true, || Ok(())).unwrap();
    assert_eq!(png_bytes.as_slice(), crate::anywhere_wic::PNG_FIXTURE);
    assert!(read_from_verified_view(&png, &receipt(), || true, || Ok(())).is_err());

    let jpeg = Path::new(dos).join("exact.JpEg");
    fs::write(&jpeg, crate::anywhere_wic::JPEG_FIXTURE).unwrap();
    let jpeg_window = ReadWindow {
        authorized_at: Instant::now(),
        cancel: &cancel,
        kind: FileReadKind::Jpeg {
            allow_downsample: false,
            allow_progressive: false,
        },
    };
    checks.set(0);
    let jpeg_bytes = read_from_verified_view(&jpeg, &jpeg_window, || true, attest).unwrap();
    assert_eq!(jpeg_bytes.as_slice(), crate::anywhere_wic::JPEG_FIXTURE);
    assert_eq!(checks.get(), 3);
    let dropped = crate::host_input::HostInput::files(vec![jpeg.clone()]).unwrap();
    let report = read_dropped_jpeg_summary(&dropped, Instant::now(), &cancel, || true)
        .unwrap()
        .report();
    let color = report
        .strip_prefix("图片 3×2 · 统计 6 个像素 · 可见平均色 #")
        .unwrap();
    let hex = color.strip_suffix("（按不透明度加权） · 仅本地").unwrap();
    let rgb = u32::from_str_radix(hex, 16).unwrap();
    // The owned grayscale fixture averages 126 with an independent decoder;
    // allow a one-level rounding difference from the platform JPEG decoder.
    assert!((125..=127).any(|gray| rgb == gray * 0x010101));
    assert!(read_dropped_jpeg_summary(&dropped, Instant::now(), &cancel, || false).is_err());
    assert!(read_dropped_jpeg_summary(
        &dropped,
        Instant::now() - DROPPED_JPEG_KIND.window(),
        &cancel,
        || panic!("stale drop must not enter the source check")
    )
    .is_err());

    let spoof = Path::new(dos).join("spoof.jpg");
    fs::write(&spoof, crate::anywhere_wic::PNG_FIXTURE).unwrap();
    let corrupt = Path::new(dos).join("corrupt.jpg");
    fs::write(&corrupt, &crate::anywhere_wic::JPEG_FIXTURE[..24]).unwrap();
    let folder = Path::new(dos).join("directory.jpeg");
    fs::create_dir(&folder).unwrap();
    for path in [spoof, corrupt, folder] {
        let claimed = crate::host_input::HostInput::files(vec![path]).unwrap();
        assert!(dropped_jpeg_path(&claimed).is_some());
        assert!(read_dropped_jpeg_summary(&claimed, Instant::now(), &cancel, || true).is_err());
    }
    let png_only = ReadWindow {
        authorized_at: Instant::now(),
        cancel: &cancel,
        kind: FileReadKind::Png,
    };
    assert!(read_from_verified_view(
        &jpeg,
        &png_only,
        || true,
        || panic!("a PNG receipt must reject the JPEG suffix before native selection attestation")
    )
    .is_err());

    // Owned 4:2:0 JFIF, 32x16 with opposing chroma and luma AC detail.
    // Matches the common ten-scan YCbCr order (split luma bands, separate
    // chroma, interleaved DC refinement); also includes an intervening DHT.
    const PROGRESSIVE_420: &[u8] = &[
        0xff, 0xd8, 0xff, 0xe0, 0x00, 0x10, 0x4a, 0x46, 0x49, 0x46, 0x00, 0x01, 0x01, 0x00, 0x00,
        0x01, 0x00, 0x01, 0x00, 0x00, 0xff, 0xdb, 0x00, 0x43, 0x00, 0x08, 0x08, 0x08, 0x08, 0x08,
        0x08, 0x08, 0x08, 0x08, 0x08, 0x08, 0x08, 0x08, 0x08, 0x08, 0x08, 0x08, 0x08, 0x08, 0x08,
        0x08, 0x08, 0x08, 0x08, 0x08, 0x08, 0x08, 0x08, 0x08, 0x08, 0x08, 0x08, 0x08, 0x08, 0x08,
        0x08, 0x08, 0x08, 0x08, 0x08, 0x08, 0x08, 0x08, 0x08, 0x08, 0x08, 0x08, 0x08, 0x08, 0x08,
        0x08, 0x08, 0x08, 0x08, 0x08, 0x08, 0x08, 0x08, 0x08, 0x08, 0x08, 0x08, 0x08, 0x08, 0xff,
        0xc2, 0x00, 0x11, 0x08, 0x00, 0x10, 0x00, 0x20, 0x03, 0x01, 0x22, 0x00, 0x02, 0x11, 0x00,
        0x03, 0x11, 0x00, 0xff, 0xc4, 0x00, 0x32, 0x00, 0x00, 0x00, 0x00, 0x0c, 0x00, 0x00, 0x00,
        0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x01, 0x02, 0x03, 0x04, 0x05,
        0x06, 0x07, 0x08, 0x09, 0x0a, 0x0b, 0x10, 0x00, 0x02, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00,
        0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x03, 0xff, 0xda, 0x00, 0x0c, 0x03,
        0x01, 0x00, 0x02, 0x00, 0x03, 0x00, 0x00, 0x00, 0x01, 0x47, 0x00, 0x05, 0x3a, 0xe9, 0x60,
        0x00, 0x0d, 0x93, 0x1b, 0xff, 0xc4, 0x00, 0x15, 0x10, 0x00, 0x02, 0x00, 0x00, 0x00, 0x00,
        0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x03, 0xff, 0xda, 0x00,
        0x08, 0x01, 0x01, 0x00, 0x01, 0x05, 0x02, 0x70, 0xe1, 0x22, 0x47, 0x0e, 0x12, 0x24, 0xff,
        0xda, 0x00, 0x08, 0x01, 0x03, 0x00, 0x01, 0x3f, 0x01, 0x0f, 0xff, 0xda, 0x00, 0x08, 0x01,
        0x02, 0x00, 0x01, 0x3f, 0x01, 0x0f, 0xff, 0xda, 0x00, 0x08, 0x01, 0x01, 0x00, 0x06, 0x3f,
        0x02, 0x00, 0x00, 0xff, 0xda, 0x00, 0x08, 0x01, 0x01, 0x00, 0x01, 0x3f, 0x21, 0x24, 0x92,
        0x49, 0xff, 0xda, 0x00, 0x0c, 0x03, 0x01, 0x00, 0x02, 0x00, 0x03, 0x00, 0x00, 0x00, 0x10,
        0x00, 0x0f, 0xff, 0xda, 0x00, 0x08, 0x01, 0x03, 0x00, 0x01, 0x3f, 0x10, 0x0f, 0xff, 0xda,
        0x00, 0x08, 0x01, 0x02, 0x00, 0x01, 0x3f, 0x10, 0x0f, 0xff, 0xda, 0x00, 0x08, 0x01, 0x01,
        0x00, 0x01, 0x3f, 0x10, 0x24, 0x92, 0x49, 0xff, 0xd9,
    ];
    {
        use crate::{
            anywhere_question::{Document, DocumentId, VisionSource},
            anywhere_vision::fixture_profile,
            anywhere_wic::{draft_thumbnail, MediaError},
        };
        use std::sync::Arc;
        let mut settings = fixture_profile("http://127.0.0.1:1/v1/chat/completions");
        settings.presets[0].text_dispatch = serde_json::from_value(serde_json::json!({
            "Mode": "Compose", "Home": false, "SuperPanel": false, "SuperPanelJpeg": true
        }))
        .unwrap();
        let preset = settings.presets[0].clone();
        let target = settings.super_panel_jpeg_target(&preset).unwrap();
        let source = VisionSource::SuperPanelJpeg;
        assert!(source.permits_progressive_jpeg(&preset));
        fs::write(&jpeg, PROGRESSIVE_420).unwrap();
        let window = ReadWindow {
            authorized_at: Instant::now(),
            cancel: &cancel,
            kind: FileReadKind::Jpeg {
                allow_downsample: false,
                allow_progressive: true,
            },
        };
        checks.set(0);
        let held = read_from_verified_view(&jpeg, &window, || true, attest).unwrap();
        assert_eq!(held.as_slice(), PROGRESSIVE_420);
        assert_eq!(checks.get(), 3);
        assert!(matches!(
            super::decode_selected_jpeg(held.clone(), true, false),
            Err(MediaError::UnsupportedContainer)
        ));
        let mut oversized = held.clone();
        oversized[94..96].copy_from_slice(&2000u16.to_be_bytes());
        oversized[96..98].copy_from_slice(&3000u16.to_be_bytes());
        assert!(matches!(
            super::decode_selected_jpeg(oversized, true, true),
            Err(MediaError::RasterLimit)
        ));

        let png = Arc::new(super::decode_selected_jpeg(held, false, true).unwrap());
        assert!(png.is_progressive_jpeg() && png.scaled_jpeg_original().is_none());
        let mut id = 0;
        let draft = Document::from_panel_image(
            DocumentId::allocate(&mut id).unwrap(),
            preset.clone(),
            target.clone(),
            Some("exact.JpEg".into()),
            png.clone(),
            source,
        )
        .unwrap();
        assert!(draft.initial_question().is_empty() && draft.pending().is_none());
        let thumb = draft_thumbnail(draft.vision_preview_image().unwrap()).unwrap();
        assert_eq!((thumb.width, thumb.height), (32, 16));
        for (x, expected) in [
            (0, [64u8, 129, 222]),
            (7, [0, 54, 147]),
            (24, [199, 123, 39]),
            (31, [255, 198, 114]),
        ] {
            let at = (4 * 32 + x) * 4;
            let pixel = &thumb.pixels[at..at + 4];
            assert!(
                pixel[..3]
                    .iter()
                    .zip(expected)
                    .all(|(&got, want)| got.abs_diff(want) <= 6),
                "unexpected 4:2:0 preview sample at x={x}: {pixel:?}"
            );
            assert_eq!(pixel[3], 255);
        }
        let mut direct = preset;
        direct.system_prompt = "fixture".into();
        let policy = direct.text_dispatch.as_mut().unwrap();
        policy.mode = crate::core::TextDispatchMode::Direct;
        policy.super_panel_jpeg_direct = true;
        assert!(!VisionSource::SuperPanelJpegDirect.permits_progressive_jpeg(&direct));
        assert!(Document::from_panel_image(
            DocumentId::allocate(&mut id).unwrap(),
            direct,
            target,
            None,
            png,
            VisionSource::SuperPanelJpegDirect
        )
        .is_err());
    }

    fs::write(&file, vec![b'x'; MAX_FILE_BYTES + 1]).unwrap();
    assert!(read_from_verified_view(&file, &receipt(), || true, || Ok(())).is_err());
    fs::write(&file, body).unwrap();
    fs::hard_link(&file, temp.0.join("alias.md")).unwrap();
    assert!(read_from_verified_view(&file, &receipt(), || true, || Ok(())).is_err());
}
