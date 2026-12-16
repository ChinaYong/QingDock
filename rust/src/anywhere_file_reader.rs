//! Windows source boundary for one explicitly authorized Explorer text file.
//! No Launcher, clipboard, or model operations are available here.
//! The originating action owns a monotonic deadline and a single worker lease.
//! Windows I/O/COM can block despite cancellation; never promote a late result
//! and do not release the lease until this worker actually exits.

use crate::{
    anywhere_file_text::MAX_FILE_BYTES,
    anywhere_wic::{MAX_ENCODED_JPEG_INPUT, MAX_ENCODED_PNG_INPUT},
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
    Wdk::{Foundation::OBJECT_ATTRIBUTES, Storage::FileSystem::{
        NtCreateFile, FILE_NON_DIRECTORY_FILE, FILE_OPEN, FILE_OPEN_REPARSE_POINT,
        FILE_SYNCHRONOUS_IO_NONALERT, NTCREATEFILE_CREATE_OPTIONS,
    }},
    Win32::{
        Foundation::{HANDLE, OBJ_CASE_INSENSITIVE, OBJ_DONT_REPARSE, UNICODE_STRING},
        Storage::FileSystem::{
            FILE_FLAGS_AND_ATTRIBUTES, FILE_READ_ATTRIBUTES, FILE_READ_DATA,
            FILE_SHARE_READ, SYNCHRONIZE,
        },
        System::IO::IO_STATUS_BLOCK,
    },
};
use windows_sys::Win32::{
    Foundation::HANDLE as WinHandle,
    Storage::FileSystem::{
        GetFileInformationByHandleEx, GetFileType, GetFinalPathNameByHandleW, QueryDosDeviceW,
        FileAttributeTagInfo, FileBasicInfo, FileIdInfo, FileStandardInfo, FILE_ATTRIBUTE_DEVICE,
        FILE_ATTRIBUTE_DIRECTORY, FILE_ATTRIBUTE_OFFLINE, FILE_ATTRIBUTE_PINNED,
        FILE_ATTRIBUTE_RECALL_ON_DATA_ACCESS, FILE_ATTRIBUTE_RECALL_ON_OPEN,
        FILE_ATTRIBUTE_REPARSE_POINT, FILE_ATTRIBUTE_TAG_INFO, FILE_ATTRIBUTE_UNPINNED,
        FILE_ATTRIBUTE_VIRTUAL, FILE_BASIC_INFO, FILE_ID_INFO, FILE_INFO_BY_HANDLE_CLASS,
        FILE_STANDARD_INFO, FILE_TYPE_DISK, VOLUME_NAME_NT,
    },
};

pub(crate) const FILE_TEXT_READ_WINDOW: Duration = Duration::from_millis(850);

#[derive(Clone, Copy, PartialEq, Eq)]
pub(crate) enum FileReadKind { Utf8Text, Png, Jpeg { allow_downsample: bool } }

impl FileReadKind {
    pub(crate) fn window(self) -> Duration {
        match self { Self::Utf8Text => FILE_TEXT_READ_WINDOW, Self::Png | Self::Jpeg { .. } => Duration::from_millis(2600) }
    }

    fn max_bytes(self) -> usize {
        match self { Self::Utf8Text => MAX_FILE_BYTES, Self::Png => MAX_ENCODED_PNG_INPUT,
            Self::Jpeg { .. } => MAX_ENCODED_JPEG_INPUT }
    }

    fn matches_extension(self, extension: &str) -> bool {
        match self {
            Self::Utf8Text => extension.eq_ignore_ascii_case("txt") || extension.eq_ignore_ascii_case("md"),
            Self::Png => extension.eq_ignore_ascii_case("png"),
            Self::Jpeg { .. } => extension.eq_ignore_ascii_case("jpg") || extension.eq_ignore_ascii_case("jpeg"),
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
        } else { Ok(()) }
    }
}

fn direct_local_device(name: &str) -> bool {
    name.strip_prefix(LOCAL_DEVICE).is_some_and(|n|
        !n.is_empty() && n.len() <= 10 && n.bytes().all(|b| b.is_ascii_digit()))
}

fn drive_mapping(drive: [u16; 3]) -> Option<String> {
    let mut value = [0u16; 256];
    let count = unsafe { QueryDosDeviceW(drive.as_ptr(), value.as_mut_ptr(), value.len() as u32) } as usize;
    let current = value.get(..count)?.split(|&unit| unit == 0).next()?;
    let current = String::from_utf16(current).ok()?;
    direct_local_device(&current).then_some(current)
}

