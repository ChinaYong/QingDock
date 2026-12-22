//! v08 Fluent design tokens, semantic icon tones, and pure-Rust geometry/hit-testing
//! seams for the Direct2D Home launcher and Super Panel surfaces.
#![allow(dead_code)]

use crate::launcher_theme::ThemeChoice;
use crate::result_layout::ResultLayout;

/// RGBA color in sRGB space (`0.0..=1.0`), directly convertible to Direct2D `D2D1_COLOR_F`.
#[derive(Clone, Copy, Debug, PartialEq)]
pub(crate) struct Rgba {
    pub r: f32,
    pub g: f32,
    pub b: f32,
    pub a: f32,
}

impl Rgba {
    pub(crate) const fn rgb(r: u8, g: u8, b: u8) -> Self {
        Self {
            r: r as f32 / 255.0,
            g: g as f32 / 255.0,
            b: b as f32 / 255.0,
            a: 1.0,
        }
    }

    pub(crate) const fn rgba(r: u8, g: u8, b: u8, a: u8) -> Self {
        Self {
            r: r as f32 / 255.0,
            g: g as f32 / 255.0,
            b: b as f32 / 255.0,
            a: a as f32 / 255.0,
        }
    }

    pub(crate) fn with_alpha(self, a: f32) -> Self {
        Self { a: a.clamp(0.0, 1.0), ..self }
    }

    /// Mix `self` over `base` by `weight` (`0.0` = all `base`, `1.0` = all `self`).
    pub(crate) fn mix(self, base: Self, weight: f32) -> Self {
        let w = weight.clamp(0.0, 1.0);
        let inv = 1.0 - w;
        Self {
            r: self.r * w + base.r * inv,
            g: self.g * w + base.g * inv,
            b: self.b * w + base.b * inv,
            a: 1.0,
        }
    }

    /// Win32 COLORREF (`0x00BBGGRR`).
    pub(crate) fn to_colorref(self) -> u32 {
        let r = (self.r.clamp(0.0, 1.0) * 255.0).round() as u32;
        let g = (self.g.clamp(0.0, 1.0) * 255.0).round() as u32;
        let b = (self.b.clamp(0.0, 1.0) * 255.0).round() as u32;
        r | (g << 8) | (b << 16)
    }

    pub(crate) fn relative_luminance(self) -> f64 {
        let lin = |c: f32| {
            let s = c.clamp(0.0, 1.0) as f64;
            if s <= 0.04045 { s / 12.92 } else { ((s + 0.055) / 1.055).powf(2.4) }
        };
        0.2126 * lin(self.r) + 0.7152 * lin(self.g) + 0.0722 * lin(self.b)
    }

    pub(crate) fn contrast_ratio(self, other: Self) -> f64 {
        let a = self.relative_luminance();
        let b = other.relative_luminance();
        (a.max(b) + 0.05) / (a.min(b) + 0.05)
    }
}

/// Semantic accent tones for icon boxes (`.box`, `.box.violet`, `.box.green`, `.box.orange`).
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub(crate) enum IconTone {
    Blue,
    Violet,
    Green,
    Orange,
    Neutral,
}

/// Full v08 Win11 Fluent theme token set.
#[derive(Clone, Copy, Debug, PartialEq)]
pub(crate) struct UiTokens {
    pub dark: bool,
    /// Main floating window backdrop (`--bg` / `--mica`).
    pub bg: Rgba,
    /// Elevated card surface (`--paper`, search box, selected tile, translation card).
    pub paper: Rgba,
    /// Subtle nested surface (`--surface`, segmented track, kbd/tag surface).
    pub surface: Rgba,
    /// Translucent-feel card tint (`--card`, settings button idle).
    pub card: Rgba,
    /// Hover surface fill (`--hover`).
    pub hover: Rgba,
    /// Selection tint (`--sel`, list selection / settings active).
    pub selection: Rgba,
    /// Primary text (`--ink`).
    pub ink: Rgba,
    /// Secondary text (`--muted`).
    pub muted: Rgba,
    /// Tertiary caption / placeholder text (`--note`).
    pub note: Rgba,
    /// Stronger control border (`--line`).
    pub line: Rgba,
    /// Subtle card/divider border (`--edge`).
    pub edge: Rgba,
    /// Brand link / selected label blue (`--blue`).
    pub blue: Rgba,
    /// Primary action / focus indicator (`--cta`).
    pub cta: Rgba,
    /// Text on `cta` (`--on`).
    pub on_cta: Rgba,
    /// Soft brand tint (`--soft`, chips and badges).
    pub soft: Rgba,
    /// Semantic green (`--green`).
    pub green: Rgba,
    /// Semantic violet (`--violet`).
    pub violet: Rgba,
    /// Semantic orange/warn (`--warn`).
    pub warn: Rgba,
    /// Semantic error red (`--red`).
    pub red: Rgba,
    /// Soft shadow color for elevated cards.
    pub shadow: Rgba,
    /// 1px window border tint (also applied via `DWMWA_BORDER_COLOR`).
    pub window_border: Rgba,
}

