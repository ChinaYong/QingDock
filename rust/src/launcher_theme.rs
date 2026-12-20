use serde::{Deserialize, Serialize};

#[derive(Clone, Copy, Debug, Default, Deserialize, Eq, PartialEq, Serialize)]
pub enum ThemeChoice {
    #[default]
    Dark,
    Light,
    System,
}

#[derive(Clone, Debug, Deserialize, Eq, PartialEq, Serialize)]
#[serde(default, rename_all = "PascalCase")]
pub(crate) struct InterfaceFont {
    pub family: String,
    pub size: i32,
}

impl Default for InterfaceFont {
    fn default() -> Self {
        Self { family: String::new(), size: 15 }
    }
}

impl InterfaceFont {
    pub(crate) fn size(&self) -> i32 { self.size.clamp(13, 17) }

    pub(crate) fn family(&self) -> &str {
        let family = self.family.trim();
        if family.encode_utf16().count() < 32 && !family.chars().any(char::is_control) {
            family
        } else {
            ""
        }
    }
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct Palette {
    pub background: u32,
    pub surface: u32,
    pub selection: u32,
    pub outline: u32,
    pub text: u32,
    pub muted: u32,
    pub accent: u32,
    dark: bool,
}

// Win32 COLORREF, not HTML RGB byte order. Semantic tokens shared by all
// launcher surfaces; Windows contrast themes use system brushes instead.
const fn rgb(r: u32, g: u32, b: u32) -> u32 {
    r | g << 8 | b << 16
}

const DARK: Palette = Palette {
    background: rgb(17, 22, 34),
    surface: rgb(27, 36, 53),
    selection: rgb(42, 57, 84),
    outline: rgb(104, 122, 152),
    text: rgb(242, 246, 253),
    muted: rgb(168, 184, 209),
    accent: rgb(145, 185, 255),
    dark: true,
};

const LIGHT: Palette = Palette {
    background: rgb(244, 247, 252),
    surface: rgb(255, 255, 255),
    selection: rgb(219, 233, 255),
    outline: rgb(108, 125, 151),
    text: rgb(19, 34, 58),
    muted: rgb(72, 86, 107),
    accent: rgb(36, 80, 159),
    dark: false,
};

fn resolve_palette(
    requested: bool,
    choice: ThemeChoice,
    high_contrast: bool,
    system_light: bool,
) -> Option<Palette> {
    if !requested || high_contrast {
        return None;
    }
    Some(match choice {
        ThemeChoice::Dark => DARK,
        ThemeChoice::Light => LIGHT,
        ThemeChoice::System if system_light => LIGHT,
        ThemeChoice::System => DARK,
    })
}

#[cfg(windows)]
pub use win::*;

pub(crate) fn search_clear_widths(available: i32, dpi: u32) -> (i32, i32) {
    let px = |dip: i32| dip * dpi.max(96) as i32 / 96;
    if available >= px(72) + px(4) + px(28) {
        (available - px(4) - px(28), px(28))
    } else {
        (available, 0)
    }
}

// Keep decoration below the content heading and above the unchanged native text.
#[cfg(any(windows, test))]
fn home_empty_badge(left: i32, width: i32, content_top: i32, label_top: i32, dpi: u32) -> Option<[i32; 4]> {
    let px = |dip: i32| dip * dpi.max(96) as i32 / 96;
    let side = px(44);
    let bottom = label_top - px(12);
    let top = bottom - side;
    if width < side + px(16) || top < content_top + px(4) { return None; }
    let x = left + (width - side) / 2;
    Some([x, top, x + side, bottom])
}

#[cfg(windows)]
mod win {
    use super::{home_empty_badge, resolve_palette, rgb, InterfaceFont, Palette, ThemeChoice};
    use crate::native::wide;
    use std::{cell::{Cell, RefCell}, ptr::{null, null_mut}};
    use windows_sys::Win32::{
        Foundation::{HWND, LPARAM, LRESULT, POINT, RECT, WPARAM},
        Graphics::{
            Dwm::{DwmSetWindowAttribute, DWMWA_USE_IMMERSIVE_DARK_MODE, DWMWA_WINDOW_CORNER_PREFERENCE, DWMWCP_DEFAULT, DWMWCP_ROUND},
            Gdi::*,
        },
        System::Registry::{RegGetValueW, HKEY_CURRENT_USER, RRF_RT_REG_DWORD},
        UI::{
            Accessibility::{HIGHCONTRASTW, HCF_HIGHCONTRASTON},
            Controls::{DRAWITEMSTRUCT, MEASUREITEMSTRUCT, ODS_DISABLED, ODS_FOCUS, ODS_SELECTED},
            HiDpi::GetDpiForWindow,
            WindowsAndMessaging::*,
        },
    };

