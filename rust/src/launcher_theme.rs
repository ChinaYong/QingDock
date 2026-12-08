use crate::native::wide;
use std::{cell::{Cell, RefCell}, ptr::{null, null_mut}};
use windows_sys::Win32::{
    Foundation::{HWND, LPARAM, LRESULT, RECT, WPARAM},
    Graphics::{
        Dwm::{DwmSetWindowAttribute, DWMWA_USE_IMMERSIVE_DARK_MODE, DWMWA_WINDOW_CORNER_PREFERENCE, DWMWCP_DEFAULT, DWMWCP_ROUND},
        Gdi::*,
    },
    UI::{
        Accessibility::{HIGHCONTRASTW, HCF_HIGHCONTRASTON},
        Controls::{DRAWITEMSTRUCT, MEASUREITEMSTRUCT, ODS_FOCUS, ODS_SELECTED},
        HiDpi::GetDpiForWindow,
        WindowsAndMessaging::*,
    },
};

const fn rgb(r: u32, g: u32, b: u32) -> u32 { r | g << 8 | b << 16 }
const BG: u32 = rgb(17, 22, 34);
const SURFACE: u32 = rgb(27, 36, 53);
const HIGHLIGHT: u32 = rgb(42, 57, 84);
const LINE: u32 = rgb(51, 68, 94);
const TEXT: u32 = rgb(242, 246, 253);
const MUTED: u32 = rgb(168, 184, 209);
const ACCENT: u32 = rgb(129, 171, 255);

struct Brushes(HBRUSH, HBRUSH);
impl Drop for Brushes {
    fn drop(&mut self) {
        unsafe {
            if !self.0.is_null() { DeleteObject(self.0); }
            if !self.1.is_null() { DeleteObject(self.1); }
        }
    }
}
thread_local! {
    static ENABLED: Cell<bool> = const { Cell::new(false) };
    static BODY: RefCell<Option<Brushes>> = const { RefCell::new(None) };
    static SEARCH: Cell<(RECT, HWND)> = const { Cell::new((RECT { left: 0, top: 0, right: 0, bottom: 0 }, null_mut())) };
}
fn dark() -> bool { ENABLED.with(Cell::get) }

pub fn enable(hwnd: HWND, requested: bool) {
    let themed = unsafe {
        let mut contrast = HIGHCONTRASTW { cbSize: std::mem::size_of::<HIGHCONTRASTW>() as u32, ..std::mem::zeroed() };
        let high = SystemParametersInfoW(SPI_GETHIGHCONTRAST, contrast.cbSize, (&mut contrast as *mut HIGHCONTRASTW).cast(), 0) != 0
            && contrast.dwFlags & HCF_HIGHCONTRASTON != 0;
        requested && !high
    };
    if themed {
        BODY.with(|b| {
            if b.borrow().is_none() {
                *b.borrow_mut() = Some(unsafe { Brushes(CreateSolidBrush(BG), CreateSolidBrush(SURFACE)) });
            }
        });
    }
    if ENABLED.with(|e| e.replace(themed)) != themed {
        let mode = i32::from(themed);
        let corner = if themed { DWMWCP_ROUND } else { DWMWCP_DEFAULT };
        unsafe {
            DwmSetWindowAttribute(hwnd, DWMWA_USE_IMMERSIVE_DARK_MODE as u32, (&mode as *const i32).cast(), 4);
            DwmSetWindowAttribute(hwnd, DWMWA_WINDOW_CORNER_PREFERENCE as u32, (&corner as *const i32).cast(), 4);
        }
        invalidate(hwnd);
    }
}
pub fn search_frame(rect: RECT, edit: HWND) {
    SEARCH.with(|s| s.set((rect, edit)));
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
unsafe fn fill(dc: HDC, rect: &RECT, color: u32) {
    SetDCBrushColor(dc, color);
    FillRect(dc, rect, GetStockObject(DC_BRUSH) as HBRUSH);
}

pub unsafe fn color(hwnd: HWND, message: u32, w: WPARAM, l: LPARAM) -> Option<LRESULT> {
    if !dark() || w == 0 { return None; }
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
                let corner = (12 * GetDpiForWindow(hwnd).max(96) / 96) as i32;
                rounded(dc, &frame, corner, LINE);
                frame.left += 1; frame.right -= 1; frame.top += 1; frame.bottom -= 1;
                rounded(dc, &frame, corner, SURFACE);
                RestoreDC(dc, saved);
            }
            return Some(1);
        }
        let for_search = l as HWND == edit;
        SetTextColor(dc, if for_search { TEXT } else { MUTED });
        SetBkColor(dc, if for_search { SURFACE } else { BG });
        Some(if for_search { surface as isize } else { base as isize })
    })
}

