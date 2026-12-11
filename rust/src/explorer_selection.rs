//! Read-only selection of filesystem items in the focused File Explorer view.
//! Call on the selection worker, before activating QingDock.

use std::{
    ffi::OsString, mem::ManuallyDrop, os::windows::ffi::OsStringExt,
    path::{Component, PathBuf, Prefix},
};
use windows::{
    core::{Interface, PCWSTR},
    Win32::{
        Foundation::HWND as ComHwnd,
        System::{
            Com::{
                CoCreateInstance, CoInitializeEx, CoTaskMemFree, CoUninitialize, IServiceProvider,
                CLSCTX_ALL, COINIT_APARTMENTTHREADED,
            },
            SystemServices::{SFGAO_FILESYSTEM, SFGAO_FOLDER},
            Variant::{VARIANT, VARIANT_0, VARIANT_0_0, VARIANT_0_0_0, VT_I4},
        },
        UI::Shell::{
            IFolderView2, IShellBrowser, IShellView, IShellWindows, IWebBrowserApp, ShellWindows,
            SID_STopLevelBrowser, SIGDN_FILESYSPATH,
        },
    },
};
use windows_sys::Win32::{
    Foundation::HWND,
    UI::WindowsAndMessaging::{
        GetAncestor, GetClassNameW, GetForegroundWindow, GetGUIThreadInfo,
        GetWindowThreadProcessId, IsChild, IsWindowVisible, GA_ROOT, GUITHREADINFO,
        GUI_INMENUMODE, GUI_INMOVESIZE, GUI_POPUPMENUMODE, GUI_SYSTEMMENUMODE,
    },
};

const MAX_SHELL_WINDOWS: i32 = 128;
const MAX_SELECTED_ITEMS: u32 = 32;
const MAX_PATH_UNITS: usize = 4096;
const MAX_BATCH_UNITS: usize = 16_384;