    struct Brushes(HBRUSH, HBRUSH);
    impl Drop for Brushes {
        fn drop(&mut self) {
            unsafe {
                if !self.0.is_null() { DeleteObject(self.0); }
                if !self.1.is_null() { DeleteObject(self.1); }
            }
        }
    }
    #[derive(Clone, Copy, PartialEq, Eq)]
    pub(crate) enum HomeEmptyGlyph { Recent, NoMatches }
    type HomeEmptyBounds = [i32; 4];

    #[derive(Clone, Copy)]
    struct HomeEmptyBadge {
        owner: HWND,
        bounds: Option<HomeEmptyBounds>,
        glyph: Option<HomeEmptyGlyph>,
    }

    thread_local! {
        static ACTIVE: Cell<Option<Palette>> = const { Cell::new(None) };
        static HOME_EMPTY_BADGE: Cell<Option<HomeEmptyBadge>> = const { Cell::new(None) };
        static BODY: RefCell<Option<Brushes>> = const { RefCell::new(None) };
        static SEARCH: Cell<(RECT, HWND)> = const { Cell::new((RECT { left: 0, top: 0, right: 0, bottom: 0 }, null_mut())) };
        static PRIMARY_STATIC: Cell<HWND> = const { Cell::new(null_mut()) };
    }
    pub fn palette() -> Option<Palette> {
        ACTIVE.with(Cell::get)
    }

    pub(crate) unsafe fn create_interface_font(preference: &InterfaceFont, height: i32, weight: i32) -> (HFONT, bool) {
        let create = |face: &str| CreateFontW(
            -height.max(1), 0, 0, 0, weight, 0, 0, 0, DEFAULT_CHARSET as u32,
            0, 0, 5, 0, wide(face).as_ptr(),
        );
        let requested = preference.family();
        if !requested.is_empty() {
            let candidate = create(requested);
            if !candidate.is_null() {
                let dc = CreateCompatibleDC(null_mut());
                if !dc.is_null() {
                    let previous = SelectObject(dc, candidate);
                    let mut face = [0u16; LF_FACESIZE as usize];
                    let count = GetTextFaceW(dc, face.len() as i32, face.as_mut_ptr());
                    if !previous.is_null() { SelectObject(dc, previous); }
                    DeleteDC(dc);
                    let end = face.iter().position(|unit| *unit == 0).unwrap_or(face.len());
                    if count > 0 && String::from_utf16_lossy(&face[..end]).to_lowercase() == requested.to_lowercase() {
                        return (candidate, false);
                    }
                }
                DeleteObject(candidate);
            }
        }
        let mut metrics = NONCLIENTMETRICSW {
            cbSize: std::mem::size_of::<NONCLIENTMETRICSW>() as u32,
            ..std::mem::zeroed()
        };
        if SystemParametersInfoW(SPI_GETNONCLIENTMETRICS, metrics.cbSize, (&mut metrics as *mut NONCLIENTMETRICSW).cast(), 0) != 0 {
            let mut font = metrics.lfMessageFont;
            font.lfHeight = -height.max(1);
            font.lfWidth = 0;
            font.lfWeight = weight;
            let handle = CreateFontIndirectW(&font);
            if !handle.is_null() { return (handle, !requested.is_empty()); }
        }
        (create("Microsoft YaHei UI"), !requested.is_empty())
    }

    fn system_prefers_light() -> bool {
        let path = wide(r"Software\Microsoft\Windows\CurrentVersion\Themes\Personalize");
        let value = wide("AppsUseLightTheme");
        let mut light = 1u32;
        let mut size = std::mem::size_of_val(&light) as u32;
        let status = unsafe {
            RegGetValueW(
                HKEY_CURRENT_USER,
                path.as_ptr(),
                value.as_ptr(),
                RRF_RT_REG_DWORD,
                null_mut(),
                (&mut light as *mut u32).cast(),
                &mut size,
            )
        };
        status != 0 || light != 0
    }

    fn resolved(requested: bool, choice: ThemeChoice) -> Option<Palette> {
        let high = requested && unsafe {
            let mut contrast = HIGHCONTRASTW {
                cbSize: std::mem::size_of::<HIGHCONTRASTW>() as u32,
                ..std::mem::zeroed()
            };
            SystemParametersInfoW(
                SPI_GETHIGHCONTRAST,
                contrast.cbSize,
                (&mut contrast as *mut HIGHCONTRASTW).cast(),
                0,
            ) != 0 && contrast.dwFlags & HCF_HIGHCONTRASTON != 0
        };
        let light = requested && !high && choice == ThemeChoice::System && system_prefers_light();
        resolve_palette(requested, choice, high, light)
    }
    /// Use the same literal tokens for embedded surfaces without mutating the
    /// launcher's palette or window chrome.
    pub fn controls_palette(choice: ThemeChoice) -> Option<Palette> {
        resolved(true, choice)
    }

