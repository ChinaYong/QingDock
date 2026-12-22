//! Direct2D + DirectWrite modern renderer for the QingDock Super Panel (`View::Pick`).
//!
//! Renders the v08 compact 354 DIP floating card with:
//! - Header icon box + bold summary + subtle divider
//! - Segmented List / Grid layout toggle + menu icon
//! - Dedicated rounded auto-translation card (word head + phonetic + body + 3 icon buttons)
//! - 4-column colored icon-box tile grid & spacious 40 DIP compact action list

use crate::{
    ui_d2d::{self, TextAlign, TextWeight},
    ui_home::{self, ActionVisual},
    ui_icons::{draw_icon, UiIcon},
    ui_tokens::{IconTone, RectF, Rgba, UiTokens},
};
use std::cell::RefCell;
use windows_sys::Win32::{
    Foundation::{HWND, RECT},
    Graphics::Gdi::HDC,
    UI::WindowsAndMessaging::HICON,
};

#[derive(Clone, Default)]
pub(crate) struct PickPaintState {
    pub owner: usize,
    pub header_icon: Option<UiIcon>,
    pub header_tone: Option<IconTone>,
    pub header_rect: RECT,
    pub divider_y: i32,
    pub translation_card: Option<RECT>,
    pub translation_meta: String,
    pub translation_head: String,
    pub translation_extra: String,
    pub translation_body: String,
    pub items: Vec<ActionVisual>,
}

thread_local! {
    static PICK_STATE: RefCell<PickPaintState> = RefCell::new(PickPaintState::default());
}

/// Parse raw Super Panel translation text into `(meta_header, word_head, phonetic_extra, body)`.
/// Handles formats like `"离线机翻 · composer /kəmˈpəʊzə(r)/\nn. 作曲家"` or `"机器翻译\n译文"`.
pub(crate) fn parse_translation_display(raw: &str) -> (String, String, String, String) {
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        return ("机器翻译".to_owned(), String::new(), String::new(), String::new());
    }
    let mut lines = trimmed.lines().map(str::trim).filter(|l| !l.is_empty());
    let first = lines.next().unwrap_or("");
    let rest: Vec<&str> = lines.collect();
    if rest.is_empty() {
        // Single-line text: try splitting `"引擎：译文"` or `"引擎 · 译文"`.
        if let Some((meta, body)) = first.split_once("：").or_else(|| first.split_once(": ")) {
            return (meta.trim().to_owned(), String::new(), String::new(), body.trim().to_owned());
        }
        return ("自动翻译".to_owned(), String::new(), String::new(), first.to_owned());
    }
    let meta = first.to_owned();
    if rest.len() >= 2 {
        let lex = rest[0];
        let body = rest[1..].join("\n");
        if let Some(slash) = lex.find('/') {
            let head = lex[..slash].trim().to_owned();
            let extra = lex[slash..].trim().to_owned();
            return (meta, head, extra, body);
        }
        if let Some((head, extra)) = lex.split_once("  ") {
            return (meta, head.trim().to_owned(), extra.trim().to_owned(), body);
        }
        return (meta, lex.to_owned(), String::new(), body);
    }
    (meta, String::new(), String::new(), rest[0].to_owned())
}

pub(crate) fn set_pick_visuals(owner: HWND, items: Vec<ActionVisual>) {
    PICK_STATE.with(|slot| {
        let mut s = slot.borrow_mut();
        s.owner = owner as usize;
        s.items = items;
    });
}

pub(crate) fn set_pick_chrome(
    owner: HWND,
    header_icon: UiIcon,
    header_tone: IconTone,
    header_rect: RECT,
    divider_y: i32,
    translation_card: Option<RECT>,
    translation_raw: &str,
) {
    let (meta, head, extra, body) = if translation_card.is_some() {
        parse_translation_display(translation_raw)
    } else {
        (String::new(), String::new(), String::new(), String::new())
    };
    PICK_STATE.with(|slot| {
        let mut s = slot.borrow_mut();
        s.owner = owner as usize;
        s.header_icon = Some(header_icon);
        s.header_tone = Some(header_tone);
        s.header_rect = header_rect;
        s.divider_y = divider_y;
        s.translation_card = translation_card;
        s.translation_meta = meta;
        s.translation_head = head;
        s.translation_extra = extra;
        s.translation_body = body;
    });
}

