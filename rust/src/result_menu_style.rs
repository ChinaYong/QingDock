//! Owner-drawn rows for the native Home and Pick result menus.
use crate::launcher_theme::{self, InterfaceFont, Palette};
use std::cell::RefCell;
use windows_sys::Win32::{
    Foundation::{HWND, RECT, SIZE},
    Graphics::Gdi::*,
    UI::{
        Accessibility::{MSAAMENUINFO, MSAA_MENU_SIG},
        Controls::{
            DRAWITEMSTRUCT, MEASUREITEMSTRUCT, ODS_DISABLED, ODS_GRAYED, ODS_SELECTED, ODT_MENU,
        },
        HiDpi::GetDpiForWindow,
        WindowsAndMessaging::*,
    },
};

const ROW_HEIGHT: u32 = 31;

#[repr(C)]
struct Row {
    accessible: MSAAMENUINFO,
    label: Vec<u16>,
    shortcut: Vec<u16>,
    glyph: Vec<u16>,
}

struct Paint {
    owner: HWND,
    palette: Palette,
    font: HFONT,
    brush: HBRUSH,
    dpi: u32,
    // MSAA reads the first field through dwItemData while the menu is alive.
    rows: Vec<Box<Row>>,
}

impl Drop for Paint {
    fn drop(&mut self) {
        unsafe {
            DeleteObject(self.font);
            DeleteObject(self.brush);
        }
    }
}

thread_local! {
    static PAINT: RefCell<Option<Paint>> = const { RefCell::new(None) };
}

pub(super) struct MenuStyle(Option<Paint>);

impl Drop for MenuStyle {
    fn drop(&mut self) {
        PAINT.with(|active| active.replace(self.0.take()));
    }
}

impl Paint {
    fn px(&self, value: u32) -> u32 {
        (value * self.dpi + 48) / 96
    }

    fn row(&self, token: usize) -> Option<&Row> {
        self.rows
            .iter()
            .map(Box::as_ref)
            .find(|row| std::ptr::from_ref(*row) as usize == token)
    }

    unsafe fn prepare(&mut self, menu: HMENU, application: bool) {
        for index in 0..GetMenuItemCount(menu).max(0) as u32 {
            let mut info = MENUITEMINFOW {
                cbSize: std::mem::size_of::<MENUITEMINFOW>() as u32,
                fMask: MIIM_ID | MIIM_SUBMENU | MIIM_FTYPE,
                ..std::mem::zeroed()
            };
            if GetMenuItemInfoW(menu, index, 1, &mut info) == 0 || info.fType != MFT_STRING {
                continue;
            }
            let mut text = [0u16; 512];
            let count = GetMenuStringW(
                menu,
                index,
                text.as_mut_ptr(),
                text.len() as i32,
                MF_BYPOSITION,
            );
            if count <= 0 {
                continue;
            }
            let split = text[..count as usize].splitn(2, |ch| *ch == u16::from(b'\t'));
            let mut terms = split.map(<[u16]>::to_vec);
            let glyph = if !info.hSubMenu.is_null() {
                "◇"
            } else if application {
                use crate::context::MenuAction::{self, *};
                match MenuAction::from_command(info.wID) {
                    Some(Open) => "↵",
                    Some(RemoveRecent) => "×",
                    Some(OpenLocation) => "▣",
                    Some(RunAdmin) => "⊕",
                    _ => "◇",
                }
            } else if info.wID == super::context::EDIT_SHORTCUT as u32 {
                "✎"
            } else {
                "◇"
            };
            let mut label = terms.next().unwrap_or_default();
            let length = label.len();
            label.push(0);
            let accessible = MSAAMENUINFO {
                dwMSAASignature: MSAA_MENU_SIG as u32,
                cchWText: length as u32,
                pszWText: label.as_mut_ptr(),
            };
            let row = Box::new(Row {
                accessible,
                label,
                shortcut: terms.next().unwrap_or_default(),
                glyph: glyph.encode_utf16().collect(),
            });
            let style = MENUITEMINFOW {
                cbSize: info.cbSize,
                fMask: MIIM_FTYPE | MIIM_DATA | MIIM_STRING,
                fType: MFT_OWNERDRAW,
                dwItemData: std::ptr::from_ref(row.as_ref()) as usize,
                dwTypeData: text.as_mut_ptr(),
                cch: count as u32,
                ..std::mem::zeroed()
            };
            if SetMenuItemInfoW(menu, index, 1, &style) != 0 {
                self.rows.push(row);
            }
            if !info.hSubMenu.is_null() {
                self.prepare(info.hSubMenu, application);
            }
        }
    }
}