    pub fn enable(hwnd: HWND, requested: bool, choice: ThemeChoice) {
        let next = resolved(requested, choice);
        if ACTIVE.with(|active| active.replace(next)) == next {
            return;
        }
        BODY.with(|b| {
            *b.borrow_mut() = next.map(|p| unsafe {
                Brushes(CreateSolidBrush(p.background), CreateSolidBrush(p.surface))
            });
        });
        let mode = i32::from(next.is_some_and(|p| p.dark));
        let corner = if next.is_some() { DWMWCP_ROUND } else { DWMWCP_DEFAULT };
        unsafe {
            // These attributes are optional on older Windows builds.
            DwmSetWindowAttribute(hwnd, DWMWA_USE_IMMERSIVE_DARK_MODE as u32, (&mode as *const i32).cast(), 4);
            DwmSetWindowAttribute(hwnd, DWMWA_WINDOW_CORNER_PREFERENCE as u32, (&corner as *const i32).cast(), 4);
        }
        invalidate(hwnd);
    }
    pub fn search_frame(rect: RECT, edit: HWND) {
        SEARCH.with(|s| s.set((rect, edit)));
    }
    pub fn primary_static(hwnd: HWND) {
        PRIMARY_STATIC.with(|s| s.set(hwnd));
    }
    pub fn invalidate(hwnd: HWND) {
        unsafe { RedrawWindow(hwnd, null(), null_mut(), RDW_INVALIDATE | RDW_ERASE | RDW_ALLCHILDREN); }
    }
    unsafe fn rounded(dc: HDC, rect: &RECT, size: i32, fill: u32) {
        if rect.left >= rect.right || rect.top >= rect.bottom { return; }
        let pen = SelectObject(dc, GetStockObject(NULL_PEN));
        let brush = SelectObject(dc, GetStockObject(DC_BRUSH));
        SetDCBrushColor(dc, fill);
        RoundRect(dc, rect.left, rect.top, rect.right, rect.bottom, size, size);
        SelectObject(dc, brush);
        SelectObject(dc, pen);
    }
    pub unsafe fn fill(dc: HDC, rect: &RECT, color: u32) {
        SetDCBrushColor(dc, color);
        FillRect(dc, rect, GetStockObject(DC_BRUSH) as HBRUSH);
    }

    fn badge_rect([left, top, right, bottom]: HomeEmptyBounds) -> RECT {
        RECT { left, top, right, bottom }
    }

    fn update_home_empty(owner: HWND, change: impl FnOnce(&mut HomeEmptyBadge)) {
        let (before, after) = HOME_EMPTY_BADGE.with(|cache| {
            let mut state = cache.get().filter(|s| s.owner == owner)
                .unwrap_or(HomeEmptyBadge { owner, bounds: None, glyph: None });
            let before = state.bounds.zip(state.glyph);
            change(&mut state);
            let after = state.bounds.zip(state.glyph);
            cache.set(Some(state));
            (before, after)
        });
        if before != after {
            if let Some((bounds, _)) = before {
                unsafe { InvalidateRect(owner, &badge_rect(bounds), 1); }
            }
            if let Some((bounds, _)) = after.filter(|&(bounds, _)| Some(bounds) != before.map(|b| b.0)) {
                unsafe { InvalidateRect(owner, &badge_rect(bounds), 1); }
            }
        }
    }

    pub(crate) fn set_home_empty_glyph(owner: HWND, glyph: Option<HomeEmptyGlyph>) {
        update_home_empty(owner, |state| state.glyph = glyph);
    }

    pub(crate) fn layout_home_empty_badge(owner: HWND, left: i32, width: i32, content_top: i32, label_top: i32, dpi: u32) {
        let bounds = home_empty_badge(left, width, content_top, label_top, dpi);
        update_home_empty(owner, |state| state.bounds = bounds);
    }

    fn home_empty_fill(p: Palette) -> u32 {
        if p.dark { rgb(22, 30, 45) } else { rgb(235, 240, 247) }
    }

