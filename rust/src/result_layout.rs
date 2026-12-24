#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub enum ResultLayout {
    #[default]
    List,
    Grouped,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum TileDirection {
    Left,
    Right,
    Up,
    Down,
}

#[derive(Clone, Copy, Debug)]
struct TileRect {
    left: i32,
    top: i32,
    right: i32,
    bottom: i32,
}

fn tile_neighbor(
    from: TileRect,
    direction: TileDirection,
    tiles: impl IntoIterator<Item = (usize, TileRect)>,
) -> Option<usize> {
    let center = |r: TileRect| {
        (
            i64::from(r.left) + i64::from(r.right),
            i64::from(r.top) + i64::from(r.bottom),
        )
    };
    let height = |r: TileRect| (i64::from(r.bottom) - i64::from(r.top)).max(1);
    let (x, y) = center(from);
    tiles
        .into_iter()
        .filter_map(|(index, tile)| {
            let (tx, ty) = center(tile);
            let (dx, dy) = (tx - x, ty - y);
            // Center coordinates are doubled. Row membership allows less than half
            // one tile height of jitter; do not wrap at the left or right edges.
            let same_row = dy.abs() < height(from).min(height(tile));
            let (primary, cross) = match direction {
                TileDirection::Left if same_row && dx < 0 => (-dx, dy.abs()),
                TileDirection::Right if same_row && dx > 0 => (dx, dy.abs()),
                TileDirection::Up if !same_row && dy < 0 => (-dy, dx.abs()),
                TileDirection::Down if !same_row && dy > 0 => (dy, dx.abs()),
                _ => return None,
            };
            Some((primary, cross, index))
        })
        .min()
        .map(|(_, _, index)| index)
}

// Keep one tile row of context when paging. Use geometry rather than
// indices: a native fallback view may lay out tiles column-first.
fn page_tile(
    from: TileRect,
    viewport_height: i32,
    down: bool,
    tiles: impl IntoIterator<Item = (usize, TileRect)>,
) -> Option<usize> {
    let height = (i64::from(from.bottom) - i64::from(from.top)).max(1);
    let stride = (i64::from(viewport_height) - height).max(height) * 2;
    let center_x = i64::from(from.left) + i64::from(from.right);
    let center_y = i64::from(from.top) + i64::from(from.bottom);
    let sign = if down { 1 } else { -1 };
    // Choose closest row to a page away, then the nearest column in
    // that row. Quantize minor geometry jitter by half the current tile.
    tiles
        .into_iter()
        .filter_map(|(index, tile)| {
            let dy = (i64::from(tile.top) + i64::from(tile.bottom) - center_y) * sign;
            if dy < height {
                return None;
            }
            let row_error = ((dy - stride).abs() + height / 2) / height;
            let column_error = (i64::from(tile.left) + i64::from(tile.right) - center_x).abs();
            Some((row_error, column_error, (dy - stride).abs(), index))
        })
        .min()
        .map(|(_, _, _, index)| index)
}

fn page_row(selected: usize, rows_per_page: usize, count: usize, down: bool) -> usize {
    let step = rows_per_page.saturating_sub(1).max(1);
    if down {
        selected.saturating_add(step).min(count.saturating_sub(1))
    } else {
        selected.saturating_sub(step)
    }
}

// The native control returns sorted, unique visible indices. Prefetch only
// nearby rows; enqueue what the person can see before anything off-screen.
fn icon_priority(visible: &[usize], count: usize) -> Vec<usize> {
    let Some((&first, &last)) = visible.first().zip(visible.last()) else {
        return Vec::new();
    };
    let after = last.saturating_add(1).min(count);
    visible
        .iter()
        .copied()
        .chain(after..after.saturating_add(12).min(count))
        .chain((first.saturating_sub(8)..first).rev())
        .collect()
}

