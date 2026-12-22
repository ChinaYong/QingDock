//! Direct2D + DirectWrite modern renderer for the QingDock Quick Home launcher.
//!
//! Aligns Home window chrome, 52 DIP Fluent search bar, gear settings button,
//! 6-column grouped cards, spacious list rows, inline preview card, and empty state
//! with the v08 Fluent design system (`QingDock-UI-v08.png` / `QingDock-UI-v08.html`).
#![allow(dead_code)]

use crate::{
    ui_d2d::{self, TextAlign, TextWeight},
    ui_icons::{draw_icon, UiIcon},
    ui_tokens::{IconTone, RectF, Rgba, UiTokens},
};
use std::cell::RefCell;
use windows_sys::Win32::{
    Foundation::{HWND, RECT},
    Graphics::Gdi::HDC,
    UI::WindowsAndMessaging::HICON,
};

/// Visual metadata attached to each Home or Super Panel candidate row so Direct2D
/// can render v08 semantic icon boxes, owner subtitles, high-res HICONs, and bold blue hits.
#[derive(Clone, Debug)]
pub(crate) struct ActionVisual {
    pub title: String,
    pub short_title: String,
    pub subtitle: String,
    pub icon: UiIcon,
    pub tone: IconTone,
    pub hicon: usize,
    pub pinned: bool,
    pub is_app: bool,
    pub marks: Vec<(u32, u32)>,
}

impl ActionVisual {
    pub(crate) fn fallback(label: &str) -> Self {
        let trimmed = label.trim();
        let pinned = trimmed.starts_with("★");
        let clean = trimmed.trim_start_matches('★').trim().to_owned();
        let (icon, tone, subtitle) = classify_label(&clean);
        Self {
            short_title: clean.clone(),
            title: clean,
            subtitle: subtitle.to_owned(),
            icon,
            tone,
            hicon: 0,
            pinned,
            is_app: false,
            marks: Vec::new(),
        }
    }
}

/// Heuristic fallback classifier when only a label string is available.
pub(crate) fn classify_label(label: &str) -> (UiIcon, IconTone, &'static str) {
    let lower = label.to_lowercase();
    if lower.contains("翻译") || lower.contains("译文") || lower.contains("translate") {
        (UiIcon::Languages, IconTone::Green, "内置翻译")
    } else if lower.contains("ai") || lower.contains("提问") || lower.contains("润色") || lower.contains("释义") || lower.contains("预设") {
        (UiIcon::Sparkles, IconTone::Violet, "AI Anywhere")
    } else if lower.contains("指令") || lower.contains("脚本") || lower.contains("json") || lower.contains("回显") || lower.contains("整理") {
        (UiIcon::Terminal, IconTone::Blue, "快捷指令")
    } else if lower.contains("网址") || lower.contains("链接") || lower.contains("url") {
        (UiIcon::Link, IconTone::Blue, "网址拆解")
    } else if lower.contains("系统资源") || lower.contains("内存") || lower.contains("cpu") {
        (UiIcon::Activity, IconTone::Green, "系统工具")
    } else if lower.contains("设置") || lower.contains("外观") || lower.contains("快捷键") {
        (UiIcon::Settings, IconTone::Blue, "轻坞设置")
    } else if lower.contains("图片") || lower.contains("截图") || lower.contains("压缩") || lower.contains("png") || lower.contains("jpeg") {
        (UiIcon::Image, IconTone::Orange, "图像处理")
    } else if lower.contains("复制") {
        (UiIcon::Copy, IconTone::Blue, "快捷操作")
    } else if lower.contains("路径") || lower.contains("文件") || lower.contains("文件夹") {
        (UiIcon::Files, IconTone::Blue, "文件工具")
    } else if lower.contains("插件") {
        (UiIcon::Puzzle, IconTone::Violet, "插件")
    } else {
        (UiIcon::Layers, IconTone::Blue, "")
    }
}