    unsafe fn draw_home_empty(hwnd: HWND, dc: HDC, dpi: i32, p: Palette) {
        let Some((bounds, glyph)) = HOME_EMPTY_BADGE.with(Cell::get).filter(|s| s.owner == hwnd)
            .and_then(|s| s.bounds.zip(s.glyph)) else { return; };
        let rect = badge_rect(bounds);
        if RectVisible(dc, &rect) == 0 { return; }

        let px = |n| n * dpi / 96;
        let badge = home_empty_fill(p);
        rounded(dc, &rect, px(22), badge);
        let x = (rect.left + rect.right - px(26)) / 2;
        let y = (rect.top + rect.bottom - px(26)) / 2;
        let point = |a, b| POINT { x: x + px(a), y: y + px(b) };
        SelectObject(dc, GetStockObject(NULL_PEN));
        SelectObject(dc, GetStockObject(DC_BRUSH));
        let ring = |outer: [i32; 4], inner: [i32; 4]| {
            for ([a, b, c, d], color) in [(outer, p.muted), (inner, badge)] {
                SetDCBrushColor(dc, color);
                Ellipse(dc, x + px(a), y + px(b), x + px(c), y + px(d));
            }
        };
        match glyph {
            HomeEmptyGlyph::Recent => {
                ring([2, 2, 24, 24], [4, 4, 22, 22]);
                fill(dc, &RECT { left: x + px(12), top: y + px(6),
                    right: x + px(14), bottom: y + px(14) }, p.muted);
                let hand = [point(12, 13), point(14, 12), point(19, 15), point(18, 17)];
                Polygon(dc, hand.as_ptr(), hand.len() as i32);
            }
            HomeEmptyGlyph::NoMatches => {
                ring([3, 3, 20, 20], [5, 5, 18, 18]);
                SetDCBrushColor(dc, p.muted);
                let handle = [point(15, 17), point(17, 15), point(24, 22), point(22, 24)];
                Polygon(dc, handle.as_ptr(), handle.len() as i32);
            }
        }
    }

    pub unsafe fn color(hwnd: HWND, message: u32, w: WPARAM, l: LPARAM) -> Option<LRESULT> {
        let p = palette()?;
        if w == 0 { return None; }
        let dc = w as HDC;
        BODY.with(|b| {
            let brush = b.borrow();
            let (base, surface) = match brush.as_ref() {
                Some(brush) if !brush.0.is_null() && !brush.1.is_null() => (brush.0, brush.1),
                _ => return None,
            };
            let (mut frame, edit) = SEARCH.with(Cell::get);
            if message == WM_ERASEBKGND {
                let mut client = std::mem::zeroed();
                GetClientRect(hwnd, &mut client);
                FillRect(dc, &client, base);
                let saved = SaveDC(dc);
                if saved != 0 {
                    let dpi = GetDpiForWindow(hwnd).max(96) as i32;
                    let corner = 12 * dpi / 96;
                    rounded(dc, &frame, corner, p.outline);
                    frame.left += 1; frame.right -= 1; frame.top += 1; frame.bottom -= 1;
                    rounded(dc, &frame, corner, p.surface);
                    // With a contrast theme the normal system erase path remains text-only.
                    draw_home_empty(hwnd, dc, dpi, p);
                    RestoreDC(dc, saved);
                }
                return Some(1);
            }
            let target = l as HWND;
            let for_search = target == edit;
            let primary_label = !for_search && target == PRIMARY_STATIC.with(Cell::get);
            SetTextColor(dc, if for_search || primary_label { p.text } else { p.muted });
            SetBkColor(dc, if for_search { p.surface } else { p.background });
            Some(if for_search { surface as isize } else { base as isize })
        })
    }

    pub unsafe fn measure(hwnd: HWND, l: LPARAM, list: bool) {
        let item = &mut *(l as *mut MEASUREITEMSTRUCT);
        let dpi = GetDpiForWindow(hwnd).max(96);
        let height = if list { crate::selection_panel::PANEL_ROW_HEIGHT_DIP as u32 } else { 42 };
        item.itemHeight = height * dpi / 96;
    }

    pub unsafe fn draw(owner: HWND, item: &DRAWITEMSTRUCT, menu: bool) {
        draw_palette(owner, item, menu, palette());
    }

