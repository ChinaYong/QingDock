//! Read-only selection of filesystem items in the focused File Explorer view.
//! Call on the selection worker, before activating QingDock.

use crate::host_input::{shell_selection, HostInput, ShellItemKind};
use std::{
    mem::ManuallyDrop,
    path::{Component, PathBuf, Prefix},
};
use windows::{
    core::{Interface, HRESULT, PCWSTR},
    Win32::{
        Foundation::{ERROR_NOT_FOUND, HWND as ComHwnd, S_OK},
        System::{
            Com::{
                CoCreateInstance, CoInitializeEx, CoTaskMemFree, CoUninitialize, IServiceProvider,
                CLSCTX_ALL, COINIT_APARTMENTTHREADED,
            },
            SystemServices::{SFGAO_FILESYSTEM, SFGAO_FLAGS, SFGAO_FOLDER, SFGAO_STREAM},
            Variant::{VARIANT, VARIANT_0, VARIANT_0_0, VARIANT_0_0_0, VT_I4},
        },
        UI::Shell::{
            IFolderView, IFolderView2, IShellBrowser, IShellView, IShellWindows, IWebBrowserApp,
            SID_STopLevelBrowser, ShellWindows, SIGDN_FILESYSPATH, SVGIO_SELECTION,
        },
    },
};
use windows_sys::Win32::{
    Foundation::HWND,
    UI::WindowsAndMessaging::{
        GetAncestor, GetClassNameW, GetForegroundWindow, GetGUIThreadInfo,
        GetWindowThreadProcessId, IsChild, IsWindowVisible, GA_ROOT, GUITHREADINFO, GUI_INMENUMODE,
        GUI_INMOVESIZE, GUI_POPUPMENUMODE, GUI_SYSTEMMENUMODE,
    },
};

const MAX_SHELL_WINDOWS: i32 = 128;
const MAX_PATH_UNITS: usize = 4096;
const MAX_BATCH_UNITS: usize = 16_384;
const SELECTION_NOT_FOUND: HRESULT = HRESULT::from_win32(ERROR_NOT_FOUND.0);

#[derive(Debug, PartialEq, Eq)]
pub enum ExplorerFiles {
    Files {
        input: HostInput,
        kinds: Vec<ShellItemKind>,
    },
    NotExplorer,
    NoFiles,
    TextFocus(usize),
    /// An unverified view, changing focus, oversized selection, or Shell failure.
    Unavailable,
}

struct Apartment;

impl Drop for Apartment {
    fn drop(&mut self) {
        unsafe { CoUninitialize() };
    }
}

#[derive(Clone, Copy, PartialEq, Eq)]
struct ViewFocus {
    hwnd: HWND,
    process: u32,
    thread: u32,
}

pub(crate) fn is_file_explorer(hwnd: HWND) -> bool {
    let mut name = [0u16; 64];
    let len = unsafe { GetClassNameW(hwnd, name.as_mut_ptr(), name.len() as i32) };
    len > 0
        && ["CabinetWClass", "ExploreWClass"].iter().any(|class| {
            class
                .encode_utf16()
                .eq(name[..len as usize].iter().copied())
        })
}

fn view_focus(root: HWND) -> Option<ViewFocus> {
    unsafe {
        if root.is_null() || GetForegroundWindow() != root || GetAncestor(root, GA_ROOT) != root {
            return None;
        }
        let mut process = 0;
        let thread = GetWindowThreadProcessId(root, &mut process);
        let mut info = GUITHREADINFO {
            cbSize: std::mem::size_of::<GUITHREADINFO>() as u32,
            ..Default::default()
        };
        let unsafe_flags = GUI_INMENUMODE | GUI_POPUPMENUMODE | GUI_SYSTEMMENUMODE | GUI_INMOVESIZE;
        if thread == 0
            || process == 0
            || GetGUIThreadInfo(thread, &mut info) == 0
            || info.flags & unsafe_flags != 0
            || info.hwndActive != root
            || info.hwndFocus.is_null()
            || GetAncestor(info.hwndFocus, GA_ROOT) != root
        {
            return None;
        }
        let mut focused_process = 0;
        GetWindowThreadProcessId(info.hwndFocus, &mut focused_process);
        (focused_process == process).then_some(ViewFocus {
            hwnd: info.hwndFocus,
            process,
            thread,
        })
    }
}