#[derive(Debug, PartialEq, Eq)]
pub enum ExplorerFiles {
    Files { paths: Vec<PathBuf>, folders: usize },
    NotExplorer,
    NoFiles,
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
        && ["CabinetWClass", "ExploreWClass"]
            .iter()
            .any(|class| class.encode_utf16().eq(name[..len as usize].iter().copied()))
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
/// live view HWND to be visible under the recorded root and to own keyboard focus.
fn owns_focus(root: HWND, view: HWND, focus: ViewFocus) -> bool {
    if view.is_null() || view == root {
        return false;
    }
    unsafe {
        let mut process = 0;
        GetWindowThreadProcessId(view, &mut process);
        process == focus.process
            && GetAncestor(view, GA_ROOT) == root
            && IsWindowVisible(view) != 0
            && (view == focus.hwnd || IsChild(view, focus.hwnd) != 0)
    }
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
    let path = PathBuf::from(OsString::from_wide(units));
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
    unsafe {
        let windows: IShellWindows = CoCreateInstance(&ShellWindows, None, CLSCTX_ALL).ok()?;
        let count = windows.Count().ok()?;
        if !(1..=MAX_SHELL_WINDOWS).contains(&count) {
            return None;
        }
        let mut found = None;
        for n in 0..count {
            if view_focus(root) != Some(focus) {
                return None;
            }
            let Ok(window) = windows.Item(&index_variant(n)) else { continue };
            let Ok(app) = window.cast::<IWebBrowserApp>() else { continue };
            let Ok(shell_hwnd) = app.HWND() else { continue };
            let hwnd = shell_hwnd.0 as HWND;
            if hwnd.is_null() || (hwnd != root && GetAncestor(hwnd, GA_ROOT) != root) {
                continue;
            }
            let provider = window.cast::<IServiceProvider>().ok()?;
            let browser: IShellBrowser = provider.QueryService(&SID_STopLevelBrowser).ok()?;
            let view = browser.QueryActiveShellView().ok()?;
            let view_hwnd = view.GetWindow().ok()?.0 as HWND;
            if owns_focus(root, view_hwnd, focus) {
                if found.is_some() {
                    return None;
                }
                found = Some((browser, view, view_hwnd));
            }
        }
        found
    }
}

fn selection(view: &IShellView) -> Option<ExplorerFiles> {
    unsafe {
        let view = view.cast::<IFolderView2>().ok()?;
        // false: do not substitute the open folder when nothing is selected.
        let items = view.GetSelection(false).ok()?;
        let count = items.GetCount().ok()?;
        if count > MAX_SELECTED_ITEMS {
            return None;
        }
        let mut files = Vec::new();
        let mut folders = 0;
        let mut batch_units = 0;
        for n in 0..count {
            let item = items.GetItemAt(n).ok()?;
            let attributes = item.GetAttributes(SFGAO_FILESYSTEM | SFGAO_FOLDER).ok()?;
            if attributes & SFGAO_FILESYSTEM != SFGAO_FILESYSTEM {
                continue;
            }
            // Use the Shell's filesystem metadata. No path resolution, file IO,
            // clipboard operations, folder descent, or keyboard synthesis.
            let display = item.GetDisplayName(SIGDN_FILESYSPATH).ok()?;
            if display.is_null() {
                return None;
            }
            let display_utf16 = PCWSTR(display.0);
            let units = display_utf16.as_wide();
            batch_units += units.len();
            let path = (batch_units <= MAX_BATCH_UNITS).then(|| file_path(units)).flatten();
            CoTaskMemFree(Some(display.0.cast()));
            let path = path?;
            if !files.contains(&path) {
                files.push(path);
                folders += usize::from(attributes & SFGAO_FOLDER == SFGAO_FOLDER);
            }
        }
        Some(if files.is_empty() { ExplorerFiles::NoFiles }
            else { ExplorerFiles::Files { paths: files, folders } })
    }
}

/// Only reads file paths if the exact foreground Shell view can be verified.
/// A non-Explorer window has no file-selection capability.
pub fn capture(root: HWND) -> ExplorerFiles {
    if !is_file_explorer(root) {
        return ExplorerFiles::NotExplorer;
    }
    let result = (|| {
        let focus = view_focus(root)?;
        unsafe { CoInitializeEx(None, COINIT_APARTMENTTHREADED) }.ok().ok()?;
        let _apartment = Apartment;
        let (browser, view, view_hwnd) = active_shell_view(root, focus)?;
        let selected = selection(&view)?;
        if view_focus(root) != Some(focus)
            || !owns_focus(root, view_hwnd, focus)
            || unsafe { browser.QueryActiveShellView().ok()?.GetWindow().ok()? }
                != ComHwnd(view_hwnd)
            || view_focus(root) != Some(focus)
        {
            return None;
        }
        Some(selected)
    })();
    result.unwrap_or(ExplorerFiles::Unavailable)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn parse(path: &str) -> Option<PathBuf> {
        file_path(&path.encode_utf16().collect::<Vec<_>>())
    }

    #[test]
    fn accepts_literal_unicode_files_without_resolving_them() {
        for path in [r"C:\示例\任意 文件.txt", r"\\server\share\例.txt", r"\\?\C:\path\file.txt"] {
            assert_eq!(parse(path), Some(PathBuf::from(path)));
        }
    }

    #[test]
    fn rejects_paths_without_an_absolute_filesystem_name() {
        for invalid in [
            "", "relative.txt", r"C:current.txt", r"\rooted.txt", r"C:\",
            r"\\.\COM1", r"\\?\GLOBALROOT\Device\example", "C:\\x\0.txt",
        ] {
            assert!(parse(invalid).is_none(), "{invalid:?}");
        }
        let oversized = format!("C:\\{}.txt", "x".repeat(MAX_PATH_UNITS));
        assert!(parse(&oversized).is_none());
    }

    #[test]
    fn invalid_window_has_no_explorer_selection() {
        assert_eq!(capture(std::ptr::null_mut()), ExplorerFiles::NotExplorer);
        assert!(view_focus(std::ptr::null_mut()).is_none());
    }

    /// On an interactive Windows desktop, run this with a selected (unsaved
    /// text fields must not have focus) Explorer file and bring Explorer back
    /// into the foreground during the delay. Use two Explorer tabs with
    /// different files selected and repeat from each tab.
    #[test]
    #[ignore = "requires an interactive Explorer foreground and a user-selected file"]
    fn foreground_explorer_selection_matches_exact_fixture() {
        let expected = PathBuf::from(
            std::env::var_os("QINGDOCK_EXPECT_EXPLORER_FILE")
                .expect("set expected absolute path for this tab"),
        );
        std::thread::sleep(std::time::Duration::from_secs(4));
        let target = unsafe { GetForegroundWindow() };
        assert_eq!(capture(target), ExplorerFiles::Files { paths: vec![expected], folders: 0 });
    }
}