#[derive(Clone, Default)]
pub(crate) struct HomePaintState {
    pub owner: usize,
    pub font_family: String,
    pub search_frame: RECT,
    pub search_focused: bool,
    pub preview_card: Option<RECT>,
    pub empty_kind: Option<HomeEmptyKind>,
    pub empty_rect: Option<RECT>,
    pub empty_title: String,
    pub empty_subtitle: String,
    pub items: Vec<ActionVisual>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum HomeEmptyKind {
    Recent,
    NoMatches,
}

thread_local! {
    static HOME_STATE: RefCell<HomePaintState> = RefCell::new(HomePaintState::default());
}

pub(crate) fn set_home_visuals(owner: HWND, items: Vec<ActionVisual>, font_family: &str) {
    HOME_STATE.with(|slot| {
        let mut s = slot.borrow_mut();
        s.owner = owner as usize;
        s.font_family = font_family.to_owned();
        s.items = items;
    });
}

pub(crate) fn update_home_item_icon(owner: HWND, row: usize, hicon: HICON) {
    HOME_STATE.with(|slot| {
        let mut s = slot.borrow_mut();
        if s.owner == owner as usize {
            if let Some(item) = s.items.get_mut(row) {
                item.hicon = hicon as usize;
            }
        }
    });
}

pub(crate) fn set_home_chrome_rects(
    owner: HWND,
    search_frame: RECT,
    search_focused: bool,
    preview_card: Option<RECT>,
) {
    HOME_STATE.with(|slot| {
        let mut s = slot.borrow_mut();
        s.owner = owner as usize;
        s.search_frame = search_frame;
        s.search_focused = search_focused;
        s.preview_card = preview_card;
    });
}

pub(crate) fn set_home_empty_state(
    owner: HWND,
    kind: Option<HomeEmptyKind>,
    rect: Option<RECT>,
    title: &str,
    subtitle: &str,
) {
    HOME_STATE.with(|slot| {
        let mut s = slot.borrow_mut();
        s.owner = owner as usize;
        s.empty_kind = kind;
        s.empty_rect = rect;
        s.empty_title = title.to_owned();
        s.empty_subtitle = subtitle.to_owned();
    });
}

pub(crate) fn set_home_search_focused(owner: HWND, focused: bool) {
    HOME_STATE.with(|slot| {
        let mut s = slot.borrow_mut();
        if s.owner == owner as usize {
            s.search_focused = focused;
        }
    });
}

pub(crate) fn set_home_empty_kind(owner: HWND, kind: Option<HomeEmptyKind>) {
    HOME_STATE.with(|slot| {
        let mut s = slot.borrow_mut();
        s.owner = owner as usize;
        s.empty_kind = kind;
    });
}

pub(crate) fn set_home_empty_rect(owner: HWND, rect: RECT) {
    HOME_STATE.with(|slot| {
        let mut s = slot.borrow_mut();
        s.owner = owner as usize;
        s.empty_rect = Some(rect);
    });
}

pub(crate) fn item_visual(owner: HWND, row: usize) -> Option<ActionVisual> {
    HOME_STATE.with(|slot| {
        let s = slot.borrow();
        (s.owner == owner as usize).then(|| s.items.get(row).cloned()).flatten()
    })
}

pub(crate) fn font_family() -> String {
    HOME_STATE.with(|slot| slot.borrow().font_family.clone())
}

fn rect_to_dip(r: RECT, dpi: u32) -> RectF {
    let scale = 96.0 / dpi.max(96) as f32;
    RectF::new(
        r.left as f32 * scale,
        r.top as f32 * scale,
        (r.right - r.left).max(0) as f32 * scale,
        (r.bottom - r.top).max(0) as f32 * scale,
    )
}

/// Paint the Home window background, Fluent search card, optional preview card container,
/// and modern vector empty state via double-buffered Direct2D.
pub(crate) unsafe fn paint_home_background(
    hwnd: HWND,
    dc: HDC,
    client: RECT,
    dpi: u32,
    tokens: UiTokens,
) -> bool {
    let state = HOME_STATE.with(|slot| {
        let s = slot.borrow();
        (s.owner == hwnd as usize).then(|| s.clone())
    });
    let Some(state) = state else { return false; };

    ui_d2d::paint_buffered(dc, client, dpi, &state.font_family, |c| {
        c.clear(tokens.bg);
        // Subtle 1px inner top highlight for Win11 glass depth.
        let top_glint = if tokens.dark {
            Rgba::rgba(255, 255, 255, 18)
        } else {
            Rgba::rgba(255, 255, 255, 190)
        };
        c.fill_rect(RectF::new(0.0, 0.0, c.width(), 1.0), top_glint);

        // Fluent 52 DIP rounded search card (no internal magnifier per v08).
        let search_r = rect_to_dip(state.search_frame, dpi);
        if !search_r.is_empty() {
            c.draw_search_card(search_r, state.search_focused, tokens);
        }

        // Inline preview rounded paper card behind preview controls.
        if let Some(preview) = state.preview_card {
            let pr = rect_to_dip(preview, dpi);
            if !pr.is_empty() {
                c.draw_soft_shadow(pr, 12.0, tokens);
                c.fill_rounded_rect(pr, 12.0, tokens.paper);
                c.stroke_rounded_rect(pr, 12.0, 1.0, tokens.edge);
            }
        }

        // Modern vector empty state badge directly above the empty caption.
        if let (Some(kind), Some(er)) = (state.empty_kind, state.empty_rect) {
            let badge = rect_to_dip(er, dpi);
            if badge.w >= 24.0 && badge.h >= 24.0 {
                c.fill_rounded_rect(badge, badge.w.min(badge.h) * 0.5, tokens.surface);
                let icon = match kind {
                    HomeEmptyKind::Recent => UiIcon::Clock,
                    HomeEmptyKind::NoMatches => UiIcon::Search,
                };
                let inset = (badge.w.min(badge.h) * 0.24).max(6.0);
                draw_icon(c, icon, badge.inset(inset, inset), tokens.note);
            }
        }
    })
}

/// Paint a v08 6-column grouped card tile in the Home results view via Direct2D.
pub(crate) unsafe fn paint_grouped_tile(
    owner: HWND,
    dc: HDC,
    cell: RECT,
    dpi: u32,
    tokens: UiTokens,
    visual: &ActionVisual,
    selected: bool,
    hot: bool,
    focused: bool,
) -> bool {
    let _ = owner;
    let family = font_family();
    ui_d2d::paint_buffered(dc, cell, dpi, &family, |c| {
        let w = c.width();
        let h = c.height();
        c.clear(tokens.bg);
        let card = RectF::new(3.0, 3.0, (w - 6.0).max(1.0), (h - 6.0).max(1.0));
        let radius = 10.0;

        if selected {
            c.draw_soft_shadow(card, radius, tokens);
            c.fill_rounded_rect(card, radius, tokens.paper);
            let stroke = if focused { tokens.cta.with_alpha(0.65) } else { tokens.line };
            c.stroke_rounded_rect(card, radius, 1.0, stroke);
        } else if hot {
            c.fill_rounded_rect(card, radius, tokens.hover);
        }

        // Top-right enter return glyph (`↵`) on selected tile, matching QingDock-UI-v08.png.
        if selected && card.w >= 54.0 {
            let enter_r = RectF::new(card.right() - 20.0, card.y + 6.0, 13.0, 13.0);
            draw_icon(c, UiIcon::CornerDownLeft, enter_r, tokens.blue.with_alpha(0.75));
        }

        // Centered 38x38 app HICON or 40x40 soft colored v08 semantic icon box.
        let icon_s = if visual.hicon != 0 { 36.0 } else { 38.0 };
        let icon_x = card.x + (card.w - icon_s) * 0.5;
        let icon_y = card.y + ((card.h - 24.0) - icon_s).max(8.0) * 0.48;
        let icon_r = RectF::new(icon_x, icon_y, icon_s, icon_s);
        let drew_hicon = visual.hicon != 0 && c.draw_hicon(visual.hicon as HICON, icon_r);
        if !drew_hicon {
            c.draw_icon_box(icon_r, 10.0, visual.tone, tokens, |c, gr, fg| {
                draw_icon(c, visual.icon, gr, fg);
            });
        }

        // Centered single-line title with DirectWrite bold blue hit highlighting.
        let label = if visual.short_title.is_empty() { &visual.title } else { &visual.short_title };
        let text_r = RectF::new(card.x + 5.0, icon_r.bottom() + 5.0, (card.w - 10.0).max(1.0), (card.bottom() - icon_r.bottom() - 7.0).max(16.0));
        let fg = if selected { tokens.blue } else { tokens.ink };
        let weight = if selected { TextWeight::SemiBold } else { TextWeight::Medium };
        c.draw_text_marked(
            label,
            text_r,
            12.5,
            weight,
            TextAlign::Center,
            false,
            true,
            fg,
            &visual.marks,
            tokens.cta,
        );
    })
}

/// Paint a v08 single-column list row in the Home results view via Direct2D.
pub(crate) unsafe fn paint_list_row(
    owner: HWND,
    dc: HDC,
    row_rect: RECT,
    dpi: u32,
    tokens: UiTokens,
    visual: &ActionVisual,
    selected: bool,
    hot: bool,
    focused: bool,
) -> bool {
    let _ = owner;
    let family = font_family();
    ui_d2d::paint_buffered(dc, row_rect, dpi, &family, |c| {
        let w = c.width();
        let h = c.height();
        c.clear(tokens.bg);
        let card = RectF::new(2.0, 2.0, (w - 4.0).max(1.0), (h - 4.0).max(1.0));
        let radius = 9.0;

        if selected {
            c.fill_rounded_rect(card, radius, tokens.selection);
            if focused {
                c.stroke_rounded_rect(card, radius, 1.0, tokens.cta.with_alpha(0.55));
            } else {
                c.stroke_rounded_rect(card, radius, 1.0, tokens.blue.with_alpha(0.18));
            }
            // Win11 left accent indicator bar.
            let bar_h = (card.h * 0.44).clamp(12.0, 20.0);
            let bar = RectF::new(card.x + 3.0, card.y + (card.h - bar_h) * 0.5, 3.0, bar_h);
            c.fill_rounded_rect(bar, 1.5, tokens.cta);
        } else if hot {
            c.fill_rounded_rect(card, radius, tokens.hover);
        }

        // Left icon box or high-res HICON.
        let icon_s = (card.h - 10.0).clamp(22.0, 32.0);
        let icon_r = RectF::new(card.x + 12.0, card.y + (card.h - icon_s) * 0.5, icon_s, icon_s);
        let drew_hicon = visual.hicon != 0 && c.draw_hicon(visual.hicon as HICON, icon_r);
        if !drew_hicon {
            c.draw_icon_box(icon_r, 8.0, visual.tone, tokens, |c, gr, fg| {
                draw_icon(c, visual.icon, gr, fg);
            });
        }

        // Right-side `Enter` kbd badge on selected row + muted owner subtitle.
        let mut right_edge = card.right() - 10.0;
        if selected && card.w >= 210.0 {
            let kbd_w = 42.0;
            let kbd_h = 22.0;
            let kbd = RectF::new(right_edge - kbd_w, card.y + (card.h - kbd_h) * 0.5, kbd_w, kbd_h);
            c.draw_kbd_chip(kbd, "Enter", tokens);
            right_edge = kbd.x - 10.0;
        }
        if !visual.subtitle.is_empty() && card.w >= 180.0 {
            let sub_w = 104.0f32.min((right_edge - icon_r.right() - 80.0).max(0.0));
            if sub_w >= 44.0 {
                let sub_r = RectF::new(right_edge - sub_w, card.y, sub_w, card.h);
                c.draw_text(
                    &visual.subtitle,
                    sub_r,
                    12.0,
                    TextWeight::Normal,
                    TextAlign::Right,
                    false,
                    true,
                    tokens.note,
                );
                right_edge = sub_r.x - 10.0;
            }
        }

        // Main title with bold blue match highlights.
        let title_x = icon_r.right() + 11.0;
        let title_r = RectF::new(title_x, card.y, (right_edge - title_x).max(16.0), card.h);
        let fg = if selected { tokens.blue } else { tokens.ink };
        let weight = if selected { TextWeight::SemiBold } else { TextWeight::Medium };
        c.draw_text_marked(
            &visual.title,
            title_r,
            14.0,
            weight,
            TextAlign::Left,
            false,
            true,
            fg,
            &visual.marks,
            tokens.cta,
        );
    })
}

/// Paint a modern Fluent icon button (e.g. Home gear settings, clear `×`, help `?`, `⋯`).
pub(crate) unsafe fn paint_icon_button(
    dc: HDC,
    rect: RECT,
    dpi: u32,
    tokens: UiTokens,
    icon: UiIcon,
    bg_surface: Rgba,
    card_style: bool,
    pressed: bool,
    focused: bool,
    disabled: bool,
) -> bool {
    let family = font_family();
    ui_d2d::paint_buffered(dc, rect, dpi, &family, |c| {
        let w = c.width();
        let h = c.height();
        c.clear(bg_surface);
        let box_r = RectF::new(1.0, 1.0, (w - 2.0).max(1.0), (h - 2.0).max(1.0));
        let radius = if card_style { 10.0 } else { 7.0 };
        if card_style {
            let fill = if pressed { tokens.selection } else { tokens.card };
            c.fill_rounded_rect(box_r, radius, fill);
            let border = if focused { tokens.cta } else { tokens.edge };
            c.stroke_rounded_rect(box_r, radius, 1.0, border);
        } else if pressed {
            c.fill_rounded_rect(box_r, radius, tokens.hover);
        } else if focused {
            c.stroke_rounded_rect(box_r, radius, 1.5, tokens.cta);
        }
        let icon_s = (box_r.w.min(box_r.h) * 0.52).clamp(13.0, 20.0);
        let ir = RectF::new(
            box_r.x + (box_r.w - icon_s) * 0.5,
            box_r.y + (box_r.h - icon_s) * 0.5,
            icon_s,
            icon_s,
        );
        let fg = if disabled {
            tokens.note.with_alpha(0.5)
        } else if pressed || focused {
            tokens.blue
        } else {
            tokens.muted
        };
        draw_icon(c, icon, ir, fg);
    })
}

/// Paint a modern Fluent text/pill button (primary CTA, subtle secondary, or flat blue link).
pub(crate) unsafe fn paint_fluent_button(
    dc: HDC,
    rect: RECT,
    dpi: u32,
    tokens: UiTokens,
    label: &str,
    primary: bool,
    flat_link: bool,
    on_paper: bool,
    pressed: bool,
    focused: bool,
    disabled: bool,
) -> bool {
    let family = font_family();
    ui_d2d::paint_buffered(dc, rect, dpi, &family, |c| {
        let w = c.width();
        let h = c.height();
        let outer_bg = if on_paper { tokens.paper } else { tokens.bg };
        c.clear(outer_bg);
        let btn = RectF::new(1.0, 1.0, (w - 2.0).max(1.0), (h - 2.0).max(1.0));
        let radius = 7.0;
        let (fill, border, fg) = if flat_link {
            (
                if pressed { tokens.soft } else { outer_bg },
                if focused { tokens.cta } else { Rgba::rgba(0, 0, 0, 0) },
                if disabled { tokens.note } else { tokens.blue },
            )
        } else if primary {
            (
                if pressed { tokens.blue } else { tokens.cta },
                if focused { tokens.ink.with_alpha(0.4) } else { Rgba::rgba(0, 0, 0, 0) },
                tokens.on_cta,
            )
        } else {
            (
                if pressed { tokens.selection } else if on_paper { tokens.surface } else { tokens.paper },
                if focused { tokens.cta } else { tokens.line },
                if disabled { tokens.note } else { tokens.ink },
            )
        };
        c.fill_rounded_rect(btn, radius, fill);
        if border.a > 0.0 {
            c.stroke_rounded_rect(btn, radius, 1.0, border);
        }
        let text_r = btn.inset(6.0, 0.0);
        c.draw_text(
            label,
            text_r,
            12.5,
            if primary || flat_link { TextWeight::Medium } else { TextWeight::Normal },
            TextAlign::Center,
            false,
            true,
            fg,
        );
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn semantic_classifier_assigns_distinct_v08_icons_and_tones() {
        assert_eq!(classify_label("润色文字"), (UiIcon::Sparkles, IconTone::Violet, "AI Anywhere"));
        assert_eq!(classify_label("翻译"), (UiIcon::Languages, IconTone::Green, "内置翻译"));
        assert_eq!(classify_label("格式化 JSON"), (UiIcon::Terminal, IconTone::Blue, "快捷指令"));
        assert_eq!(classify_label("系统资源速览"), (UiIcon::Activity, IconTone::Green, "系统工具"));
        assert_eq!(classify_label("拆解网址"), (UiIcon::Link, IconTone::Blue, "网址拆解"));
        assert_eq!(classify_label("轻坞设置"), (UiIcon::Settings, IconTone::Blue, "轻坞设置"));
    }
}