/// Never use the first registered window/tab as a fallback. Require the Shell's
/// live view HWND to be visible under the recorded root.
fn visible_view(root: HWND, view: HWND, focus: ViewFocus) -> bool {
    if view.is_null() || view == root {
        return false;
    }
    unsafe {
        let mut process = 0;
        GetWindowThreadProcessId(view, &mut process);
        process == focus.process && GetAncestor(view, GA_ROOT) == root && IsWindowVisible(view) != 0
    }
}

fn owns_focus(view: HWND, focus: ViewFocus) -> bool {
    view == focus.hwnd || unsafe { IsChild(view, focus.hwnd) != 0 }
}

fn index_variant(index: i32) -> VARIANT {
    VARIANT {
        Anonymous: VARIANT_0 {
            Anonymous: ManuallyDrop::new(VARIANT_0_0 {
                vt: VT_I4,
                Anonymous: VARIANT_0_0_0 { lVal: index },
                ..Default::default()
            }),
        },
    }
}

fn file_path(units: &[u16]) -> Option<PathBuf> {
    if units.is_empty() || units.len() > MAX_PATH_UNITS || units.contains(&0) {
        return None;
    }
    let path = PathBuf::from(String::from_utf16(units).ok()?);
    let normal_prefix = matches!(
        path.components().next(),
        Some(Component::Prefix(p)) if matches!(
            p.kind(), Prefix::Disk(_) | Prefix::UNC(_, _) | Prefix::VerbatimDisk(_) |
            Prefix::VerbatimUNC(_, _)
        )
    );
    (normal_prefix && path.is_absolute() && path.file_name().is_some()).then_some(path)
}

fn active_shell_view(root: HWND, focus: ViewFocus) -> Option<(IShellBrowser, IShellView, HWND)> {
    active_shell_view_while(root, focus, || true)
}

fn active_shell_view_while(
    root: HWND,
    focus: ViewFocus,
    current: impl Fn() -> bool,
) -> Option<(IShellBrowser, IShellView, HWND)> {
    if !current() {
        return None;
    }
    unsafe {
        let windows: IShellWindows = CoCreateInstance(&ShellWindows, None, CLSCTX_ALL).ok()?;
        if !current() {
            return None;
        }
        let count = windows.Count().ok()?;
        if !(1..=MAX_SHELL_WINDOWS).contains(&count) {
            return None;
        }
        let mut focused = None;
        let mut other_visible = None;
        let mut ambiguous = false;
        for n in 0..count {
            if !current() || view_focus(root) != Some(focus) {
                return None;
            }
            let Ok(window) = windows.Item(&index_variant(n)) else {
                continue;
            };
            let Ok(app) = window.cast::<IWebBrowserApp>() else {
                continue;
            };
            let Ok(shell_hwnd) = app.HWND() else { continue };
            let hwnd = shell_hwnd.0 as HWND;
            if hwnd.is_null() || (hwnd != root && GetAncestor(hwnd, GA_ROOT) != root) {
                continue;
            }
            if !current() {
                return None;
            }
            let provider = window.cast::<IServiceProvider>().ok()?;
            let browser: IShellBrowser = provider.QueryService(&SID_STopLevelBrowser).ok()?;
            let view = browser.QueryActiveShellView().ok()?;
            let view_hwnd = view.GetWindow().ok()?.0 as HWND;
            if !visible_view(root, view_hwnd, focus) {
                continue;
            }
            let candidate = (browser, view, view_hwnd);
            if owns_focus(view_hwnd, focus) {
                if focused.replace(candidate).is_some() {
                    return None;
                }
            } else if other_visible.replace(candidate).is_some() {
                ambiguous = true;
            }
        }
        if !current() {
            return None;
        }
        focused.or_else(|| if ambiguous { None } else { other_visible })
    }
}

pub(crate) fn filesystem_kind(attributes: SFGAO_FLAGS) -> Option<ShellItemKind> {
    if attributes & SFGAO_FILESYSTEM != SFGAO_FILESYSTEM {
        return None;
    }
    // Browsable files such as ZIPs can advertise both FOLDER and STREAM.
    // Retain their filesystem paths without assuming either kind.
    let is_folder = attributes & SFGAO_FOLDER == SFGAO_FOLDER;
    let is_stream = attributes & SFGAO_STREAM == SFGAO_STREAM;
    Some(match (is_folder, is_stream) {
        (true, true) => ShellItemKind::Unknown,
        (true, false) => ShellItemKind::Folder,
        (false, _) => ShellItemKind::File,
    })
}