fn report_width(width: i32, scrollbar: i32, dpi: u32) -> i32 {
    (width - scrollbar - result_px(4, dpi)).max(1)
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct GroupedSize {
    columns: i32,
    width: i32,
    height: i32,
}

fn grouped_size(width: i32, scrollbar: i32, dpi: u32) -> GroupedSize {
    let available = report_width(width, scrollbar, dpi);
    let columns = (available / result_px(100, dpi)).clamp(1, 6);
    GroupedSize {
        columns,
        width: (available / columns - result_px(2, dpi)).max(1),
        height: result_px(92, dpi),
    }
}

fn result_px(dip: i32, dpi: u32) -> i32 {
    dip * dpi.max(96) as i32 / 96
}

#[cfg(windows)]
mod native {
    use super::{
        grouped_size, icon_priority, page_row, page_tile, report_width, result_px, tile_neighbor,
        GroupedSize, ResultLayout, TileDirection, TileRect,
    };
    use crate::{
        launcher_theme,
        native::wide,
        search::{title_hits, title_markable},
    };
    use std::{
        cell::{Cell, RefCell},
        ops::Range,
        ptr::{null, null_mut},
    };
    use windows_sys::Win32::{
        Foundation::{HWND, LPARAM, LRESULT, POINT, RECT, SIZE},
        Graphics::Gdi::*,
        UI::{
            Controls::*,
            HiDpi::{GetDpiForWindow, GetSystemMetricsForDpi},
            WindowsAndMessaging::*,
        },
    };

    struct MarkedTitle {
        text: Vec<u16>,
        spans: Vec<Range<usize>>,
        // Width, font and DPI are enough for the single-line LTR geometry.
        line: RefCell<Option<((i32, usize, u32), Option<MarkedLine>)>>,
    }

    struct MarkedLine {
        text: Vec<u16>,
        width: i32,
        height: i32,
        marks: Vec<(i32, i32)>,
    }

    struct TitleProjections {
        full: Option<MarkedTitle>,
        compact: Option<MarkedTitle>,
    }

    impl TitleProjections {
        fn same_as(&self, other: &Self) -> bool {
            fn same(a: &Option<MarkedTitle>, b: &Option<MarkedTitle>) -> bool {
                a.as_ref().map(|m| (&m.text, &m.spans)) == b.as_ref().map(|m| (&m.text, &m.spans))
            }
            same(&self.full, &other.full) && same(&self.compact, &other.compact)
        }
    }

    #[derive(Clone, Copy)]
    struct TitlePaintProbe {
        owner: HWND,
        row: Option<usize>,
        spans: usize,
        full_title: bool,
        used_compact: Option<bool>,
        icon_color: Option<u32>,
        icon: bool,
        // ImageList_Draw success, DC clip membership, and observed COLORREF.
        icon_sample: Option<(bool, bool, u32)>,
    }

    thread_local! {
        static TITLE_MARKS: RefCell<Option<(HWND, Vec<TitleProjections>)>> = const { RefCell::new(None) };
        static MARK_SMOKE: Cell<Option<TitlePaintProbe>> = const { Cell::new(None) };
        static CAPTION_SMOKE: RefCell<Option<(Vec<u16>, bool)>> = const { RefCell::new(None) };
    }

    impl MarkedTitle {
        fn new(label: &str, title: &str, query: &str, compact: bool) -> Option<Self> {
            let prefix = label.strip_suffix(title)?;
            if !title_markable(label) {
                return None;
            }
            let mut spans = title_hits(title, query);
            if spans.len() > 12 {
                if !compact {
                    return None;
                }
                spans.clear();
            }
            if spans.is_empty() && !compact {
                return None;
            }
            let offset = prefix.encode_utf16().count();
            for span in &mut spans {
                span.start += offset;
                span.end += offset;
            }
            Some(Self {
                text: label.encode_utf16().collect(),
                spans,
                line: RefCell::new(None),
            })
        }

        unsafe fn measure(&self, dc: HDC, available: i32) -> Option<MarkedLine> {
            if available <= 0 {
                return None;
            }
            let mut advances = [0; 768];
            let mut fit = 0;
            let mut extent = SIZE::default();
            if GetTextExtentExPointW(
                dc,
                self.text.as_ptr(),
                self.text.len() as i32,
                available,
                &mut fit,
                advances.as_mut_ptr(),
                &mut extent,
            ) == 0
            {
                return None;
            }
            let mut prefix = self.text.len();
            let mut dots = 0;
            if extent.cx > available {
                let mut ellipsis = SIZE::default();
                if GetTextExtentPoint32W(dc, [b'.' as u16; 3].as_ptr(), 3, &mut ellipsis) == 0
                    || ellipsis.cx > available
                {
                    return None;
                }
                dots = ellipsis.cx;
                prefix = advances[..(fit as usize).min(prefix)]
                    .partition_point(|&x| x <= available - dots);
                if self
                    .text
                    .get(prefix)
                    .is_some_and(|u| (0xdc00..=0xdfff).contains(u))
                {
                    prefix = prefix.saturating_sub(1);
                }
            }
            let x = |end: usize| end.checked_sub(1).map_or(0, |i| advances[i]);
            let mut display = self.text[..prefix].to_vec();
            if dots != 0 {
                display.extend([b'.' as u16; 3]);
            }
            let marks = self
                .spans
                .iter()
                .filter_map(|span| {
                    let end = span.end.min(prefix);
                    (span.start < end).then(|| (x(span.start), x(end)))
                })
                .collect();
            Some(MarkedLine {
                text: display,
                width: x(prefix) + dots,
                height: extent.cy,
                marks,
            })
        }

        unsafe fn draw(
            &self,
            hwnd: HWND,
            row: usize,
            dc: HDC,
            rect: RECT,
            dpi: u32,
            font: usize,
            centered: bool,
            accent: Option<u32>,
            compact: bool,
        ) -> bool {
            let width = rect.right - rect.left;
            let key = (width, font, dpi);
            let mut cache = self.line.borrow_mut();
            if cache.as_ref().is_none_or(|(old, _)| *old != key) {
                *cache = Some((key, self.measure(dc, width)));
            }
            let Some((_, Some(line))) = cache.as_ref() else {
                return false;
            };
            // Draw the entire run at once so selecting match spans cannot
            // change text shaping, kerning, or the accessible item name.
            let left = rect.left
                + if centered {
                    (width - line.width).max(0) / 2
                } else {
                    0
                };
            let mut text_rect = RECT { left, ..rect };
            let text_drawn = DrawTextW(
                dc,
                line.text.as_ptr(),
                line.text.len() as i32,
                &mut text_rect,
                DT_LEFT | DT_VCENTER | DT_SINGLELINE | DT_NOPREFIX,
            ) > 0;
            let y = (rect.top + (rect.bottom - rect.top + line.height) / 2).min(rect.bottom - 1);
            let probe = MARK_SMOKE.with(Cell::get).filter(|probe| {
                probe.owner == hwnd && probe.row.is_none_or(|target| target == row)
            });
            let mut count = 0;
            if let Some(accent) = accent {
                for &(from, to) in &line.marks {
                    let mark = RECT {
                        left: left + from,
                        right: (left + to).min(rect.right),
                        top: y - 1,
                        bottom: y + 1,
                    };
                    if y > rect.top && mark.left < mark.right {
                        launcher_theme::fill(dc, &mark, accent);
                        if probe.is_some()
                            && GetPixel(dc, mark.left + (mark.right - mark.left) / 2, y) == accent
                        {
                            count += 1;
                        }
                    }
                }
            }
            if let Some(mut probe) = probe {
                let full =
                    text_drawn && line.text == self.text && line.height <= rect.bottom - rect.top;
                probe.spans = probe.spans.max(count);
                probe.full_title |= full;
                if text_drawn {
                    probe.used_compact = Some(compact);
                }
                MARK_SMOKE.with(|state| state.set(Some(probe)));
                if full {
                    CAPTION_SMOKE.with(|state| {
                        if let Some((expected, seen)) = state.borrow_mut().as_mut() {
                            *seen |= expected.as_slice() == line.text.as_slice();
                        }
                    });
                }
            }
            true
        }
    }

    // Only the hosted paint fixture uses this; Win32 can round each channel
    // by one step when scaling our 32px opaque ICO into the 36px tile atlas.
    fn smoke_icon_color_matches(actual: u32, expected: u32, tolerance: u32) -> bool {
        (actual | expected) & 0xff00_0000 == 0
            && [0, 8, 16].into_iter().all(|shift| {
                ((actual >> shift) & 0xff).abs_diff((expected >> shift) & 0xff) <= tolerance
            })
    }

    #[test]
    fn smoke_icon_color_tolerates_only_independent_one_step_rounding() {
        const FIXTURE: u32 = 0x0060_a0ff;
        assert!(smoke_icon_color_matches(FIXTURE, FIXTURE, 0));
        assert!(smoke_icon_color_matches(0x0060_9ffe, FIXTURE, 1));
        assert!(!smoke_icon_color_matches(0x0060_9ffe, FIXTURE, 0));
        assert!(!smoke_icon_color_matches(0x0060_a1fd, FIXTURE, 1));
        assert!(!smoke_icon_color_matches(0x0062_a0ff, FIXTURE, 1));
        assert!(!smoke_icon_color_matches(0x0060_9eff, FIXTURE, 1));
        assert!(!smoke_icon_color_matches(u32::MAX, 0x00ff_ffff, 1));
    }

    #[derive(Clone, Copy)]
    struct IconSlot {
        index: i32,
        handle: usize,
    }

    pub struct Results {
        h: HWND,
        images: HIMAGELIST,
        mode: Cell<ResultLayout>,
        dpi: u32,
        icon_side: i32,
        tile_size: Option<GroupedSize>,
        count: usize,
        home_pinned_start: Option<usize>,
        placeholder: i32,
        copied_icons: Vec<Cell<Option<IconSlot>>>,
    }

    fn send(h: HWND, msg: u32, w: usize, l: isize) -> isize {
        unsafe { SendMessageW(h, msg, w, l) }
    }

    impl Results {
        pub unsafe fn new(parent: HWND, id: u16) -> Self {
            let h = CreateWindowExW(
                0,
                wide("SysListView32").as_ptr(),
                wide("应用和操作搜索结果").as_ptr(),
                WS_CHILD
                    | WS_TABSTOP
                    | (LVS_REPORT
                        | LVS_SINGLESEL
                        | LVS_SHOWSELALWAYS
                        | LVS_NOCOLUMNHEADER
                        | LVS_SHAREIMAGELISTS) as u32,
                0,
                0,
                1,
                1,
                parent,
                id as usize as HMENU,
                GetWindowLongPtrW(parent, GWLP_HINSTANCE) as _,
                null(),
            );
            if !h.is_null() {
                send(
                    h,
                    LVM_SETEXTENDEDLISTVIEWSTYLE,
                    0,
                    (LVS_EX_DOUBLEBUFFER | LVS_EX_FULLROWSELECT | LVS_EX_INFOTIP) as isize,
                );
                let mut column: LVCOLUMNW = std::mem::zeroed();
                column.mask = LVCF_WIDTH;
                column.cx = 120;
                send(h, LVM_INSERTCOLUMNW, 0, &column as *const _ as isize);
            }
            Self {
                h,
                images: 0,
                mode: Cell::new(ResultLayout::List),
                dpi: 0,
                icon_side: 0,
                tile_size: None,
                count: 0,
                home_pinned_start: None,
                placeholder: I_IMAGENONE,
                copied_icons: Vec::new(),
            }
        }

        pub fn hwnd(&self) -> HWND {
            self.h
        }

        pub fn set_home_pinned_start(&mut self, start: Option<usize>) -> bool {
            let changed = self.home_pinned_start != start;
            self.home_pinned_start = start;
            changed
        }

        pub fn mode(&self) -> ResultLayout {
            self.mode.get()
        }

        pub fn layout(&mut self, width: i32, mode: ResultLayout) -> bool {
            let dpi = unsafe { GetDpiForWindow(self.h).max(96) };
            let px = |n: i32| result_px(n, dpi);
            let mode_changed = self.mode.get() != mode;
            let side = px(if mode == ResultLayout::List { 38 } else { 36 });
            if dpi != self.dpi || side != self.icon_side {
                let images = unsafe { ImageList_Create(side, side, ILC_COLOR32 | ILC_MASK, 0, 16) };
                if images != 0 {
                    send(
                        self.h,
                        LVM_SETIMAGELIST,
                        LVSIL_SMALL as usize,
                        images as isize,
                    );
                    send(
                        self.h,
                        LVM_SETIMAGELIST,
                        LVSIL_NORMAL as usize,
                        images as isize,
                    );
                    if self.images != 0 {
                        unsafe {
                            ImageList_Destroy(self.images);
                        }
                    }
                    self.images = images;
                    self.dpi = dpi;
                    self.icon_side = side;
                    self.placeholder = self.make_placeholder();
                    for (index, copied) in self.copied_icons.iter().enumerate() {
                        copied.set(None);
                        self.set_row_image(index, self.placeholder);
                    }
                }
            }
            if mode_changed {
                self.mode.set(mode);
                let view = if mode == ResultLayout::List {
                    LV_VIEW_DETAILS
                } else {
                    LV_VIEW_TILE
                };
                let installed = send(self.h, LVM_SETVIEW, view as usize, 0);
                if installed != 1 && mode == ResultLayout::Grouped {
                    // Old Common Controls: use its stable icon layout instead of making results disappear.
                    unsafe {
                        let s = GetWindowLongW(self.h, GWL_STYLE);
                        SetWindowLongW(
                            self.h,
                            GWL_STYLE,
                            (s & !(LVS_TYPEMASK as i32)) | LVS_ICON as i32,
                        );
                    }
                    // Spacing is configured below for both native grouped views.
                } else if installed != 1 && mode == ResultLayout::List {
                    unsafe {
                        let s = GetWindowLongW(self.h, GWL_STYLE);
                        SetWindowLongW(
                            self.h,
                            GWL_STYLE,
                            (s & !(LVS_TYPEMASK as i32)) | LVS_REPORT as i32,
                        );
                    }
                }
            }
            let scrollbar = unsafe { GetSystemMetricsForDpi(SM_CXVSCROLL, dpi) }.max(0);
            let mut rebuild_rows = mode_changed;
            if mode == ResultLayout::Grouped {
                let size = grouped_size(width, scrollbar, dpi);
                if mode_changed || self.tile_size != Some(size) {
                    rebuild_rows |= self
                        .tile_size
                        .is_some_and(|old| old.columns != size.columns);
                    let GroupedSize { width, height, .. } = size;
                    let tile = LVTILEVIEWINFO {
                        cbSize: std::mem::size_of::<LVTILEVIEWINFO>() as u32,
                        dwMask: LVTVIM_TILESIZE,
                        dwFlags: LVTVIF_FIXEDSIZE,
                        sizeTile: SIZE {
                            cx: width,
                            cy: height,
                        },
                        ..unsafe { std::mem::zeroed() }
                    };
                    send(self.h, LVM_SETTILEVIEWINFO, 0, &tile as *const _ as isize);
                    if self.native_view() != LV_VIEW_TILE as isize {
                        let spacing = (height.min(u16::MAX as i32) as u32) << 16
                            | width.min(u16::MAX as i32) as u32;
                        send(self.h, LVM_SETICONSPACING, 0, spacing as isize);
                    }
                    self.tile_size = Some(size);
                }
            } else {
                // Keep the column inside the client area when the vertical thumb appears.
                let width = report_width(width, scrollbar, dpi) as isize;
                if send(self.h, LVM_GETCOLUMNWIDTH, 0, 0) != width {
                    send(self.h, LVM_SETCOLUMNWIDTH, 0, width);
                }
            }
            rebuild_rows
        }

        pub fn colors(&self) {
            use windows_sys::Win32::Graphics::Gdi::{GetSysColor, COLOR_WINDOW, COLOR_WINDOWTEXT};
            let (bg, fg) = launcher_theme::palette()
                .map(|p| (p.background, p.text))
                .unwrap_or_else(|| unsafe {
                    (GetSysColor(COLOR_WINDOW), GetSysColor(COLOR_WINDOWTEXT))
                });
            send(self.h, LVM_SETBKCOLOR, 0, bg as isize);
            send(self.h, LVM_SETTEXTBKCOLOR, 0, bg as isize);
            send(self.h, LVM_SETTEXTCOLOR, 0, fg as isize);
            unsafe {
                windows_sys::Win32::Graphics::Gdi::InvalidateRect(self.h, null(), 1);
            }
        }

        fn make_placeholder(&self) -> i32 {
            if self.images == 0 {
                return I_IMAGENONE;
            }
            unsafe {
                let generic = LoadIconW(null_mut(), IDI_APPLICATION);
                if !generic.is_null() {
                    let slot = ImageList_ReplaceIcon(self.images, -1, generic);
                    if slot >= 0 {
                        return slot;
                    }
                }
            }
            I_IMAGENONE
        }

        fn set_row_image(&self, index: usize, image: i32) -> bool {
            let item = LVITEMW {
                mask: LVIF_IMAGE,
                iItem: index as i32,
                iImage: image,
                ..unsafe { std::mem::zeroed() }
            };
            send(self.h, LVM_SETITEMW, 0, &item as *const _ as isize) != 0
        }

        pub fn update_title_marks<'a>(
            &self,
            titles: impl IntoIterator<Item = (&'a str, &'a str, Option<bool>)>,
            query: &str,
        ) {
            let has_query = !query.trim().is_empty();
            let mut next: Vec<_> = titles
                .into_iter()
                .map(|(label, title, compact)| {
                    let full = has_query
                        .then(|| MarkedTitle::new(label, title, query, false))
                        .flatten();
                    // Broad matches may have no marks; the compact caption still
                    // keeps the actual action name ahead of any ellipsis.
                    let compact = compact.and_then(|pinned| {
                        if pinned {
                            MarkedTitle::new(&format!("★  {title}"), title, query, true)
                        } else {
                            MarkedTitle::new(title, title, query, true)
                        }
                    });
                    TitleProjections { full, compact }
                })
                .collect();
            if next.len() != self.count
                || next.iter().all(|p| p.full.is_none() && p.compact.is_none())
            {
                next.clear();
            }
            let changed = TITLE_MARKS.with(|state| {
                let mut state = state.borrow_mut();
                if next.is_empty() {
                    if state.as_ref().is_some_and(|(owner, _)| *owner == self.h) {
                        *state = None;
                        return true;
                    }
                    return false;
                }
                if state.as_ref().is_some_and(|(owner, old)| {
                    *owner == self.h
                        && old.len() == next.len()
                        && old.iter().zip(&next).all(|(x, y)| x.same_as(y))
                }) {
                    return false;
                }
                *state = Some((self.h, next));
                true
            });
            if changed {
                unsafe {
                    InvalidateRect(self.h, null(), 0);
                }
            }
        }

        pub fn clear_title_marks(&self) {
            self.update_title_marks(std::iter::empty(), "");
        }

        pub fn smoke_painted_marks(&self) -> usize {
            self.smoke_painted_title(None, None).0
        }

        fn smoke_title_probe(
            &self,
            row: Option<usize>,
            icon_color: Option<u32>,
        ) -> Option<TitlePaintProbe> {
            MARK_SMOKE.with(|probe| {
                probe.set(Some(TitlePaintProbe {
                    owner: self.h,
                    row,
                    spans: 0,
                    full_title: false,
                    used_compact: None,
                    icon_color,
                    icon: false,
                    icon_sample: None,
                }))
            });
            // Inspect the live native paint DC, independently of screen presentation.
            unsafe {
                RedrawWindow(self.h, null(), null_mut(), RDW_INVALIDATE | RDW_UPDATENOW);
            }
            MARK_SMOKE.with(Cell::take)
        }

        pub fn smoke_painted_title(
            &self,
            row: Option<usize>,
            icon_color: Option<u32>,
        ) -> (usize, bool, bool) {
            self.smoke_title_probe(row, icon_color)
                .map_or((0, false, false), |sample| {
                    (sample.spans, sample.full_title, sample.icon)
                })
        }

        pub fn smoke_painted_caption(&self, row: usize, expected: &str) -> (bool, usize) {
            CAPTION_SMOKE.with(|state| {
                *state.borrow_mut() = Some((expected.encode_utf16().collect(), false))
            });
            let spans = self
                .smoke_title_probe(Some(row), None)
                .map_or(0, |probe| probe.spans);
            let seen =
                CAPTION_SMOKE.with(|state| state.borrow_mut().take().is_some_and(|(_, seen)| seen));
            (seen, spans)
        }

        pub fn smoke_compact_caption_used(&self, row: usize) -> Option<bool> {
            self.smoke_title_probe(Some(row), None)
                .and_then(|probe| probe.used_compact)
        }

        pub fn smoke_icon_diagnostics(
            &self,
            row: usize,
            color: u32,
            cached: Option<HICON>,
        ) -> (bool, String) {
            let native = self.native_view();
            let grouped = native == LV_VIEW_TILE as isize;
            let kind = if grouped { LVSIL_NORMAL } else { LVSIL_SMALL };
            let installed = send(self.h, LVM_GETIMAGELIST, kind as usize, 0) as HIMAGELIST;
            let atlas = unsafe {
                let (mut w, mut h) = (0, 0);
                (installed != 0 && ImageList_GetIconSize(installed, &mut w, &mut h) != 0)
                    .then(|| (w, h, ImageList_GetImageCount(installed)))
            };
            let attached = installed != 0 && installed == self.images;
            let image = item_image(self.h, row, None);
            let bound = cached
                .zip(self.copied_icons.get(row).and_then(Cell::get))
                .is_some_and(|(handle, slot)| {
                    slot.handle == handle as usize && image == Some(slot.index)
                });
            let visible = self.visible_bounds(row).is_some();
            let (spans, title, draw) = self
                .smoke_title_probe(Some(row), Some(color))
                .map_or((0, false, None), |sample| {
                    (sample.spans, sample.full_title, sample.icon_sample)
                });
            let non_placeholder = atlas.is_some_and(|(w, h, count)| {
                w > 0
                    && h > 0
                    && image.is_some_and(|index| index != self.placeholder && index < count)
            });
            let pixel = draw.is_some_and(|(drawn, in_clip, actual)| {
                drawn
                    && in_clip
                    && smoke_icon_color_matches(actual, color, if grouped { 1 } else { 0 })
            });
            let pass = visible && attached && non_placeholder && bound && pixel;
            (pass, format!(
                "native={native} visible={visible} image={image:?} non_placeholder={non_placeholder} bound={bound} attached={attached} atlas={atlas:?} spans={spans} title={title} pixel={pixel} draw_clip_color={draw:?}"
            ))
        }

        pub fn reset<'a>(
            &mut self,
            labels: impl IntoIterator<Item = &'a str>,
            selected: Option<usize>,
        ) {
            self.clear_title_marks();
            self.reset_with_reveal(labels, selected, true);
        }

        pub fn reset_with_reveal<'a>(
            &mut self,
            labels: impl IntoIterator<Item = &'a str>,
            selected: Option<usize>,
            reveal: bool,
        ) {
            let visible = unsafe { IsWindowVisible(self.h) != 0 };
            if visible {
                send(self.h, WM_SETREDRAW, 0, 0);
            }
            send(self.h, LVM_DELETEALLITEMS, 0, 0);
            send(self.h, LVM_ENABLEGROUPVIEW, 0, 0);
            send(self.h, LVM_REMOVEALLGROUPS, 0, 0);
            let groups = self.home_pinned_start.filter(|&split| {
                let insert = |id, title| {
                    let mut caption = wide(title);
                    let mut group: LVGROUP = unsafe { std::mem::zeroed() };
                    group.cbSize = std::mem::size_of::<LVGROUP>() as u32;
                    group.mask = LVGF_GROUPID | LVGF_HEADER;
                    group.iGroupId = id;
                    group.pszHeader = caption.as_mut_ptr();
                    send(
                        self.h,
                        LVM_INSERTGROUP,
                        usize::MAX,
                        &group as *const _ as isize,
                    ) >= 0
                };
                (split == 0 || insert(1, "最近使用"))
                    && insert(2, "已固定")
                    && send(self.h, LVM_ENABLEGROUPVIEW, 1, 0) >= 0
            });
            if self.images != 0 {
                // Reuse the existing shared placeholder on a cold-to-cold
                // search. Otherwise discard only the prior result image set.
                if self.placeholder != 0 || unsafe { ImageList_GetImageCount(self.images) } != 1 {
                    unsafe {
                        ImageList_Remove(self.images, -1);
                    }
                    self.placeholder = self.make_placeholder();
                }
            }
            self.count = 0;
            self.copied_icons.clear();
            for title in labels {
                let mut text = wide(title);
                let mut row: LVITEMW = unsafe { std::mem::zeroed() };
                row.mask = LVIF_TEXT | LVIF_IMAGE;
                row.iItem = self.count as i32;
                if let Some(split) = groups {
                    row.mask |= LVIF_GROUPID;
                    row.iGroupId = if self.count < split { 1 } else { 2 };
                }
                row.pszText = text.as_mut_ptr();
                row.iImage = self.placeholder;
                if send(self.h, LVM_INSERTITEMW, 0, &row as *const _ as isize) >= 0 {
                    self.count += 1;
                    self.copied_icons.push(Cell::new(None));
                }
            }
            // Reflow reinserts the same rows. If native insertion was partial,
            // discard row-indexed paint data instead of using another title's spans.
            let lost_rows = TITLE_MARKS.with(|state| {
                state
                    .borrow()
                    .as_ref()
                    .is_some_and(|(owner, titles)| *owner == self.h && titles.len() != self.count)
            });
            if lost_rows {
                self.clear_title_marks();
            }
            if let Some(index) = selected.filter(|&index| index < self.count) {
                self.select(index, reveal);
            } else {
                self.clear_selection();
            }
            if visible {
                send(self.h, WM_SETREDRAW, 1, 0);
            }
            unsafe {
                windows_sys::Win32::Graphics::Gdi::InvalidateRect(self.h, null(), 1);
            }
        }

        // The caller supplies row order. Only consecutive changed rows share a
        // redraw request. Gaps are excluded from the requested ranges.
        pub fn update_icons(&self, icons: impl IntoIterator<Item = (usize, HICON)>) -> bool {
            let mut range = None;
            for (row, icon) in icons {
                if !self.copy_icon(row, icon) {
                    continue;
                }
                if let Some((first, last)) = range {
                    if row == last + 1 {
                        range = Some((first, row));
                        continue;
                    }
                    send(self.h, LVM_REDRAWITEMS, first, last as isize);
                }
                range = Some((row, row));
            }
            if let Some((first, last)) = range {
                send(self.h, LVM_REDRAWITEMS, first, last as isize);
            }
            range.is_some()
        }

        fn copy_icon(&self, i: usize, icon: HICON) -> bool {
            if i >= self.count || icon.is_null() || self.images == 0 {
                return false;
            }
            let copied = &self.copied_icons[i];
            let old = copied.get();
            if old.is_some_and(|slot| slot.handle == icon as usize) {
                return false;
            }
            let index = unsafe {
                ImageList_ReplaceIcon(self.images, old.map_or(-1, |slot| slot.index), icon)
            };
            if index < 0 {
                return false;
            }
            if old.is_none() && !self.set_row_image(i, index) {
                // This was just appended; removing it leaves other indices intact.
                unsafe {
                    ImageList_Remove(self.images, index);
                }
                return false;
            }
            copied.set(Some(IconSlot {
                index,
                handle: icon as usize,
            }));
            true
        }

        pub fn exercise_icon_recopy(&mut self) -> bool {
            let icon = unsafe { LoadIconW(null_mut(), IDI_INFORMATION) };
            let other_icon = unsafe { LoadIconW(null_mut(), IDI_WARNING) };
            let native_image = |app: &Self, index| {
                let mut i = LVITEMW {
                    mask: LVIF_IMAGE,
                    iItem: index,
                    ..unsafe { std::mem::zeroed() }
                };
                (send(app.h, LVM_GETITEMW, 0, &mut i as *mut _ as isize) != 0).then_some(i.iImage)
            };
            let count = |app: &Self| unsafe { ImageList_GetImageCount(app.images) };
            self.reset(["Visual Studio Code"; 80], Some(0));
            let shared = count(self) == 1 && (0..80).all(|i| native_image(self, i) == Some(0));
            let first = self.update_icons([(0, icon)])
                && count(self) == 2
                && native_image(self, 0) == Some(1)
                && native_image(self, 1) == Some(0);
            let dedup = !self.update_icons([(0, icon)]);
            let replacement = self.update_icons([(0, other_icon)])
                && count(self) == 2
                && native_image(self, 0) == Some(1)
                && self.selected() == 0;
            self.reset(["Visual Studio Code"], Some(0));
            let reset = count(self) == 1
                && native_image(self, 0) == Some(0)
                && self.update_icons([(0, other_icon)])
                && count(self) == 2;
            // Force the same rebuild used on DPI change without changing
            // the runner's monitor settings.
            let mut client: RECT = unsafe { std::mem::zeroed() };
            unsafe {
                GetClientRect(self.h, &mut client);
            }
            self.dpi = 0;
            self.layout(client.right, self.mode.get());
            let dpi_reset = count(self) == 1
                && native_image(self, 0) == Some(0)
                && self.selected() == 0
                && self.update_icons([(0, other_icon)])
                && native_image(self, 0) == Some(1);
            shared && first && dedup && replacement && reset && dpi_reset
        }

        pub fn exercise_icon_redraw_batch(&mut self) -> bool {
            use std::cell::RefCell;
            use windows_sys::Win32::{
                Foundation::WPARAM,
                UI::Shell::{DefSubclassProc, RemoveWindowSubclass, SetWindowSubclass},
            };

            thread_local! {
                static REDRAW_RANGES: RefCell<Vec<(usize, isize)>> = const { RefCell::new(Vec::new()) };
            }
            unsafe extern "system" fn observe(
                h: HWND,
                message: u32,
                w: WPARAM,
                l: LPARAM,
                _: usize,
                _: usize,
            ) -> LRESULT {
                if message == LVM_REDRAWITEMS {
                    REDRAW_RANGES.with(|ranges| ranges.borrow_mut().push((w, l)));
                }
                DefSubclassProc(h, message, w, l)
            }
            let take_ranges =
                || REDRAW_RANGES.with(|ranges| std::mem::take(&mut *ranges.borrow_mut()));
            let mut client: RECT = unsafe { std::mem::zeroed() };
            let (one, two) = unsafe {
                (
                    LoadIconW(null_mut(), IDI_INFORMATION),
                    LoadIconW(null_mut(), IDI_WARNING),
                )
            };
            if one.is_null()
                || two.is_null()
                || unsafe { GetClientRect(self.h, &mut client) } == 0
                || unsafe { SetWindowSubclass(self.h, Some(observe), 15, 0) } == 0
            {
                return false;
            }
            let mode = self.mode();
            let mut passed = true;
            for layout in [ResultLayout::List, ResultLayout::Grouped] {
                self.layout(client.right, layout);
                self.reset(["Icon fixture"; 80], Some(0));
                take_ranges();
                let initial = [(0, one), (1, two), (2, one), (4, two), (78, one), (79, two)];
                let inserted = self.update_icons(initial);
                let inserted_ranges = take_ranges();
                let changed = [(0, one), (1, one), (2, two), (4, two), (78, one), (79, two)];
                let replaced = self.update_icons(changed);
                let replaced_ranges = take_ranges();
                let unchanged = !self.update_icons(changed) && take_ranges().is_empty();
                let installed = changed.iter().enumerate().all(|(slot, &(row, icon))| {
                    let mut item = LVITEMW {
                        mask: LVIF_IMAGE,
                        iItem: row as i32,
                        ..unsafe { std::mem::zeroed() }
                    };
                    send(self.h, LVM_GETITEMW, 0, &mut item as *mut _ as isize) != 0
                        && item.iImage == slot as i32 + 1
                        && self.copied_icons[row]
                            .get()
                            .is_some_and(|s| s.handle == icon as usize)
                });
                passed &= inserted
                    && inserted_ranges == [(0, 2), (4, 4), (78, 79)]
                    && replaced
                    && replaced_ranges == [(1, 2)]
                    && unchanged
                    && installed
                    && self.selected() == 0
                    && unsafe { ImageList_GetImageCount(self.images) } == 7;
                if layout == ResultLayout::Grouped {
                    let matches = |row, selected, image| {
                        let Some(item) = item_attributes(self.h, row, LVIF_STATE | LVIF_IMAGE)
                        else {
                            return false;
                        };
                        // With and without the combined result, use the same native row.
                        let agrees = [Some(&item), None].into_iter().all(|appearance| {
                            item_selected(self.h, row, appearance) == selected
                                && item_image(self.h, row, appearance) == Some(image)
                        });
                        agrees
                    };
                    passed &= matches(0, true, 1)
                        && matches(1, false, 2)
                        && matches(3, false, self.placeholder)
                        && item_attributes(self.h, self.count, LVIF_STATE | LVIF_IMAGE).is_none();
                    self.select(1, false);
                    passed &= matches(0, false, 1) && matches(1, true, 2);
                    self.select(0, false);
                }
            }
            unsafe {
                RemoveWindowSubclass(self.h, Some(observe), 15);
            }
            take_ranges();
            self.layout(client.right, mode);
            passed
        }

        pub fn selected(&self) -> isize {
            send(self.h, LVM_GETNEXTITEM, usize::MAX, LVNI_SELECTED as isize)
        }

        pub fn clear_selection(&self) {
            let row = LVITEMW {
                stateMask: LVIS_SELECTED | LVIS_FOCUSED,
                ..unsafe { std::mem::zeroed() }
            };
            send(
                self.h,
                LVM_SETITEMSTATE,
                usize::MAX,
                &row as *const _ as isize,
            );
        }

        pub fn select(&self, index: usize, ensure: bool) {
            self.clear_selection();
            let row = LVITEMW {
                stateMask: LVIS_SELECTED | LVIS_FOCUSED,
                state: LVIS_SELECTED | LVIS_FOCUSED,
                ..unsafe { std::mem::zeroed() }
            };
            send(self.h, LVM_SETITEMSTATE, index, &row as *const _ as isize);
            if ensure {
                send(self.h, LVM_ENSUREVISIBLE, index, 0);
            }
        }

        pub fn move_tile(&self, direction: TileDirection) -> bool {
            if self.mode.get() != ResultLayout::Grouped || self.count == 0 {
                return false;
            }
            let selected = self.selected();
            if selected < 0 {
                self.select(0, true);
                return true;
            }
            let bounds = |i| {
                self.bounds(i).map(|r| TileRect {
                    left: r.left,
                    top: r.top,
                    right: r.right,
                    bottom: r.bottom,
                })
            };
            let selected = selected as usize;
            let Some(from) = bounds(selected) else {
                return false;
            };
            let target = tile_neighbor(
                from,
                direction,
                (0..self.count).filter_map(|i| bounds(i).map(|r| (i, r))),
            );
            if let Some(index) = target {
                self.select(index, true);
                true
            } else {
                false
            }
        }

        pub fn move_page(&self, down: bool) -> bool {
            if self.count == 0 {
                return false;
            }
            let current = self.selected();
            if current < 0 {
                self.select(0, true);
                return true;
            }
            let current = current as usize;
            let next = if self.mode.get() == ResultLayout::List {
                let page = send(self.h, LVM_GETCOUNTPERPAGE, 0, 0).max(1) as usize;
                Some(page_row(current, page, self.count, down))
            } else {
                let bounds = |i| {
                    self.bounds(i).map(|r| TileRect {
                        left: r.left,
                        top: r.top,
                        right: r.right,
                        bottom: r.bottom,
                    })
                };
                let Some(from) = bounds(current) else {
                    return false;
                };
                let mut client: RECT = unsafe { std::mem::zeroed() };
                if unsafe { GetClientRect(self.h, &mut client) } == 0 {
                    return false;
                }
                page_tile(
                    from,
                    client.bottom,
                    down,
                    (0..self.count).filter_map(|i| bounds(i).map(|r| (i, r))),
                )
            };
            if let Some(next) = next.filter(|&i| i != current) {
                self.select(next, true);
                true
            } else {
                false
            }
        }

        pub fn bounds(&self, i: usize) -> Option<RECT> {
            item_bounds(self.h, i)
        }

        /// The bottom of a short, unscrolled set of native rows or tiles.
        /// Avoid per-item geometry work when the list is expected to scroll.
        pub fn short_content_bottom(&self) -> Option<i32> {
            if !(1..=8).contains(&self.count) || self.first_visible() != 0 {
                return None;
            }
            (0..self.count).try_fold(0, |bottom, i| {
                let r = self.bounds(i)?;
                (r.top >= 0 && r.bottom > r.top).then_some(bottom.max(r.bottom))
            })
        }

        pub fn hit(&self, p: POINT) -> Option<usize> {
            hit_item(self.h, p)
        }

        pub fn icon_rows(&self) -> Vec<usize> {
            if self.count == 0 {
                return Vec::new();
            }
            let visible: Vec<_> = if self.mode.get() == ResultLayout::List {
                let top = self.top().max(0) as usize;
                let page = send(self.h, LVM_GETCOUNTPERPAGE, 0, 0).max(1) as usize;
                (top.min(self.count)..top.saturating_add(page + 1).min(self.count)).collect()
            } else {
                let mut client: RECT = unsafe { std::mem::zeroed() };
                unsafe {
                    GetClientRect(self.h, &mut client);
                }
                // A native fallback icon view need not use row-major ordering.
                // Bound the scan to the current result set; include partial tiles.
                (0..self.count)
                    .filter(|&i| {
                        self.bounds(i).is_some_and(|r| {
                            r.bottom > 0
                                && r.top < client.bottom
                                && r.right > 0
                                && r.left < client.right
                        })
                    })
                    .collect()
            };
            icon_priority(&visible, self.count)
        }

        pub fn first_visible(&self) -> usize {
            if self.mode.get() == ResultLayout::List {
                return self.top().max(0) as usize;
            }
            let mut client = RECT {
                left: 0,
                top: 0,
                right: 0,
                bottom: 0,
            };
            unsafe {
                GetClientRect(self.h, &mut client);
            }
            (0..self.count)
                .find(|i| {
                    self.bounds(*i).is_some_and(|r| {
                        r.bottom > 0
                            && r.top < client.bottom
                            && r.right > 0
                            && r.left < client.right
                    })
                })
                .unwrap_or(0)
        }

        pub fn visible_bounds(&self, i: usize) -> Option<RECT> {
            let r = self.bounds(i)?;
            let mut client: RECT = unsafe { std::mem::zeroed() };
            let valid = unsafe { GetClientRect(self.h, &mut client) } != 0;
            (valid
                && client.bottom > 0
                && client.right > 0
                && r.bottom > 0
                && r.top < client.bottom
                && r.right > 0
                && r.left < client.right)
                .then_some(r)
        }

        pub fn restore_viewport(&self, index: usize, previous_y: i32) {
            self.reveal_row(index);
            if let Some(r) = self.bounds(index) {
                let delta = r.top.saturating_sub(previous_y);
                if delta != 0 {
                    // Report view rounds to whole rows. The control clamps
                    // at each edge; it owns the scrollbar and selection.
                    send(self.h, LVM_SCROLL, 0, delta as isize);
                }
            }
        }

        pub fn top(&self) -> isize {
            send(self.h, LVM_GETTOPINDEX, 0, 0)
        }
        pub fn reveal_row(&self, i: usize) {
            send(self.h, LVM_ENSUREVISIBLE, i, 0);
        }
        pub fn count(&self) -> usize {
            self.count
        }
        pub fn native_view(&self) -> isize {
            send(self.h, LVM_GETVIEW, 0, 0)
        }
    }

    pub fn hit_item(hwnd: HWND, point: POINT) -> Option<usize> {
        let mut hit = LVHITTESTINFO {
            pt: point,
            ..unsafe { std::mem::zeroed() }
        };
        let row = send(hwnd, LVM_HITTEST, 0, &mut hit as *mut _ as isize);
        usize::try_from(row).ok()
    }

    fn item_bounds(hwnd: HWND, row: usize) -> Option<RECT> {
        let mut rect = RECT {
            left: LVIR_BOUNDS as i32,
            ..RECT::default()
        };
        (send(hwnd, LVM_GETITEMRECT, row, &mut rect as *mut RECT as LPARAM) != 0).then_some(rect)
    }

    unsafe fn item_text(hwnd: HWND, row: usize, label: &mut [u16]) -> i32 {
        let item = LVITEMW {
            pszText: label.as_mut_ptr(),
            cchTextMax: label.len() as i32,
            ..std::mem::zeroed()
        };
        send(
            hwnd,
            LVM_GETITEMTEXTW,
            row,
            &item as *const LVITEMW as LPARAM,
        ) as i32
    }

    pub unsafe fn label_tip(tip: &NMLVGETINFOTIPW) {
        if tip.iItem < 0 || tip.pszText.is_null() || tip.cchTextMax <= 0 {
            return;
        }
        let label = std::slice::from_raw_parts_mut(tip.pszText, tip.cchTextMax as usize);
        // The notification owns this buffer. Never retain it or show text from a previous item.
        label[0] = 0;
        item_text(tip.hdr.hwndFrom, tip.iItem as usize, label);
    }

    fn item_attributes(hwnd: HWND, row: usize, mask: u32) -> Option<LVITEMW> {
        let mut item = LVITEMW {
            mask,
            stateMask: LVIS_SELECTED,
            iItem: row as i32,
            ..unsafe { std::mem::zeroed() }
        };
        (send(hwnd, LVM_GETITEMW, 0, &mut item as *mut LVITEMW as LPARAM) != 0).then_some(item)
    }

    fn item_selected(hwnd: HWND, row: usize, appearance: Option<&LVITEMW>) -> bool {
        appearance.map_or_else(
            || {
                send(hwnd, LVM_GETITEMSTATE, row, LVIS_SELECTED as isize) & LVIS_SELECTED as isize
                    != 0
            },
            |item| item.state & LVIS_SELECTED != 0,
        )
    }

    fn item_image(hwnd: HWND, row: usize, appearance: Option<&LVITEMW>) -> Option<i32> {
        appearance
            .map(|item| item.iImage)
            .or_else(|| item_attributes(hwnd, row, LVIF_IMAGE).map(|item| item.iImage))
            .filter(|&image| image >= 0)
    }

    pub unsafe fn draw_results(draw: &NMLVCUSTOMDRAW) -> LRESULT {
        let item = &draw.nmcd;
        let hwnd = item.hdr.hwndFrom;
        let row = item.dwItemSpec;
        let palette = launcher_theme::palette();
        match item.dwDrawStage {
            CDDS_PREPAINT => CDRF_NOTIFYITEMDRAW as LRESULT,
            CDDS_ITEMPREPAINT => {
                let view = send(hwnd, LVM_GETVIEW, 0, 0);
                let smoke_active = MARK_SMOKE.with(|state| state.get().is_some());
                if !smoke_active {
                    if let Some(tokens) = launcher_theme::tokens() {
                        if let Some(rect) = item_bounds(hwnd, row) {
                            let parent = GetParent(hwnd);
                            let dpi = GetDpiForWindow(hwnd).max(96);
                            let selected = item_selected(hwnd, row, None);
                            let hot = item.uItemState & CDIS_HOT != 0;
                            let focused =
                                windows_sys::Win32::UI::Input::KeyboardAndMouse::GetFocus() == hwnd;
                            let visual =
                                crate::ui_home::item_visual(parent, row).unwrap_or_else(|| {
                                    let mut buf = [0u16; 512];
                                    let len = item_text(hwnd, row, &mut buf).max(0) as usize;
                                    crate::ui_home::ActionVisual::fallback(
                                        &String::from_utf16_lossy(&buf[..len]),
                                    )
                                });
                            let painted = if view == LV_VIEW_TILE as isize {
                                crate::ui_home::paint_grouped_tile(
                                    item.hdc, rect, dpi, tokens, &visual, selected, hot, focused,
                                )
                            } else if view == LV_VIEW_DETAILS as isize {
                                crate::ui_home::paint_list_row(
                                    item.hdc, rect, dpi, tokens, &visual, selected, hot, focused,
                                )
                            } else {
                                false
                            };
                            if painted {
                                return CDRF_SKIPDEFAULT as LRESULT;
                            }
                        }
                    }
                }
                let drawn = TITLE_MARKS.with(|state| {
                    let state = state.borrow();
                    let titles = state
                        .as_ref()
                        .filter(|(owner, _)| *owner == hwnd)
                        .and_then(|(_, titles)| titles.get(row));
                    let marks = titles.and_then(|title| title.full.as_ref());
                    if view == LV_VIEW_TILE as isize {
                        item_bounds(hwnd, row).is_some_and(|rect| {
                            let compact = titles.and_then(|title| title.compact.as_ref());
                            draw_grouped_item(hwnd, row, item.hdc, rect, palette, marks, compact)
                        })
                    } else if view == LV_VIEW_DETAILS as isize {
                        palette.zip(marks).is_some_and(|(p, marks)| {
                            draw_marked_report(
                                hwnd,
                                row,
                                item.hdc,
                                p,
                                item_selected(hwnd, row, None),
                                item.uItemState & CDIS_HOT != 0,
                                marks,
                            )
                        })
                    } else {
                        false
                    }
                });
                if drawn {
                    CDRF_SKIPDEFAULT as LRESULT
                } else if view != LV_VIEW_TILE as isize
                    && palette.is_some()
                    && item_selected(hwnd, row, None)
                {
                    CDRF_NOTIFYPOSTPAINT as LRESULT
                } else {
                    CDRF_DODEFAULT as LRESULT
                }
            }
            CDDS_ITEMPOSTPAINT => {
                if let Some((p, rect)) = palette.zip(item_bounds(hwnd, row)) {
                    let mid = (rect.top + rect.bottom) / 2;
                    let px = |n| result_px(n, GetDpiForWindow(hwnd));
                    let rail = RECT {
                        left: rect.left,
                        right: rect.left + px(2),
                        top: mid - px(8),
                        bottom: mid + px(8),
                    };
                    let saved = SaveDC(item.hdc);
                    if saved != 0 {
                        launcher_theme::fill(item.hdc, &rail, p.accent);
                        RestoreDC(item.hdc, saved);
                    }
                }
                CDRF_DODEFAULT as LRESULT
            }
            _ => CDRF_DODEFAULT as LRESULT,
        }
    }

    unsafe fn draw_item_icon(
        hwnd: HWND,
        row: usize,
        dc: HDC,
        list: u32,
        rect: RECT,
        top: Option<i32>,
        appearance: Option<&LVITEMW>,
    ) -> i32 {
        let images = send(hwnd, LVM_GETIMAGELIST, list as usize, 0) as HIMAGELIST;
        let (mut width, mut height) = (0, 0);
        if images != 0 && ImageList_GetIconSize(images, &mut width, &mut height) != 0 {
            if let Some(image) = item_image(hwnd, row, appearance) {
                let x = rect.left + (rect.right - rect.left - width) / 2;
                let y = top.unwrap_or(rect.top + (rect.bottom - rect.top - height) / 2);
                let drawn = ImageList_Draw(images, image, dc, x, y, ILD_TRANSPARENT) != 0;
                MARK_SMOKE.with(|state| {
                    let Some(mut probe) = state.get() else {
                        return;
                    };
                    let Some(expected) = probe
                        .icon_color
                        .filter(|_| probe.owner == hwnd && probe.row == Some(row))
                    else {
                        return;
                    };
                    if !probe.icon {
                        let (cx, cy) = (x + width / 2, y + height / 2);
                        let pixel = GetPixel(dc, cx, cy);
                        probe.icon_sample = Some((drawn, PtVisible(dc, cx, cy) != 0, pixel));
                        probe.icon = drawn && pixel == expected;
                        state.set(Some(probe));
                    }
                });
            }
        }
        height
    }

    unsafe fn draw_marked_report(
        hwnd: HWND,
        row: usize,
        dc: HDC,
        p: launcher_theme::Palette,
        selected: bool,
        hot: bool,
        marks: &MarkedTitle,
    ) -> bool {
        let Some(rect) = item_bounds(hwnd, row) else {
            return false;
        };
        let mut label = RECT {
            left: LVIR_LABEL as i32,
            ..RECT::default()
        };
        let mut icon = RECT {
            left: LVIR_ICON as i32,
            ..RECT::default()
        };
        if send(hwnd, LVM_GETITEMRECT, row, &mut label as *mut RECT as isize) == 0
            || send(hwnd, LVM_GETITEMRECT, row, &mut icon as *mut RECT as isize) == 0
        {
            return false;
        }
        let dpi = GetDpiForWindow(hwnd);
        let px = |n| result_px(n, dpi);
        label.left += px(2);
        label.right = label.right.min(rect.right) - px(2);
        if label.left >= label.right || label.top >= label.bottom {
            return false;
        }
        let saved = SaveDC(dc);
        if saved == 0 {
            return false;
        }
        if IntersectClipRect(dc, rect.left, rect.top, rect.right, rect.bottom) == 0 {
            RestoreDC(dc, saved);
            return false;
        }
        launcher_theme::fill(
            dc,
            &rect,
            if selected {
                p.selection
            } else if hot {
                p.surface
            } else {
                p.background
            },
        );
        draw_item_icon(hwnd, row, dc, LVSIL_SMALL, icon, None, None);
        let font = send(hwnd, WM_GETFONT, 0, 0);
        if font != 0 {
            SelectObject(dc, font as _);
        }
        SetBkMode(dc, TRANSPARENT as i32);
        SetTextColor(dc, p.text);
        let drawn = marks.draw(
            hwnd,
            row,
            dc,
            label,
            dpi,
            font as usize,
            false,
            Some(p.accent),
            false,
        );
        if drawn && selected {
            let mid = (rect.top + rect.bottom) / 2;
            launcher_theme::fill(
                dc,
                &RECT {
                    left: rect.left,
                    right: rect.left + px(2),
                    top: mid - px(8),
                    bottom: mid + px(8),
                },
                p.accent,
            );
            if windows_sys::Win32::UI::Input::KeyboardAndMouse::GetFocus() == hwnd {
                let mut focus = rect;
                InflateRect(&mut focus, -1, -1);
                DrawFocusRect(dc, &focus);
            }
        }
        RestoreDC(dc, saved);
        drawn
    }

    // Common Controls owns each tile's bounds, selection, hit testing and scroll.
    // Draw only the visible cell, with its icon above an ellipsized native label.
    unsafe fn draw_grouped_item(
        hwnd: HWND,
        row: usize,
        dc: HDC,
        rect: RECT,
        palette: Option<launcher_theme::Palette>,
        marks: Option<&MarkedTitle>,
        compact: Option<&MarkedTitle>,
    ) -> bool {
        let dpi = GetDpiForWindow(hwnd);
        let px = |n| result_px(n, dpi);
        let mut card = rect;
        InflateRect(&mut card, -px(3), -px(3));
        if card.left >= card.right || card.top >= card.bottom {
            return false;
        }
        let saved = SaveDC(dc);
        if saved == 0 {
            return false;
        }
        if IntersectClipRect(dc, rect.left, rect.top, rect.right, rect.bottom) == 0 {
            RestoreDC(dc, saved);
            return false;
        }
        let appearance = item_attributes(hwnd, row, LVIF_STATE | LVIF_IMAGE);
        let selected = item_selected(hwnd, row, appearance.as_ref());
        let (background, foreground, outline) = if let Some(p) = palette {
            (
                if selected { p.selection } else { p.background },
                p.text,
                p.accent,
            )
        } else {
            (
                GetSysColor(if selected {
                    COLOR_HIGHLIGHT
                } else {
                    COLOR_WINDOW
                }),
                GetSysColor(if selected {
                    COLOR_HIGHLIGHTTEXT
                } else {
                    COLOR_WINDOWTEXT
                }),
                GetSysColor(COLOR_HIGHLIGHTTEXT),
            )
        };
        launcher_theme::fill(dc, &card, background);
        if selected {
            SetDCBrushColor(dc, outline);
            FrameRect(dc, &card, GetStockObject(DC_BRUSH) as HBRUSH);
        }
        let icon_top = rect.top + px(12);
        let icon_height = draw_item_icon(
            hwnd,
            row,
            dc,
            LVSIL_NORMAL,
            rect,
            Some(icon_top),
            appearance.as_ref(),
        );
        let font = send(hwnd, WM_GETFONT, 0, 0);
        if font != 0 {
            SelectObject(dc, font as _);
        }
        SetBkMode(dc, TRANSPARENT as i32);
        SetTextColor(dc, foreground);
        let mut text = RECT {
            left: card.left + px(3),
            right: card.right - px(3),
            top: icon_top + icon_height + px(5),
            bottom: card.bottom - px(4),
        };
        let caption = compact
            .map(|title| (title, palette.map(|p| p.accent)))
            .or_else(|| palette.zip(marks).map(|(p, title)| (title, Some(p.accent))));
        if text.right > text.left
            && text.bottom > text.top
            && !caption.is_some_and(|(title, accent)| {
                title.draw(
                    hwnd,
                    row,
                    dc,
                    text,
                    dpi,
                    font as usize,
                    true,
                    accent,
                    compact.is_some(),
                )
            })
        {
            let mut label = [0u16; 1024];
            let length = item_text(hwnd, row, &mut label);
            if length > 0 {
                DrawTextW(
                    dc,
                    label.as_ptr(),
                    length,
                    &mut text,
                    DT_CENTER | DT_VCENTER | DT_SINGLELINE | DT_END_ELLIPSIS | DT_NOPREFIX,
                );
            }
        }
        if selected && windows_sys::Win32::UI::Input::KeyboardAndMouse::GetFocus() == hwnd {
            InflateRect(&mut card, -1, -1);
            DrawFocusRect(dc, &card);
        }
        RestoreDC(dc, saved);
        true
    }

    impl Drop for Results {
        fn drop(&mut self) {
            self.clear_title_marks();
            if self.images != 0 {
                unsafe {
                    ImageList_Destroy(self.images);
                }
            }
        }
    }
}