    pub unsafe fn draw_palette(
        owner: HWND, item: &DRAWITEMSTRUCT, menu: bool, palette: Option<Palette>,
    ) {
        let dc = item.hDC;
        let saved = SaveDC(dc);
        if saved == 0 { return; }
        let rc = item.rcItem;
        if rc.right <= rc.left || rc.bottom <= rc.top { RestoreDC(dc, saved); return; }
        IntersectClipRect(dc, rc.left, rc.top, rc.right, rc.bottom);
        let dpi = GetDpiForWindow(owner).max(96) as i32;
        let px = |n: i32| n * dpi / 96;
        let selected = item.itemState & ODS_SELECTED != 0;
        let focused = item.itemState & ODS_FOCUS != 0;
        let text_color = match palette {
            Some(p) if menu => p.muted,
            Some(p) => p.text,
            None if selected => GetSysColor(COLOR_HIGHLIGHTTEXT),
            None => GetSysColor(COLOR_WINDOWTEXT),
        };
        if let Some(p) = palette {
            fill(dc, &rc, p.background);
            if selected || menu {
                let pad = px(2);
                let shaped = RECT { left: rc.left + pad, top: rc.top + pad, right: rc.right - pad, bottom: rc.bottom - pad };
                rounded(dc, &shaped, px(10), if selected { p.selection } else { p.surface });
                if selected && !menu {
                    let middle = (rc.top + rc.bottom) / 2;
                    let mark = RECT { left: rc.left + px(7), top: middle - px(6), right: rc.left + px(10), bottom: middle + px(6) };
                    rounded(dc, &mark, px(3), p.accent);
                }
            }
        } else {
            FillRect(dc, &rc, GetSysColorBrush(if selected { COLOR_HIGHLIGHT } else { COLOR_WINDOW }));
        }
        if (menu || item.itemID != u32::MAX) && rc.bottom - rc.top >= px(16) {
            let font = SendMessageW(item.hwndItem, WM_GETFONT, 0, 0);
            if font != 0 { SelectObject(dc, font as _); }
            let mut label = [0u16; 768];
            let length = if menu {
                GetWindowTextW(item.hwndItem, label.as_mut_ptr(), label.len() as i32)
            } else {
                let length = SendMessageW(item.hwndItem, LB_GETTEXTLEN, item.itemID as usize, 0);
                if length > 0 && (length as usize) < label.len() {
                    SendMessageW(item.hwndItem, LB_GETTEXT, item.itemID as usize, label.as_mut_ptr() as isize) as i32
                } else { 0 }
            };
            if length > 0 {
                SetTextColor(dc, text_color);
                SetBkMode(dc, TRANSPARENT as i32);
                let mut bounds = if menu { RECT { left: rc.left + px(6), right: rc.right - px(6), ..rc } }
                    else { RECT { left: rc.left + px(17), right: rc.right - px(12), ..rc } };
                DrawTextW(dc, label.as_ptr(), length, &mut bounds,
                    DT_SINGLELINE | DT_VCENTER | DT_END_ELLIPSIS | DT_NOPREFIX | if menu { DT_CENTER } else { 0 });
            }
            if focused {
                let mut focus = rc;
                InflateRect(&mut focus, -px(3), -px(3));
                if let Some(p) = palette {
                    SetDCBrushColor(dc, p.accent);
                    FrameRect(dc, &focus, GetStockObject(DC_BRUSH) as HBRUSH);
                } else {
                    DrawFocusRect(dc, &focus);
                }
            }
        }
        RestoreDC(dc, saved);
    }

    #[derive(Clone, Copy)]
    enum ButtonIcon { Glyph(u16), SettingsSliders }

    /// Native Button HWNDs keep their keyboard/notification behavior; only
    /// the paint is replaced, including a system-color fallback.
    pub unsafe fn draw_settings_button(
        owner: HWND, item: &DRAWITEMSTRUCT, p: Option<Palette>, primary: bool,
    ) {
        draw_button(owner, item, p, primary, None);
    }

    pub unsafe fn draw_glyph_button(owner: HWND, item: &DRAWITEMSTRUCT, glyph: u16) {
        draw_button(owner, item, palette(), false, Some(ButtonIcon::Glyph(glyph)));
    }

    pub unsafe fn draw_home_settings(owner: HWND, item: &DRAWITEMSTRUCT) {
        draw_button(owner, item, palette(), false, Some(ButtonIcon::SettingsSliders));
    }