fn confirmed_empty_after_selection_error(
    selection_error: HRESULT,
    query_count: impl FnOnce(&mut i32) -> HRESULT,
) -> bool {
    if selection_error != SELECTION_NOT_FOUND {
        return false;
    }
    let mut selected = -1;
    query_count(&mut selected) == S_OK && selected == 0
}

fn selection(view: &IShellView) -> Option<ExplorerFiles> {
    exact_or_general_selection(view, false)
}

fn exact_or_general_selection(view: &IShellView, single_file_scope: bool) -> Option<ExplorerFiles> {
    unsafe {
        let view = view.cast::<IFolderView2>().ok()?;
        // false: do not substitute the open folder when nothing is selected.
        let items = match view.GetSelection(false) {
            Ok(items) => items,
            Err(_) if single_file_scope => return None,
            Err(error) => {
                // Explorer can return ERROR_NOT_FOUND for an empty focused view.
                // Confirm zero on this same view without losing the count HRESULT.
                let folder: &IFolderView = &view;
                return confirmed_empty_after_selection_error(error.code(), |selected| {
                    (folder.vtable().ItemCount)(folder.as_raw(), SVGIO_SELECTION.0 as u32, selected)
                })
                .then_some(ExplorerFiles::NoFiles);
            }
        };
        let count = items.GetCount().ok()?;
        if single_file_scope && count != 1 {
            return None;
        }
        let mut batch_units = 0;
        let batch = shell_selection(count as usize, |n| {
            let item = items.GetItemAt(n as u32).ok()?;
            let attributes = item
                .GetAttributes(SFGAO_FILESYSTEM | SFGAO_FOLDER | SFGAO_STREAM)
                .ok()?;
            let kind = filesystem_kind(attributes)?;
            // Shell metadata only. These paths are never opened during capture.
            let display = item.GetDisplayName(SIGDN_FILESYSPATH).ok()?;
            if display.is_null() {
                return None;
            }
            let display_utf16 = PCWSTR(display.0);
            let units = display_utf16.as_wide();
            batch_units += units.len();
            let path = (batch_units <= MAX_BATCH_UNITS)
                .then(|| file_path(units))
                .flatten();
            CoTaskMemFree(Some(display.0.cast()));
            path.map(|path| (path, kind))
        })
        .ok()?;
        Some(match batch {
            None => ExplorerFiles::NoFiles,
            Some((input, kinds)) => ExplorerFiles::Files { input, kinds },
        })
    }
}

/// Only reads file paths if the exact foreground Shell view can be verified.
/// A non-Explorer window has no file-selection capability.
pub fn capture(root: HWND, expected_focus: usize) -> ExplorerFiles {
    capture_with_view(root, expected_focus).0
}

/// Publish the exact native view only with a genuine, final Shell Files result.
pub(crate) fn capture_with_view(
    root: HWND,
    expected_focus: usize,
) -> (ExplorerFiles, Option<usize>) {
    if !is_file_explorer(root) {
        return (ExplorerFiles::NotExplorer, None);
    }
    let result = (|| {
        let focus = view_focus(root)?;
        if focus.hwnd as usize != expected_focus {
            return None;
        }
        // A list-view label editor can be a child of the file view. The
        // focused HWND's edit class is stronger evidence than ancestry.
        if crate::native::is_standard_text_edit(focus.hwnd)? {
            return (view_focus(root) == Some(focus))
                .then_some((ExplorerFiles::TextFocus(focus.hwnd as usize), None));
        }
        unsafe { CoInitializeEx(None, COINIT_APARTMENTTHREADED) }
            .ok()
            .ok()?;
        let _apartment = Apartment;
        let (browser, view, view_hwnd) = active_shell_view(root, focus)?;
        let selected = if owns_focus(view_hwnd, focus) {
            selection(&view)?
        } else {
            ExplorerFiles::TextFocus(focus.hwnd as usize)
        };
        if view_focus(root) != Some(focus)
            || !visible_view(root, view_hwnd, focus)
            || unsafe { browser.QueryActiveShellView().ok()?.GetWindow().ok()? }
                != ComHwnd(view_hwnd)
            || view_focus(root) != Some(focus)
        {
            return None;
        }
        let view = matches!(&selected, ExplorerFiles::Files { .. }).then_some(view_hwnd as usize);
        Some((selected, view))
    })();
    result.unwrap_or((ExplorerFiles::Unavailable, None))
}