pub(super) fn literal_path(path: &Path, kind: FileReadKind) -> Option<([u16; 3], &str)> {
    let raw = path.to_str()?;
    let normalized = LocalLaunchEntry::new("文件正文", path).ok()?;
    let expected = normalized.path().to_str()?;
    // No slash conversion, lexical cleanup, trailing separators, ADS,
    // device names or short-name alias substitution. Fold only drive case.
    if raw.get(1..)? != expected.get(1..)? || expected.len() <= 3 { return None; }
    let tail = raw.get(2..)?;
    let (stem, extension) = tail.rsplit('\\').next()?.rsplit_once('.')?;
    if stem.is_empty() || !kind.matches_extension(extension) {
        return None;
    }
    Some(([u16::from(expected.as_bytes()[0]), u16::from(b':'), 0], tail))
}

fn open_once(nt_path: &mut [u16]) -> Option<File> {
    let bytes = u16::try_from(nt_path.len() * size_of::<u16>()).ok()?;
    let name = UNICODE_STRING { Length: bytes, MaximumLength: bytes, Buffer: PWSTR(nt_path.as_mut_ptr()) };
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
        NtCreateFile(&mut handle, FILE_READ_DATA | FILE_READ_ATTRIBUTES | SYNCHRONIZE, &attributes,
            &mut io, None, FILE_FLAGS_AND_ATTRIBUTES(0), FILE_SHARE_READ, FILE_OPEN,
            FILE_NON_DIRECTORY_FILE | FILE_SYNCHRONOUS_IO_NONALERT | FILE_OPEN_REPARSE_POINT | FILE_OPEN_NO_RECALL,
            None, 0)
    };
    if handle.is_invalid() { return None; }
    // The returned kernel pointer is owned, even if a nonzero status is
    // rejected. File closes it precisely once in every path.
    let file = unsafe { File::from_raw_handle(handle.0) };
    (status.0 == 0).then_some(file)
}

fn file_info<T: Default>(file: WinHandle, what: FILE_INFO_BY_HANDLE_CLASS) -> Option<T> {
    let mut info = T::default();
    let ok = unsafe { GetFileInformationByHandleEx(file, what, (&mut info as *mut T).cast(), size_of::<T>() as u32) };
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
    if unsafe { GetFileType(file) } != FILE_TYPE_DISK { return None; }
    let tag: FILE_ATTRIBUTE_TAG_INFO = file_info(file, FileAttributeTagInfo)?;
    let bad_attrs = FILE_ATTRIBUTE_REPARSE_POINT | FILE_ATTRIBUTE_OFFLINE | FILE_ATTRIBUTE_DIRECTORY
        | FILE_ATTRIBUTE_DEVICE | FILE_ATTRIBUTE_VIRTUAL | FILE_ATTRIBUTE_RECALL_ON_OPEN
        | FILE_ATTRIBUTE_RECALL_ON_DATA_ACCESS | FILE_ATTRIBUTE_PINNED | FILE_ATTRIBUTE_UNPINNED;
    if tag.ReparseTag != 0 || tag.FileAttributes & bad_attrs != 0 { return None; }
    let basic: FILE_BASIC_INFO = file_info(file, FileBasicInfo)?;
    let standard: FILE_STANDARD_INFO = file_info(file, FileStandardInfo)?;
    if basic.FileAttributes != tag.FileAttributes || standard.Directory || standard.DeletePending
        || standard.NumberOfLinks != 1
    { return None; }
    let length = usize::try_from(standard.EndOfFile).ok()?;
    let id: FILE_ID_INFO = file_info(file, FileIdInfo)?;
    if id.FileId.Identifier == [0; 16] { return None; }
    Some(FileShape { length, change: basic.ChangeTime, write: basic.LastWriteTime, attrs: tag.FileAttributes,
        id: id.FileId.Identifier, volume: id.VolumeSerialNumber })
}

fn opened_exact_name(file: WinHandle, nt_path: &[u16]) -> bool {
    // Do not grow on an ambiguous/oversize result, and never resolve an
    // alternative path. VOLUME_NAME_NT also uses FILE_NAME_NORMALIZED (0).
    let mut actual = vec![0u16; nt_path.len() + 1];
    let count = unsafe { GetFinalPathNameByHandleW(file, actual.as_mut_ptr(), actual.len() as u32, VOLUME_NAME_NT) } as usize;
    count != 0 && actual.get(..count) == Some(nt_path)
}