#[cfg(windows)]
pub use native::{draw_results, hit_item, label_tip, Results};

#[cfg(test)]
mod tests {
    use super::{
        grouped_size, icon_priority, page_row, page_tile, report_width, result_px, tile_neighbor,
        TileDirection::*, TileRect,
    };

    fn tile(x: i32, y: i32) -> TileRect {
        TileRect {
            left: x,
            top: y,
            right: x + 140,
            bottom: y + 50,
        }
    }

    #[test]
    fn widths_keep_native_scrollbar_clear_at_minimum_and_prototype_sizes() {
        for dpi in [96, 120, 144, 192] {
            let px = |dip| result_px(dip, dpi);
            let scrollbar = px(17);
            for (client, columns) in [(618, 5), (632, 6), (900, 6)] {
                let width = px(client);
                let content = report_width(width, scrollbar, dpi);
                let layout = grouped_size(width, scrollbar, dpi);
                let (cell, height) = (layout.width, layout.height);
                assert_eq!(layout.columns, columns);
                assert!(content + scrollbar < width);
                assert!(columns * cell <= content && (columns + 1) * cell > width);
                assert!(cell >= px(96));
                assert!(height - px(12 + 36 + 5 + 7) >= px(20));
            }
            assert_eq!(grouped_size(1, scrollbar, dpi).width, 1);
        }
    }