#[path = "anywhere_file_reader.rs"]
mod anywhere_file_reader;
#[path = "image_copy_save.rs"]
mod image_copy_save;

pub(crate) use anywhere_file_reader::{
    dropped_image_copy_format, dropped_jpeg_path, read_dropped_image_copy,
    read_dropped_jpeg_summary, read_local_text_preview, read_shortcut_import_config,
    shortcut_import_program_drive_is_local, FileReadKind, DROPPED_JPEG_KIND,
    SHORTCUT_CONFIG_MAX_BYTES,
};
pub(crate) use image_copy_save::save_new_local_image;

pub(crate) enum FileAttachment {
    LocalImageCopy(crate::anywhere_wic::LocalImageCopy),
    OfflineImageSummary(crate::offline_image::ImageSummary),
    Text(crate::anywhere_file_text::Utf8Text),
    OfflineTextPreview(crate::anywhere_file_text::OfflineTextPreview),
    Png(crate::anywhere_wic::NormalizedPng),
    Jpeg(crate::anywhere_wic::NormalizedPng),
}

/// Candidate/matcher metadata only. A drive letter and suffix never attest
/// native identity or a PNG decode; those checks happen after the gesture.
pub(crate) fn png_file_candidate<'a>(
    input: &'a HostInput,
    kinds: &[ShellItemKind],
) -> Option<&'a std::path::Path> {
    image_file_candidate(input, kinds, FileReadKind::Png)
}

pub(crate) fn jpeg_file_candidate<'a>(
    input: &'a HostInput,
    kinds: &[ShellItemKind],
) -> Option<&'a std::path::Path> {
    image_file_candidate(
        input,
        kinds,
        FileReadKind::Jpeg {
            allow_downsample: false,
            allow_progressive: false,
        },
    )
}

fn image_file_candidate<'a>(
    input: &'a HostInput,
    kinds: &[ShellItemKind],
    kind: FileReadKind,
) -> Option<&'a std::path::Path> {
    let [path] = input.as_files()? else {
        return None;
    };
    if kinds != [ShellItemKind::File] {
        return None;
    }
    anywhere_file_reader::literal_path(path, kind)?;
    Some(path)
}

fn attachment_path<'a>(
    input: &'a HostInput,
    kinds: &[ShellItemKind],
    kind: FileReadKind,
) -> Option<&'a std::path::Path> {
    match kind {
        FileReadKind::Utf8Text | FileReadKind::OfflineUtf8Text => {
            Some(crate::anywhere_file_text::candidate(input, kinds)?.path())
        }
        FileReadKind::Png | FileReadKind::LocalPngCopy => png_file_candidate(input, kinds),
        FileReadKind::LocalJpegCopy | FileReadKind::Jpeg { .. } => {
            jpeg_file_candidate(input, kinds)
        }
    }
}

/// The action worker supplies this from its original exact passive Explorer
/// snapshot, never from the selected path or a generic clipboard.
pub(crate) struct ExplorerReadSource {
    pub(crate) root: usize,
    pub(crate) focus: usize,
    pub(crate) process: u32,
    pub(crate) thread: u32,
    /// The additional exact capture view is required for active keyboard handoff.
    pub(crate) original_view: Option<usize>,
}

pub(crate) fn read_explicit_file_attachment(
    source: ExplorerReadSource,
    frozen: &HostInput,
    kinds: &[ShellItemKind],
    kind: FileReadKind,
    authorized_at: std::time::Instant,
    cancel: &std::sync::atomic::AtomicBool,
    still_current: impl Fn() -> bool,
) -> crate::core::Res<FileAttachment> {
    read_explicit_file_with(
        source,
        frozen,
        kinds,
        kind,
        authorized_at,
        cancel,
        still_current,
        Ok,
    )
}

