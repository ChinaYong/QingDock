//! Native hover feedback for the local-launch editor. Shell formats are
//! inspected on entry and the path batch is read only after the user drops.
use super::{chrome_palette, win, Event, EVENTS};
use crate::{host_clipboard, native::wide};
use std::{cell::Cell, ptr::null_mut, rc::Rc};
use windows::{
    core::{implement, Ref, Result},
    Win32::{
        Foundation::{HWND as OleWindow, POINTL},
        System::{
            Com::{IDataObject, DVASPECT_CONTENT, FORMATETC, STGMEDIUM, TYMED_HGLOBAL},
            Ole::{
                IDropTarget, IDropTarget_Impl, OleInitialize, OleUninitialize, RegisterDragDrop,
                ReleaseStgMedium, RevokeDragDrop, CF_HDROP, DROPEFFECT, DROPEFFECT_COPY,
                DROPEFFECT_NONE,
            },
            SystemServices::MODIFIERKEYS_FLAGS,
        },
    },
};
use windows_sys::Win32::{
    Foundation::{HWND, POINT, RECT},
    Graphics::Gdi::*,
    UI::{
        Controls::DRAWITEMSTRUCT, HiDpi::GetDpiForWindow, Input::KeyboardAndMouse::IsWindowEnabled,
        WindowsAndMessaging::*,
    },
};

pub(super) const DROP_HINT: u16 = 249;

pub(super) struct LocalDropTarget {
    panel: HWND,
    overlay: HWND,
    enabled: Rc<Cell<bool>>,
}

impl LocalDropTarget {
    pub(super) fn register(panel: HWND) -> Option<Self> {
        unsafe { OleInitialize(None) }.ok()?;
        let overlay = win(
            panel,
            "Static",
            "松开即可添加",
            super::SS_OWNERDRAW,
            WS_EX_TRANSPARENT,
            DROP_HINT,
        );
        if overlay.is_null() {
            unsafe { OleUninitialize() };
            return None;
        }
        let enabled = Rc::new(Cell::new(true));
        let target: IDropTarget = DropReceiver {
            panel,
            overlay,
            enabled: Rc::clone(&enabled),
            offers_files: Cell::new(false),
        }
        .into();
        if unsafe { RegisterDragDrop(OleWindow(panel), &target) }.is_err() {
            unsafe {
                DestroyWindow(overlay);
                OleUninitialize();
            }
            return None;
        }
        Some(Self {
            panel,
            overlay,
            enabled,
        })
    }

    pub(super) fn position(&self, x: i32, y: i32, width: i32, height: i32, font: HFONT) {
        unsafe {
            SendMessageW(self.overlay, WM_SETFONT, font as usize, 0);
            SetWindowPos(
                self.overlay,
                HWND_TOP,
                x,
                y,
                width.max(1),
                height.max(1),
                SWP_NOACTIVATE | SWP_NOOWNERZORDER,
            );
        }
    }
}

impl Drop for LocalDropTarget {
    fn drop(&mut self) {
        self.enabled.set(false);
        unsafe {
            let _ = RevokeDragDrop(OleWindow(self.panel));
            DestroyWindow(self.overlay);
            OleUninitialize();
        }
    }
}

#[implement(IDropTarget)]
struct DropReceiver {
    panel: HWND,
    overlay: HWND,
    enabled: Rc<Cell<bool>>,
    offers_files: Cell<bool>,
}

fn file_format() -> FORMATETC {
    FORMATETC {
        cfFormat: CF_HDROP.0 as u16,
        ptd: null_mut(),
        dwAspect: DVASPECT_CONTENT.0,
        lindex: -1,
        tymed: TYMED_HGLOBAL.0 as u32,
    }
}

struct DropMedium(STGMEDIUM);
impl Drop for DropMedium {
    fn drop(&mut self) {
        unsafe {
            ReleaseStgMedium(&mut self.0);
        }
    }
}

impl DropReceiver {
    fn available(&self) -> bool {
        self.enabled.get()
            && unsafe {
                let owner = GetAncestor(self.panel, GA_ROOT);
                IsWindowVisible(self.panel) != 0
                    && IsWindowEnabled(self.panel) != 0
                    && !owner.is_null()
                    && IsWindowEnabled(owner) != 0
            }
    }

    fn contains(&self, point: &POINTL) -> bool {
        let mut bounds = RECT::default();
        unsafe {
            GetWindowRect(self.overlay, &mut bounds) != 0
                && PtInRect(
                    &bounds,
                    POINT {
                        x: point.x,
                        y: point.y,
                    },
                ) != 0
        }
    }

    fn show_hint(&self, visible: bool) {
        if self.enabled.get() && (unsafe { IsWindowVisible(self.overlay) } != 0) != visible {
            unsafe {
                ShowWindow(
                    self.overlay,
                    if visible { SW_SHOWNOACTIVATE } else { SW_HIDE },
                );
            }
        }
    }
}

fn accepts_copy(available: bool, offers_files: bool, allowed: DROPEFFECT) -> bool {
    available && offers_files && allowed.0 & DROPEFFECT_COPY.0 != 0
}

