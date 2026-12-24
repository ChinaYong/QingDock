//! Explicit local image Save target. No source opens, replacement, or pathname cleanup.
use super::anywhere_file_reader::{drive_mapping, literal_path, opened_exact_name, FileReadKind};
use crate::{anywhere_wic::LocalCopyFormat, core::Res};
use std::{
    ffi::c_void,
    fs::File,
    io::Write,
    mem::size_of,
    os::windows::io::{AsRawHandle, FromRawHandle},
    path::Path,
};
use windows::{
    core::PWSTR,
    Wdk::{
        Foundation::OBJECT_ATTRIBUTES,
        Storage::FileSystem::{
            FileDispositionInformation, FileRenameInformation, NtCreateFile, NtSetInformationFile,
            FILE_CREATE, FILE_DIRECTORY_FILE, FILE_DISPOSITION_INFORMATION,
            FILE_NON_DIRECTORY_FILE, FILE_OPEN, FILE_OPEN_REPARSE_POINT,
            FILE_SYNCHRONOUS_IO_NONALERT, NTCREATEFILE_CREATE_DISPOSITION,
            NTCREATEFILE_CREATE_OPTIONS,
        },
    },
    Win32::{
        Foundation::{HANDLE, OBJ_CASE_INSENSITIVE, OBJ_DONT_REPARSE, UNICODE_STRING},
        Storage::FileSystem::{
            DELETE, FILE_ACCESS_RIGHTS, FILE_ATTRIBUTE_NORMAL, FILE_GENERIC_WRITE,
            FILE_READ_ATTRIBUTES, FILE_SHARE_MODE, FILE_SHARE_READ, FILE_SHARE_WRITE, SYNCHRONIZE,
        },
        System::IO::IO_STATUS_BLOCK,
    },
};
use windows_sys::Win32::Storage::FileSystem::{
    FileAttributeTagInfo, GetFileInformationByHandleEx, FILE_ATTRIBUTE_DEVICE,
    FILE_ATTRIBUTE_DIRECTORY, FILE_ATTRIBUTE_OFFLINE, FILE_ATTRIBUTE_PINNED,
    FILE_ATTRIBUTE_RECALL_ON_DATA_ACCESS, FILE_ATTRIBUTE_RECALL_ON_OPEN,
    FILE_ATTRIBUTE_REPARSE_POINT, FILE_ATTRIBUTE_TAG_INFO, FILE_ATTRIBUTE_UNPINNED,
    FILE_ATTRIBUTE_VIRTUAL,
};

const LOCAL: &str = "请选择本地磁盘上的普通文件夹及新的文件名。";
const COLLISION: &str = "这个名字已存在；原文件未改动，请另选新名字。";

// NtSetInformationFile's documented FILE_RENAME_INFORMATION prefix. The
// single leaf is relative to the source handle's already-held directory.
#[repr(C)]
struct Rename {
    flags: u32,
    root: HANDLE,
    name_bytes: u32,
    name: [u16; 256],
}

fn open(
    name: &mut [u16],
    root: HANDLE,
    access: FILE_ACCESS_RIGHTS,
    share: FILE_SHARE_MODE,
    disposition: NTCREATEFILE_CREATE_DISPOSITION,
    options: NTCREATEFILE_CREATE_OPTIONS,
) -> Res<File> {
    let bytes = u16::try_from(name.len() * size_of::<u16>()).map_err(|_| LOCAL)?;
    let name = UNICODE_STRING {
        Length: bytes,
        MaximumLength: bytes,
        Buffer: PWSTR(name.as_mut_ptr()),
    };
    let attrs = OBJECT_ATTRIBUTES {
        Length: size_of::<OBJECT_ATTRIBUTES>() as u32,
        RootDirectory: root,
        ObjectName: &name,
        Attributes: OBJ_CASE_INSENSITIVE | OBJ_DONT_REPARSE,
        ..Default::default()
    };
    let mut handle = HANDLE::default();
    let mut io = IO_STATUS_BLOCK::default();
    let status = unsafe {
        NtCreateFile(
            &mut handle,
            access | SYNCHRONIZE,
            &attrs,
            &mut io,
            None,
            FILE_ATTRIBUTE_NORMAL,
            share,
            disposition,
            options | FILE_OPEN_REPARSE_POINT | FILE_SYNCHRONOUS_IO_NONALERT,
            None,
            0,
        )
    };
    let file = (!handle.is_invalid()).then(|| unsafe { File::from_raw_handle(handle.0) });
    if status.0 != 0 {
        return Err(LOCAL.into());
    }
    file.ok_or_else(|| LOCAL.into())
}

fn safe_attributes(file: &File, directory: bool) -> bool {
    let mut tag = FILE_ATTRIBUTE_TAG_INFO::default();
    let forbidden = FILE_ATTRIBUTE_DEVICE
        | FILE_ATTRIBUTE_OFFLINE
        | FILE_ATTRIBUTE_REPARSE_POINT
        | FILE_ATTRIBUTE_VIRTUAL
        | FILE_ATTRIBUTE_RECALL_ON_OPEN
        | FILE_ATTRIBUTE_RECALL_ON_DATA_ACCESS
        | FILE_ATTRIBUTE_PINNED
        | FILE_ATTRIBUTE_UNPINNED;
    let queried = unsafe {
        GetFileInformationByHandleEx(
            file.as_raw_handle(),
            FileAttributeTagInfo,
            (&mut tag as *mut FILE_ATTRIBUTE_TAG_INFO).cast(),
            size_of::<FILE_ATTRIBUTE_TAG_INFO>() as u32,
        ) != 0
    };
    queried
        && tag.ReparseTag == 0
        && tag.FileAttributes & forbidden == 0
        && (tag.FileAttributes & FILE_ATTRIBUTE_DIRECTORY != 0) == directory
}