pub(crate) fn pick_visual(owner: HWND, row: usize) -> Option<ActionVisual> {
    PICK_STATE.with(|slot| {
        let s = slot.borrow();
        (s.owner == owner as usize).then(|| s.items.get(row).cloned()).flatten()
    })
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

/// Paint the Super Panel background, header icon box, divider, and rounded auto-translation card.
pub(crate) unsafe fn paint_pick_background(
    hwnd: HWND,
    dc: HDC,
    client: RECT,
    dpi: u32,
    tokens: UiTokens,
) -> bool {
    let state = PICK_STATE.with(|slot| {
        let s = slot.borrow();
        (s.owner == hwnd as usize).then(|| s.clone())
    });
    let Some(state) = state else { return false; };
    let family = ui_home::font_family();

    ui_d2d::paint_buffered(dc, client, dpi, &family, |c| {
        c.clear(tokens.bg);
        let scale = 96.0 / dpi.max(96) as f32;

        // Subtle inner top border glint.
        let glint = if tokens.dark {
            Rgba::rgba(255, 255, 255, 22)
        } else {
            Rgba::rgba(255, 255, 255, 200)
        };
        c.fill_rect(RectF::new(0.0, 0.0, c.width(), 1.0), glint);

        // Header left soft colored icon badge (`.pickhead .box`).
        if let (Some(icon), Some(tone)) = (state.header_icon, state.header_tone) {
            let hr = rect_to_dip(state.header_rect, dpi);
            if !hr.is_empty() {
                let side = 28.0f32.min(hr.h).max(20.0);
                let icon_box = RectF::new(hr.x, hr.y + (hr.h - side) * 0.5, side, side);
                c.draw_icon_box(icon_box, 7.0, tone, tokens, |c, gr, fg| {
                    draw_icon(c, icon, gr, fg);
                });
            }
        }

        // Crisp 1px header bottom divider.
        if state.divider_y > 0 {
            let dy = state.divider_y as f32 * scale;
            c.fill_rect(RectF::new(12.0, dy, (c.width() - 24.0).max(0.0), 1.0), tokens.edge);
        }

        // Dedicated rounded auto-translation card (`.autoTranslate`).
        if let Some(card_px) = state.translation_card {
            let card = rect_to_dip(card_px, dpi);
            if !card.is_empty() {
                c.draw_soft_shadow(card, 10.0, tokens);
                c.fill_rounded_rect(card, 10.0, tokens.paper);
                c.stroke_rounded_rect(card, 10.0, 1.0, tokens.edge);

                // Top header strip: Languages icon + engine/kind label.
                let icon_r = RectF::new(card.x + 11.0, card.y + 9.0, 14.0, 14.0);
                draw_icon(c, UiIcon::Languages, icon_r, tokens.blue);
                let meta_r = RectF::new(icon_r.right() + 6.0, card.y + 7.0, (card.w - 118.0).max(40.0), 18.0);
                c.draw_text(
                    &state.translation_meta,
                    meta_r,
                    11.5,
                    TextWeight::Medium,
                    TextAlign::Left,
                    false,
                    true,
                    tokens.note,
                );

                // Optional word head + phonetic line.
                let mut body_y = card.y + 28.0;
                if !state.translation_head.is_empty() {
                    let head_text = if state.translation_extra.is_empty() {
                        state.translation_head.clone()
                    } else {
                        format!("{}  {}", state.translation_head, state.translation_extra)
                    };
                    let head_len = state.translation_head.encode_utf16().count() as u32;
                    let lex_r = RectF::new(card.x + 11.0, body_y, (card.w - 22.0).max(20.0), 20.0);
                    c.draw_text_marked(
                        &head_text,
                        lex_r,
                        13.5,
                        TextWeight::Normal,
                        TextAlign::Left,
                        false,
                        true,
                        tokens.note,
                        &[(0, head_len)],
                        tokens.ink,
                    );
                    body_y += 22.0;
                }

                // Multi-line translated body.
                if !state.translation_body.is_empty() {
                    let body_h = (card.bottom() - body_y - 8.0).max(16.0);
                    let body_r = RectF::new(card.x + 11.0, body_y, (card.w - 22.0).max(20.0), body_h);
                    c.draw_text(
                        &state.translation_body,
                        body_r,
                        13.0,
                        TextWeight::Normal,
                        TextAlign::Left,
                        true,
                        false,
                        tokens.ink,
                    );
                }
            }
        }
    })
}

/// Paint the `SS_OWNERDRAW` translation card body inside the Super Panel.
pub(crate) unsafe fn paint_pick_translation_body(
    hwnd: HWND,
    dc: HDC,
    rect: RECT,
    dpi: u32,
    tokens: UiTokens,
) -> bool {
    let state = PICK_STATE.with(|slot| {
        let s = slot.borrow();
        (s.owner == hwnd as usize).then(|| s.clone())
    });
    let Some(state) = state else { return false; };
    let family = ui_home::font_family();
    ui_d2d::paint_buffered(dc, rect, dpi, &family, |c| {
        let w = c.width();
        let h = c.height();
        c.clear(tokens.paper);
        let mut y = 2.0f32;
        if !state.translation_head.is_empty() {
            let head_text = if state.translation_extra.is_empty() {
                state.translation_head.clone()
            } else {
                format!("{}  {}", state.translation_head, state.translation_extra)
            };
            let head_len = state.translation_head.encode_utf16().count() as u32;
            c.draw_text_marked(
                &head_text,
                RectF::new(0.0, y, w, 20.0),
                13.5,
                TextWeight::Normal,
                TextAlign::Left,
                false,
                true,
                tokens.note,
                &[(0, head_len)],
                tokens.ink,
            );
            y += 22.0;
        }
        if !state.translation_body.is_empty() {
            c.draw_text(
                &state.translation_body,
                RectF::new(0.0, y, w, (h - y).max(16.0)),
                13.0,
                TextWeight::Normal,
                TextAlign::Left,
                true,
                false,
                tokens.ink,
            );
        }
    })
}

/// Paint a Super Panel 4-column grouped action tile via Direct2D.
pub(crate) unsafe fn paint_pick_tile(
    dc: HDC,
    cell: RECT,
    dpi: u32,
    tokens: UiTokens,
    visual: &ActionVisual,
    selected: bool,
    hot: bool,
) -> bool {
    let family = ui_home::font_family();
    ui_d2d::paint_buffered(dc, cell, dpi, &family, |c| {
        let w = c.width();
        let h = c.height();
        c.clear(tokens.bg);
        let card = RectF::new(2.0, 2.0, (w - 4.0).max(1.0), (h - 4.0).max(1.0));
        let radius = 8.0;

        if selected {
            c.draw_soft_shadow(card, radius, tokens);
            c.fill_rounded_rect(card, radius, tokens.paper);
            c.stroke_rounded_rect(card, radius, 1.0, tokens.line);
        } else if hot {
            c.fill_rounded_rect(card, radius, tokens.hover);
        }

        let icon_s = 30.0f32.min(card.h - 28.0).max(22.0);
        let icon_r = RectF::new(
            card.x + (card.w - icon_s) * 0.5,
            card.y + ((card.h - 22.0) - icon_s).max(6.0) * 0.5,
            icon_s,
            icon_s,
        );
        let drew_hicon = visual.hicon != 0 && c.draw_hicon(visual.hicon as HICON, icon_r);
        if !drew_hicon {
            c.draw_icon_box(icon_r, 8.0, visual.tone, tokens, |c, gr, fg| {
                draw_icon(c, visual.icon, gr, fg);
            });
        }

        let label = if visual.short_title.is_empty() { &visual.title } else { &visual.short_title };
        let text_r = RectF::new(
            card.x + 3.0,
            icon_r.bottom() + 4.0,
            (card.w - 6.0).max(1.0),
            (card.bottom() - icon_r.bottom() - 6.0).max(15.0),
        );
        c.draw_text(
            label,
            text_r,
            11.5,
            if selected { TextWeight::SemiBold } else { TextWeight::Normal },
            TextAlign::Center,
            false,
            true,
            if selected { tokens.blue } else { tokens.ink },
        );
    })
}

/// Paint a Super Panel compact list action row via Direct2D.
pub(crate) unsafe fn paint_pick_row(
    dc: HDC,
    row_rect: RECT,
    dpi: u32,
    tokens: UiTokens,
    visual: &ActionVisual,
    selected: bool,
    focused: bool,
) -> bool {
    let family = ui_home::font_family();
    ui_d2d::paint_buffered(dc, row_rect, dpi, &family, |c| {
        let w = c.width();
        let h = c.height();
        c.clear(tokens.bg);
        let card = RectF::new(1.0, 1.0, (w - 2.0).max(1.0), (h - 2.0).max(1.0));
        let radius = 8.0;

        if selected {
            c.fill_rounded_rect(card, radius, tokens.selection);
            if focused {
                c.stroke_rounded_rect(card, radius, 1.0, tokens.cta.with_alpha(0.6));
            }
            let bar_h = (card.h * 0.45).clamp(10.0, 16.0);
            c.fill_rounded_rect(
                RectF::new(card.x + 2.5, card.y + (card.h - bar_h) * 0.5, 2.5, bar_h),
                1.25,
                tokens.cta,
            );
        }

        let icon_s = (card.h - 10.0).clamp(20.0, 26.0);
        let icon_r = RectF::new(card.x + 10.0, card.y + (card.h - icon_s) * 0.5, icon_s, icon_s);
        let drew_hicon = visual.hicon != 0 && c.draw_hicon(visual.hicon as HICON, icon_r);
        if !drew_hicon {
            c.draw_icon_box(icon_r, 6.5, visual.tone, tokens, |c, gr, fg| {
                draw_icon(c, visual.icon, gr, fg);
            });
        }

        let mut right_edge = card.right() - 8.0;
        if selected {
            let chev = RectF::new(right_edge - 14.0, card.y + (card.h - 14.0) * 0.5, 14.0, 14.0);
            draw_icon(c, UiIcon::ChevronRight, chev, tokens.blue.with_alpha(0.8));
            right_edge = chev.x - 4.0;
        }
        if !visual.subtitle.is_empty() && card.w >= 170.0 {
            let sub_w = 64.0f32.min((right_edge - icon_r.right() - 60.0).max(0.0));
            if sub_w >= 34.0 {
                let sub_r = RectF::new(right_edge - sub_w, card.y, sub_w, card.h);
                c.draw_text(
                    &visual.subtitle,
                    sub_r,
                    11.5,
                    TextWeight::Normal,
                    TextAlign::Right,
                    false,
                    true,
                    tokens.note,
                );
                right_edge = sub_r.x - 6.0;
            }
        }

        let title_x = icon_r.right() + 9.0;
        let title_r = RectF::new(title_x, card.y, (right_edge - title_x).max(16.0), card.h);
        c.draw_text(
            &visual.title,
            title_r,
            13.5,
            if selected { TextWeight::SemiBold } else { TextWeight::Medium },
            TextAlign::Left,
            false,
            true,
            if selected { tokens.blue } else { tokens.ink },
        );
    })
}

/// Paint the Super Panel segmented List / Grid layout toggle button via Direct2D.
pub(crate) unsafe fn paint_pick_layout_toggle(
    dc: HDC,
    rect: RECT,
    dpi: u32,
    tokens: UiTokens,
    grid_active: bool,
    pressed: bool,
    focused: bool,
) -> bool {
    let family = ui_home::font_family();
    ui_d2d::paint_buffered(dc, rect, dpi, &family, |c| {
        let w = c.width();
        let h = c.height();
        c.clear(tokens.bg);
        let track = RectF::new(0.5, 1.0, (w - 1.0).max(1.0), (h - 2.0).max(1.0));
        c.fill_rounded_rect(track, 7.0, tokens.surface);
        if focused {
            c.stroke_rounded_rect(track, 7.0, 1.0, tokens.cta);
        }
        let half = ((track.w - 6.0) * 0.5).max(10.0);
        let left_slot = RectF::new(track.x + 2.5, track.y + 2.5, half, (track.h - 5.0).max(8.0));
        let right_slot = RectF::new(left_slot.right() + 1.0, track.y + 2.5, half, left_slot.h);
        let active_slot = if grid_active { right_slot } else { left_slot };
        c.fill_rounded_rect(active_slot, 5.0, if pressed { tokens.selection } else { tokens.paper });
        c.stroke_rounded_rect(active_slot, 5.0, 0.75, tokens.edge);

        let icon_s = (left_slot.h * 0.65).clamp(11.0, 15.0);
        let center_in = |r: RectF| RectF::new(r.x + (r.w - icon_s) * 0.5, r.y + (r.h - icon_s) * 0.5, icon_s, icon_s);
        draw_icon(c, UiIcon::LayoutList, center_in(left_slot), if !grid_active { tokens.blue } else { tokens.muted });
        draw_icon(c, UiIcon::LayoutGrid, center_in(right_slot), if grid_active { tokens.blue } else { tokens.muted });
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn translation_parser_extracts_meta_word_phonetic_and_body() {
        let (meta, head, extra, body) = parse_translation_display(
            "单词 · 机器翻译\ncomposer /kəmˈpəʊzə(r)/\nn. 作曲家，作曲者，创作者",
        );
        assert_eq!(meta, "单词 · 机器翻译");
        assert_eq!(head, "composer");
        assert_eq!(extra, "/kəmˈpəʊzə(r)/");
        assert_eq!(body, "n. 作曲家，作曲者，创作者");

        let (meta2, head2, extra2, body2) = parse_translation_display("离线机翻：你好，世界");
        assert_eq!(meta2, "离线机翻");
        assert!(head2.is_empty());
        assert!(extra2.is_empty());
        assert_eq!(body2, "你好，世界");
    }
}