impl IDropTarget_Impl for DropReceiver_Impl {
    fn DragEnter(
        &self,
        data: Ref<'_, IDataObject>,
        keys: MODIFIERKEYS_FLAGS,
        point: &POINTL,
        effect: *mut DROPEFFECT,
    ) -> Result<()> {
        self.offers_files.set(
            self.available()
                && data
                    .as_ref()
                    .is_some_and(|data| unsafe { data.QueryGetData(&file_format()).is_ok() }),
        );
        self.DragOver(keys, point, effect)
    }

    fn DragOver(
        &self,
        _: MODIFIERKEYS_FLAGS,
        point: &POINTL,
        effect: *mut DROPEFFECT,
    ) -> Result<()> {
        let accepted = unsafe { effect.as_mut() }.is_some_and(|effect| {
            let copy = accepts_copy(
                self.available() && self.contains(point),
                self.offers_files.get(),
                *effect,
            );
            *effect = if copy {
                DROPEFFECT_COPY
            } else {
                DROPEFFECT_NONE
            };
            copy
        });
        self.show_hint(accepted);
        Ok(())
    }

    fn DragLeave(&self) -> Result<()> {
        self.offers_files.set(false);
        self.show_hint(false);
        Ok(())
    }

    fn Drop(
        &self,
        data: Ref<'_, IDataObject>,
        _: MODIFIERKEYS_FLAGS,
        point: &POINTL,
        effect: *mut DROPEFFECT,
    ) -> Result<()> {
        self.show_hint(false);
        let offers_files = self.offers_files.replace(false);
        let Some(effect) = (unsafe { effect.as_mut() }) else {
            return Ok(());
        };
        let accepted = accepts_copy(
            self.available() && self.contains(point),
            offers_files,
            *effect,
        );
        *effect = DROPEFFECT_NONE;
        if !accepted {
            return Ok(());
        }

        let input = data.as_ref().and_then(|data| {
            let medium = DropMedium(unsafe { data.GetData(&file_format()) }.ok()?);
            if medium.0.tymed != TYMED_HGLOBAL.0 as u32 {
                return None;
            }
            host_clipboard::read_drop_data(unsafe { medium.0.u.hGlobal.0 })
        });
        if self.available() {
            if input.is_some() {
                *effect = DROPEFFECT_COPY;
            }
            EVENTS.with(|events| {
                events
                    .borrow_mut()
                    .entry(self.panel as usize)
                    .or_default()
                    .push_back(Event::LocalDrop(input))
            });
            unsafe {
                PostMessageW(self.panel, WM_NULL, 0, 0);
            }
        }
        Ok(())
    }
}

pub(super) unsafe fn draw(panel: HWND, item: &DRAWITEMSTRUCT) {
    let dc = item.hDC;
    let inset = (8 * GetDpiForWindow(panel).max(96) / 96) as i32;
    let palette = chrome_palette(panel);
    let (background, accent, text) = if let Some(colors) = palette {
        (colors.background, colors.accent, colors.text)
    } else {
        (
            GetSysColor(COLOR_WINDOW),
            GetSysColor(COLOR_HIGHLIGHT),
            GetSysColor(COLOR_WINDOWTEXT),
        )
    };
    let saved = SaveDC(dc);
    if saved == 0 {
        return;
    }
    let brush = SelectObject(dc, GetStockObject(DC_BRUSH));
    let original = item.rcItem;
    SetDCBrushColor(dc, background);
    FillRect(dc, &original, GetStockObject(DC_BRUSH) as HBRUSH);
    if !brush.is_null() {
        SelectObject(dc, brush);
    }
    let pen = CreatePen(PS_DASH, 1, accent);
    if !pen.is_null() {
        let prior = SelectObject(dc, pen);
        SelectObject(dc, GetStockObject(NULL_BRUSH));
        Rectangle(
            dc,
            original.left + inset,
            original.top + inset,
            original.right - inset,
            original.bottom - inset,
        );
        SelectObject(dc, prior);
        DeleteObject(pen);
    }
    SetBkMode(dc, TRANSPARENT as i32);
    SetTextColor(dc, text);
    let font = SendMessageW(item.hwndItem, WM_GETFONT, 0, 0);
    if font != 0 {
        SelectObject(dc, font as HFONT);
    }
    let mut bounds = RECT {
        left: original.left + 2 * inset,
        right: original.right - 2 * inset,
        ..original
    };
    DrawTextW(
        dc,
        wide("松开即可添加文件或文件夹").as_mut_ptr(),
        -1,
        &mut bounds,
        DT_CENTER | DT_VCENTER | DT_SINGLELINE | DT_END_ELLIPSIS | DT_NOPREFIX,
    );
    RestoreDC(dc, saved);
}

#[cfg(test)]
#[test]
fn local_drop_accepts_copy_only_with_a_live_file_format() {
    use windows::Win32::System::Ole::DROPEFFECT_MOVE;
    assert!(accepts_copy(true, true, DROPEFFECT_COPY));
    assert!(!accepts_copy(false, true, DROPEFFECT_COPY));
    assert!(!accepts_copy(true, false, DROPEFFECT_COPY));
    assert!(!accepts_copy(true, true, DROPEFFECT_MOVE));
}