fn discard_temporary(file: &File) -> bool {
    let mut io = IO_STATUS_BLOCK::default();
    let dispose = FILE_DISPOSITION_INFORMATION { DeleteFile: true };
    unsafe {
        NtSetInformationFile(
            HANDLE(file.as_raw_handle()),
            &mut io,
            (&dispose as *const FILE_DISPOSITION_INFORMATION).cast(),
            size_of::<FILE_DISPOSITION_INFORMATION>() as u32,
            FileDispositionInformation,
        )
    }
    .0 == 0
}

pub(crate) fn save_new_local_image(
    path: &Path,
    format: LocalCopyFormat,
    bytes: &[u8],
    current: impl Fn() -> bool,
) -> Res<bool> {
    if !current() {
        return Ok(false);
    }
    let (kind, signature, extension_error) = match format {
        LocalCopyFormat::Png => (
            FileReadKind::LocalPngCopy,
            bytes.starts_with(b"\x89PNG\r\n\x1a\n"),
            "请选择本地磁盘上的普通文件夹及新的 .png 文件名。",
        ),
        LocalCopyFormat::Jpeg => (
            FileReadKind::LocalJpegCopy,
            bytes.starts_with(&[0xff, 0xd8]) && bytes.ends_with(&[0xff, 0xd9]),
            "请选择本地磁盘上的普通文件夹及新的 .jpg 或 .jpeg 文件名。",
        ),
    };
    if bytes.len() > 4 * 1024 * 1024 || !signature {
        return Err("没有可保存的图片副本。".into());
    }
    let (drive, tail) = literal_path(path, kind).ok_or(extension_error)?;
    let (folder, leaf) = tail.rsplit_once('\\').ok_or(LOCAL)?;
    let leaf: Vec<_> = leaf.encode_utf16().collect();
    if !(1..=255).contains(&leaf.len()) {
        return Err(LOCAL.into());
    }
    let device = drive_mapping(drive).ok_or(LOCAL)?;
    let mut dir_name: Vec<_> = format!("{device}{folder}").encode_utf16().collect();
    if !current() {
        return Ok(false);
    }
    // No share-delete: keep the exact directory from being renamed while
    // staging. Its kernel volume was resolved before any write.
    let dir = open(
        &mut dir_name,
        HANDLE::default(),
        FILE_READ_ATTRIBUTES,
        FILE_SHARE_READ | FILE_SHARE_WRITE,
        FILE_OPEN,
        FILE_DIRECTORY_FILE,
    )?;
    let dir_current = || {
        safe_attributes(&dir, true)
            && opened_exact_name(dir.as_raw_handle(), &dir_name)
            && drive_mapping(drive).as_deref() == Some(device.as_str())
    };
    if !dir_current() {
        return Err(LOCAL.into());
    }
    let nonce = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map_err(|_| LOCAL)?
        .as_nanos();
    let mut temp: Vec<_> = format!("QingDock-{}-{nonce:x}.tmp", std::process::id())
        .encode_utf16()
        .collect();
    if !current() || !dir_current() {
        return Ok(false);
    }
    // FILE_CREATE is the kernel's create_new; nothing is opened on collision.
    // File::sync_all flushes this exclusively owned staging handle.
    let mut copy = open(
        &mut temp,
        HANDLE(dir.as_raw_handle()),
        FILE_GENERIC_WRITE | FILE_READ_ATTRIBUTES | DELETE,
        FILE_SHARE_MODE(0),
        FILE_CREATE,
        FILE_NON_DIRECTORY_FILE,
    )?;
    let result = (|| -> Res<bool> {
        if !current() || !dir_current() || !safe_attributes(&copy, false) {
            return Ok(false);
        }
        copy.write_all(bytes)
            .and_then(|()| copy.sync_all())
            .map_err(|_| "写入图片副本失败，没有发布目标文件。")?;
        if !current() || !dir_current() {
            return Ok(false);
        }
        let mut rename = Rename {
            flags: 0,
            root: HANDLE::default(),
            name_bytes: (leaf.len() * 2) as u32,
            name: [0; 256],
        };
        rename.name[..leaf.len()].copy_from_slice(&leaf);
        let mut io = IO_STATUS_BLOCK::default();
        // The filename has no separators or alternate streams. No-replace
        // applies at the rename itself, not from an earlier existence check.
        let status = unsafe {
            NtSetInformationFile(
                HANDLE(copy.as_raw_handle()),
                &mut io,
                (&rename as *const Rename).cast::<c_void>(),
                size_of::<Rename>() as u32,
                FileRenameInformation,
            )
        };
        match status.0 as u32 {
            0 => Ok(true),
            0xc000_0035 => Err(COLLISION.into()), // STATUS_OBJECT_NAME_COLLISION
            _ => Err("无法用新名字保存图片副本；未替换任何文件。".into()),
        }
    })();
    if result != Ok(true) && !discard_temporary(&copy) {
        return Err("没有发布目标文件，但未能清理本次的临时副本。".into());
    }
    result
}