    #[test]
    fn prefetch_does_not_displace_visible_tiles_or_scan_the_list() {
        let order = icon_priority(&[34, 35, 39, 40], 80);
        assert_eq!(&order[..4], [34, 35, 39, 40]);
        assert_eq!(&order[4..16], (41..53).collect::<Vec<_>>());
        assert_eq!(&order[16..], (26..34).rev().collect::<Vec<_>>());
        assert_eq!(
            icon_priority(&[78, 79], 80),
            [78, 79, 77, 76, 75, 74, 73, 72, 71, 70]
        );
        assert_eq!(icon_priority(&[0], 2), [0, 1]);
        assert!(icon_priority(&[], 80).is_empty());
    }

    #[test]
    fn grid_navigation_follows_geometry_not_sort_order_or_visible_origin() {
        // Column-major native order, part-scrolled below the origin.
        let tiles = [
            (0, tile(0, -24)),
            (1, tile(0, 30)),
            (2, tile(0, 84)),
            (3, tile(144, -24)),
            (4, tile(144, 30)),
            (5, tile(144, 84)),
        ];
        assert_eq!(tile_neighbor(tiles[0].1, Right, tiles), Some(3));
        assert_eq!(tile_neighbor(tiles[3].1, Down, tiles), Some(4));
        assert_eq!(tile_neighbor(tiles[4].1, Left, tiles), Some(1));
        assert_eq!(tile_neighbor(tiles[1].1, Up, tiles), Some(0));
        assert_eq!(tile_neighbor(tiles[4].1, Right, tiles), None);
    }