impl UiTokens {
    /// Light Win11 Fluent palette matching `QingDock-UI-v08.html`.
    pub(crate) const LIGHT: Self = Self {
        dark: false,
        bg: Rgba::rgb(0xF3, 0xF5, 0xF9),
        paper: Rgba::rgb(0xFF, 0xFF, 0xFF),
        surface: Rgba::rgb(0xE9, 0xED, 0xF2),
        card: Rgba::rgb(0xFA, 0xFC, 0xFF),
        hover: Rgba::rgb(0xE6, 0xEB, 0xF1),
        selection: Rgba::rgb(0xDF, 0xED, 0xFA),
        ink: Rgba::rgb(0x18, 0x1A, 0x1E),
        muted: Rgba::rgb(0x47, 0x4E, 0x57),
        note: Rgba::rgb(0x5C, 0x65, 0x72),
        line: Rgba::rgb(0xCD, 0xD3, 0xDC),
        edge: Rgba::rgb(0xDF, 0xE4, 0xEB),
        blue: Rgba::rgb(0x00, 0x5D, 0xA6),
        cta: Rgba::rgb(0x00, 0x67, 0xB8),
        on_cta: Rgba::rgb(0xFF, 0xFF, 0xFF),
        soft: Rgba::rgb(0xE4, 0xF1, 0xFD),
        green: Rgba::rgb(0x08, 0x78, 0x58),
        violet: Rgba::rgb(0x72, 0x51, 0xC8),
        warn: Rgba::rgb(0x9A, 0x5B, 0x00),
        red: Rgba::rgb(0xB1, 0x2F, 0x40),
        shadow: Rgba::rgba(0x07, 0x13, 0x31, 0x18),
        window_border: Rgba::rgb(0xC8, 0xD1, 0xDE),
    };

    /// Dark Win11 Fluent palette matching `QingDock-UI-v08.html` & `DESIGN.md`.
    pub(crate) const DARK: Self = Self {
        dark: true,
        bg: Rgba::rgb(0x1B, 0x1E, 0x26),
        paper: Rgba::rgb(0x25, 0x29, 0x34),
        surface: Rgba::rgb(0x2E, 0x33, 0x40),
        card: Rgba::rgb(0x23, 0x27, 0x32),
        hover: Rgba::rgb(0x31, 0x37, 0x46),
        selection: Rgba::rgb(0x2A, 0x3B, 0x52),
        ink: Rgba::rgb(0xF5, 0xF7, 0xFC),
        muted: Rgba::rgb(0xC8, 0xD0, 0xDC),
        note: Rgba::rgb(0x9B, 0xA6, 0xB8),
        line: Rgba::rgb(0x46, 0x4E, 0x60),
        edge: Rgba::rgb(0x34, 0x3B, 0x4A),
        blue: Rgba::rgb(0x74, 0xC6, 0xFF),
        cta: Rgba::rgb(0x60, 0xCD, 0xFF),
        on_cta: Rgba::rgb(0x08, 0x23, 0x38),
        soft: Rgba::rgb(0x20, 0x3B, 0x54),
        green: Rgba::rgb(0x69, 0xDB, 0xBC),
        violet: Rgba::rgb(0xC1, 0xAA, 0xFF),
        warn: Rgba::rgb(0xFF, 0xCF, 0x84),
        red: Rgba::rgb(0xFF, 0x9E, 0xA6),
        shadow: Rgba::rgba(0x00, 0x00, 0x00, 0x48),
        window_border: Rgba::rgb(0x3A, 0x42, 0x54),
    };