    unsafe fn draw_button(
        owner: HWND, item: &DRAWITEMSTRUCT, p: Option<Palette>, primary: bool, icon: Option<ButtonIcon>,
    ) {
        let dc = item.hDC;
        let saved = SaveDC(dc);
        if saved == 0 { return; }
        let rc = item.rcItem;
        let px = |n: i32| n * GetDpiForWindow(owner).max(96) as i32 / 96;
        let pressed = item.itemState & ODS_SELECTED != 0;
        let focused = item.itemState & ODS_FOCUS != 0;
        let disabled = item.itemState & ODS_DISABLED != 0;
        let sliders = matches!(icon, Some(ButtonIcon::SettingsSliders));
        let text_color = if let Some(p) = p {
            fill(dc, &rc, p.background);
            let mut outer = rc;
            InflateRect(&mut outer, -1, -1);
            rounded(dc, &outer, px(if sliders { 10 } else { 8 }), if focused || primary { p.accent } else { p.outline });
            InflateRect(&mut outer, -1, -1);
            rounded(dc, &outer, px(if sliders { 9 } else { 7 }), if pressed || primary { p.selection } else { p.surface });
            if disabled || sliders { p.muted } else { p.text }
        } else {
            let mut frame = rc;
            let mut flags = DFCS_BUTTONPUSH;
            if pressed { flags |= DFCS_PUSHED; }
            if disabled { flags |= DFCS_INACTIVE; }
            DrawFrameControl(dc, &mut frame, DFC_BUTTON, flags);
            GetSysColor(if disabled { COLOR_GRAYTEXT } else { COLOR_BTNTEXT })
        };
        if sliders {
            let side = 20;
            let x = (rc.left + rc.right - px(side)) / 2;
            let y = (rc.top + rc.bottom - px(side)) / 2;
            let mark = |left, top, width, height| {
                fill(dc, &RECT { left: x + px(left), top: y + px(top),
                    right: x + px(left + width), bottom: y + px(top + height) }, text_color);
            };
            // Three vertical tracks with independent offset knobs.
            for (left, knob) in [(1, 11), (7, 6), (13, 13)] {
                mark(left + 2, 2, 2, 16);
                mark(left, knob, 6, 2);
            }
        } else {
            let f = SendMessageW(item.hwndItem, WM_GETFONT, 0, 0);
            if f != 0 { SelectObject(dc, f as _); }
            let mut text = [0u16; 64];
            let n = if let Some(ButtonIcon::Glyph(glyph)) = icon {
                text[0] = glyph;
                1
            } else {
                GetWindowTextW(item.hwndItem, text.as_mut_ptr(), text.len() as i32)
            };
            let mut label = rc;
            InflateRect(&mut label, -px(4), 0);
            SetTextColor(dc, text_color);
            SetBkMode(dc, TRANSPARENT as i32);
            DrawTextW(dc, text.as_ptr(), n, &mut label,
                DT_CENTER | DT_SINGLELINE | DT_VCENTER | DT_END_ELLIPSIS | DT_NOPREFIX);
        }
        if p.is_none() && focused {
            let mut focus = rc;
            InflateRect(&mut focus, -px(4), -px(4));
            DrawFocusRect(dc, &focus);
        }
        RestoreDC(dc, saved);
    }

    // Owned smoke paint only: no PrintWindow, desktop pixels or presentation claims.
    unsafe fn with_fixture_dc(w: i32, h: i32, paint: impl FnOnce(HDC) -> bool) -> bool {
        if !(1..=4096).contains(&w) || !(1..=4096).contains(&h) { return false; }
        let dc = CreateCompatibleDC(null_mut());
        if dc.is_null() { return false; }
        let info = BITMAPINFO {
            bmiHeader: BITMAPINFOHEADER {
                biSize: 40, biWidth: w, biHeight: -h, biPlanes: 1, biBitCount: 32, biCompression: BI_RGB,
                ..std::mem::zeroed()
            },
            ..std::mem::zeroed()
        };
        let mut bits = null_mut();
        let bitmap = CreateDIBSection(dc, &info, DIB_RGB_COLORS, &mut bits, null_mut(), 0);
        if bitmap.is_null() || bits.is_null() {
            if !bitmap.is_null() { DeleteObject(bitmap); }
            DeleteDC(dc);
            return false;
        }
        let old = SelectObject(dc, bitmap);
        let drawn = if old.is_null() || old as isize == -1 {
            false
        } else {
            let result = paint(dc);
            SelectObject(dc, old);
            result
        };
        DeleteObject(bitmap);
        DeleteDC(dc);
        drawn
    }