    #[test]
    fn result_paging_uses_visible_height_and_stays_in_the_nearest_tile_column() {
        assert_eq!(page_row(1, 7, 25, true), 7);
        assert_eq!(page_row(7, 7, 25, false), 1);
        assert_eq!(page_row(22, 7, 25, true), 24);
        assert_eq!(page_row(1, 1, 25, false), 0);
        let tiles = [
            (0, tile(0, -30)),
            (1, tile(0, 25)),
            (2, tile(0, 80)),
            (3, tile(0, 135)),
            (4, tile(144, -29)),
            (5, tile(144, 26)),
            (6, tile(144, 81)),
            (7, tile(144, 136)),
            (8, tile(288, -30)),
            (9, tile(288, 25)),
            (10, tile(288, 80)),
        ];
        assert_eq!(page_tile(tiles[4].1, 160, true, tiles), Some(6));
        assert_eq!(page_tile(tiles[6].1, 160, false, tiles), Some(4));
        assert_eq!(page_tile(tiles[9].1, 160, true, tiles), Some(7));
        assert_eq!(page_tile(tiles[7].1, 160, true, tiles), None);
    }

    #[test]
    fn ragged_rows_choose_nearest_column_without_horizontal_wrapping() {
        let tiles = [
            (0, tile(0, 0)),
            (1, tile(144, 0)),
            (2, tile(288, 0)),
            (3, tile(0, 54)),
            (4, tile(144, 54)),
        ];
        assert_eq!(tile_neighbor(tiles[2].1, Down, tiles), Some(4));
        assert_eq!(tile_neighbor(tiles[4].1, Right, tiles), None);
        assert_eq!(tile_neighbor(tiles[3].1, Left, tiles), None);
        assert_eq!(tile_neighbor(tiles[2].1, Up, tiles), None);
        let one_column = [(0, tile(0, 0)), (1, tile(0, 54))];
        assert_eq!(tile_neighbor(one_column[0].1, Down, one_column), Some(1));
        assert_eq!(tile_neighbor(one_column[0].1, Right, one_column), None);
    }
}