    pub(crate) const fn from_dark(dark: bool) -> Self {
        if dark { Self::DARK } else { Self::LIGHT }
    }

    /// Resolve tokens from user choice, high-contrast flag, and system light mode.
    /// Returns `None` when Windows high-contrast mode is active (use system colors).
    pub(crate) fn resolve(choice: ThemeChoice, high_contrast: bool, system_light: bool) -> Option<Self> {
        if high_contrast {
            return None;
        }
        Some(match choice {
            ThemeChoice::Light => Self::LIGHT,
            ThemeChoice::Dark => Self::DARK,
            ThemeChoice::System if system_light => Self::LIGHT,
            ThemeChoice::System => Self::DARK,
        })
    }

    /// Returns `(foreground, box_background)` for an icon tile in the v08 style.
    pub(crate) fn tone_colors(self, tone: IconTone) -> (Rgba, Rgba) {
        let fg = match tone {
            IconTone::Blue => self.blue,
            IconTone::Violet => self.violet,
            IconTone::Green => self.green,
            IconTone::Orange => self.warn,
            IconTone::Neutral => self.muted,
        };
        let weight = if self.dark { 0.18 } else { 0.11 };
        let bg = match tone {
            IconTone::Neutral => self.surface,
            _ => fg.mix(self.paper, weight),
        };
        (fg, bg)
    }
}

/// Floating-point DIP or pixel rectangle used by layout and hit-testing.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub(crate) struct RectF {
    pub x: f32,
    pub y: f32,
    pub w: f32,
    pub h: f32,
}

impl RectF {
    pub(crate) const fn new(x: f32, y: f32, w: f32, h: f32) -> Self {
        Self { x, y, w, h }
    }

    pub(crate) fn right(self) -> f32 { self.x + self.w }
    pub(crate) fn bottom(self) -> f32 { self.y + self.h }
    pub(crate) fn is_empty(self) -> bool { self.w <= 0.0 || self.h <= 0.0 }

    pub(crate) fn contains(self, px: f32, py: f32) -> bool {
        !self.is_empty() && px >= self.x && px < self.right() && py >= self.y && py < self.bottom()
    }

    pub(crate) fn inset(self, dx: f32, dy: f32) -> Self {
        Self {
            x: self.x + dx,
            y: self.y + dy,
            w: (self.w - dx * 2.0).max(0.0),
            h: (self.h - dy * 2.0).max(0.0),
        }
    }
}