impl MenuStyle {
    pub(super) unsafe fn install(
        owner: HWND,
        menu: HMENU,
        font: &InterfaceFont,
        application: bool,
    ) -> Option<Self> {
        let palette = launcher_theme::palette()?;
        let mut reader = 0i32;
        SystemParametersInfoW(SPI_GETSCREENREADER, 0, (&mut reader as *mut i32).cast(), 0);
        if reader != 0 {
            return None;
        }
        let dpi = GetDpiForWindow(owner).max(96);
        let height = ((font.size() - 2) * dpi as i32 + 48) / 96;
        let (font, _) = launcher_theme::create_interface_font(font, height, 400);
        let brush = CreateSolidBrush(palette.background);
        let mut paint = Paint {
            owner,
            palette,
            font,
            brush,
            dpi,
            rows: Vec::new(),
        };
        if paint.font.is_null() || paint.brush.is_null() {
            return None;
        }
        let info = MENUINFO {
            cbSize: std::mem::size_of::<MENUINFO>() as u32,
            fMask: MIM_BACKGROUND | MIM_APPLYTOSUBMENUS,
            hbrBack: paint.brush,
            ..std::mem::zeroed()
        };
        SetMenuInfo(menu, &info);
        paint.prepare(menu, application);
        Some(Self(PAINT.with(|active| active.replace(Some(paint)))))
    }
}

pub(crate) unsafe fn measure(owner: HWND, item: &mut MEASUREITEMSTRUCT) -> bool {
    if item.CtlType != ODT_MENU {
        return false;
    }
    PAINT.with(|active| {
        let paint = active.borrow();
        let Some(paint) = paint.as_ref().filter(|paint| paint.owner == owner) else {
            return false;
        };
        let Some(row) = paint.row(item.itemData) else {
            return false;
        };
        let dc = GetDC(owner);
        if dc.is_null() {
            return false;
        }
        let prior = SelectObject(dc, paint.font);
        let width = |text: &[u16]| {
            let mut size = SIZE::default();
            if !text.is_empty() {
                GetTextExtentPoint32W(dc, text.as_ptr(), text.len() as i32, &mut size);
            }
            size.cx.max(0) as u32
        };
        let padding = if row.shortcut.is_empty() { 46 } else { 62 };
        item.itemWidth = (width(&row.label[..row.accessible.cchWText as usize])
            + width(&row.shortcut)
            + paint.px(padding))
        .max(paint.px(192));
        item.itemHeight = paint.px(ROW_HEIGHT);
        SelectObject(dc, prior);
        ReleaseDC(owner, dc);
        true
    })
}

