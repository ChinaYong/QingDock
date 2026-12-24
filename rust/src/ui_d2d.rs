//! Direct2D + DirectWrite + WIC rendering engine for QingDock's modern Win11 Fluent UI layer.
//!
//! Uses a thread-local Direct2D/DirectWrite/WIC runtime with a reusable 32-bit offscreen DIB
//! buffer (`ID2D1DCRenderTarget` + `D2D1_ALPHA_MODE_IGNORE` for true ClearType -> `BitBlt`)
//! and monotonic pre-baked icon bitmap IDs so painting never touches dangling `HICON`s.

use crate::ui_tokens::{IconTone, RectF, Rgba, UiTokens};
use std::{cell::RefCell, collections::HashMap, ptr::null_mut};
use windows::{
    core::{w, Interface, PCWSTR},
    Win32::{
        Foundation::{HWND as WinHwnd, RECT as WinRect},
        Graphics::{
            Direct2D::{
                Common::{
                    D2D1_ALPHA_MODE_IGNORE, D2D1_COLOR_F, D2D1_FIGURE_BEGIN_FILLED,
                    D2D1_FIGURE_BEGIN_HOLLOW, D2D1_FIGURE_END_CLOSED, D2D1_FIGURE_END_OPEN,
                    D2D1_PIXEL_FORMAT, D2D_RECT_F,
                },
                D2D1CreateFactory, ID2D1Bitmap, ID2D1DCRenderTarget, ID2D1Factory,
                ID2D1PathGeometry, ID2D1SolidColorBrush, ID2D1StrokeStyle,
                D2D1_ANTIALIAS_MODE_PER_PRIMITIVE, D2D1_BITMAP_INTERPOLATION_MODE_LINEAR,
                D2D1_CAP_STYLE_ROUND, D2D1_DRAW_TEXT_OPTIONS_CLIP, D2D1_ELLIPSE,
                D2D1_FACTORY_TYPE_SINGLE_THREADED, D2D1_FEATURE_LEVEL_DEFAULT,
                D2D1_LINE_JOIN_ROUND, D2D1_RENDER_TARGET_PROPERTIES,
                D2D1_RENDER_TARGET_TYPE_DEFAULT, D2D1_RENDER_TARGET_USAGE_NONE, D2D1_ROUNDED_RECT,
                D2D1_STROKE_STYLE_PROPERTIES, D2D1_TEXT_ANTIALIAS_MODE_CLEARTYPE,
            },
            DirectWrite::{
                DWriteCreateFactory, IDWriteFactory, IDWriteTextFormat, DWRITE_FACTORY_TYPE_SHARED,
                DWRITE_FONT_STRETCH_NORMAL, DWRITE_FONT_STYLE_NORMAL, DWRITE_FONT_WEIGHT,
                DWRITE_FONT_WEIGHT_BOLD, DWRITE_FONT_WEIGHT_MEDIUM, DWRITE_FONT_WEIGHT_NORMAL,
                DWRITE_FONT_WEIGHT_SEMI_BOLD, DWRITE_PARAGRAPH_ALIGNMENT_CENTER,
                DWRITE_PARAGRAPH_ALIGNMENT_NEAR, DWRITE_TEXT_ALIGNMENT_CENTER,
                DWRITE_TEXT_ALIGNMENT_LEADING, DWRITE_TEXT_ALIGNMENT_TRAILING, DWRITE_TEXT_RANGE,
                DWRITE_TRIMMING, DWRITE_TRIMMING_GRANULARITY_CHARACTER,
                DWRITE_WORD_WRAPPING_NO_WRAP, DWRITE_WORD_WRAPPING_WRAP,
            },
            Dwm::{
                DwmSetWindowAttribute, DWMWA_BORDER_COLOR, DWMWA_USE_IMMERSIVE_DARK_MODE,
                DWMWA_WINDOW_CORNER_PREFERENCE, DWMWCP_DEFAULT, DWMWCP_ROUND,
                DWM_WINDOW_CORNER_PREFERENCE,
            },
            Dxgi::Common::DXGI_FORMAT_B8G8R8A8_UNORM,
            Gdi::HDC as WinHdc,
            Imaging::{
                CLSID_WICImagingFactory, GUID_WICPixelFormat32bppPBGRA, IWICImagingFactory,
                WICBitmapDitherTypeNone, WICBitmapPaletteTypeCustom,
            },
        },
        System::Com::{
            CoCreateInstance, CoInitializeEx, CoUninitialize, CLSCTX_INPROC_SERVER,
            COINIT_APARTMENTTHREADED,
        },
        UI::WindowsAndMessaging::HICON as WinHicon,
    },
};
use windows_sys::Win32::{
    Foundation::{HWND, RECT},
    Graphics::Gdi::{
        BitBlt, CreateCompatibleDC, CreateDIBSection, DeleteDC, DeleteObject, SelectObject,
        BITMAPINFO, BITMAPINFOHEADER, BI_RGB, DIB_RGB_COLORS, HBITMAP, HDC, HGDIOBJ, SRCCOPY,
    },
    UI::WindowsAndMessaging::HICON,
};

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub(crate) enum TextAlign {
    Left,
    Center,
    Right,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub(crate) enum TextWeight {
    Normal,
    Medium,
    SemiBold,
}

impl TextWeight {
    fn dwrite(self) -> DWRITE_FONT_WEIGHT {
        match self {
            Self::Normal => DWRITE_FONT_WEIGHT_NORMAL,
            Self::Medium => DWRITE_FONT_WEIGHT_MEDIUM,
            Self::SemiBold => DWRITE_FONT_WEIGHT_SEMI_BOLD,
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
struct TextFormatKey {
    size_tenths: u32,
    weight: TextWeight,
    align: TextAlign,
    wrap: bool,
    vcenter: bool,
}

/// Reusable offscreen 32-bit DIB buffer avoiding per-item kernel allocations.
struct ScratchDib {
    dc: HDC,
    bmp: HBITMAP,
    old: HGDIOBJ,
    width: i32,
    height: i32,
}

impl ScratchDib {
    unsafe fn ensure(&mut self, target_dc: HDC, w: i32, h: i32) -> bool {
        if !self.dc.is_null() && !self.bmp.is_null() && self.width >= w && self.height >= h {
            return true;
        }
        self.release();
        let alloc_w = w.max(self.width).max(64);
        let alloc_h = h.max(self.height).max(64);
        let dc = CreateCompatibleDC(target_dc);
        if dc.is_null() {
            return false;
        }
        let info = BITMAPINFO {
            bmiHeader: BITMAPINFOHEADER {
                biSize: std::mem::size_of::<BITMAPINFOHEADER>() as u32,
                biWidth: alloc_w,
                biHeight: -alloc_h,
                biPlanes: 1,
                biBitCount: 32,
                biCompression: BI_RGB,
                ..std::mem::zeroed()
            },
            ..std::mem::zeroed()
        };
        let mut bits = null_mut();
        let bmp = CreateDIBSection(dc, &info, DIB_RGB_COLORS, &mut bits, null_mut(), 0);
        if bmp.is_null() || bits.is_null() {
            if !bmp.is_null() {
                DeleteObject(bmp);
            }
            DeleteDC(dc);
            return false;
        }
        let old = SelectObject(dc, bmp);
        self.dc = dc;
        self.bmp = bmp;
        self.old = old;
        self.width = alloc_w;
        self.height = alloc_h;
        true
    }

    fn release(&mut self) {
        unsafe {
            if !self.dc.is_null() {
                if !self.old.is_null() {
                    SelectObject(self.dc, self.old);
                }
                if !self.bmp.is_null() {
                    DeleteObject(self.bmp);
                }
                DeleteDC(self.dc);
            }
        }
        self.dc = null_mut();
        self.bmp = null_mut();
        self.old = null_mut();
        self.width = 0;
        self.height = 0;
    }
}

impl Default for ScratchDib {
    fn default() -> Self {
        Self {
            dc: null_mut(),
            bmp: null_mut(),
            old: null_mut(),
            width: 0,
            height: 0,
        }
    }
}

impl Drop for ScratchDib {
    fn drop(&mut self) {
        self.release();
    }
}

struct D2dRuntime {
    factory: ID2D1Factory,
    dwrite: IDWriteFactory,
    wic: Option<IWICImagingFactory>,
    rt: ID2D1DCRenderTarget,
    brush: ID2D1SolidColorBrush,
    accent_brush: ID2D1SolidColorBrush,
    round_stroke: ID2D1StrokeStyle,
    scratch: ScratchDib,
    font_family: String,
    font_scale: f32,
    formats: HashMap<TextFormatKey, IDWriteTextFormat>,
    icons: HashMap<u64, ID2D1Bitmap>,
    next_icon_id: u64,
    com_initialized: bool,
}

impl Drop for D2dRuntime {
    fn drop(&mut self) {
        self.icons.clear();
        self.formats.clear();
        self.scratch.release();
        if self.com_initialized {
            unsafe {
                CoUninitialize();
            }
        }
    }
}

thread_local! {
    static RUNTIME: RefCell<Option<D2dRuntime>> = const { RefCell::new(None) };
    static FONT_PREF: RefCell<(String, f32)> = RefCell::new((String::new(), 1.0));
}

/// Update shared DirectWrite font family and scale factor (derived from `InterfaceFont`).
pub(crate) fn set_interface_font(family: &str, size_px: i32) {
    let scale = (size_px.clamp(13, 17) as f32) / 15.0;
    FONT_PREF.with(|slot| {
        let mut pref = slot.borrow_mut();
        pref.0.clear();
        pref.0.push_str(family.trim());
        pref.1 = scale;
    });
}

pub(crate) fn rect_to_dip(r: RECT, dpi: u32) -> RectF {
    let scale = 96.0 / dpi.max(96) as f32;
    RectF::new(
        r.left as f32 * scale,
        r.top as f32 * scale,
        (r.right - r.left).max(0) as f32 * scale,
        (r.bottom - r.top).max(0) as f32 * scale,
    )
}

fn to_d2d_color(c: Rgba) -> D2D1_COLOR_F {
    D2D1_COLOR_F {
        r: c.r,
        g: c.g,
        b: c.b,
        a: c.a,
    }
}

fn to_d2d_rect(r: RectF) -> D2D_RECT_F {
    D2D_RECT_F {
        left: r.x,
        top: r.y,
        right: r.right(),
        bottom: r.bottom(),
    }
}

macro_rules! d2d_pt {
    ($x:expr, $y:expr) => {{
        let mut p = D2D1_ELLIPSE::default().point;
        p.X = $x;
        p.Y = $y;
        p
    }};
}

impl D2dRuntime {
    fn create() -> Option<Self> {
        unsafe {
            let hr = CoInitializeEx(None, COINIT_APARTMENTTHREADED);
            let com_initialized = hr.is_ok();
            let factory: ID2D1Factory =
                match D2D1CreateFactory(D2D1_FACTORY_TYPE_SINGLE_THREADED, None) {
                    Ok(f) => f,
                    Err(_) => {
                        if com_initialized {
                            CoUninitialize();
                        }
                        return None;
                    }
                };
            let dwrite: IDWriteFactory = match DWriteCreateFactory(DWRITE_FACTORY_TYPE_SHARED) {
                Ok(d) => d,
                Err(_) => {
                    if com_initialized {
                        CoUninitialize();
                    }
                    return None;
                }
            };
            let wic: Option<IWICImagingFactory> =
                CoCreateInstance(&CLSID_WICImagingFactory, None, CLSCTX_INPROC_SERVER).ok();
            // Opaque target (`D2D1_ALPHA_MODE_IGNORE`) enables true ClearType subpixel text.
            let props = D2D1_RENDER_TARGET_PROPERTIES {
                r#type: D2D1_RENDER_TARGET_TYPE_DEFAULT,
                pixelFormat: D2D1_PIXEL_FORMAT {
                    format: DXGI_FORMAT_B8G8R8A8_UNORM,
                    alphaMode: D2D1_ALPHA_MODE_IGNORE,
                },
                dpiX: 96.0,
                dpiY: 96.0,
                usage: D2D1_RENDER_TARGET_USAGE_NONE,
                minLevel: D2D1_FEATURE_LEVEL_DEFAULT,
            };
            let rt = match factory.CreateDCRenderTarget(&props) {
                Ok(rt) => rt,
                Err(_) => {
                    if com_initialized {
                        CoUninitialize();
                    }
                    return None;
                }
            };
            rt.SetAntialiasMode(D2D1_ANTIALIAS_MODE_PER_PRIMITIVE);
            rt.SetTextAntialiasMode(D2D1_TEXT_ANTIALIAS_MODE_CLEARTYPE);
            let black = to_d2d_color(Rgba::rgb(0, 0, 0));
            let Ok(brush) = rt.CreateSolidColorBrush(&black, None) else {
                if com_initialized {
                    CoUninitialize();
                }
                return None;
            };
            let Ok(accent_brush) = rt.CreateSolidColorBrush(&black, None) else {
                if com_initialized {
                    CoUninitialize();
                }
                return None;
            };
            let stroke_props = D2D1_STROKE_STYLE_PROPERTIES {
                startCap: D2D1_CAP_STYLE_ROUND,
                endCap: D2D1_CAP_STYLE_ROUND,
                dashCap: D2D1_CAP_STYLE_ROUND,
                lineJoin: D2D1_LINE_JOIN_ROUND,
                miterLimit: 4.0,
                ..Default::default()
            };
            let Ok(round_stroke) = factory.CreateStrokeStyle(&stroke_props, None) else {
                if com_initialized {
                    CoUninitialize();
                }
                return None;
            };
            Some(Self {
                factory,
                dwrite,
                wic,
                rt,
                brush,
                accent_brush,
                round_stroke,
                scratch: ScratchDib::default(),
                font_family: "Segoe UI".to_owned(),
                font_scale: 1.0,
                formats: HashMap::new(),
                icons: HashMap::new(),
                next_icon_id: 1,
                com_initialized,
            })
        }
    }

    fn sync_font_pref(&mut self) {
        FONT_PREF.with(|slot| {
            let pref = slot.borrow();
            let effective = if pref.0.is_empty() {
                "Segoe UI"
            } else {
                pref.0.as_str()
            };
            if self.font_family != effective {
                self.font_family = effective.to_owned();
                self.formats.clear();
            }
            self.font_scale = pref.1;
        });
    }

    fn text_format(
        &mut self,
        base_size: f32,
        weight: TextWeight,
        align: TextAlign,
        wrap: bool,
        vcenter: bool,
    ) -> Option<IDWriteTextFormat> {
        let size = (base_size * self.font_scale).max(8.0);
        let key = TextFormatKey {
            size_tenths: (size * 10.0).round() as u32,
            weight,
            align,
            wrap,
            vcenter,
        };
        if let Some(fmt) = self.formats.get(&key) {
            return Some(fmt.clone());
        }
        unsafe {
            let mut family_w: Vec<u16> = self.font_family.encode_utf16().collect();
            family_w.push(0);
            let fmt = self
                .dwrite
                .CreateTextFormat(
                    PCWSTR(family_w.as_ptr()),
                    None,
                    weight.dwrite(),
                    DWRITE_FONT_STYLE_NORMAL,
                    DWRITE_FONT_STRETCH_NORMAL,
                    size,
                    w!("zh-CN"),
                )
                .ok()?;
            let _ = fmt.SetTextAlignment(match align {
                TextAlign::Left => DWRITE_TEXT_ALIGNMENT_LEADING,
                TextAlign::Center => DWRITE_TEXT_ALIGNMENT_CENTER,
                TextAlign::Right => DWRITE_TEXT_ALIGNMENT_TRAILING,
            });
            let _ = fmt.SetParagraphAlignment(if vcenter {
                DWRITE_PARAGRAPH_ALIGNMENT_CENTER
            } else {
                DWRITE_PARAGRAPH_ALIGNMENT_NEAR
            });
            let _ = fmt.SetWordWrapping(if wrap {
                DWRITE_WORD_WRAPPING_WRAP
            } else {
                DWRITE_WORD_WRAPPING_NO_WRAP
            });
            if !wrap {
                if let Ok(sign) = self.dwrite.CreateEllipsisTrimmingSign(&fmt) {
                    let trim = DWRITE_TRIMMING {
                        granularity: DWRITE_TRIMMING_GRANULARITY_CHARACTER,
                        delimiter: 0,
                        delimiterCount: 0,
                    };
                    let _ = fmt.SetTrimming(&trim, &sign);
                }
            }
            if self.formats.len() > 64 {
                self.formats.clear();
            }
            self.formats.insert(key, fmt.clone());
            Some(fmt)
        }
    }

    fn bake_hicon(&mut self, hicon: HICON) -> Option<u64> {
        if hicon.is_null() {
            return None;
        }
        let wic = self.wic.as_ref()?;
        unsafe {
            let wic_bmp = wic.CreateBitmapFromHICON(WinHicon(hicon as _)).ok()?;
            let conv = wic.CreateFormatConverter().ok()?;
            conv.Initialize(
                &wic_bmp,
                &GUID_WICPixelFormat32bppPBGRA,
                WICBitmapDitherTypeNone,
                None,
                0.0,
                WICBitmapPaletteTypeCustom,
            )
            .ok()?;
            let d2d_bmp = self.rt.CreateBitmapFromWicBitmap(&conv, None).ok()?;
            if self.icons.len() >= 192 {
                self.icons.clear();
            }
            let id = self.next_icon_id;
            self.next_icon_id = self.next_icon_id.wrapping_add(1).max(1);
            self.icons.insert(id, d2d_bmp);
            Some(id)
        }
    }
}

/// Immediately convert a live non-owning `HICON` into an owned Direct2D bitmap and return
/// a unique monotonic ID. Safe even after `IconCache` subsequently destroys the `HICON`.
pub(crate) fn prebake_hicon(hicon: HICON) -> u64 {
    if hicon.is_null() {
        return 0;
    }
    RUNTIME.with(|slot| {
        let mut borrow = slot.borrow_mut();
        if borrow.is_none() {
            *borrow = D2dRuntime::create();
        }
        borrow
            .as_mut()
            .and_then(|rt| rt.bake_hicon(hicon))
            .unwrap_or(0)
    })
}

/// Release all pre-baked icon bitmaps (called when rebuilding results or leaving a view).
pub(crate) fn clear_icon_bitmaps() {
    RUNTIME.with(|slot| {
        if let Some(rt) = slot.borrow_mut().as_mut() {
            rt.icons.clear();
        }
    });
}

/// Apply Win11 dark (`Some(true)`), light (`Some(false)`), or system default (`None`, for
/// high-contrast mode) scrollbar/control theme to a Win32 child control.
pub(crate) fn apply_control_theme(hwnd: HWND, dark: Option<bool>) {
    if hwnd.is_null() {
        return;
    }
    type SetWindowThemeFn = unsafe extern "system" fn(HWND, *const u16, *const u16) -> i32;
    use windows_sys::Win32::System::LibraryLoader::{
        GetModuleHandleW, GetProcAddress, LoadLibraryW,
    };
    unsafe {
        let mut dll: Vec<u16> = "uxtheme.dll".encode_utf16().collect();
        dll.push(0);
        let mut module = GetModuleHandleW(dll.as_ptr());
        if module.is_null() {
            module = LoadLibraryW(dll.as_ptr());
        }
        if module.is_null() {
            return;
        }
        let Some(proc) = GetProcAddress(module, b"SetWindowTheme\0".as_ptr()) else {
            return;
        };
        let set_theme: SetWindowThemeFn = std::mem::transmute(proc);
        match dark {
            Some(is_dark) => {
                let name = if is_dark {
                    "DarkMode_Explorer"
                } else {
                    "Explorer"
                };
                let mut name_w: Vec<u16> = name.encode_utf16().collect();
                name_w.push(0);
                let _ = set_theme(hwnd, name_w.as_ptr(), std::ptr::null());
            }
            None => {
                let _ = set_theme(hwnd, std::ptr::null(), std::ptr::null());
            }
        }
    }
}

/// Apply Win11 DWM rounded corners, dark-mode hint, and refined 1px theme border.
/// Resets border color to `DWMWA_COLOR_DEFAULT` (`0xFFFF_FFFF`) when `tokens` is `None`.
pub(crate) fn apply_win11_chrome(hwnd: HWND, tokens: Option<UiTokens>) {
    if hwnd.is_null() {
        return;
    }
    unsafe {
        let h = WinHwnd(hwnd as _);
        let dark = i32::from(tokens.is_some_and(|t| t.dark));
        let corner: DWM_WINDOW_CORNER_PREFERENCE = if tokens.is_some() {
            DWMWCP_ROUND
        } else {
            DWMWCP_DEFAULT
        };
        let border: u32 = tokens.map_or(0xFFFF_FFFF, |t| t.window_border.to_colorref());
        let _ = DwmSetWindowAttribute(
            h,
            DWMWA_USE_IMMERSIVE_DARK_MODE,
            (&dark as *const i32).cast(),
            std::mem::size_of::<i32>() as u32,
        );
        let _ = DwmSetWindowAttribute(
            h,
            DWMWA_WINDOW_CORNER_PREFERENCE,
            (&corner as *const DWM_WINDOW_CORNER_PREFERENCE).cast(),
            std::mem::size_of::<DWM_WINDOW_CORNER_PREFERENCE>() as u32,
        );
        let _ = DwmSetWindowAttribute(
            h,
            DWMWA_BORDER_COLOR,
            (&border as *const u32).cast(),
            std::mem::size_of::<u32>() as u32,
        );
    }
}

/// Drawing context passed into Direct2D paint callbacks. All coordinates are in DIPs.
pub(crate) struct Canvas<'a> {
    rt: &'a mut D2dRuntime,
    width_dip: f32,
    height_dip: f32,
}

impl<'a> Canvas<'a> {
    pub(crate) fn width(&self) -> f32 {
        self.width_dip
    }
    pub(crate) fn height(&self) -> f32 {
        self.height_dip
    }

    pub(crate) fn clear(&mut self, color: Rgba) {
        unsafe {
            self.rt.rt.Clear(Some(&to_d2d_color(color)));
        }
    }

    pub(crate) fn fill_rect(&mut self, rect: RectF, color: Rgba) {
        if rect.is_empty() || color.a <= 0.0 {
            return;
        }
        unsafe {
            self.rt.brush.SetColor(&to_d2d_color(color));
            self.rt.rt.FillRectangle(&to_d2d_rect(rect), &self.rt.brush);
        }
    }

    pub(crate) fn fill_rounded_rect(&mut self, rect: RectF, radius: f32, color: Rgba) {
        if rect.is_empty() || color.a <= 0.0 {
            return;
        }
        let r = radius.min(rect.w * 0.5).min(rect.h * 0.5).max(0.0);
        let rr = D2D1_ROUNDED_RECT {
            rect: to_d2d_rect(rect),
            radiusX: r,
            radiusY: r,
        };
        unsafe {
            self.rt.brush.SetColor(&to_d2d_color(color));
            self.rt.rt.FillRoundedRectangle(&rr, &self.rt.brush);
        }
    }

    pub(crate) fn stroke_rounded_rect(
        &mut self,
        rect: RectF,
        radius: f32,
        stroke_width: f32,
        color: Rgba,
    ) {
        if rect.is_empty() || stroke_width <= 0.0 || color.a <= 0.0 {
            return;
        }
        let inset = stroke_width * 0.5;
        let inner = rect.inset(inset, inset);
        let r = (radius - inset)
            .max(0.0)
            .min(inner.w * 0.5)
            .min(inner.h * 0.5);
        let rr = D2D1_ROUNDED_RECT {
            rect: to_d2d_rect(inner),
            radiusX: r,
            radiusY: r,
        };
        unsafe {
            self.rt.brush.SetColor(&to_d2d_color(color));
            self.rt
                .rt
                .DrawRoundedRectangle(&rr, &self.rt.brush, stroke_width, None);
        }
    }

    pub(crate) fn fill_circle(&mut self, cx: f32, cy: f32, radius: f32, color: Rgba) {
        if radius <= 0.0 || color.a <= 0.0 {
            return;
        }
        let ellipse = D2D1_ELLIPSE {
            point: d2d_pt!(cx, cy),
            radiusX: radius,
            radiusY: radius,
        };
        unsafe {
            self.rt.brush.SetColor(&to_d2d_color(color));
            self.rt.rt.FillEllipse(&ellipse, &self.rt.brush);
        }
    }

    pub(crate) fn stroke_circle(
        &mut self,
        cx: f32,
        cy: f32,
        radius: f32,
        stroke_width: f32,
        color: Rgba,
    ) {
        if radius <= 0.0 || stroke_width <= 0.0 || color.a <= 0.0 {
            return;
        }
        let ellipse = D2D1_ELLIPSE {
            point: d2d_pt!(cx, cy),
            radiusX: radius,
            radiusY: radius,
        };
        unsafe {
            self.rt.brush.SetColor(&to_d2d_color(color));
            self.rt.rt.DrawEllipse(
                &ellipse,
                &self.rt.brush,
                stroke_width,
                &self.rt.round_stroke,
            );
        }
    }

    pub(crate) fn draw_line(
        &mut self,
        x1: f32,
        y1: f32,
        x2: f32,
        y2: f32,
        width: f32,
        color: Rgba,
    ) {
        if width <= 0.0 || color.a <= 0.0 {
            return;
        }
        unsafe {
            self.rt.brush.SetColor(&to_d2d_color(color));
            self.rt.rt.DrawLine(
                d2d_pt!(x1, y1),
                d2d_pt!(x2, y2),
                &self.rt.brush,
                width,
                &self.rt.round_stroke,
            );
        }
    }

    pub(crate) fn stroke_polyline(
        &mut self,
        points: &[(f32, f32)],
        closed: bool,
        width: f32,
        color: Rgba,
    ) {
        if points.len() < 2 || width <= 0.0 || color.a <= 0.0 {
            return;
        }
        unsafe {
            let Ok(geo): windows::core::Result<ID2D1PathGeometry> =
                self.rt.factory.CreatePathGeometry()
            else {
                return;
            };
            let Ok(sink) = geo.Open() else {
                return;
            };
            sink.BeginFigure(d2d_pt!(points[0].0, points[0].1), D2D1_FIGURE_BEGIN_HOLLOW);
            for &(x, y) in &points[1..] {
                sink.AddLine(d2d_pt!(x, y));
            }
            sink.EndFigure(if closed {
                D2D1_FIGURE_END_CLOSED
            } else {
                D2D1_FIGURE_END_OPEN
            });
            if sink.Close().is_ok() {
                self.rt.brush.SetColor(&to_d2d_color(color));
                self.rt
                    .rt
                    .DrawGeometry(&geo, &self.rt.brush, width, &self.rt.round_stroke);
            }
        }
    }

    pub(crate) fn fill_polygon(&mut self, points: &[(f32, f32)], color: Rgba) {
        if points.len() < 3 || color.a <= 0.0 {
            return;
        }
        unsafe {
            let Ok(geo): windows::core::Result<ID2D1PathGeometry> =
                self.rt.factory.CreatePathGeometry()
            else {
                return;
            };
            let Ok(sink) = geo.Open() else {
                return;
            };
            sink.BeginFigure(d2d_pt!(points[0].0, points[0].1), D2D1_FIGURE_BEGIN_FILLED);
            for &(x, y) in &points[1..] {
                sink.AddLine(d2d_pt!(x, y));
            }
            sink.EndFigure(D2D1_FIGURE_END_CLOSED);
            if sink.Close().is_ok() {
                self.rt.brush.SetColor(&to_d2d_color(color));
                self.rt.rt.FillGeometry(&geo, &self.rt.brush, None);
            }
        }
    }

    /// Draw a subtle multi-layered card elevation shadow beneath `rect`.
    pub(crate) fn draw_soft_shadow(&mut self, rect: RectF, radius: f32, tokens: UiTokens) {
        let base_a = if tokens.dark { 0.24 } else { 0.06 };
        for (spread, dy, mult) in [(3.0f32, 2.0f32, 0.45f32), (1.5, 1.0, 0.85)] {
            let sr = RectF::new(
                rect.x - spread * 0.5,
                rect.y + dy,
                rect.w + spread,
                rect.h + spread * 0.5,
            );
            self.fill_rounded_rect(
                sr,
                radius + spread * 0.4,
                tokens.shadow.with_alpha(base_a * mult),
            );
        }
    }

    pub(crate) fn draw_text(
        &mut self,
        text: &str,
        rect: RectF,
        size: f32,
        weight: TextWeight,
        align: TextAlign,
        wrap: bool,
        vcenter: bool,
        color: Rgba,
    ) {
        self.draw_text_marked(
            text,
            rect,
            size,
            weight,
            align,
            wrap,
            vcenter,
            color,
            &[],
            color,
        );
    }

    /// Draw DirectWrite text with optional UTF-16 highlight spans rendered in bold `accent`.
    pub(crate) fn draw_text_marked(
        &mut self,
        text: &str,
        rect: RectF,
        size: f32,
        weight: TextWeight,
        align: TextAlign,
        wrap: bool,
        vcenter: bool,
        color: Rgba,
        marks: &[(u32, u32)],
        accent: Rgba,
    ) {
        if text.is_empty() || rect.is_empty() {
            return;
        }
        let Some(fmt) = self.rt.text_format(size, weight, align, wrap, vcenter) else {
            return;
        };
        let wide: Vec<u16> = text.encode_utf16().collect();
        unsafe {
            let Ok(layout) =
                self.rt
                    .dwrite
                    .CreateTextLayout(&wide, &fmt, rect.w.max(1.0), rect.h.max(1.0))
            else {
                return;
            };
            if !marks.is_empty() {
                self.rt.accent_brush.SetColor(&to_d2d_color(accent));
                if let Ok(effect) = self.rt.accent_brush.cast::<windows::core::IUnknown>() {
                    let total = wide.len() as u32;
                    for &(start, end) in marks {
                        if start < end && start < total {
                            let len = end.min(total) - start;
                            let range = DWRITE_TEXT_RANGE {
                                startPosition: start,
                                length: len,
                            };
                            let _ = layout.SetDrawingEffect(&effect, range);
                            let _ = layout.SetFontWeight(DWRITE_FONT_WEIGHT_BOLD, range);
                        }
                    }
                }
            }
            self.rt.brush.SetColor(&to_d2d_color(color));
            self.rt.rt.DrawTextLayout(
                d2d_pt!(rect.x, rect.y),
                &layout,
                &self.rt.brush,
                D2D1_DRAW_TEXT_OPTIONS_CLIP,
            );
        }
    }

    /// Draw a pre-baked high-quality icon bitmap by its monotonic `bitmap_id`.
    pub(crate) fn draw_icon_bitmap(&mut self, bitmap_id: u64, rect: RectF) -> bool {
        if bitmap_id == 0 {
            return false;
        }
        let Some(bmp) = self.rt.icons.get(&bitmap_id).cloned() else {
            return false;
        };
        unsafe {
            let dest = to_d2d_rect(rect);
            self.rt.rt.DrawBitmap(
                &bmp,
                Some(&dest),
                1.0,
                D2D1_BITMAP_INTERPOLATION_MODE_LINEAR,
                None,
            );
        }
        true
    }

    pub(crate) fn draw_search_card(&mut self, rect: RectF, focused: bool, tokens: UiTokens) {
        let radius = 10.0;
        self.draw_soft_shadow(rect, radius, tokens);
        self.fill_rounded_rect(rect, radius, tokens.paper);
        let border = if focused {
            tokens.cta.with_alpha(0.55)
        } else {
            tokens.line
        };
        self.stroke_rounded_rect(rect, radius, 1.0, border);
        if focused {
            let bar = RectF::new(
                rect.x + 8.0,
                rect.bottom() - 2.0,
                (rect.w - 16.0).max(0.0),
                2.0,
            );
            self.fill_rounded_rect(bar, 1.0, tokens.cta);
        }
    }

    pub(crate) fn draw_kbd_chip(&mut self, rect: RectF, label: &str, tokens: UiTokens) {
        self.fill_rounded_rect(rect, 5.0, tokens.paper);
        self.stroke_rounded_rect(rect, 5.0, 1.0, tokens.line);
        self.draw_text(
            label,
            rect,
            11.0,
            TextWeight::SemiBold,
            TextAlign::Center,
            false,
            true,
            tokens.muted,
        );
    }

    pub(crate) fn draw_icon_box(
        &mut self,
        rect: RectF,
        radius: f32,
        tone: IconTone,
        tokens: UiTokens,
        draw_glyph: impl FnOnce(&mut Self, RectF, Rgba),
    ) {
        let (fg, bg) = tokens.tone_colors(tone);
        self.fill_rounded_rect(rect, radius, bg);
        let pad = (rect.w * 0.21).max(4.0);
        let glyph_rect = rect.inset(pad, pad);
        draw_glyph(self, glyph_rect, fg);
    }
}

/// Paint into `target_dc` using the reusable offscreen 32bpp DIB buffer + Direct2D
/// `ID2D1DCRenderTarget`, then `BitBlt` cleanly to `target_dc` at `dest_rect`.
pub(crate) unsafe fn paint_buffered(
    target_dc: HDC,
    dest_rect: RECT,
    dpi: u32,
    paint: impl FnOnce(&mut Canvas<'_>),
) -> bool {
    let w = dest_rect.right - dest_rect.left;
    let h = dest_rect.bottom - dest_rect.top;
    if target_dc.is_null() || w <= 0 || h <= 0 || w > 8192 || h > 8192 {
        return false;
    }
    let dpi_f = dpi.max(96) as f32;
    let width_dip = w as f32 * 96.0 / dpi_f;
    let height_dip = h as f32 * 96.0 / dpi_f;

    RUNTIME.with(|slot| {
        let mut borrow = slot.borrow_mut();
        if borrow.is_none() {
            *borrow = D2dRuntime::create();
        }
        let Some(rt) = borrow.as_mut() else {
            return false;
        };
        rt.sync_font_pref();
        if !rt.scratch.ensure(target_dc, w, h) {
            return false;
        }
        let bind_rect = WinRect {
            left: 0,
            top: 0,
            right: w,
            bottom: h,
        };
        if rt
            .rt
            .BindDC(WinHdc(rt.scratch.dc as _), &bind_rect)
            .is_err()
        {
            *borrow = None;
            return false;
        }
        rt.rt.SetDpi(dpi_f, dpi_f);
        rt.rt.BeginDraw();
        {
            let mut canvas = Canvas {
                rt,
                width_dip,
                height_dip,
            };
            paint(&mut canvas);
        }
        let end = rt.rt.EndDraw(None, None);
        if end.is_err() {
            *borrow = None;
            return false;
        }
        BitBlt(
            target_dc,
            dest_rect.left,
            dest_rect.top,
            w,
            h,
            rt.scratch.dc,
            0,
            0,
            SRCCOPY,
        );
        true
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::ui_icons::{draw_icon, UiIcon};
    use windows_sys::Win32::Graphics::Gdi::GetPixel;

    #[test]
    fn d2d_buffered_surface_renders_card_icon_and_marked_text() {
        unsafe {
            let dc = CreateCompatibleDC(null_mut());
            assert!(!dc.is_null());
            let info = BITMAPINFO {
                bmiHeader: BITMAPINFOHEADER {
                    biSize: std::mem::size_of::<BITMAPINFOHEADER>() as u32,
                    biWidth: 240,
                    biHeight: -120,
                    biPlanes: 1,
                    biBitCount: 32,
                    biCompression: BI_RGB,
                    ..std::mem::zeroed()
                },
                ..std::mem::zeroed()
            };
            let mut bits = null_mut();
            let bmp = CreateDIBSection(dc, &info, DIB_RGB_COLORS, &mut bits, null_mut(), 0);
            assert!(!bmp.is_null());
            let old = SelectObject(dc, bmp);
            let rect = RECT {
                left: 0,
                top: 0,
                right: 240,
                bottom: 120,
            };
            let painted = paint_buffered(dc, rect, 96, |c| {
                let t = UiTokens::LIGHT;
                c.clear(t.bg);
                c.draw_search_card(RectF::new(12.0, 12.0, 216.0, 48.0), true, t);
                c.draw_icon_box(
                    RectF::new(20.0, 68.0, 36.0, 36.0),
                    9.0,
                    IconTone::Violet,
                    t,
                    |c, r, fg| {
                        draw_icon(c, UiIcon::Sparkles, r, fg);
                    },
                );
                c.draw_text_marked(
                    "轻坞 QingDock",
                    RectF::new(66.0, 68.0, 150.0, 36.0),
                    14.0,
                    TextWeight::Medium,
                    TextAlign::Left,
                    false,
                    true,
                    t.ink,
                    &[(0, 2)],
                    t.cta,
                );
            });
            assert!(painted, "Direct2D offscreen buffered paint should succeed");
            assert_eq!(GetPixel(dc, 2, 2), UiTokens::LIGHT.bg.to_colorref());
            assert_eq!(GetPixel(dc, 120, 30), UiTokens::LIGHT.paper.to_colorref());
            SelectObject(dc, old);
            DeleteObject(bmp);
            DeleteDC(dc);
        }
    }
}