/// Home results geometry (in DIPs, origin at top-left of the Home results canvas).
#[derive(Clone, Debug, PartialEq)]
pub(crate) struct HomeSectionHeader {
    pub y: f32,
    pub height: f32,
    pub kind: HomeSectionKind,
    pub item_count: usize,
    pub action_rect: Option<RectF>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum HomeSectionKind {
    Recent,
    Pinned,
    Matches,
    Plugins,
    ImageActions,
    FileActions,
}

#[derive(Clone, Debug, PartialEq)]
pub(crate) struct HomeResultsLayout {
    pub mode: ResultLayout,
    pub columns: usize,
    pub content_height: f32,
    pub viewport_height: f32,
    pub sections: Vec<HomeSectionHeader>,
    pub items: Vec<RectF>,
    pub scrollbar_track: Option<RectF>,
    pub scrollbar_thumb: Option<RectF>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum HomeCanvasHit {
    Item(usize),
    RecentToggle,
    ScrollbarTrack,
    ScrollbarThumb,
}

/// Parameters for computing the Home results canvas layout.
#[derive(Clone, Copy, Debug)]
pub(crate) struct HomeResultsSpec {
    pub width: f32,
    pub viewport_height: f32,
    pub mode: ResultLayout,
    pub item_count: usize,
    /// When `Some(split)`, items `0..split` belong to the first section ("最近使用")
    /// and `split..item_count` belong to "已固定".
    pub pinned_split: Option<usize>,
    pub primary_section: HomeSectionKind,
    /// Whether the first section shows an interactive "展开 (N) / 收起" toggle button.
    pub show_recent_toggle: bool,
    pub scroll_y: f32,
}

pub(crate) const HOME_SECTION_H: f32 = 30.0;
pub(crate) const HOME_LIST_ROW_H: f32 = 46.0;
pub(crate) const HOME_LIST_GAP: f32 = 3.0;
pub(crate) const HOME_GRID_TILE_H: f32 = 90.0;
pub(crate) const HOME_GRID_GAP_X: f32 = 8.0;
pub(crate) const HOME_GRID_GAP_Y: f32 = 7.0;
pub(crate) const HOME_SCROLLBAR_W: f32 = 8.0;

pub(crate) fn compute_home_results_layout(spec: HomeResultsSpec) -> HomeResultsLayout {
    let width = spec.width.max(1.0);
    let viewport_height = spec.viewport_height.max(1.0);
    if spec.item_count == 0 {
        return HomeResultsLayout {
            mode: spec.mode,
            columns: 1,
            content_height: 0.0,
            viewport_height,
            sections: Vec::new(),
            items: Vec::new(),
            scrollbar_track: None,
            scrollbar_thumb: None,
        };
    }

    // Reserve a slim right margin for the custom scrollbar when content overflows.
    let first_pass = layout_home_pass(spec, width - 2.0);
    let needs_scroll = first_pass.content_height > viewport_height + 0.5;
    let mut layout = if needs_scroll {
        layout_home_pass(spec, (width - HOME_SCROLLBAR_W - 4.0).max(60.0))
    } else {
        first_pass
    };

    layout.viewport_height = viewport_height;
    if layout.content_height > viewport_height + 0.5 {
        let track = RectF::new(width - HOME_SCROLLBAR_W, 2.0, HOME_SCROLLBAR_W - 2.0, (viewport_height - 4.0).max(16.0));
        let max_scroll = (layout.content_height - viewport_height).max(1.0);
        let ratio = (viewport_height / layout.content_height).clamp(0.12, 1.0);
        let thumb_h = (track.h * ratio).max(28.0).min(track.h);
        let clamped_scroll = spec.scroll_y.clamp(0.0, max_scroll);
        let travel = (track.h - thumb_h).max(0.0);
        let thumb_y = track.y + travel * (clamped_scroll / max_scroll);
        layout.scrollbar_track = Some(track);
        layout.scrollbar_thumb = Some(RectF::new(track.x + 1.0, thumb_y, (track.w - 2.0).max(3.0), thumb_h));
    }
    layout
}

fn layout_home_pass(spec: HomeResultsSpec, content_w: f32) -> HomeResultsLayout {
    let cols = match spec.mode {
        ResultLayout::List => 1,
        ResultLayout::Grouped => {
            if spec.item_count == 1 {
                1
            } else {
                ((content_w + HOME_GRID_GAP_X) / (104.0 + HOME_GRID_GAP_X)).floor().clamp(2.0, 6.0) as usize
            }
        }
    };
    let use_grid = spec.mode == ResultLayout::Grouped && spec.item_count > 1;
    let tile_w = if use_grid {
        ((content_w - HOME_GRID_GAP_X * (cols.saturating_sub(1) as f32)) / cols as f32).max(48.0)
    } else {
        content_w
    };

    let mut sections = Vec::new();
    let mut items = Vec::with_capacity(spec.item_count);
    let mut y = 2.0f32;

    let ranges: Vec<(HomeSectionKind, std::ops::Range<usize>, bool)> = match spec.pinned_split {
        Some(split) if split == 0 => vec![(HomeSectionKind::Pinned, 0..spec.item_count, false)],
        Some(split) if split < spec.item_count => vec![
            (spec.primary_section, 0..split, spec.show_recent_toggle),
            (HomeSectionKind::Pinned, split..spec.item_count, false),
        ],
        _ => vec![(spec.primary_section, 0..spec.item_count, spec.show_recent_toggle)],
    };

    for (sec_idx, (kind, range, has_toggle)) in ranges.into_iter().enumerate() {
        if sec_idx > 0 {
            y += 10.0;
        }
        let action_rect = has_toggle.then(|| RectF::new((content_w - 92.0).max(0.0), y + 2.0, 92.0, HOME_SECTION_H - 4.0));
        sections.push(HomeSectionHeader {
            y,
            height: HOME_SECTION_H,
            kind,
            item_count: range.len(),
            action_rect,
        });
        y += HOME_SECTION_H + 4.0;

        let section_count = range.len();
        if use_grid {
            for local in 0..section_count {
                let col = local % cols;
                let row = local / cols;
                let x = col as f32 * (tile_w + HOME_GRID_GAP_X);
                let iy = y + row as f32 * (HOME_GRID_TILE_H + HOME_GRID_GAP_Y);
                items.push(RectF::new(x, iy, tile_w, HOME_GRID_TILE_H));
            }
            let rows = section_count.div_ceil(cols);
            y += rows as f32 * HOME_GRID_TILE_H + rows.saturating_sub(1) as f32 * HOME_GRID_GAP_Y;
        } else {
            for local in 0..section_count {
                let iy = y + local as f32 * (HOME_LIST_ROW_H + HOME_LIST_GAP);
                items.push(RectF::new(0.0, iy, content_w, HOME_LIST_ROW_H));
            }
            y += section_count as f32 * HOME_LIST_ROW_H
                + section_count.saturating_sub(1) as f32 * HOME_LIST_GAP;
        }
    }

    HomeResultsLayout {
        mode: spec.mode,
        columns: if use_grid { cols } else { 1 },
        content_height: y + 4.0,
        viewport_height: spec.viewport_height,
        sections,
        items,
        scrollbar_track: None,
        scrollbar_thumb: None,
    }
}

impl HomeResultsLayout {
    pub(crate) fn max_scroll(&self) -> f32 {
        (self.content_height - self.viewport_height).max(0.0)
    }