/// Only the parent Explorer module can call this. Its closure reattests the
/// same focused Shell view and ordered exact selection before any file opens
/// and again while the *same* handle remains open, before and after reading its bytes.
/// The path and OS error strings never escape into the receipt or diagnostics.
pub(super) fn read_from_verified_view(
    path: &Path, window: &ReadWindow<'_>, same_focus: impl Fn() -> bool,
    exact_selection: impl Fn() -> Res<()>,
) -> Res<Vec<u8>> {
    let check = || -> Res<()> {
        window.check()?;
        if !same_focus() { return Err(SOURCE_CHANGED.into()); }
        Ok(())
    };
    let (drive, tail) = literal_path(path, window.kind).ok_or(UNAVAILABLE)?;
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
    if drive_mapping(drive).as_deref() != Some(device.as_str()) || !opened_exact_name(handle, &nt_path) {
        return Err(UNAVAILABLE.into());
    }
    if before.length > window.kind.max_bytes() {
        return Err(match window.kind {
            FileReadKind::Utf8Text => "选中文件超过 48 KiB，未使用其正文。",
            FileReadKind::Png => "所选 PNG 超过 8 MiB，未使用图片。",
            FileReadKind::Jpeg { .. } => "所选 JPEG 超过 8 MiB，未使用图片。",
        }.into());
    }
    check()?;
    // Verify what Explorer still selects now that this exact handle is held
    // without write/delete sharing, before reading any of its bytes.
    exact_selection()?;
    check()?;
    let mut body = vec![0u8; before.length];
    file.read_exact(&mut body).map_err(|_| UNAVAILABLE.to_owned())?;
    check()?;
    exact_selection()?;
    check()?;
    if file_shape(handle) != Some(before) || !opened_exact_name(handle, &nt_path)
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
    for bad in [r"\Device\HarddiskVolume", r"\Device\HarddiskVolume7\another",
        r"\Device\Mup\server\share", r"\Device\LanmanRedirector", r"\??\C:\private"] {
        assert!(!direct_local_device(bad));
    }
    for bad in [r"C:/Temp/notes.txt",r"C:\Temp\\notes.txt",r"C:\Temp\..\notes.txt",r"C:\Temp\notes.txt:ads",
        r"C:\Temp\notes.txt\",r"C:\Temp\CON.txt",r"C:\Temp\.txt",r"\\server\share\notes.txt",r"\\?\C:\Temp\notes.txt",
        r"C:\Temp\notes.png"] {
        assert!(literal_path(Path::new(bad), FileReadKind::Utf8Text).is_none());
    }
    assert_eq!(literal_path(Path::new(r"c:\Temp\一.md"), FileReadKind::Utf8Text).unwrap().1, r"\Temp\一.md");
    assert!(literal_path(Path::new(r"C:\Temp\photo.PNG"), FileReadKind::Png).is_some());
    assert!(literal_path(Path::new(r"C:\Temp\photo.jpg"), FileReadKind::Png).is_none());
    assert!(literal_path(Path::new(r"C:\Temp\photo.png:stream"), FileReadKind::Png).is_none());
    assert!(literal_path(Path::new(r"C:\Temp\notes.md"), FileReadKind::Png).is_none());
}

#[test]
fn budget_cannot_arm_after_cancellation_or_expiry() {
    let cancel = AtomicBool::new(false);
    let expired = ReadWindow { authorized_at: Instant::now() - FILE_TEXT_READ_WINDOW, cancel: &cancel, kind: FileReadKind::Utf8Text };
    assert!(expired.check().is_err());
    let canceled = ReadWindow { authorized_at: Instant::now(), cancel: &cancel, kind: FileReadKind::Utf8Text };
    cancel.store(true, Ordering::Release);
    assert!(canceled.check().is_err());
}