pub(crate) fn read_explicit_image_summary(
    source: ExplorerReadSource,
    frozen: &HostInput,
    kinds: &[ShellItemKind],
    kind: FileReadKind,
    authorized_at: std::time::Instant,
    cancel: &std::sync::atomic::AtomicBool,
    still_current: impl Fn() -> bool,
) -> crate::core::Res<FileAttachment> {
    if !matches!(
        kind,
        FileReadKind::Png
            | FileReadKind::Jpeg {
                allow_downsample: false,
                allow_progressive: false
            }
    ) {
        return Err("无法核实本地图片读取方式，未使用文件内容。".into());
    }
    read_explicit_file_with(
        source,
        frozen,
        kinds,
        kind,
        authorized_at,
        cancel,
        still_current,
        |attachment| {
            let image = match attachment {
                FileAttachment::Png(image) | FileAttachment::Jpeg(image) => image,
                _ => return Err("无法核实本地图片内容。".into()),
            };
            crate::offline_image::analyze(&image)
                .map(FileAttachment::OfflineImageSummary)
                .map_err(|_| "未能在本机生成图片信息。".into())
        },
    )
}

fn read_explicit_file_with(
    source: ExplorerReadSource,
    frozen: &HostInput,
    kinds: &[ShellItemKind],
    kind: FileReadKind,
    authorized_at: std::time::Instant,
    cancel: &std::sync::atomic::AtomicBool,
    still_current: impl Fn() -> bool,
    sink: impl FnOnce(FileAttachment) -> crate::core::Res<FileAttachment>,
) -> crate::core::Res<FileAttachment> {
    use crate::core::Res;
    use windows::core::IUnknown;

    let changed = "无法确认原资源管理器的文件选区，未使用文件内容。";
    let budget = anywhere_file_reader::ReadWindow {
        authorized_at,
        cancel,
        kind,
    };
    budget.check()?;
    if !still_current() {
        return Err(changed.into());
    }
    let original = attachment_path(frozen, kinds, kind).ok_or(changed)?;
    let _offline_lease = match kind {
        FileReadKind::OfflineUtf8Text => Some(anywhere_file_reader::lease_offline_text_read()?),
        _ => None,
    };
    let root = source.root as HWND;
    let focus = view_focus(root)
        .filter(|focus| {
            focus.hwnd as usize == source.focus
                && focus.process == source.process
                && focus.thread == source.thread
                && is_file_explorer(root)
                && crate::native::is_standard_text_edit(focus.hwnd) == Some(false)
        })
        .ok_or(changed)?;
    budget.check()?;
    unsafe { CoInitializeEx(None, COINIT_APARTMENTTHREADED) }
        .ok()
        .map_err(|_| changed)?;
    let _apartment = Apartment;
    let candidate =
        active_shell_view_while(root, focus, || budget.check().is_ok() && still_current());
    budget.check()?;
    let (browser, view, view_hwnd) = candidate.ok_or(changed)?;
    if source
        .original_view
        .is_some_and(|original| original != view_hwnd as usize)
    {
        return Err(changed.into());
    }
    let view_id = view.cast::<IUnknown>().map_err(|_| changed)?;
    let same_focus = || {
        still_current()
            && view_focus(root) == Some(focus)
            && visible_view(root, view_hwnd, focus)
            && owns_focus(view_hwnd, focus)
    };
    let same_view = || -> Res<()> {
        budget.check()?;
        if !same_focus() {
            return Err(changed.into());
        }
        let live = unsafe { browser.QueryActiveShellView() }.map_err(|_| changed)?;
        let live_id = live.cast::<IUnknown>().map_err(|_| changed)?;
        if live_id.as_raw() != view_id.as_raw()
            || unsafe { live.GetWindow() }.map_err(|_| changed)? != ComHwnd(view_hwnd)
            || !same_focus()
        {
            return Err(changed.into());
        }
        budget.check()
    };
    let same_selection = || -> Res<()> {
        same_view()?;
        let Some(ExplorerFiles::Files { input, kinds: now }) =
            exact_or_general_selection(&view, true)
        else {
            return Err(changed.into());
        };
        let fresh = attachment_path(&input, &now, kind).ok_or(changed)?;
        // Raw OsStr equality, not Path comparison with normalized components.
        if fresh.as_os_str() != original.as_os_str() {
            return Err(changed.into());
        }
        same_view()
    };
    let bytes = anywhere_file_reader::read_from_verified_view(
        original,
        &budget,
        &same_focus,
        &same_selection,
    )?;
    budget.check()?;
    if !same_focus() {
        return Err(changed.into());
    }
    let attachment = match kind {
        FileReadKind::Utf8Text => {
            FileAttachment::Text(crate::anywhere_file_text::Utf8Text::from_bytes(bytes)?)
        }
        FileReadKind::OfflineUtf8Text => FileAttachment::OfflineTextPreview(
            crate::anywhere_file_text::OfflineTextPreview::from_bytes(bytes)?,
        ),
        FileReadKind::LocalPngCopy | FileReadKind::LocalJpegCopy => {
            use crate::anywhere_wic::LocalCopyFormat;
            let format = if kind == FileReadKind::LocalPngCopy {
                LocalCopyFormat::Png
            } else {
                LocalCopyFormat::Jpeg
            };
            FileAttachment::LocalImageCopy(anywhere_file_reader::compress_local_image(
                format, bytes,
            )?)
        }
        FileReadKind::Png => FileAttachment::Png(
            crate::anywhere_wic::normalize_png(bytes)
                .map_err(|_| "所选文件不是可用的单张 PNG，或尺寸超出限制。未打开图片草稿。")?,
        ),
        FileReadKind::Jpeg {
            allow_downsample,
            allow_progressive,
        } => FileAttachment::Jpeg(
            decode_selected_jpeg(bytes, allow_downsample, allow_progressive)
                .map_err(|_| "此 JPEG 的格式、方向或尺寸暂不支持。未打开图片草稿。")?,
        ),
    };
    // Decode and any bounded offline computation both run before the final
    // Shell selection attestation. Never reopen the file.
    budget.check()?;
    if !same_focus() {
        return Err(changed.into());
    }
    let attachment = sink(attachment)?;
    budget.check()?;
    if kind != FileReadKind::Utf8Text {
        same_selection()?;
    }
    if !same_focus() {
        return Err(changed.into());
    }
    Ok(attachment)
}