    pub(crate) fn hit_test(&self, x: f32, y: f32, scroll_y: f32) -> Option<HomeCanvasHit> {
        if let Some(thumb) = self.scrollbar_thumb {
            if thumb.contains(x, y) {
                return Some(HomeCanvasHit::ScrollbarThumb);
            }
        }
        if let Some(track) = self.scrollbar_track {
            if track.contains(x, y) {
                return Some(HomeCanvasHit::ScrollbarTrack);
            }
        }
        let doc_y = y + scroll_y;
        for sec in &self.sections {
            if let Some(action) = sec.action_rect {
                if action.contains(x, doc_y) {
                    return Some(HomeCanvasHit::RecentToggle);
                }
            }
        }
        for (idx, rect) in self.items.iter().enumerate() {
            if rect.contains(x, doc_y) {
                return Some(HomeCanvasHit::Item(idx));
            }
        }
        None
    }

    /// Compute the scroll offset required to keep item `index` fully inside the viewport.
    pub(crate) fn scroll_to_reveal(&self, index: usize, current_scroll: f32) -> f32 {
        let Some(rect) = self.items.get(index) else { return current_scroll; };
        let max_s = self.max_scroll();
        let mut s = current_scroll.clamp(0.0, max_s);
        let pad = 6.0;
        if rect.y - pad < s {
            s = (rect.y - pad).max(0.0);
        } else if rect.bottom() + pad > s + self.viewport_height {
            s = (rect.bottom() + pad - self.viewport_height).min(max_s);
        }
        s
    }
}

/// Super Panel v08 modern layout geometry (in DIPs).
pub(crate) const PICK_V08_WIDTH_DIP: f32 = 354.0;
pub(crate) const PICK_V08_PAD_DIP: f32 = 13.0;
pub(crate) const PICK_V08_HEAD_H: f32 = 46.0;
pub(crate) const PICK_V08_GRID_COLS: usize = 4;
pub(crate) const PICK_V08_GRID_TILE_H: f32 = 76.0;
pub(crate) const PICK_V08_GRID_GAP: f32 = 5.0;
pub(crate) const PICK_V08_LIST_ROW_H: f32 = 40.0;
pub(crate) const PICK_V08_LIST_GAP: f32 = 2.0;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum PickHitTarget {
    LayoutList,
    LayoutGrid,
    MoreMenu,
    TranslationCopy,
    TranslationOpen,
    TranslationClose,
    Item(usize),
}

#[derive(Clone, Debug, PartialEq)]
pub(crate) struct PickCanvasLayout {
    pub window_width: f32,
    pub window_height: f32,
    pub header_rect: RectF,
    pub layout_list_btn: RectF,
    pub layout_grid_btn: RectF,
    pub more_btn: RectF,
    pub divider_y: f32,
    pub translation_card: Option<RectF>,
    pub translation_copy_btn: Option<RectF>,
    pub translation_open_btn: Option<RectF>,
    pub translation_close_btn: Option<RectF>,
    pub section_rect: Option<RectF>,
    pub hint_rect: Option<RectF>,
    pub items_viewport: RectF,
    pub items: Vec<RectF>,
    pub grid_mode: bool,
    pub status_rect: Option<RectF>,
}

#[derive(Clone, Copy, Debug)]
pub(crate) struct PickLayoutSpec {
    pub width: f32,
    pub item_count: usize,
    pub grid_mode: bool,
    pub has_translation: bool,
    pub translation_height: f32,
    pub has_hint: bool,
    pub has_status: bool,
    pub show_layout_switch: bool,
    pub max_items_height: f32,
}

pub(crate) fn compute_pick_v08_layout(spec: PickLayoutSpec) -> PickCanvasLayout {
    let w = spec.width.max(260.0);
    let pad = PICK_V08_PAD_DIP;
    let inner_w = (w - pad * 2.0).max(120.0);
    let mut y = pad;

    let header_rect = RectF::new(pad, y, inner_w, PICK_V08_HEAD_H);
    let more_size = 28.0;
    let more_btn = RectF::new(header_rect.right() - more_size, y + (PICK_V08_HEAD_H - more_size) * 0.5, more_size, more_size);
    let seg_btn_w = 28.0;
    let seg_btn_h = 26.0;
    let seg_y = y + (PICK_V08_HEAD_H - seg_btn_h) * 0.5;
    let (layout_list_btn, layout_grid_btn) = if spec.show_layout_switch {
        let grid_x = more_btn.x - 6.0 - seg_btn_w - 3.0;
        let list_x = grid_x - seg_btn_w - 2.0;
        (
            RectF::new(list_x, seg_y, seg_btn_w, seg_btn_h),
            RectF::new(grid_x, seg_y, seg_btn_w, seg_btn_h),
        )
    } else {
        (RectF::default(), RectF::default())
    };
    y += PICK_V08_HEAD_H + 8.0;
    let divider_y = y;
    y += 10.0;

    let (translation_card, translation_copy_btn, translation_open_btn, translation_close_btn) = if spec.has_translation {
        let th = spec.translation_height.clamp(68.0, 180.0);
        let card = RectF::new(pad, y, inner_w, th);
        let btn = 24.0;
        let by = card.y + 8.0;
        let close = RectF::new(card.right() - 8.0 - btn, by, btn, btn);
        let open = RectF::new(close.x - 4.0 - btn, by, btn, btn);
        let copy = RectF::new(open.x - 4.0 - btn, by, btn, btn);
        y += th + 10.0;
        (Some(card), Some(copy), Some(open), Some(close))
    } else {
        (None, None, None, None)
    };

    let hint_rect = if spec.has_hint && spec.item_count == 0 {
        let hr = RectF::new(pad, y, inner_w, 72.0);
        y += hr.h + 8.0;
        Some(hr)
    } else if spec.has_hint {
        let hr = RectF::new(pad, y, inner_w, 22.0);
        y += hr.h + 6.0;
        Some(hr)
    } else {
        None
    };

    let section_rect = if spec.item_count > 0 {
        let sr = RectF::new(pad, y, inner_w, 24.0);
        y += sr.h + 4.0;
        Some(sr)
    } else {
        None
    };

    let use_grid = spec.grid_mode && spec.item_count > 0;
    let mut items = Vec::with_capacity(spec.item_count);
    let content_h = if spec.item_count == 0 {
        0.0
    } else if use_grid {
        let cols = PICK_V08_GRID_COLS;
        let tile_w = ((inner_w - PICK_V08_GRID_GAP * (cols as f32 - 1.0)) / cols as f32).max(48.0);
        for i in 0..spec.item_count {
            let col = i % cols;
            let row = i / cols;
            let ix = pad + col as f32 * (tile_w + PICK_V08_GRID_GAP);
            let iy = y + row as f32 * (PICK_V08_GRID_TILE_H + PICK_V08_GRID_GAP);
            items.push(RectF::new(ix, iy, tile_w, PICK_V08_GRID_TILE_H));
        }
        let rows = spec.item_count.div_ceil(cols);
        rows as f32 * PICK_V08_GRID_TILE_H + rows.saturating_sub(1) as f32 * PICK_V08_GRID_GAP
    } else {
        for i in 0..spec.item_count {
            let iy = y + i as f32 * (PICK_V08_LIST_ROW_H + PICK_V08_LIST_GAP);
            items.push(RectF::new(pad, iy, inner_w, PICK_V08_LIST_ROW_H));
        }
        spec.item_count as f32 * PICK_V08_LIST_ROW_H
            + spec.item_count.saturating_sub(1) as f32 * PICK_V08_LIST_GAP
    };

    let visible_items_h = content_h.min(spec.max_items_height.max(80.0));
    let items_viewport = RectF::new(pad, y, inner_w, visible_items_h);
    y += visible_items_h;

    let status_rect = if spec.has_status {
        y += 8.0;
        let sr = RectF::new(pad, y, inner_w, 22.0);
        y += sr.h;
        Some(sr)
    } else {
        None
    };

    PickCanvasLayout {
        window_width: w,
        window_height: y + pad,
        header_rect,
        layout_list_btn,
        layout_grid_btn,
        more_btn,
        divider_y,
        translation_card,
        translation_copy_btn,
        translation_open_btn,
        translation_close_btn,
        section_rect,
        hint_rect,
        items_viewport,
        items,
        grid_mode: use_grid,
        status_rect,
    }
}

impl PickCanvasLayout {
    pub(crate) fn hit_test(&self, x: f32, y: f32, scroll_y: f32) -> Option<PickHitTarget> {
        if self.more_btn.contains(x, y) {
            return Some(PickHitTarget::MoreMenu);
        }
        if self.layout_list_btn.contains(x, y) {
            return Some(PickHitTarget::LayoutList);
        }
        if self.layout_grid_btn.contains(x, y) {
            return Some(PickHitTarget::LayoutGrid);
        }
        if self.translation_copy_btn.is_some_and(|r| r.contains(x, y)) {
            return Some(PickHitTarget::TranslationCopy);
        }
        if self.translation_open_btn.is_some_and(|r| r.contains(x, y)) {
            return Some(PickHitTarget::TranslationOpen);
        }
        if self.translation_close_btn.is_some_and(|r| r.contains(x, y)) {
            return Some(PickHitTarget::TranslationClose);
        }
        if self.items_viewport.contains(x, y) {
            let doc_y = y + scroll_y;
            for (idx, rect) in self.items.iter().enumerate() {
                if rect.contains(x, doc_y) {
                    return Some(PickHitTarget::Item(idx));
                }
            }
        }
        None
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn fluent_tokens_meet_wcag_contrast_in_both_themes() {
        for tokens in [UiTokens::LIGHT, UiTokens::DARK] {
            for surface in [tokens.bg, tokens.paper, tokens.surface, tokens.selection] {
                assert!(tokens.ink.contrast_ratio(surface) >= 4.5, "ink contrast failed");
                assert!(tokens.muted.contrast_ratio(surface) >= 4.5, "muted contrast failed");
                assert!(tokens.blue.contrast_ratio(surface) >= 3.0, "blue contrast failed");
            }
            for tone in [IconTone::Blue, IconTone::Violet, IconTone::Green, IconTone::Orange, IconTone::Neutral] {
                let (fg, bg) = tokens.tone_colors(tone);
                assert!(fg.contrast_ratio(bg) >= 3.0, "tone {tone:?} contrast failed");
            }
        }
        assert!(UiTokens::resolve(ThemeChoice::Dark, true, false).is_none());
        assert_eq!(UiTokens::resolve(ThemeChoice::System, false, true), Some(UiTokens::LIGHT));
        assert_eq!(UiTokens::resolve(ThemeChoice::System, false, false), Some(UiTokens::DARK));
    }

    #[test]
    fn home_results_layout_splits_recent_and_pinned_in_six_column_grid() {
        let layout = compute_home_results_layout(HomeResultsSpec {
            width: 712.0,
            viewport_height: 360.0,
            mode: ResultLayout::Grouped,
            item_count: 10,
            pinned_split: Some(6),
            primary_section: HomeSectionKind::Recent,
            show_recent_toggle: true,
            scroll_y: 0.0,
        });
        assert_eq!(layout.columns, 6);
        assert_eq!(layout.sections.len(), 2);
        assert_eq!(layout.sections[0].kind, HomeSectionKind::Recent);
        assert_eq!(layout.sections[0].item_count, 6);
        assert!(layout.sections[0].action_rect.is_some());
        assert_eq!(layout.sections[1].kind, HomeSectionKind::Pinned);
        assert_eq!(layout.sections[1].item_count, 4);
        assert_eq!(layout.items.len(), 10);
        // Item 0 and Item 5 share the first row; Item 6 starts below the "已固定" header.
        assert_eq!(layout.items[0].y, layout.items[5].y);
        assert!(layout.items[6].y > layout.sections[1].y);

        // Hit-testing recent toggle and tiles works accurately.
        let toggle = layout.sections[0].action_rect.unwrap();
        assert_eq!(layout.hit_test(toggle.x + 10.0, toggle.y + 8.0, 0.0), Some(HomeCanvasHit::RecentToggle));
        let tile = layout.items[7];
        assert_eq!(layout.hit_test(tile.x + 12.0, tile.y + 12.0, 0.0), Some(HomeCanvasHit::Item(7)));
    }

    #[test]
    fn home_results_layout_generates_scrollbar_and_reveals_offscreen_row() {
        let layout = compute_home_results_layout(HomeResultsSpec {
            width: 680.0,
            viewport_height: 200.0,
            mode: ResultLayout::List,
            item_count: 12,
            pinned_split: None,
            primary_section: HomeSectionKind::Matches,
            show_recent_toggle: false,
            scroll_y: 0.0,
        });
        assert!(layout.scrollbar_track.is_some());
        assert!(layout.scrollbar_thumb.is_some());
        let revealed = layout.scroll_to_reveal(10, 0.0);
        assert!(revealed > 0.0);
        assert!(layout.items[10].bottom() <= revealed + layout.viewport_height);
    }

    #[test]
    fn pick_v08_layout_places_translation_card_and_four_column_grid_with_hit_targets() {
        let layout = compute_pick_v08_layout(PickLayoutSpec {
            width: PICK_V08_WIDTH_DIP,
            item_count: 8,
            grid_mode: true,
            has_translation: true,
            translation_height: 102.0,
            has_hint: false,
            has_status: false,
            show_layout_switch: true,
            max_items_height: 360.0,
        });
        assert!(layout.translation_card.is_some());
        assert_eq!(layout.items.len(), 8);
        assert_eq!(layout.items[0].y, layout.items[3].y);
        assert!(layout.items[4].y > layout.items[0].bottom());

        let copy = layout.translation_copy_btn.unwrap();
        assert_eq!(layout.hit_test(copy.x + 5.0, copy.y + 5.0, 0.0), Some(PickHitTarget::TranslationCopy));
        assert_eq!(layout.hit_test(layout.layout_grid_btn.x + 5.0, layout.layout_grid_btn.y + 5.0, 0.0), Some(PickHitTarget::LayoutGrid));
        let item = layout.items[5];
        assert_eq!(layout.hit_test(item.x + 10.0, item.y + 10.0, 0.0), Some(PickHitTarget::Item(5)));
    }
}