#[test]
fn owned_handle_reads_only_the_selected_exact_text() {
    use std::{cell::Cell, fs, path::{Component, PathBuf, Prefix}, sync::atomic::AtomicU32};

    struct Temp(PathBuf);
    impl Drop for Temp {
        fn drop(&mut self) {
            for name in ["exact.md", "alias.md", "exact.png", "exact.JpEg"] { let _ = fs::remove_file(self.0.join(name)); }
            let _ = fs::remove_dir(&self.0);
        }
    }
    static NEXT: AtomicU32 = AtomicU32::new(0);
    let temp = std::env::temp_dir().join(format!("qingdock-utf8-fixture-{}-{}",
        std::process::id(), NEXT.fetch_add(1, Ordering::Relaxed)));
    fs::create_dir(&temp).unwrap();
    let temp = Temp(temp);
    // The hosted TEMP can use an 8.3 alias. Canonicalize only this newly
    // created fixture directory; the application must still refuse aliases.
    let canonical = fs::canonicalize(&temp.0).unwrap();
    assert!(canonical.is_absolute() && matches!(canonical.components().next(),
        Some(Component::Prefix(prefix)) if matches!(prefix.kind(), Prefix::VerbatimDisk(_))),
        "owned fixture directory is not an absolute verbatim DOS path");
    let dos = canonical.to_str().and_then(|path| path.strip_prefix(r"\\?\"))
        .expect("owned fixture directory has no canonical DOS path");
    let file = Path::new(dos).join("exact.md");
    let body = "\u{feff}  甲\t\r\n第二行 🦊\n末尾  \r\n";
    fs::write(&file, body).unwrap();

    let cancel = AtomicBool::new(false);
    let receipt = || ReadWindow { authorized_at: Instant::now(), cancel: &cancel, kind: FileReadKind::Utf8Text };
    let checks = Cell::new(0);
    let attest = || { checks.set(checks.get() + 1); Ok(()) };
    let result = read_from_verified_view(&file, &receipt(), || true, attest);
    let text = result.and_then(crate::anywhere_file_text::Utf8Text::from_bytes);
    assert_eq!(text.map(|text| text.body().to_owned()).as_deref(), Ok(body),
        "owned native file read: {} of 3 selection attestations reached", checks.get());
    assert_eq!(checks.get(), 3);
    assert!(read_from_verified_view(&file, &receipt(), || false, || panic!("stale source must not query")).is_err());
    for revoked_at in 1..=3 {
        checks.set(0);
        let stale = || {
            checks.set(checks.get() + 1);
            if checks.get() == revoked_at { Err("stale".into()) } else { Ok(()) }
        };
        assert!(read_from_verified_view(&file, &receipt(), || true, stale).is_err());
        assert_eq!(checks.get(), revoked_at);
    }

    let png = Path::new(dos).join("exact.png");
    fs::write(&png, crate::anywhere_wic::PNG_FIXTURE).unwrap();
    let png_window = ReadWindow { authorized_at: Instant::now(), cancel: &cancel, kind: FileReadKind::Png };
    let png_bytes = read_from_verified_view(&png, &png_window, || true, || Ok(())).unwrap();
    assert_eq!(png_bytes.as_slice(), crate::anywhere_wic::PNG_FIXTURE);
    assert!(read_from_verified_view(&png, &receipt(), || true, || Ok(())).is_err());

    let jpeg = Path::new(dos).join("exact.JpEg");
    fs::write(&jpeg, crate::anywhere_wic::JPEG_FIXTURE).unwrap();
    let jpeg_window = ReadWindow { authorized_at: Instant::now(), cancel: &cancel, kind: FileReadKind::Jpeg { allow_downsample: false } };
    checks.set(0);
    let jpeg_bytes = read_from_verified_view(&jpeg, &jpeg_window, || true, attest).unwrap();
    assert_eq!(jpeg_bytes.as_slice(), crate::anywhere_wic::JPEG_FIXTURE);
    assert_eq!(checks.get(), 3);
    let png_only = ReadWindow { authorized_at: Instant::now(), cancel: &cancel, kind: FileReadKind::Png };
    assert!(read_from_verified_view(&jpeg, &png_only, || true,
        || panic!("a PNG receipt must reject the JPEG suffix before native selection attestation")).is_err());

    fs::write(&file, vec![b'x'; MAX_FILE_BYTES + 1]).unwrap();
    assert!(read_from_verified_view(&file, &receipt(), || true, || Ok(())).is_err());
    fs::write(&file, body).unwrap();
    fs::hard_link(&file, temp.0.join("alias.md")).unwrap();
    assert!(read_from_verified_view(&file, &receipt(), || true, || Ok(())).is_err());
}
