use crate::{core::Res, native};
use std::{
    ffi::{OsStr, OsString},
    os::windows::ffi::OsStringExt,
    path::{Path, PathBuf},
    ptr::{null, null_mut},
};
use windows::{
    core::{HRESULT, PCWSTR},
    Win32::{
        System::Com::{
            CoCreateInstance, CoInitializeEx, CoUninitialize, IPersistFile, CLSCTX_INPROC_SERVER,
            COINIT_APARTMENTTHREADED, STGM_READ,
        },
        UI::Shell::{IShellLinkW, ShellLink},
    },
};
use windows_sys::Win32::{
    Foundation::{HWND, POINT},
    UI::{Shell::ShellExecuteW, WindowsAndMessaging::*},
};

#[derive(Clone, Copy, Debug, Default)]
pub struct MenuState {
    pub recent: bool,
    pub recent_delete_shortcut: bool,
    pub launcher_pinned: bool,
    pub panel_pinned: bool,
    pub can_elevate: bool,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum MenuAction {
    Open,
    RemoveRecent,
    ToggleLauncherPin,
    TogglePanelPin,
    OpenLocation,
    RunAdmin,
}

impl MenuAction {
    pub(crate) fn from_command(id: u32) -> Option<Self> {
        match id {
            1 => Some(Self::Open),
            2 => Some(Self::RemoveRecent),
            3 => Some(Self::ToggleLauncherPin),
            4 => Some(Self::TogglePanelPin),
            5 => Some(Self::OpenLocation),
            6 => Some(Self::RunAdmin),
            _ => None,
        }
    }
}

unsafe fn item(menu: HMENU, id: usize, text: &str) {
    AppendMenuW(menu, MF_STRING, id, native::wide(text).as_ptr());
}

pub fn show(
    owner: HWND,
    at: POINT,
    state: MenuState,
    font: &crate::launcher_theme::InterfaceFont,
    observe_track: Option<fn(Option<i32>)>,
) -> Option<MenuAction> {
    unsafe {
        let menu = CreatePopupMenu();
        if menu.is_null() {
            return None;
        }
        item(menu, 1, "打开");
        if state.recent {
            item(
                menu,
                2,
                if state.recent_delete_shortcut {
                    "从最近使用中移除\tDel"
                } else {
                    "从最近使用中移除"
                },
            );
        }

        let pins = CreatePopupMenu();
        if !pins.is_null() {
            item(
                pins,
                3,
                if state.launcher_pinned {
                    "取消固定到搜索框"
                } else {
                    "固定到搜索框"
                },
            );
            item(
                pins,
                4,
                if state.panel_pinned {
                    "取消固定到超级面板"
                } else {
                    "固定到超级面板"
                },
            );
            if AppendMenuW(
                menu,
                MF_POPUP,
                pins as usize,
                native::wide("固定位置").as_ptr(),
            ) == 0
            {
                // Once attached, the parent owns it; otherwise we still do.
                DestroyMenu(pins);
            }
        }

        AppendMenuW(menu, MF_SEPARATOR, 0, null());
        item(menu, 5, "打开文件位置（找不到目标时打开快捷方式目录）");
        if state.can_elevate {
            item(menu, 6, "以管理员身份打开");
        }

        let style = crate::result_menu_style::MenuStyle::install(owner, menu, font, true);
        if let Some(observe) = observe_track {
            observe(None);
        }
        let chosen = TrackPopupMenu(
            menu,
            TPM_RETURNCMD | TPM_RIGHTBUTTON | if style.is_none() { TPM_NONOTIFY } else { 0 },
            at.x,
            at.y,
            0,
            owner,
            null(),
        );
        if let Some(observe) = observe_track {
            observe(Some(chosen));
        }
        DestroyMenu(menu);
        PostMessageW(owner, WM_NULL, 0, 0);
        MenuAction::from_command(chosen as u32)
            .filter(|action| *action != MenuAction::RunAdmin || state.can_elevate)
    }
}

#[derive(Clone, Copy, Default)]
pub struct RegisteredMenu {
    // None means no action can match that surface at all.
    pub launcher: Option<bool>,
    pub panel: Option<bool>,
    pub edit_shortcut: bool,
}

pub(crate) const EDIT_SHORTCUT: u16 = 3;

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum RegisteredMenuAction {
    Pin(crate::plugins::Surface),
    EditShortcut,
}

unsafe fn build_registered_menu(state: RegisteredMenu) -> HMENU {
    if state.launcher.is_none() && state.panel.is_none() && !state.edit_shortcut {
        return null_mut();
    }
    let menu = CreatePopupMenu();
    if menu.is_null() {
        return menu;
    }
    if let Some(pinned) = state.launcher {
        item(
            menu,
            1,
            if pinned {
                "取消固定到搜索框"
            } else {
                "固定到搜索框"
            },
        );
    }
    if let Some(pinned) = state.panel {
        item(
            menu,
            2,
            if pinned {
                "取消固定到超级面板"
            } else {
                "固定到超级面板"
            },
        );
    }
    if state.edit_shortcut {
        if state.launcher.is_some() || state.panel.is_some() {
            AppendMenuW(menu, MF_SEPARATOR, 0, null());
        }
        item(menu, usize::from(EDIT_SHORTCUT), "编辑这条指令…");
    }
    menu
}

fn registered_target(command: i32, state: RegisteredMenu) -> Option<RegisteredMenuAction> {
    use crate::plugins::Surface;
    use RegisteredMenuAction::*;
    match command {
        1 if state.launcher.is_some() => Some(Pin(Surface::Launcher)),
        2 if state.panel.is_some() => Some(Pin(Surface::Selection)),
        n if n == i32::from(EDIT_SHORTCUT) && state.edit_shortcut => Some(EditShortcut),
        _ => None,
    }
}

pub fn show_registered(
    owner: HWND,
    at: POINT,
    state: RegisteredMenu,
    font: &crate::launcher_theme::InterfaceFont,
    observe_track: Option<fn(Option<i32>)>,
) -> Option<RegisteredMenuAction> {
    unsafe {
        let menu = build_registered_menu(state);
        if menu.is_null() {
            return None;
        }
        let style = crate::result_menu_style::MenuStyle::install(owner, menu, font, false);
        if let Some(observe) = observe_track {
            observe(None);
        }
        let flags = TPM_RETURNCMD
            | TPM_RIGHTBUTTON
            | if state.edit_shortcut || style.is_some() {
                0
            } else {
                TPM_NONOTIFY
            };
        let command = TrackPopupMenu(menu, flags, at.x, at.y, 0, owner, null());
        if let Some(observe) = observe_track {
            observe(Some(command));
        }
        DestroyMenu(menu);
        PostMessageW(owner, WM_NULL, 0, 0);
        registered_target(command, state)
    }
}

fn extension_is(path: &Path, ext: &str) -> bool {
    path.extension()
        .and_then(OsStr::to_str)
        .is_some_and(|s| s.eq_ignore_ascii_case(ext))
}

pub(crate) fn supports_elevation(path: &Path) -> bool {
    path.is_absolute() && (extension_is(path, "lnk") || extension_is(path, "exe"))
}

/// Ask the Windows shell to elevate exactly the selected app, through UAC.
/// Leave shortcut arguments and working directory to the shell; never construct a command line.
pub fn run_admin(path: &Path) -> Res<()> {
    if !supports_elevation(path) {
        return Err("只能以管理员身份打开已索引的应用。".into());
    }
    let target = native::wide_os(path.as_os_str())?;
    let verb = native::wide("runas");
    let _com = shell_apartment().map_err(|_| "无法初始化 Windows Shell。".to_owned())?;
    let code = unsafe {
        ShellExecuteW(
            null_mut(),
            verb.as_ptr(),
            target.as_ptr(),
            null(),
            null(),
            SW_SHOWNORMAL,
        )
    } as usize;
    if code <= 32 {
        return Err(format!(
            "没有以管理员身份打开应用（Windows Shell 错误 {code}）。"
        ));
    }
    Ok(())
}

/// Opens the actual app's directory if a file-system target is available.
/// A stale or virtual shortcut still has a useful fall-back location.
pub fn open_location(path: &Path) -> Res<()> {
    if !path.is_absolute() {
        return Err("无法定位非绝对路径。".into());
    }
    let target = if extension_is(path, "lnk") {
        shortcut_target(path)
    } else {
        None
    };
    if let Some(folder) = target
        .as_deref()
        .filter(|p| p.exists())
        .and_then(Path::parent)
        .filter(|p| p.is_dir())
    {
        return native::open(folder.as_os_str());
    }
    let folder = path
        .parent()
        .filter(|p| p.is_dir())
        .ok_or("找不到快捷方式目录。")?;
    native::open(folder.as_os_str())
}

struct ComGuard;
impl Drop for ComGuard {
    fn drop(&mut self) {
        unsafe { CoUninitialize() };
    }
}

fn shell_apartment() -> Result<Option<ComGuard>, HRESULT> {
    let status = unsafe { CoInitializeEx(None, COINIT_APARTMENTTHREADED) };
    // RPC_E_CHANGED_MODE means this thread already has another COM apartment.
    // It remains usable but is owned by the existing initializer.
    if status.is_ok() {
        Ok(Some(ComGuard))
    } else if status.0 == 0x80010106u32 as i32 {
        Ok(None)
    } else {
        Err(status)
    }
}

fn shortcut_target(path: &Path) -> Option<PathBuf> {
    unsafe {
        let path = native::wide_os(path.as_os_str()).ok()?;
        let _com = shell_apartment().ok()?;
        let link: IShellLinkW = CoCreateInstance(&ShellLink, None, CLSCTX_INPROC_SERVER).ok()?;
        let file: IPersistFile = windows::core::Interface::cast(&link).ok()?;
        file.Load(PCWSTR(path.as_ptr()), STGM_READ).ok()?;
        let mut target = vec![0u16; 32768];
        // GetPath reads the stored file-system destination. Don't call Resolve:
        // it can perform network/location search or prompt to update a dead link.
        link.GetPath(&mut target, null_mut(), 0).ok()?;
        let end = target.iter().position(|x| *x == 0)?;
        let target = PathBuf::from(OsString::from_wide(&target[..end]));
        target.is_absolute().then_some(target)
    }
}

/// Write a genuine Shell Link for an owned temporary target. Only smoke/test
/// fixtures call this; the Start Menu index never instantiates Shell Link COM.
pub(crate) fn fixture_shortcut(target: &Path, shortcut: &Path) -> Res<()> {
    let path = native::wide_os(target.as_os_str())?;
    let link_path = native::wide_os(shortcut.as_os_str())?;
    unsafe {
        let _com = shell_apartment().map_err(|e| e.to_string())?;
        let link: IShellLinkW =
            CoCreateInstance(&ShellLink, None, CLSCTX_INPROC_SERVER).map_err(|e| e.to_string())?;
        link.SetPath(PCWSTR(path.as_ptr()))
            .map_err(|e| e.to_string())?;
        let file: IPersistFile =
            windows::core::Interface::cast(&link).map_err(|e| e.to_string())?;
        file.Save(PCWSTR(link_path.as_ptr()), false)
            .map_err(|e| e.to_string())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn popup_cancellation_and_unknown_ids_are_not_actions() {
        assert_eq!(MenuAction::from_command(0), None);
        assert_eq!(MenuAction::from_command(6), Some(MenuAction::RunAdmin));
        assert_eq!(MenuAction::from_command(9), None);
    }

    #[test]
    fn registered_pin_menu_only_offers_supported_targets() {
        use crate::plugins::Surface;
        let state = RegisteredMenu {
            launcher: None,
            panel: Some(true),
            edit_shortcut: false,
        };
        let menu = unsafe { build_registered_menu(state) };
        assert!(!menu.is_null());
        let mut label = [0u16; 64];
        let count = unsafe { GetMenuItemCount(menu) };
        let len = unsafe { GetMenuStringW(menu, 2, label.as_mut_ptr(), 64, MF_BYCOMMAND) };
        unsafe {
            DestroyMenu(menu);
        }
        assert_eq!(count, 1);
        assert_eq!(
            String::from_utf16_lossy(&label[..len as usize]),
            "取消固定到超级面板"
        );
        assert_eq!(registered_target(0, state), None);
        assert_eq!(registered_target(1, state), None);
        assert_eq!(
            registered_target(2, state),
            Some(RegisteredMenuAction::Pin(Surface::Selection))
        );
        assert_eq!(registered_target(i32::from(EDIT_SHORTCUT), state), None);
        let editable = RegisteredMenu {
            edit_shortcut: true,
            ..state
        };
        assert_eq!(
            registered_target(i32::from(EDIT_SHORTCUT), editable),
            Some(RegisteredMenuAction::EditShortcut)
        );
    }

    #[test]
    fn admin_rejects_unindexed_path_types_before_shell_call() {
        assert!(run_admin(Path::new("relative.exe")).is_err());
        assert!(run_admin(Path::new(r"C:\Windows\fake.cmd")).is_err());
    }

    #[test]
    fn shell_link_metadata_resolves_unicode_target_and_not_its_own_location() {
        let now = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap()
            .as_nanos();
        let root = std::env::temp_dir().join(format!("qd-link-{}-{now}", std::process::id()));
        let app_dir = root.join("我的应用");
        std::fs::create_dir_all(&app_dir).unwrap();
        let target = app_dir.join("test app.txt");
        std::fs::write(&target, b"metadata test only").unwrap();
        let shortcut = root.join("快捷方式.lnk");
        fixture_shortcut(&target, &shortcut).unwrap();
        let actual = shortcut_target(&shortcut).and_then(|p| p.canonicalize().ok());
        let expected = target.canonicalize().unwrap();
        let _ = std::fs::remove_dir_all(root);
        assert_eq!(actual.as_ref(), Some(&expected));
    }
}