    pub(crate) fn smoke_home_empty_paint(owner: HWND, expected: Option<HomeEmptyGlyph>) -> bool {
        let Some(state) = HOME_EMPTY_BADGE.with(Cell::get).filter(|s| s.owner == owner) else { return false; };
        if state.glyph != expected { return false; }
        let Some(bounds) = state.bounds else { return expected.is_none(); };
        unsafe {
            let mut rc = RECT::default();
            if GetClientRect(owner, &mut rc) == 0 { return false; }
            with_fixture_dc(rc.right, rc.bottom, |dc| {
                if SendMessageW(owner, WM_ERASEBKGND, dc as usize, 0) == 0 { return false; }
                let p = palette();
                let rect = badge_rect(bounds);
                let x_mid = (rect.left + rect.right) / 2;
                let y_mid = (rect.top + rect.bottom) / 2;
                let (Some(glyph), Some(p)) = (expected, p) else {
                    let background = p.map_or_else(|| GetSysColor(COLOR_WINDOW), |p| p.background);
                    return GetPixel(dc, x_mid, y_mid) == background;
                };
                let dpi = GetDpiForWindow(owner).max(96) as i32;
                let px = |n| n * dpi / 96;
                let x = (rect.left + rect.right - px(26)) / 2;
                let y = (rect.top + rect.bottom - px(26)) / 2;
                let pixel = |a, b| GetPixel(dc, x + px(a), y + px(b));
                let badge = home_empty_fill(p);
                let (shape, alternate) = match glyph {
                    HomeEmptyGlyph::Recent => (pixel(13, 8), pixel(22, 22)),
                    HomeEmptyGlyph::NoMatches => (pixel(22, 22), pixel(13, 8)),
                };
                shape == p.muted && alternate == badge && pixel(0, 0) == badge
                    && GetPixel(dc, x_mid, rect.top - 1) == p.background
            })
        }
    }

    pub fn smoke_home_settings_paint(owner: HWND, button: HWND) -> bool {
        unsafe {
            let mut rc = RECT::default();
            if GetDlgCtrlID(button) <= 0 || GetParent(button) != owner || GetClientRect(button, &mut rc) == 0
                || !(24..=256).contains(&rc.right) || !(24..=256).contains(&rc.bottom)
            { return false; }
            with_fixture_dc(rc.right, rc.bottom, |dc| {
                let id = GetDlgCtrlID(button) as u32;
                let item = DRAWITEMSTRUCT { CtlID: id, hwndItem: button, hDC: dc, rcItem: rc, ..std::mem::zeroed() };
                let sent = SendMessageW(owner, WM_DRAWITEM, id as usize, (&item as *const DRAWITEMSTRUCT) as isize) == 1;
                let dpi = GetDpiForWindow(owner).max(96) as i32;
                let px = |n| n * dpi / 96;
                let left = (rc.right - px(20)) / 2;
                let top = (rc.bottom - px(20)) / 2;
                let ink = palette().map_or_else(|| GetSysColor(COLOR_BTNTEXT), |p| p.muted);
                // The knobs sit at different heights and are wider than their tracks.
                let marks = [(1, 11), (7, 6), (13, 13), (3, 3), (9, 3), (15, 3)];
                sent && marks.into_iter().all(|(x, y)| GetPixel(dc, left + px(x), top + px(y)) == ink)
                    && GetPixel(dc, left + px(1), top + px(3)) != ink
            })
        }
    }