pub(crate) unsafe fn draw(owner: HWND, item: &DRAWITEMSTRUCT) -> bool {
    if item.CtlType != ODT_MENU {
        return false;
    }
    PAINT.with(|active| {
        let paint = active.borrow();
        let Some(paint) = paint.as_ref().filter(|paint| paint.owner == owner) else {
            return false;
        };
        let Some(row) = paint.row(item.itemData) else {
            return false;
        };
        let colors = paint.palette;
        let dc = item.hDC;
        let saved = SaveDC(dc);
        if saved == 0 {
            return false;
        }
        let rect = item.rcItem;
        let px = |units| paint.px(units) as i32;
        FillRect(dc, &rect, paint.brush);
        if (item.itemState & ODS_SELECTED) != 0 {
            let highlight = RECT {
                left: rect.left + px(4),
                right: rect.right - px(4),
                top: rect.top + px(1),
                bottom: rect.bottom - px(1),
            };
            let brush = GetStockObject(DC_BRUSH) as HBRUSH;
            SetDCBrushColor(dc, colors.selection);
            FillRect(dc, &highlight, brush);
            SetDCBrushColor(dc, colors.outline);
            FrameRect(dc, &highlight, brush);
        }
        SelectObject(dc, paint.font);
        SetBkMode(dc, TRANSPARENT as i32);
        let disabled = item.itemState & (ODS_DISABLED | ODS_GRAYED) != 0;
        let text = |value: &[u16], mut bounds: RECT, color: u32, alignment| {
            SetTextColor(dc, color);
            DrawTextW(
                dc,
                value.as_ptr(),
                value.len() as i32,
                &mut bounds,
                alignment | DT_SINGLELINE | DT_VCENTER | DT_NOPREFIX | DT_END_ELLIPSIS,
            );
        };
        text(
            &row.glyph,
            RECT {
                left: rect.left + px(9),
                right: rect.left + px(26),
                ..rect
            },
            if disabled {
                colors.muted
            } else {
                colors.accent
            },
            DT_CENTER,
        );
        let shortcut_width = if row.shortcut.is_empty() {
            0
        } else {
            let mut size = SIZE::default();
            GetTextExtentPoint32W(
                dc,
                row.shortcut.as_ptr(),
                row.shortcut.len() as i32,
                &mut size,
            );
            text(
                &row.shortcut,
                RECT {
                    right: rect.right - px(12),
                    ..rect
                },
                colors.muted,
                DT_RIGHT,
            );
            size.cx + px(12)
        };
        text(
            &row.label[..row.accessible.cchWText as usize],
            RECT {
                left: rect.left + px(32),
                right: rect.right - px(12) - shortcut_width,
                ..rect
            },
            if disabled { colors.muted } else { colors.text },
            DT_LEFT,
        );
        RestoreDC(dc, saved);
        true
    })
}

#[cfg(test)]
#[test]
fn owner_draw_keeps_the_native_command_and_accessible_label() {
    unsafe {
        let menu = CreatePopupMenu();
        assert!(!menu.is_null());
        let title = crate::native::wide("移除最近使用\tDel");
        assert_ne!(AppendMenuW(menu, MF_STRING, 2, title.as_ptr()), 0);
        let Some(palette) = launcher_theme::controls_palette(launcher_theme::ThemeChoice::Light)
        else {
            DestroyMenu(menu);
            return;
        };
        let mut paint = Paint {
            owner: std::ptr::null_mut(),
            dpi: 144,
            rows: Vec::new(),
            palette,
            font: std::ptr::null_mut(),
            brush: std::ptr::null_mut(),
        };
        paint.prepare(menu, true);
        let mut info = MENUITEMINFOW {
            cbSize: std::mem::size_of::<MENUITEMINFOW>() as u32,
            fMask: MIIM_ID | MIIM_FTYPE | MIIM_DATA,
            ..std::mem::zeroed()
        };
        let read = GetMenuItemInfoW(menu, 0, 1, &mut info);
        DestroyMenu(menu);
        assert_ne!(read, 0);
        assert_eq!(info.wID, 2);
        assert_ne!(info.fType & MFT_OWNERDRAW, 0);
        let row = paint.row(info.dwItemData).unwrap();
        assert_eq!(
            String::from_utf16_lossy(&row.label[..row.accessible.cchWText as usize]),
            "移除最近使用"
        );
        assert_eq!(String::from_utf16_lossy(&row.shortcut), "Del");
        let mut measured = MEASUREITEMSTRUCT {
            CtlType: ODT_MENU,
            itemData: info.dwItemData,
            ..std::mem::zeroed()
        };
        let _scope = MenuStyle(PAINT.with(|active| active.replace(Some(paint))));
        assert!(measure(std::ptr::null_mut(), &mut measured));
        assert_eq!(measured.itemHeight, 47);
    }
}