fn decode_selected_jpeg(
    bytes: Vec<u8>,
    allow_downsample: bool,
    allow_progressive: bool,
) -> Result<crate::anywhere_wic::NormalizedPng, crate::anywhere_wic::MediaError> {
    if allow_progressive {
        crate::anywhere_wic::normalize_compose_jpeg(bytes, allow_downsample)
    } else if allow_downsample {
        crate::anywhere_wic::normalize_jpeg_for_scope(bytes, true)
    } else {
        crate::anywhere_wic::normalize_jpeg(bytes)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use windows::Win32::Foundation::{E_ACCESSDENIED, E_FAIL, S_FALSE};

    #[test]
    fn not_found_requires_an_explicit_successful_zero_count() {
        assert!(confirmed_empty_after_selection_error(
            SELECTION_NOT_FOUND,
            |count| {
                assert_eq!(*count, -1);
                *count = 0;
                S_OK
            }
        ));
        for (result, value) in [(S_OK, 1), (S_FALSE, 0), (E_FAIL, 0)] {
            assert!(!confirmed_empty_after_selection_error(
                SELECTION_NOT_FOUND,
                |count| {
                    *count = value;
                    result
                }
            ));
        }
        assert!(!confirmed_empty_after_selection_error(
            SELECTION_NOT_FOUND,
            |_| S_OK
        ));
    }

    #[test]
    fn unrelated_selection_errors_do_not_query_the_view_count() {
        for error in [E_FAIL, E_ACCESSDENIED, S_FALSE] {
            assert!(!confirmed_empty_after_selection_error(error, |_| {
                panic!("unexpected selection count query")
            }));
        }
    }

    fn parse(path: &str) -> Option<PathBuf> {
        file_path(&path.encode_utf16().collect::<Vec<_>>())
    }

    #[test]
    fn accepts_literal_unicode_files_without_resolving_them() {
        for path in [
            r"C:\示例\任意 文件.txt",
            r"\\server\share\例.txt",
            r"\\?\C:\path\file.txt",
        ] {
            assert_eq!(parse(path), Some(PathBuf::from(path)));
        }
    }

    #[test]
    fn rejects_paths_without_an_absolute_filesystem_name() {
        for invalid in [
            "",
            "relative.txt",
            r"C:current.txt",
            r"\rooted.txt",
            r"C:\",
            r"\\.\COM1",
            r"\\?\GLOBALROOT\Device\example",
            "C:\\x\0.txt",
        ] {
            assert!(parse(invalid).is_none(), "{invalid:?}");
        }
        let oversized = format!("C:\\{}.txt", "x".repeat(MAX_PATH_UNITS));
        assert!(parse(&oversized).is_none());
    }

    #[test]
    fn selected_jpeg_metadata_never_accepts_png_folders_or_multiple_paths() {
        let one = |name: &str| HostInput::files(vec![PathBuf::from(name)]).unwrap();
        for name in [r"C:\sample\image.JPG", r"C:\sample\长名.JpEg"] {
            let selected = one(name);
            assert_eq!(
                jpeg_file_candidate(&selected, &[ShellItemKind::File]),
                Some(std::path::Path::new(name))
            );
            assert!(jpeg_file_candidate(&selected, &[ShellItemKind::Folder]).is_none());
            assert!(png_file_candidate(&selected, &[ShellItemKind::File]).is_none());
        }
        let png = one(r"C:\sample\image.png");
        assert!(jpeg_file_candidate(&png, &[ShellItemKind::File]).is_none());
        let multiple = HostInput::files(vec![
            PathBuf::from(r"C:\sample\a.jpg"),
            PathBuf::from(r"C:\sample\b.jpg"),
        ])
        .unwrap();
        assert!(jpeg_file_candidate(&multiple, &[ShellItemKind::File; 2]).is_none());
    }

    #[test]
    fn invalid_window_has_no_explorer_selection() {
        assert_eq!(capture(std::ptr::null_mut(), 0), ExplorerFiles::NotExplorer);
        assert!(view_focus(std::ptr::null_mut()).is_none());
    }

    #[test]
    fn native_list_label_edit_is_a_text_child() {
        use crate::native::{is_standard_text_edit, wide};
        use std::ptr::{null, null_mut};
        use windows_sys::Win32::UI::{
            Controls::{
                InitCommonControlsEx, ICC_LISTVIEW_CLASSES, INITCOMMONCONTROLSEX, LVIF_TEXT,
                LVITEMW, LVM_EDITLABELW, LVM_GETEDITCONTROL, LVM_INSERTITEMW, LVS_EDITLABELS,
                LVS_LIST,
            },
            Input::KeyboardAndMouse::{GetFocus, SetFocus},
            WindowsAndMessaging::{
                CreateWindowExW, DestroyWindow, SendMessageW, WS_CHILD, WS_OVERLAPPEDWINDOW,
                WS_VISIBLE,
            },
        };

        unsafe {
            let controls = INITCOMMONCONTROLSEX {
                dwSize: std::mem::size_of::<INITCOMMONCONTROLSEX>() as u32,
                dwICC: ICC_LISTVIEW_CLASSES,
            };
            assert_ne!(InitCommonControlsEx(&controls), 0);
            let parent = CreateWindowExW(
                0,
                wide("Static").as_ptr(),
                wide("Rename fixture").as_ptr(),
                WS_OVERLAPPEDWINDOW,
                0,
                0,
                240,
                120,
                null_mut(),
                null_mut(),
                null_mut(),
                null(),
            );
            assert!(!parent.is_null());
            struct OwnedWindow(HWND);
            impl Drop for OwnedWindow {
                fn drop(&mut self) {
                    unsafe {
                        DestroyWindow(self.0);
                    }
                }
            }
            let _parent = OwnedWindow(parent);
            let list = CreateWindowExW(
                0,
                wide("SysListView32").as_ptr(),
                null(),
                WS_CHILD | WS_VISIBLE | LVS_LIST | LVS_EDITLABELS,
                0,
                0,
                220,
                80,
                parent,
                null_mut(),
                null_mut(),
                null(),
            );
            assert!(!list.is_null());
            let mut name = wide("synthetic.txt");
            let row = LVITEMW {
                mask: LVIF_TEXT,
                pszText: name.as_mut_ptr(),
                ..std::mem::zeroed()
            };
            assert_eq!(
                SendMessageW(list, LVM_INSERTITEMW, 0, &row as *const LVITEMW as isize),
                0
            );
            SetFocus(list);
            assert_eq!(GetFocus(), list);
            assert_eq!(is_standard_text_edit(list), Some(false));
            let edit = SendMessageW(list, LVM_EDITLABELW, 0, 0) as HWND;
            assert!(!edit.is_null());
            assert_eq!(SendMessageW(list, LVM_GETEDITCONTROL, 0, 0) as HWND, edit);
            assert_eq!(GetFocus(), edit);
            assert_ne!(
                IsChild(list, edit),
                0,
                "old ancestry predicate would route to files"
            );
            assert_eq!(is_standard_text_edit(edit), Some(true));
            assert_eq!(is_standard_text_edit(null_mut()), None);
            SendMessageW(list, LVM_EDITLABELW, usize::MAX, 0);
        }
    }
}

#[cfg(test)]
#[path = "explorer_acceptance.rs"]
mod acceptance;