    /// Development-only capture of this window (not the desktop or other apps).
    pub fn capture_fixture(hwnd: HWND, path: &std::path::Path) -> std::io::Result<()> {
        use windows_sys::Win32::Storage::Xps::PrintWindow;
        let image = unsafe {
            RedrawWindow(hwnd, null(), null_mut(), RDW_INVALIDATE | RDW_ERASE | RDW_ALLCHILDREN | RDW_UPDATENOW);
            let mut rect: RECT = std::mem::zeroed();
            GetWindowRect(hwnd, &mut rect);
            let w = rect.right - rect.left;
            let h = rect.bottom - rect.top;
            if !(1..=4096).contains(&w) || !(1..=4096).contains(&h) {
                return Err(std::io::Error::other("invalid window extent"));
            }
            let dc = CreateCompatibleDC(null_mut());
            if dc.is_null() { return Err(std::io::Error::last_os_error()); }
            let info = BITMAPINFO {
                bmiHeader: BITMAPINFOHEADER {
                    biSize: 40, biWidth: w, biHeight: -h, biPlanes: 1, biBitCount: 32, biCompression: BI_RGB,
                    ..std::mem::zeroed()
                },
                ..std::mem::zeroed()
            };
            let mut bits = null_mut();
            let bitmap = CreateDIBSection(dc, &info, DIB_RGB_COLORS, &mut bits, null_mut(), 0);
            if bitmap.is_null() || bits.is_null() {
                if !bitmap.is_null() { DeleteObject(bitmap); }
                DeleteDC(dc);
                return Err(std::io::Error::last_os_error());
            }
            let old = SelectObject(dc, bitmap);
            UpdateWindow(hwnd);
            // A popup can shrink beside the pointer immediately before this call.
            // Refresh it through the live window's WM_PRINT paint path instead
            // of requesting compositor full content, which can be one frame old.
            let popup = GetWindowLongW(hwnd, GWL_STYLE) as u32 & WS_POPUP != 0;
            let okay = if popup {
                PrintWindow(hwnd, dc, 0) != 0
            } else {
                PrintWindow(hwnd, dc, PW_RENDERFULLCONTENT) != 0
            };
            GdiFlush();
            let bytes = (4 * w * h) as usize;
            let mut image = Vec::with_capacity(54 + bytes);
            image.extend(b"BM");
            image.extend(((54 + bytes) as u32).to_le_bytes());
            image.extend(0u32.to_le_bytes());
            image.extend(54u32.to_le_bytes());
            image.extend(40u32.to_le_bytes());
            image.extend(w.to_le_bytes()); image.extend((-h).to_le_bytes());
            image.extend(1u16.to_le_bytes()); image.extend(32u16.to_le_bytes());
            image.extend(0u32.to_le_bytes()); image.extend((bytes as u32).to_le_bytes());
            image.extend([0u8; 16]);
            image.extend(std::slice::from_raw_parts(bits as *const u8, bytes));
            SelectObject(dc, old);
            DeleteObject(bitmap);
            DeleteDC(dc);
            if !okay { return Err(std::io::Error::other("PrintWindow rejected the fixture")); }
            image
        };
        std::fs::write(path, image)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn luminance(color: u32) -> f64 {
        let linear = |n: u32| {
            let s = n as f64 / 255.0;
            if s <= 0.04045 { s / 12.92 } else { ((s + 0.055) / 1.055).powf(2.4) }
        };
        0.2126 * linear(color & 255)
            + 0.7152 * linear(color >> 8 & 255)
            + 0.0722 * linear(color >> 16 & 255)
    }

    fn contrast(a: u32, b: u32) -> f64 {
        let (a, b) = (luminance(a), luminance(b));
        (a.max(b) + 0.05) / (a.min(b) + 0.05)
    }

    #[test]
    fn search_clear_keeps_a_gap_and_a_workable_edit_at_each_scale() {
        for dpi in [96, 120, 144, 192] {
            let px = |dip: i32| dip * dpi as i32 / 96;
            for available in [px(190), px(512)] {
                let (edit, clear) = search_clear_widths(available, dpi);
                assert_eq!(clear, px(28));
                assert!(edit >= px(72));
                assert_eq!(available - edit - clear, px(4));
            }
            let narrow = px(72) + px(4) + px(28) - 1;
            assert_eq!(search_clear_widths(narrow, dpi), (narrow, 0));
        }
    }

    #[test]
    fn empty_art_yields_to_existing_text_and_content_at_each_scale() {
        for dpi in [96, 120, 144, 192] {
            let px = |dip: i32| dip * dpi as i32 / 96;
            let top = px(96);
            let label = top + px(4) + px(44) + px(12);
            let minimum_width = px(44) + px(16);
            let left = px(16);
            let x = left + (minimum_width - px(44)) / 2;
            assert_eq!(home_empty_badge(left, minimum_width, top, label, dpi),
                Some([x, top + px(4), x + px(44), label - px(12)]));
            assert_eq!(home_empty_badge(left, minimum_width - 1, top, label, dpi), None);
            assert_eq!(home_empty_badge(left, minimum_width, top, label - 1, dpi), None);
        }
    }

    #[test]
    fn palette_text_and_control_indicators_meet_contrast_floor() {
        for p in [DARK, LIGHT] {
            for bg in [p.background, p.surface, p.selection] {
                assert!(contrast(p.text, bg) >= 4.5);
                assert!(contrast(p.muted, bg) >= 4.5);
                assert!(contrast(p.accent, bg) >= 3.0);
            }
            assert!(contrast(p.outline, p.background) >= 3.0);
            assert!(contrast(p.outline, p.surface) >= 3.0);
        }
    }

    #[test]
    fn explicitly_chosen_palettes_do_not_override_high_contrast() {
        for choice in [ThemeChoice::Dark, ThemeChoice::Light, ThemeChoice::System] {
            assert!(resolve_palette(true, choice, true, true).is_none());
            assert!(resolve_palette(false, choice, false, true).is_none());
        }
        assert_eq!(resolve_palette(true, ThemeChoice::System, false, true), Some(LIGHT));
        assert_eq!(resolve_palette(true, ThemeChoice::System, false, false), Some(DARK));
        assert_eq!(resolve_palette(true, ThemeChoice::Dark, false, true), Some(DARK));
        assert_eq!(ThemeChoice::default(), ThemeChoice::Dark);
    }
}
