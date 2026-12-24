//! Summary and compact layout for the read-only Selection Panel.

use crate::host_input::{HostInput, InputKind, ShellItemKind};

pub(crate) const MAX_FILE_NAME_CHARS: usize = 20;
pub(crate) const MAX_REASON_CHARS: usize = 22;
// v08 modern compact floating card uses a 354 DIP frame.
pub(crate) const PANEL_OUTER_WIDTH_DIP: i32 = 354;
pub(crate) const PANEL_MIN_HEIGHT_DIP: i32 = 116;
pub(crate) const PANEL_ROW_HEIGHT_DIP: i32 = 40;
pub(crate) const PANEL_MAX_VISIBLE_ROWS: usize = 6;
pub(crate) const PANEL_BORDER_PX: i32 = 1;

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub(crate) struct LayoutRect {
    pub x: i32,
    pub y: i32,
    pub width: i32,
    pub height: i32,
}

impl LayoutRect {
    #[cfg_attr(not(test), allow(dead_code))]
    pub(crate) fn right(self) -> i32 {
        self.x + self.width
    }

    #[cfg_attr(not(test), allow(dead_code))]
    pub(crate) fn bottom(self) -> i32 {
        self.y + self.height
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct PanelLayoutInput {
    pub dpi: u32,
    pub item_count: usize,
    pub has_hint: bool,
    pub has_copy: bool,
    pub has_status: bool,
    pub has_translation: bool,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct PanelLayout {
    pub window_width: i32,
    pub window_height: i32,
    #[cfg_attr(not(test), allow(dead_code))]
    pub client_width: i32,
    #[cfg_attr(not(test), allow(dead_code))]
    pub client_height: i32,
    #[cfg_attr(not(test), allow(dead_code))]
    pub row_height: i32,
    #[cfg_attr(not(test), allow(dead_code))]
    pub visible_rows: usize,
    pub title: LayoutRect,
    pub more: LayoutRect,
    pub layout_toggle: LayoutRect,
    pub hint: LayoutRect,
    pub list: LayoutRect,
    pub copy: LayoutRect,
    pub pin: LayoutRect,
    pub status: LayoutRect,
    pub translation: LayoutRect,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum PanelState {
    NoInput,
    Ready,
    Unavailable,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct PanelView {
    #[cfg_attr(not(test), allow(dead_code))]
    pub state: PanelState,
    pub title: String,
    pub reason: Option<String>,
    pub empty_hint: &'static str,
    pub show_copy_button: bool,
    pub show_list: bool,
    pub show_hint: bool,
    pub show_pin_button: bool,
}

impl PanelView {
    pub(crate) fn hint_text(&self) -> &str {
        self.reason.as_deref().unwrap_or(self.empty_hint)
    }
}

pub(crate) struct PanelSnapshot<'a> {
    pub text: &'a str,
    pub object: &'a HostInput,
    pub file_kinds: &'a [ShellItemKind],
    pub error: Option<&'a str>,
    pub has_items: bool,
}

pub(crate) fn build_view(snapshot: &PanelSnapshot<'_>) -> PanelView {
    let has_text = !snapshot.text.trim().is_empty();
    let has_object = snapshot.object.kind() != InputKind::None;

    let (state, title, reason) = if let Some(error) = snapshot.error {
        (
            PanelState::Unavailable,
            "未能读取选区".to_owned(),
            Some(compact_reason(error)),
        )
    } else if has_object {
        (
            PanelState::Ready,
            object_summary(snapshot.object, snapshot.file_kinds),
            None,
        )
    } else if has_text {
        (
            PanelState::Ready,
            format!("已选中 {} 个字符", snapshot.text.chars().count()),
            None,
        )
    } else {
        (PanelState::NoInput, "快捷菜单".to_owned(), None)
    };

    let empty_hint = if has_text || has_object {
        "没有匹配的动作。"
    } else {
        "当前没有可用的快捷动作。"
    };
    let available = state != PanelState::Unavailable;

    PanelView {
        state,
        title,
        reason,
        empty_hint,
        show_copy_button: available && has_text,
        show_list: available && snapshot.has_items,
        show_hint: !available || !snapshot.has_items,
        show_pin_button: available && snapshot.has_items,
    }
}

pub(crate) fn validate_captured_text(
    result: Result<Option<String>, String>,
) -> Result<Option<String>, String> {
    match result {
        Ok(Some(text)) if !text.trim().is_empty() => match HostInput::text(text) {
            Ok(HostInput::Text(bounded)) => Ok(Some(bounded.into_string())),
            Ok(_) => Ok(None),
            Err(error) => Err(error.to_string()),
        },
        Ok(_) => Ok(None),
        Err(error) => Err(error),
    }
}

/// Produce a short, single-line, persistent reason suitable for compact panel
/// display without leaking verbose diagnostics or overflowing at high DPI.
pub(crate) fn compact_reason(raw: &str) -> String {
    let cleaned = sanitize_single_line(raw);
    if cleaned.is_empty() {
        return "未能读取当前选区".to_owned();
    }
    let first = cleaned
        .split(['。', '；'])
        .next()
        .unwrap_or(&cleaned)
        .trim();
    let trimmed = first
        .strip_suffix("，可手动复制并粘贴")
        .or_else(|| first.strip_suffix("，请手动复制并粘贴"))
        .or_else(|| first.strip_suffix("，请改用手动复制粘贴"))
        .unwrap_or(first)
        .trim();
    let base = if trimmed.is_empty() {
        &cleaned
    } else {
        trimmed
    };
    let compact = match base {
        "没有可读选区" | "无法确认选区" => "可手动复制文字，再到主页粘贴",
        "读取选区超时" => "读取选区超时，可手动复制文字",
        "本次未取得文本选区接口" => "本次未取得选区接口，可手动复制",
        "应用未返回可读的选区范围" => "应用未返回可读范围，可手动复制",
        "无法确认选区的焦点来源" => "选区焦点未确认，可手动复制文字",
        "未能确认同一文档的焦点" => "文档焦点未确认，请在原处重选",
        "未取得同一文档的兼容选区接口" => "未取得文档选区接口，可手动复制",
        "未能核实文档的文字范围" => "文档范围未确认，可手动复制",
        "接口返回对象占位符，选区未核实" => "接口返回了占位符，选区未核实",
        _ => base,
    };
    truncate_chars(compact, MAX_REASON_CHARS)
}

fn object_summary(object: &HostInput, kinds: &[ShellItemKind]) -> String {
    if let Some(files) = object.as_files() {
        if let [path] = files {
            let (verb, label, fallback) = match kinds {
                [ShellItemKind::Folder] => ("已选中", "文件夹", "已选中 1 个文件夹"),
                [ShellItemKind::File] => ("已选中", "文件", "已选中 1 个文件"),
                [ShellItemKind::Unknown] => ("已选中", "项目", "已选中 1 项"),
                _ => ("已接收", "项目", "已接收 1 项"),
            };
            if let Some(name) = path.file_name() {
                let short = truncate_chars(
                    &name
                        .to_string_lossy()
                        .chars()
                        .filter(|c| !c.is_control())
                        .collect::<String>(),
                    MAX_FILE_NAME_CHARS,
                );
                if !short.is_empty() {
                    return format!("{verb}{label}：{short}");
                }
            }
            return fallback.to_owned();
        }
        if kinds.len() != files.len() {
            return format!("已接收 {} 项", files.len());
        }
        let folders = kinds
            .iter()
            .filter(|kind| **kind == ShellItemKind::Folder)
            .count();
        return match folders {
            n if n == files.len() => format!("已选中 {n} 个文件夹"),
            0 if kinds.iter().all(|kind| *kind == ShellItemKind::File) => {
                format!("已选中 {} 个文件", files.len())
            }
            0 => format!("已选中 {} 项", files.len()),
            n => format!("已选中 {} 项（{n} 个文件夹）", files.len()),
        };
    }
    if let Some(image) = object.as_image() {
        return format!("已选中图片 · {} × {}", image.width(), image.height());
    }
    "快捷菜单".to_owned()
}

fn sanitize_single_line(raw: &str) -> String {
    let mut out = String::new();
    let mut pending_space = false;
    for ch in raw.chars() {
        if ch.is_control() || ch.is_whitespace() {
            if !out.is_empty() {
                pending_space = true;
            }
        } else {
            if pending_space {
                out.push(' ');
                pending_space = false;
            }
            out.push(ch);
        }
    }
    out
}

fn truncate_chars(text: &str, max_chars: usize) -> String {
    let mut chars = text.chars();
    let mut short: String = chars.by_ref().take(max_chars).collect();
    if chars.next().is_some() {
        short.push('…');
    }
    short
}

/// Compute a single source of truth for the compact Super Panel's outer window
/// dimensions and child-control geometry across DPI scales.
///
/// The vertical order is strictly:
/// 1. Summary header (`title` + `more`, vertically aligned)
/// 2. Optional reason or no-match hint
/// 3. Action list (up to six visible rows)
/// 4. Optional copy and pin buttons, then operation status
pub(crate) fn compute_layout(
    input: PanelLayoutInput,
    client_size: Option<(i32, i32)>,
) -> PanelLayout {
    compute_pick_layout(input, client_size, None)
}

pub(crate) fn compute_pick_layout(
    input: PanelLayoutInput,
    client_size: Option<(i32, i32)>,
    grid: Option<&GridPlan>,
) -> PanelLayout {
    let dpi = input.dpi.max(96) as i32;
    let px = |dip: i32| dip * dpi / 96;

    let preferred_window_w = grid.map_or(px(PANEL_OUTER_WIDTH_DIP), |plan| plan.window_width.1);
    let preferred_client_w = preferred_window_w - PANEL_BORDER_PX * 2;
    let client_w = client_size.map_or(preferred_client_w, |(w, _)| w.max(1));
    let gutter = px(12);
    let gap = px(8);
    let content_w = (client_w - gutter * 2).max(1);

    let header_h = px(32);
    let visible_rows = input.item_count.min(PANEL_MAX_VISIBLE_ROWS);
    let row_height = px(PANEL_ROW_HEIGHT_DIP).max(1);

    let pref_hint = if input.has_hint { px(22) } else { 0 };
    let pref_list = if let Some(plan) = grid {
        input.item_count.div_ceil(GRID_COLUMNS) as i32 * plan.slot.1
    } else if visible_rows > 0 {
        visible_rows as i32 * row_height + 2
    } else {
        0
    };

    let norm_top_pad = px(10);
    let norm_header_gap = px(10);
    let norm_sec_gap = px(8);
    let footer_h = if input.has_copy || visible_rows > 0 {
        px(30)
    } else {
        0
    };
    let norm_footer_gap = if footer_h > 0 || input.has_status {
        px(8)
    } else {
        0
    };
    let norm_status_gap = if footer_h > 0 { px(6) } else { 0 };
    let full_status_h = px(20);
    let full_translation_h = px(98);
    let translation_gap = px(8);
    let norm_bottom_pad = if input.has_status { px(10) } else { px(12) };

    let section_count = usize::from(pref_hint > 0) + usize::from(pref_list > 0);
    let pref_content_h =
        pref_hint + pref_list + section_count.saturating_sub(1) as i32 * norm_sec_gap;
    let norm_footer_reserve = footer_h
        + if input.has_status {
            norm_status_gap + full_status_h + norm_bottom_pad
        } else {
            norm_bottom_pad
        }
        + if input.has_translation {
            translation_gap + full_translation_h
        } else {
            0
        };
    let mut preferred_client_h = (norm_top_pad
        + header_h
        + norm_header_gap
        + pref_content_h
        + norm_footer_gap
        + norm_footer_reserve)
        .max(px(PANEL_MIN_HEIGHT_DIP));
    if let Some(plan) = grid {
        preferred_client_h = preferred_client_h.max(plan.min_window_height - PANEL_BORDER_PX * 2);
    }
    let client_h = client_size.map_or(preferred_client_h, |(_, h)| h.max(1));

    struct Packed {
        top_pad: i32,
        header_gap: i32,
        sec_gap: i32,
        footer_gap: i32,
        status_gap: i32,
        bottom_pad: i32,
        hint_h: i32,
        list_h: i32,
        status_h: i32,
        translation_h: i32,
    }

    let try_pack = |top_pad: i32,
                    header_gap: i32,
                    sec_gap: i32,
                    footer_gap: i32,
                    status_gap: i32,
                    bottom_pad: i32,
                    use_hint: bool,
                    use_list: bool,
                    use_status: bool,
                    use_translation: bool|
     -> Option<Packed> {
        let use_hint = use_hint && input.has_hint;
        let use_list = use_list && visible_rows > 0;
        let use_status = use_status && input.has_status;

        let y_start = top_pad + header_h + header_gap;
        let st_h = if use_status { full_status_h } else { 0 };
        let tr_h = if use_translation && input.has_translation {
            full_translation_h
        } else {
            0
        };
        let footer_reserve = footer_h
            + if use_status {
                status_gap + st_h + bottom_pad
            } else {
                bottom_pad
            }
            + if tr_h > 0 { translation_gap + tr_h } else { 0 };
        let budget = client_h - y_start - footer_gap - footer_reserve;

        let min_hint = if use_hint { pref_hint } else { 0 };
        let min_list = if !use_list {
            0
        } else if grid.is_some() {
            pref_list
        } else {
            row_height
        };
        let count = usize::from(use_hint) + usize::from(use_list);
        let gaps = count.saturating_sub(1) as i32 * sec_gap;
        let min_total = min_hint + min_list + gaps;
        if budget < min_total {
            return None;
        }

        let list_h = if use_list {
            (budget - min_hint - gaps).min(pref_list)
        } else {
            0
        };
        Some(Packed {
            top_pad,
            header_gap,
            sec_gap,
            footer_gap,
            status_gap,
            bottom_pad,
            hint_h: min_hint,
            list_h,
            status_h: st_h,
            translation_h: tr_h,
        })
    };

    let c_pad = px(4);
    let c_gap = px(4);
    // Preserve the reason or a complete action row as space gets tight.
    let packed = try_pack(
        norm_top_pad,
        norm_header_gap,
        norm_sec_gap,
        norm_footer_gap,
        norm_status_gap,
        norm_bottom_pad,
        true,
        true,
        true,
        true,
    )
    .or_else(|| {
        try_pack(
            c_pad, c_gap, c_gap, c_gap, c_gap, c_pad, true, true, true, true,
        )
    })
    .or_else(|| {
        try_pack(
            c_pad, c_gap, c_gap, c_gap, c_gap, c_pad, true, true, true, false,
        )
    })
    .or_else(|| {
        try_pack(
            c_pad, c_gap, c_gap, c_gap, c_gap, c_pad, true, true, false, false,
        )
    })
    .or_else(|| {
        try_pack(
            c_pad, c_gap, c_gap, c_gap, c_gap, c_pad, true, false, false, false,
        )
    })
    .unwrap_or(Packed {
        top_pad: c_pad,
        header_gap: c_gap,
        sec_gap: c_gap,
        footer_gap: c_gap,
        status_gap: c_gap,
        bottom_pad: c_pad,
        hint_h: 0,
        list_h: 0,
        status_h: 0,
        translation_h: 0,
    });

    let more_w = px(32).min((content_w / 4).max(1));
    let more_x = (client_w - gutter - more_w).max(gutter);
    let toggle_w = if visible_rows > 0 && content_w >= px(180) {
        px(60)
    } else {
        0
    };
    let title_w = (more_x - gap - gutter - if toggle_w > 0 { toggle_w + gap } else { 0 }).max(1);
    let title = LayoutRect {
        x: gutter,
        y: packed.top_pad,
        width: title_w,
        height: header_h,
    };
    let more = LayoutRect {
        x: more_x,
        y: packed.top_pad,
        width: more_w,
        height: header_h,
    };

    let layout_toggle = LayoutRect {
        x: more_x - gap - toggle_w,
        y: packed.top_pad,
        width: toggle_w,
        height: if toggle_w > 0 { header_h } else { 0 },
    };
    let y_start = packed.top_pad + header_h + packed.header_gap;
    let mut y = y_start;
    let mut placed_any = false;
    let mut place_section = |h: i32| -> LayoutRect {
        if h > 0 {
            if placed_any {
                y += packed.sec_gap;
            }
            let rect = LayoutRect {
                x: gutter,
                y,
                width: content_w,
                height: h,
            };
            y += h;
            placed_any = true;
            rect
        } else {
            LayoutRect {
                x: gutter,
                y,
                width: content_w,
                height: 0,
            }
        }
    };

    let hint = place_section(packed.hint_h);
    let translation = place_section(packed.translation_h);
    let list = place_section(packed.list_h);
    let content_bottom = y;

    let footer_reserve = footer_h
        + if packed.status_h > 0 {
            packed.status_gap + packed.status_h + packed.bottom_pad
        } else {
            packed.bottom_pad
        };
    let footer_y = if client_h >= y_start + footer_reserve {
        (client_h - footer_reserve).max(
            content_bottom
                + packed
                    .footer_gap
                    .min((client_h - footer_reserve - content_bottom).max(0)),
        )
    } else {
        content_bottom + packed.footer_gap
    };
    // Keep the normal pin target at the compact width. If the monitor
    // clamps the client, share only space the copy target can spare.
    let copy_reserve = if input.has_copy { px(116) + gap } else { 0 };
    let pin_w = px(76).min((content_w - copy_reserve).max(content_w / 4).max(1));
    let copy_avail = if visible_rows > 0 {
        (content_w - pin_w - gap).max(1)
    } else {
        content_w
    };
    let copy = LayoutRect {
        x: gutter,
        y: footer_y,
        width: px(116).min(copy_avail),
        height: if input.has_copy { footer_h } else { 0 },
    };
    let pin = LayoutRect {
        x: gutter + content_w - pin_w,
        y: footer_y,
        width: pin_w,
        height: if visible_rows > 0 { footer_h } else { 0 },
    };

    let status_y = footer_y + footer_h + packed.status_gap;
    let status = LayoutRect {
        x: gutter,
        y: status_y,
        width: content_w,
        height: packed.status_h,
    };
    PanelLayout {
        window_width: preferred_window_w,
        window_height: preferred_client_h + PANEL_BORDER_PX * 2,
        client_width: client_w,
        client_height: client_h,
        row_height,
        visible_rows,
        title,
        more,
        layout_toggle,
        hint,
        list,
        copy,
        pin,
        status,
        translation,
    }
}

pub(crate) const GRID_COLUMNS: usize = 4;
const GRID_MAX_ROWS: usize = 2;
const GRID_MAX_WINDOW_DIP: i32 = 354;

#[derive(Debug, PartialEq, Eq)]
pub(crate) enum GridFallback {
    SelectionUnavailable,
    NoActions,
    TooManyActions,
    FontUnmeasured,
    TooNarrow,
    TooShort,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct GridPlan {
    pub window_width: (i32, i32),
    pub min_window_height: i32,
    pub slot: (i32, i32),
    pub min_card: (i32, i32),
}

/// Budget only. A native control must still prove that all item rectangles fit
/// without scrollbars. Measurements and the work area are in device pixels.
pub(crate) fn plan_grid(
    input: PanelLayoutInput,
    state: PanelState,
    work_area: (i32, i32),
    font_line_px: i32,
) -> Result<GridPlan, GridFallback> {
    plan_grid_budget(
        input,
        state,
        work_area,
        font_line_px,
        GRID_COLUMNS * GRID_MAX_ROWS,
    )
}

/// One additional built-in question must not displace any existing text action.
/// A third row still has to fit all normal monitor and native control checks.
pub(crate) fn plan_grid_with_text_question(
    input: PanelLayoutInput,
    state: PanelState,
    work_area: (i32, i32),
    font_line_px: i32,
) -> Result<GridPlan, GridFallback> {
    let extra = usize::from(state == PanelState::Ready && input.has_copy);
    plan_grid_budget(
        input,
        state,
        work_area,
        font_line_px,
        GRID_COLUMNS * GRID_MAX_ROWS + extra,
    )
}

fn plan_grid_budget(
    input: PanelLayoutInput,
    state: PanelState,
    work_area: (i32, i32),
    font_line_px: i32,
    max_actions: usize,
) -> Result<GridPlan, GridFallback> {
    if state == PanelState::Unavailable {
        return Err(GridFallback::SelectionUnavailable);
    }
    if input.item_count == 0 {
        return Err(GridFallback::NoActions);
    }
    if input.item_count > max_actions {
        return Err(GridFallback::TooManyActions);
    }
    if font_line_px <= 0 {
        return Err(GridFallback::FontUnmeasured);
    }

    let dpi = input.dpi.clamp(96, u32::from(u16::MAX));
    let px = |dip: i32| dip * dpi as i32 / 96;
    let slot_width = px(80);
    let min_width = GRID_COLUMNS as i32 * slot_width + 2 * (px(12) + PANEL_BORDER_PX);
    let max_width = px(GRID_MAX_WINDOW_DIP).min(work_area.0);
    if min_width > max_width {
        return Err(GridFallback::TooNarrow);
    }

    let rows = input.item_count.div_ceil(GRID_COLUMNS);
    let card_height = i64::from(px(74)).max(i64::from(px(46)) + 2 * i64::from(font_line_px));
    let slot_height = card_height + i64::from(px(4));
    let list_layout = compute_layout(PanelLayoutInput { dpi, ..input }, None);
    let chrome_height = i64::from(list_layout.window_height - list_layout.list.height);
    let min_height = chrome_height + rows as i64 * slot_height;
    if min_height > i64::from(work_area.1) {
        return Err(GridFallback::TooShort);
    }

    Ok(GridPlan {
        window_width: (min_width, max_width),
        min_window_height: min_height as i32,
        slot: (slot_width, slot_height as i32),
        min_card: (px(64), card_height as i32),
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::host_input::{ImageFormat, ImageMetadata};

    fn snapshot<'a>() -> PanelSnapshot<'a> {
        PanelSnapshot {
            text: "",
            object: &HostInput::None,
            file_kinds: &[],
            error: None,
            has_items: true,
        }
    }

    #[test]
    fn distinguishes_no_input_shortcut_menu_from_unavailable_selection() {
        let no_input = build_view(&snapshot());
        assert_eq!(no_input.state, PanelState::NoInput);
        assert_eq!(no_input.title, "快捷菜单");
        assert_eq!(no_input.reason, None);
        assert!(!no_input.show_copy_button);
        assert!(!no_input.show_hint);
        assert!(no_input.show_list);

        let unavailable = build_view(&PanelSnapshot {
            error: Some("没有可读选区。可手动复制并粘贴。"),
            ..snapshot()
        });
        assert_eq!(unavailable.state, PanelState::Unavailable);
        assert_eq!(unavailable.title, "未能读取选区");
        assert_eq!(
            unavailable.reason.as_deref(),
            Some("可手动复制文字，再到主页粘贴")
        );
        assert_eq!(unavailable.hint_text(), "可手动复制文字，再到主页粘贴");
        assert!(unavailable.show_hint);
        assert!(!unavailable.show_list);
        assert_ne!(no_input.title, unavailable.title);
    }

    #[test]
    fn unavailable_reasons_stay_compact_single_line_and_bounded() {
        for (raw, expected) in [
            ("不读取密码字段。", "不读取密码字段"),
            (
                "没有可读选区。可手动复制并粘贴。",
                "可手动复制文字，再到主页粘贴",
            ),
            ("文件选区不明，重选后呼出。", "文件选区不明，重选后呼出"),
            (
                "上次选区读取尚未结束。可手动复制并粘贴。",
                "上次选区读取尚未结束",
            ),
            (
                "无法确认选区。未向原应用发送复制，请手动复制并粘贴。",
                "可手动复制文字，再到主页粘贴",
            ),
            ("不读取密码字段。", "不读取密码字段"),
            (
                "剪贴板含非纯文本，未自动覆盖。",
                "剪贴板含非纯文本，未自动覆盖",
            ),
            ("前台窗口或输入位置已改变。", "前台窗口或输入位置已改变"),
            ("读取选区超时。", "读取选区超时，可手动复制文字"),
            ("本次未取得文本选区接口。", "本次未取得选区接口，可手动复制"),
            (
                "应用未返回可读的选区范围。",
                "应用未返回可读范围，可手动复制",
            ),
            ("无法确认选区的焦点来源。", "选区焦点未确认，可手动复制文字"),
            ("未能确认同一文档的焦点。", "文档焦点未确认，请在原处重选"),
            (
                "未取得同一文档的兼容选区接口。",
                "未取得文档选区接口，可手动复制",
            ),
            ("未能核实文档的文字范围。", "文档范围未确认，可手动复制"),
            (
                "接口返回对象占位符，选区未核实。",
                "接口返回了占位符，选区未核实",
            ),
            (
                "剪贴板含非纯文本，未自动覆盖；请改用手动复制粘贴。",
                "剪贴板含非纯文本，未自动覆盖",
            ),
            ("没有复制到文本，可手动复制并粘贴。", "没有复制到文本"),
            (" \r\n\t\0 ", "未能读取当前选区"),
        ] {
            let reason = compact_reason(raw);
            assert_eq!(reason, expected, "raw={raw:?}");
            assert!(!reason.chars().any(char::is_control));
            assert!(reason.chars().count() <= MAX_REASON_CHARS + 1);
        }

        let long =
            format!("这是一段非常长的错误说明\n包含换行\t并且超过二十二个字符限制的详细诊断");
        let compact = compact_reason(&long);
        assert!(compact.ends_with('…'));
        assert_eq!(compact.chars().count(), MAX_REASON_CHARS + 1);
        assert!(!compact.chars().any(char::is_control));
    }

    #[test]
    fn ready_titles_show_summaries_only_never_body_text_or_full_paths() {
        let secret_url = "https://example.invalid/private?token=secret-value-99";
        let text_view = build_view(&PanelSnapshot {
            text: secret_url,
            ..snapshot()
        });
        assert_eq!(text_view.state, PanelState::Ready);
        assert_eq!(
            text_view.title,
            format!("已选中 {} 个字符", secret_url.chars().count())
        );
        assert!(!text_view.title.contains("example.invalid"));
        assert!(!text_view.title.contains("secret-value-99"));
        assert_eq!(text_view.reason, None);
        assert!(text_view.show_copy_button);

        let root = std::env::temp_dir().join("private-secret-folder");
        let file =
            HostInput::files(vec![root.join("report-with-very-long-name-2026.txt")]).unwrap();
        let file_view = build_view(&PanelSnapshot {
            object: &file,
            file_kinds: &[ShellItemKind::File],
            has_items: false,
            ..snapshot()
        });
        assert_eq!(file_view.state, PanelState::Ready);
        assert!(file_view.title.starts_with("已选中文件："));
        assert!(file_view.title.ends_with('…'));
        assert!(!file_view.title.contains("private-secret-folder"));
        assert!(!file_view.show_copy_button);
        assert!(!file_view.show_list && file_view.show_hint);
        assert_eq!(file_view.hint_text(), "没有匹配的动作。");

        let mixed = HostInput::files(vec![root.join("dir-a"), root.join("note.md")]).unwrap();
        let mixed_view = build_view(&PanelSnapshot {
            object: &mixed,
            file_kinds: &[ShellItemKind::Folder, ShellItemKind::File],
            ..snapshot()
        });
        assert_eq!(mixed_view.title, "已选中 2 项（1 个文件夹）");
        assert!(!mixed_view.title.contains("note.md"));

        let unknown = build_view(&PanelSnapshot {
            object: &file,
            file_kinds: &[ShellItemKind::Unknown],
            ..snapshot()
        });
        assert!(unknown.title.starts_with("已选中项目："));
        let mixed_unknown = build_view(&PanelSnapshot {
            object: &mixed,
            file_kinds: &[ShellItemKind::File, ShellItemKind::Unknown],
            ..snapshot()
        });
        assert_eq!(mixed_unknown.title, "已选中 2 项");

        let pasted = build_view(&PanelSnapshot {
            object: &mixed,
            ..snapshot()
        });
        assert_eq!(pasted.title, "已接收 2 项");
        let single_paste = build_view(&PanelSnapshot {
            object: &file,
            ..snapshot()
        });
        assert!(single_paste.title.starts_with("已接收项目："));
        assert!(!single_paste.title.contains("private-secret-folder"));

        let image = HostInput::image(ImageMetadata::new(1920, 1080, ImageFormat::Png).unwrap());
        let image_view = build_view(&PanelSnapshot {
            object: &image,
            ..snapshot()
        });
        assert_eq!(image_view.title, "已选中图片 · 1920 × 1080");
    }

    #[test]
    fn whitespace_only_selection_falls_back_to_no_input() {
        let view = build_view(&PanelSnapshot {
            text: "  \r\n\t ",
            ..snapshot()
        });
        assert_eq!(view.state, PanelState::NoInput);
        assert_eq!(view.title, "快捷菜单");
        assert!(!view.show_copy_button);
    }

    #[test]
    fn captured_cjk_over_64kib_and_nul_map_to_unavailable() {
        let within_limit = "汉".repeat(21_845);
        assert_eq!(within_limit.len(), 65_535);
        assert_eq!(
            validate_captured_text(Ok(Some(within_limit.clone()))),
            Ok(Some(within_limit))
        );

        let oversized_cjk = "汉".repeat(22_000);
        assert_eq!(oversized_cjk.len(), 66_000);
        let cjk_err = validate_captured_text(Ok(Some(oversized_cjk))).unwrap_err();
        let cjk_view = build_view(&PanelSnapshot {
            error: Some(&cjk_err),
            has_items: true,
            ..snapshot()
        });
        assert_eq!(cjk_view.state, PanelState::Unavailable);
        assert_eq!(cjk_view.title, "未能读取选区");
        assert_eq!(cjk_view.hint_text(), "输入文本超出 64 KiB");
        assert!(!cjk_view.show_list);

        for raw in ["abc\0def", " \0 "] {
            let nul_err = validate_captured_text(Ok(Some(raw.to_owned()))).unwrap_err();
            let nul_view = build_view(&PanelSnapshot {
                error: Some(&nul_err),
                has_items: true,
                ..snapshot()
            });
            assert_eq!(nul_view.state, PanelState::Unavailable);
            assert_eq!(nul_view.title, "未能读取选区");
            assert_eq!(nul_view.hint_text(), "输入文本包含无效的空字符");
            assert!(!nul_view.show_list);
        }

        assert_eq!(
            validate_captured_text(Ok(Some(" \r\n\t ".to_owned()))),
            Ok(None)
        );
    }

    fn assert_inside(outer_w: i32, outer_h: i32, rect: LayoutRect, label: &str) {
        assert!(rect.width > 0, "{label}: width <= 0 ({rect:?})");
        assert!(rect.height > 0, "{label}: height <= 0 ({rect:?})");
        assert!(rect.x >= 0, "{label}: x < 0 ({rect:?})");
        assert!(rect.y >= 0, "{label}: y < 0 ({rect:?})");
        assert!(
            rect.right() <= outer_w,
            "{label}: right {} > {outer_w}",
            rect.right()
        );
        assert!(
            rect.bottom() <= outer_h,
            "{label}: bottom {} > {outer_h}",
            rect.bottom()
        );
    }

    fn assert_valid_layout(
        input: PanelLayoutInput,
        layout: PanelLayout,
        allow_collapse: bool,
        label: &str,
    ) {
        let w = layout.client_width;
        let h = layout.client_height;
        assert_inside(w, h, layout.title, &format!("{label}.title"));
        assert_inside(w, h, layout.more, &format!("{label}.more"));
        assert_eq!(
            layout.title.y, layout.more.y,
            "{label}: header y misaligned"
        );
        assert_eq!(
            layout.title.height, layout.more.height,
            "{label}: header h misaligned"
        );
        assert!(
            layout.title.right() < layout.more.x,
            "{label}: title overlaps more"
        );

        let mut cursor_bottom = layout.title.bottom();
        if input.has_hint && (!allow_collapse || layout.hint.height > 0) {
            assert_inside(w, h, layout.hint, &format!("{label}.hint"));
            assert!(
                cursor_bottom <= layout.hint.y,
                "{label}: hint overlaps previous"
            );
            cursor_bottom = layout.hint.bottom();
        } else {
            assert_eq!(layout.hint.height, 0, "{label}: hidden hint must collapse");
        }
        if input.item_count > 0 && (!allow_collapse || layout.list.height > 0) {
            assert_inside(w, h, layout.list, &format!("{label}.list"));
            assert!(
                cursor_bottom <= layout.list.y,
                "{label}: list overlaps previous"
            );
            assert!(
                layout.list.height >= layout.row_height,
                "{label}: visible list height {} must fit at least one full row {}",
                layout.list.height,
                layout.row_height
            );
            cursor_bottom = layout.list.bottom();
        } else {
            assert_eq!(
                layout.list.height, 0,
                "{label}: empty/collapsed list must be 0"
            );
        }

        let mut last_bottom = cursor_bottom;
        for (name, rect, show) in [
            ("copy", layout.copy, input.has_copy),
            ("pin", layout.pin, input.item_count > 0),
        ] {
            if show {
                assert_inside(w, h, rect, &format!("{label}.{name}"));
                assert!(cursor_bottom <= rect.y, "{label}: {name} overlaps content");
                last_bottom = last_bottom.max(rect.bottom());
            } else {
                assert_eq!(rect.height, 0, "{label}: hidden {name} reserves space");
            }
        }
        if layout.copy.height > 0 && layout.pin.height > 0 {
            assert!(
                layout.copy.right() < layout.pin.x,
                "{label}: copy overlaps pin"
            );
        }

        if input.has_status && (!allow_collapse || layout.status.height > 0) {
            assert_inside(w, h, layout.status, &format!("{label}.status"));
            assert!(
                last_bottom <= layout.status.y,
                "{label}: status overlaps content"
            );
        } else {
            assert_eq!(
                layout.status.height, 0,
                "{label}: empty/collapsed status must be 0"
            );
        }
    }

    #[test]
    fn grid_budget_keeps_all_actions_and_reserves_four_full_slots() {
        for dpi in [96, 120, 144, 192] {
            let px = |dip: i32| dip * dpi as i32 / 96;
            for count in 0..=9 {
                let input = PanelLayoutInput {
                    dpi,
                    item_count: count,
                    has_hint: count == 0,
                    has_copy: true,
                    has_status: true,
                    has_translation: false,
                };
                let line = px(18);
                let plan = match count {
                    0 => {
                        assert_eq!(
                            plan_grid(input, PanelState::Ready, (1600, 1200), line),
                            Err(GridFallback::NoActions)
                        );
                        continue;
                    }
                    9 => {
                        assert_eq!(
                            plan_grid(input, PanelState::Ready, (1600, 1200), line),
                            Err(GridFallback::TooManyActions)
                        );
                        continue;
                    }
                    _ => plan_grid(input, PanelState::Ready, (1600, 1200), line).unwrap(),
                };
                let (min, max) = plan.window_width;
                let height = plan.min_window_height;
                let original = compute_layout(input, None);
                assert_eq!(original.window_width, px(PANEL_OUTER_WIDTH_DIP));
                assert_eq!(min, 4 * px(80) + 2 * (px(12) + PANEL_BORDER_PX));
                assert_eq!(max, px(GRID_MAX_WINDOW_DIP));
                assert_eq!(plan.min_card, (px(64), px(46) + line * 2));
                assert_eq!(
                    height,
                    original.window_height - original.list.height
                        + count.div_ceil(4) as i32 * plan.slot.1
                );
                assert!(plan_grid(input, PanelState::NoInput, (min, height), line).is_ok());
                assert_eq!(
                    plan_grid(input, PanelState::Ready, (min - 1, height), line),
                    Err(GridFallback::TooNarrow)
                );
                assert_eq!(
                    plan_grid(input, PanelState::Ready, (min, height - 1), line),
                    Err(GridFallback::TooShort)
                );
            }
        }
    }

    #[test]
    fn contextual_ninth_text_action_keeps_all_rows_only_if_they_fit() {
        let nine = PanelLayoutInput {
            dpi: 96,
            item_count: 9,
            has_hint: false,
            has_copy: true,
            has_status: true,
            has_translation: false,
        };
        let eight = PanelLayoutInput {
            item_count: 8,
            ..nine
        };
        let plan = plan_grid_with_text_question(nine, PanelState::Ready, (360, 560), 18).unwrap();
        let layout = compute_pick_layout(nine, None, Some(&plan));
        assert_eq!(layout.list.height, 3 * plan.slot.1);
        assert_valid_layout(nine, layout, false, "third text question row");
        assert!(layout.list.bottom() < layout.copy.y && layout.pin.bottom() < layout.status.y);
        assert_eq!(
            plan_grid_with_text_question(eight, PanelState::Ready, (360, 560), 18),
            plan_grid(eight, PanelState::Ready, (360, 560), 18)
        );
        assert_eq!(
            plan_grid(nine, PanelState::Ready, (360, 560), 18),
            Err(GridFallback::TooManyActions)
        );
        assert_eq!(
            plan_grid_with_text_question(nine, PanelState::NoInput, (360, 560), 18),
            Err(GridFallback::TooManyActions)
        );
        assert_eq!(
            plan_grid_with_text_question(
                PanelLayoutInput {
                    item_count: 10,
                    ..nine
                },
                PanelState::Ready,
                (360, 560),
                18
            ),
            Err(GridFallback::TooManyActions)
        );
        assert_eq!(
            plan_grid_with_text_question(
                nine,
                PanelState::Ready,
                (360, plan.min_window_height - 1),
                18
            ),
            Err(GridFallback::TooShort)
        );
    }

    #[test]
    fn grid_uses_two_whole_rows_without_obscuring_footer() {
        for dpi in [96, 120, 144, 192] {
            let input = PanelLayoutInput {
                dpi,
                item_count: 5,
                has_hint: false,
                has_copy: true,
                has_status: true,
                has_translation: false,
            };
            let line = 18 * dpi as i32 / 96;
            let plan = plan_grid(input, PanelState::Ready, (1800, 1400), line).unwrap();
            let grid = compute_pick_layout(input, None, Some(&plan));
            assert_eq!(grid.window_width, plan.window_width.1);
            assert!(grid.list.width >= 4 * plan.slot.0);
            assert_eq!(grid.list.height, 2 * plan.slot.1);
            assert_valid_layout(input, grid, false, "grid footer");
            assert!(grid.pin.bottom() < grid.status.y);
            let list = compute_layout(input, None);
            assert_eq!(list.window_width, PANEL_OUTER_WIDTH_DIP * dpi as i32 / 96);
        }
    }

    #[test]
    fn grid_budget_requires_a_readable_state_and_measured_label_room() {
        let input = PanelLayoutInput {
            dpi: 96,
            item_count: 5,
            has_hint: false,
            has_copy: false,
            has_status: false,
            has_translation: false,
        };
        assert_eq!(
            plan_grid(input, PanelState::Unavailable, (360, 560), 16),
            Err(GridFallback::SelectionUnavailable)
        );
        assert_eq!(
            plan_grid(input, PanelState::NoInput, (360, 560), 0),
            Err(GridFallback::FontUnmeasured)
        );
        let compact = plan_grid(input, PanelState::Ready, (360, 560), 16).unwrap();
        let large = plan_grid(input, PanelState::Ready, (360, 560), 24).unwrap();
        assert_eq!(large.min_window_height - compact.min_window_height, 32);
        assert_eq!(
            plan_grid(
                input,
                PanelState::Ready,
                (360, compact.min_window_height),
                24
            ),
            Err(GridFallback::TooShort)
        );
    }

    #[test]
    fn inline_translation_preserves_the_existing_action_rows() {
        let input = PanelLayoutInput {
            dpi: 144,
            item_count: 4,
            has_hint: false,
            has_copy: true,
            has_status: true,
            has_translation: true,
        };
        let translated = compute_layout(input, None);
        let normal = compute_layout(
            PanelLayoutInput {
                has_translation: false,
                ..input
            },
            None,
        );
        assert_eq!(translated.list.width, normal.list.width);
        assert_eq!(translated.list.height, normal.list.height);
        assert_eq!(translated.copy.width, normal.copy.width);
        assert!(translated.copy.y >= translated.list.bottom());
        assert!(translated.translation.height > 0);
        assert!(translated.translation.y >= translated.title.bottom());
        assert!(translated.translation.bottom() <= translated.list.y);
        assert!(translated.translation.bottom() <= translated.client_height);

        let compact = compute_layout(input, Some((normal.client_width, normal.client_height)));
        assert!(compact.list.height >= normal.row_height);
        assert!(
            compact.translation.height == 0
                || compact.translation.bottom() <= compact.client_height
        );
    }

    #[test]
    fn compact_panel_layout_shrinks_by_content_and_avoids_overlap_across_dpis() {
        for dpi in [96u32, 120, 144, 192] {
            let min_track_w = 216 * dpi as i32 / 96;
            let min_track_h = PANEL_MIN_HEIGHT_DIP * dpi as i32 / 96;

            let no_match = PanelLayoutInput {
                dpi,
                item_count: 0,
                has_hint: true,
                has_copy: false,
                has_status: false,
                has_translation: false,
            };
            let no_input_short = PanelLayoutInput {
                dpi,
                item_count: 3,
                has_hint: false,
                has_copy: false,
                has_status: false,
                has_translation: false,
            };
            let ready_text = PanelLayoutInput {
                dpi,
                item_count: 4,
                has_hint: false,
                has_copy: true,
                has_status: false,
                has_translation: false,
            };
            let unavailable = PanelLayoutInput {
                dpi,
                item_count: 0,
                has_hint: true,
                has_copy: false,
                has_status: false,
                has_translation: false,
            };
            let long_six = PanelLayoutInput {
                dpi,
                item_count: 6,
                has_hint: false,
                has_copy: false,
                has_status: false,
                has_translation: false,
            };
            let long_twelve = PanelLayoutInput {
                dpi,
                item_count: 12,
                has_hint: false,
                has_copy: false,
                has_status: false,
                has_translation: false,
            };
            for (name, input) in [
                ("no_match", no_match),
                ("no_input_short", no_input_short),
                ("ready_text", ready_text),
                ("unavailable", unavailable),
                ("long_six", long_six),
                ("long_twelve", long_twelve),
            ] {
                let layout = compute_layout(input, None);
                assert!(
                    layout.window_width >= min_track_w && layout.window_height >= min_track_h,
                    "dpi={dpi} {name}: window {}x{} below WM_GETMINMAXINFO floor {min_track_w}x{min_track_h}",
                    layout.window_width,
                    layout.window_height
                );
                assert_valid_layout(input, layout, false, &format!("dpi={dpi}:{name}"));
                assert_eq!(layout.window_width, PANEL_OUTER_WIDTH_DIP * dpi as i32 / 96);
                assert_eq!(layout.more.width, 32 * dpi as i32 / 96);
                if input.item_count > 0 {
                    assert_eq!(layout.pin.width, 76 * dpi as i32 / 96);
                }
                if input.has_copy {
                    assert_eq!(layout.copy.width, 116 * dpi as i32 / 96);
                }

                // Re-running with explicit GetClientRect dimensions must reproduce exact coordinates.
                let from_client =
                    compute_layout(input, Some((layout.client_width, layout.client_height)));
                assert_eq!(
                    layout, from_client,
                    "dpi={dpi} {name}: preferred vs explicit client mismatch"
                );
            }

            let l_nomatch = compute_layout(no_match, None);
            let l_short = compute_layout(no_input_short, None);
            let l_text = compute_layout(ready_text, None);
            let l_unavail = compute_layout(unavailable, None);
            let l_six = compute_layout(long_six, None);
            let l_twelve = compute_layout(long_twelve, None);
            let l_status = compute_layout(
                PanelLayoutInput {
                    has_status: true,
                    ..ready_text
                },
                None,
            );
            let text_no_match = PanelLayoutInput {
                has_copy: true,
                ..no_match
            };
            assert_valid_layout(
                text_no_match,
                compute_layout(text_no_match, None),
                false,
                "text without matches",
            );

            // Shrink-to-content monotonicity and 6-row visible cap.
            assert!(
                l_nomatch.window_height < l_short.window_height,
                "dpi={dpi}: no-match must be shorter than 3 rows"
            );
            assert!(
                l_short.window_height < l_text.window_height,
                "dpi={dpi}: 3 rows must be shorter than 4 rows"
            );
            assert!(l_unavail.hint.height > 0 && l_unavail.list.height == 0);
            assert!(
                l_text.window_height < l_status.window_height,
                "dpi={dpi}: collapsed empty status saves vertical space"
            );
            assert!(
                l_text.window_height < l_six.window_height,
                "dpi={dpi}: 6 rows taller than 4 rows"
            );
            assert_eq!(
                l_six.window_height, l_twelve.window_height,
                "dpi={dpi}: long list caps visible height at 6 rows"
            );
            assert_eq!(l_twelve.visible_rows, PANEL_MAX_VISIBLE_ROWS);

            // Narrow minimum track width & slightly clamped height must still keep controls non-overlapping.
            let narrow = compute_layout(
                unavailable,
                Some((min_track_w - 2, l_unavail.client_height - 2)),
            );
            assert_valid_layout(
                unavailable,
                narrow,
                true,
                &format!("dpi={dpi}:narrow_clamped"),
            );
            let narrow_actions =
                compute_layout(ready_text, Some((min_track_w - 2, l_text.client_height)));
            assert_valid_layout(ready_text, narrow_actions, false, "narrow copy and pin");
            assert_eq!(narrow_actions.copy.width, l_text.copy.width);
            assert!(narrow_actions.pin.width >= 64 * dpi as i32 / 96);
        }
    }

    #[test]
    fn clamped_height_keeps_full_action_row_or_clean_alternative_at_150_percent_and_all_dpis() {
        // Preserve a full 60px row at 150% on a constrained client.
        let exact_150 = PanelLayoutInput {
            dpi: 144,
            item_count: 6,
            has_hint: false,
            has_copy: false,
            has_status: true,
            has_translation: false,
        };
        let l150 = compute_layout(
            exact_150,
            Some((PANEL_OUTER_WIDTH_DIP * 144 / 96 - PANEL_BORDER_PX * 2, 225)),
        );
        assert_valid_layout(exact_150, l150, true, "dpi=144:225px");
        assert_eq!(l150.row_height, PANEL_ROW_HEIGHT_DIP * 144 / 96);
        assert!(
            l150.list.height >= l150.row_height,
            "150% 225px list={} < row={}",
            l150.list.height,
            l150.row_height
        );
        assert!(l150.pin.bottom() <= 225);

        for dpi in [96u32, 120, 144, 192] {
            let full = PanelLayoutInput {
                dpi,
                item_count: 6,
                has_hint: false,
                has_copy: false,
                has_status: true,
                has_translation: false,
            };
            let pref = compute_layout(full, None);
            for dip_h in [110i32, 130, 150, 180, 220, 260] {
                let clamped_h = (dip_h * dpi as i32 / 96).min(pref.client_height - 1);
                let layout = compute_layout(full, Some((pref.client_width, clamped_h)));
                assert_valid_layout(full, layout, true, &format!("dpi={dpi}:clamped_{dip_h}dip"));
                assert!(layout.pin.bottom() <= clamped_h);
                assert!(
                    layout.list.height == 0 || layout.list.height >= layout.row_height,
                    "dpi={dpi} {dip_h}dip: list must be either >= 1 full row or cleanly collapsed (got {} vs row {})",
                    layout.list.height,
                    layout.row_height
                );
                if dip_h >= 150 {
                    assert!(
                        layout.list.height >= layout.row_height,
                        "dpi={dpi} {dip_h}dip: must keep one full action row"
                    );
                }
            }
        }
    }

    #[test]
    fn captured_code_preserves_indentation_crlf_and_hides_raw_text_in_summary() {
        let code = "  if ok {\r\n    run()\r\n";
        let validated = validate_captured_text(Ok(Some(code.into()))).unwrap();
        assert_eq!(validated.as_deref(), Some(code));

        let view = build_view(&PanelSnapshot {
            text: validated.as_deref().unwrap(),
            object: &HostInput::None,
            file_kinds: &[],
            error: None,
            has_items: true,
        });
        assert_eq!(view.state, PanelState::Ready);
        assert_eq!(
            view.title,
            format!("已选中 {} 个字符", code.chars().count())
        );
        assert!(!view.title.contains("if ok") && !view.title.contains("run()"));
        assert!(view.show_copy_button);

        for blank in ["", "   ", "  \r\n\t "] {
            assert_eq!(validate_captured_text(Ok(Some(blank.into()))), Ok(None));
            let empty_view = build_view(&PanelSnapshot {
                text: blank,
                object: &HostInput::None,
                file_kinds: &[],
                error: None,
                has_items: true,
            });
            assert_eq!(empty_view.state, PanelState::NoInput);
            assert_eq!(empty_view.title, "快捷菜单");
            assert!(!empty_view.show_copy_button);
        }
    }
}