pub unsafe fn measure(hwnd: HWND, l: LPARAM, list: bool) {
    let item = &mut *(l as *mut MEASUREITEMSTRUCT);
    let dpi = GetDpiForWindow(hwnd).max(96);
    item.itemHeight = (if list { 36 } else { 42 }) * dpi / 96;
}

pub unsafe fn draw(owner: HWND, item: &DRAWITEMSTRUCT, menu: bool) {
    let dc = item.hDC;
    let saved = SaveDC(dc);
    if saved == 0 { return; }
    let rc = item.rcItem;
    if rc.right <= rc.left || rc.bottom <= rc.top { RestoreDC(dc, saved); return; }
    IntersectClipRect(dc, rc.left, rc.top, rc.right, rc.bottom);
    let dpi = GetDpiForWindow(owner).max(96) as i32;
    let px = |n: i32| n * dpi / 96;
    let is_dark = dark();
    let selected = item.itemState & ODS_SELECTED != 0;
    let focused = item.itemState & ODS_FOCUS != 0;
    let text_color = if is_dark { if menu { MUTED } else { TEXT } }
        else if selected { GetSysColor(COLOR_HIGHLIGHTTEXT) } else { GetSysColor(COLOR_WINDOWTEXT) };
    if is_dark {
        fill(dc, &rc, BG);
        if selected || menu {
            let pad = px(2);
            let shaped = RECT { left: rc.left + pad, top: rc.top + pad, right: rc.right - pad, bottom: rc.bottom - pad };
            rounded(dc, &shaped, px(10), if selected { HIGHLIGHT } else { SURFACE });
            if selected && !menu {
                let middle = (rc.top + rc.bottom) / 2;
                let mark = RECT { left: rc.left + px(7), top: middle - px(6), right: rc.left + px(10), bottom: middle + px(6) };
                rounded(dc, &mark, px(3), ACCENT);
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
            let label_text = wide("更多  ⋯");
            label[..label_text.len()].copy_from_slice(&label_text);
            label_text.len() as i32 - 1
        } else {
            let length = SendMessageW(item.hwndItem, LB_GETTEXTLEN, item.itemID as usize, 0);
            if length > 0 && (length as usize) < label.len() {
                SendMessageW(item.hwndItem, LB_GETTEXT, item.itemID as usize, label.as_mut_ptr() as isize) as i32
            } else { 0 }
        };
        if length > 0 {
            SetTextColor(dc, text_color);
            SetBkMode(dc, TRANSPARENT as i32);
            let mut bounds = RECT { left: rc.left + px(17), right: rc.right - px(12), ..rc };
            DrawTextW(dc, label.as_ptr(), length, &mut bounds,
                DT_SINGLELINE | DT_VCENTER | DT_END_ELLIPSIS | DT_NOPREFIX | if menu { DT_CENTER } else { 0 });
        }
        if focused {
            let mut focus = rc;
            InflateRect(&mut focus, -px(3), -px(3));
            DrawFocusRect(dc, &focus);
        }
    }
    RestoreDC(dc, saved);
}

/// Development-only capture of this window (not the desktop or other apps).
pub fn capture_fixture(hwnd: HWND, path: &std::path::Path) -> std::io::Result<()> {
    use windows_sys::Win32::Storage::Xps::PrintWindow;
    let image = unsafe {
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
        let okay = PrintWindow(hwnd, dc, PW_RENDERFULLCONTENT) != 0;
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
