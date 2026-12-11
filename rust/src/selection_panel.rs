//! Pure view model and keyboard-entry rules for the compact Selection Panel.
//!
//! This module does not touch Win32 handles, focus hooks, network I/O, or plugin
//! execution. It guarantees that the panel clearly distinguishes `NoInput`
//! ("快捷菜单"), `Unavailable` ("未能读取选区" + compact persistent reason),
//! `Ready` (summary-only title without body text or full paths), and explicit
//! blank `ManualInput`.

use crate::host_input::{HostInput, InputKind};

pub(crate) const MAX_FILE_NAME_CHARS: usize = 20;
pub(crate) const MAX_REASON_CHARS: usize = 22;
pub(crate) const PANEL_WIDTH_DIP: i32 = 336;
pub(crate) const PANEL_MIN_HEIGHT_DIP: i32 = 110;
pub(crate) const PANEL_ROW_HEIGHT_DIP: i32 = 34;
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
    pub has_manual_edit: bool,
    pub has_translation: bool,
    pub has_hint: bool,
    pub has_status: bool,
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
    pub edit: LayoutRect,
    pub translation: LayoutRect,
    pub hint: LayoutRect,
    pub list: LayoutRect,
    pub back: LayoutRect,
    pub manual: LayoutRect,
    pub copy: LayoutRect,
    pub cancel: LayoutRect,
    pub pin: LayoutRect,
    pub status: LayoutRect,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum PanelState {
    NoInput,
    Ready,
    Unavailable,
    ManualInput,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum PickFocus {
    List,
    ManualButton,
    ManualEdit,
    More,
    Other,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum PickKey {
    Enter,
    KeyI,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct PanelView {
    #[cfg_attr(not(test), allow(dead_code))]
    pub state: PanelState,
    pub title: String,
    pub reason: Option<String>,
    pub empty_hint: &'static str,
    pub show_manual_edit: bool,
    pub show_manual_button: bool,
    pub show_copy_button: bool,
    pub show_list: bool,
    pub show_hint: bool,
    pub show_cancel_button: bool,
    pub show_pin_button: bool,
}

impl PanelView {
    pub(crate) fn hint_text(&self) -> &str {
        self.reason.as_deref().unwrap_or(self.empty_hint)
    }
}

pub(crate) struct PanelSnapshot<'a> {
    pub manual_input_visible: bool,
    pub text: &'a str,
    pub object: &'a HostInput,
    pub folders: Option<usize>,
    pub error: Option<&'a str>,
    pub has_items: bool,
    pub translating: bool,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub(crate) enum PanelDropMode {
    #[default]
    Off,
    Ready,
    Explorer(usize),
}

impl PanelDropMode {
    pub(crate) fn is_armed(self) -> bool {
        self != Self::Off
    }

    pub(crate) fn accepts_explorer(self, window: usize) -> bool {
        window != 0 && (self == Self::Ready || self == Self::Explorer(window))
    }
}

pub(crate) fn can_open_manual_input(
    manual_input_visible: bool,
    text: &str,
    object_kind: InputKind,
) -> bool {
    !manual_input_visible && object_kind == InputKind::None && text.trim().is_empty()
}

pub(crate) fn build_view(snapshot: &PanelSnapshot<'_>) -> PanelView {
    let has_text = !snapshot.text.trim().is_empty();
    let has_object = snapshot.object.kind() != InputKind::None;

    let (state, title, reason) = if snapshot.manual_input_visible {
        (PanelState::ManualInput, "手动输入".to_owned(), None)
    } else if has_object {
        (
            PanelState::Ready,
            object_summary(snapshot.object, snapshot.folders),
            None,
        )
    } else if has_text {
        (
            PanelState::Ready,
            format!("已选中 {} 个字符", snapshot.text.chars().count()),
            None,
        )
    } else if let Some(error) = snapshot.error {
        (
            PanelState::Unavailable,
            "未能读取选区".to_owned(),
            Some(compact_reason(error)),
        )
    } else {
        (PanelState::NoInput, "快捷菜单".to_owned(), None)
    };

    let empty_hint = if has_text {
        "没有匹配的动作。"
    } else if snapshot.manual_input_visible {
        "输入文字后显示匹配动作。"
    } else {
        "当前没有可用的快捷动作。"
    };

    let show_manual_button = can_open_manual_input(
        snapshot.manual_input_visible,
        snapshot.text,
        snapshot.object.kind(),
    );
    let show_hint = !snapshot.has_items || reason.is_some();

    PanelView {
        state,
        title,
        reason,
        empty_hint,
        show_manual_edit: snapshot.manual_input_visible,
        show_manual_button,
        show_copy_button: has_text,
        show_list: snapshot.has_items,
        show_hint,
        show_cancel_button: snapshot.translating,
        show_pin_button: snapshot.has_items && !snapshot.translating,
    }
}

pub(crate) fn initial_focus(view: &PanelView) -> PickFocus {
    if view.show_manual_edit {
        PickFocus::ManualEdit
    } else if view.show_list {
        PickFocus::List
    } else if view.show_manual_button {
        PickFocus::ManualButton
    } else {
        PickFocus::More
    }
}

pub(crate) fn keyboard_opens_manual_input(
    manual_button_available: bool,
    focus: PickFocus,
    key: PickKey,
    ctrl: bool,
    shift: bool,
    alt: bool,
    repeat: bool,
) -> bool {
    if repeat || !manual_button_available {
        return false;
    }
    match key {
        PickKey::Enter => focus == PickFocus::ManualButton && !ctrl && !shift && !alt,
        PickKey::KeyI => ctrl && !shift && !alt && focus != PickFocus::ManualEdit,
    }
}

/// Validate captured text once at the selection capture boundary so inputs
/// exceeding the 64 KiB UTF-8 ceiling or containing NUL become an explicit
/// `Unavailable` state instead of being silently dropped by the query layer.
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
    let base = if trimmed.is_empty() { &cleaned } else { trimmed };
    truncate_chars(base, MAX_REASON_CHARS)
}

fn object_summary(object: &HostInput, folders: Option<usize>) -> String {
    if let Some(files) = object.as_files() {
        if let [path] = files {
            let (verb, label) = match folders {
                Some(1) => ("已选中", "文件夹"),
                Some(_) => ("已选中", "文件"),
                None => ("已接收", "项目"),
            };
            if let Some(name) = path.file_name() {
                let short = truncate_chars(
                    &name.to_string_lossy().chars().filter(|c| !c.is_control()).collect::<String>(),
                    MAX_FILE_NAME_CHARS,
                );
                if !short.is_empty() {
                    return format!("{verb}{label}：{short}");
                }
            }
            return if folders.is_some() {
                format!("{verb} 1 个{label}")
            } else {
                "已接收 1 项".to_owned()
            };
        }
        return match folders {
            Some(0) => format!("已选中 {} 个文件", files.len()),
            Some(n) if n == files.len() => format!("已选中 {n} 个文件夹"),
            Some(n) => format!("已选中 {} 项（{n} 个文件夹）", files.len()),
            None => format!("已接收 {} 项", files.len()),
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
/// 2. Optional inline manual input (`edit`)
/// 3. Optional translation output (`translation`)
/// 4. Optional single-line reason / no-match hint (`hint`)
/// 5. Action list (`list`, shrunk to `item_count.min(6)` rows; 0 when empty)
/// 6. Secondary footer (`back`, `manual`/`copy`, `cancel`/`pin`)
/// 7. Optional status strip (`status`, collapsed when empty)
pub(crate) fn compute_layout(
    input: PanelLayoutInput,
    client_size: Option<(i32, i32)>,
) -> PanelLayout {
    let dpi = input.dpi.max(96) as i32;
    let px = |dip: i32| dip * dpi / 96;

    let preferred_client_w = px(PANEL_WIDTH_DIP);
    let client_w = client_size.map_or(preferred_client_w, |(w, _)| w.max(1));
    let gutter = px(12);
    let gap = px(8);
    let content_w = (client_w - gutter * 2).max(1);

    let header_h = px(28);
    let visible_rows = input.item_count.min(PANEL_MAX_VISIBLE_ROWS);
    let row_height = px(PANEL_ROW_HEIGHT_DIP).max(1);

    let pref_edit = if input.has_manual_edit { px(38) } else { 0 };
    let pref_trans = if input.has_translation { px(60) } else { 0 };
    let pref_hint = if input.has_hint { px(22) } else { 0 };
    let pref_list = if visible_rows > 0 {
        visible_rows as i32 * row_height + 2
    } else {
        0
    };
    let edit_min = px(24).min(pref_edit);
    let trans_min = px(28).min(pref_trans);

    let norm_top_pad = px(8);
    let norm_header_gap = px(6);
    let norm_sec_gap = px(6);
    let norm_footer_gap = px(8);
    let footer_h = px(28);
    let norm_status_gap = px(6);
    let full_status_h = px(20);
    let norm_bottom_pad = if input.has_status { px(8) } else { px(10) };

    let section_count = usize::from(pref_edit > 0)
        + usize::from(pref_trans > 0)
        + usize::from(pref_hint > 0)
        + usize::from(pref_list > 0);
    let pref_content_h = pref_edit
        + pref_trans
        + pref_hint
        + pref_list
        + section_count.saturating_sub(1) as i32 * norm_sec_gap;
    let norm_footer_reserve = footer_h
        + if input.has_status {
            norm_status_gap + full_status_h + norm_bottom_pad
        } else {
            norm_bottom_pad
        };
    let preferred_client_h = (norm_top_pad
        + header_h
        + norm_header_gap
        + pref_content_h
        + norm_footer_gap
        + norm_footer_reserve)
        .max(px(PANEL_MIN_HEIGHT_DIP));
    let client_h = client_size.map_or(preferred_client_h, |(_, h)| h.max(1));

    struct Packed {
        top_pad: i32,
        header_gap: i32,
        sec_gap: i32,
        footer_gap: i32,
        status_gap: i32,
        bottom_pad: i32,
        edit_h: i32,
        trans_h: i32,
        hint_h: i32,
        list_h: i32,
        status_h: i32,
    }

    let try_pack = |top_pad: i32,
                    header_gap: i32,
                    sec_gap: i32,
                    footer_gap: i32,
                    status_gap: i32,
                    bottom_pad: i32,
                    use_edit: bool,
                    use_trans: bool,
                    use_hint: bool,
                    use_list: bool,
                    use_status: bool|
     -> Option<Packed> {
        let use_edit = use_edit && input.has_manual_edit;
        let use_trans = use_trans && input.has_translation;
        let use_hint = use_hint && input.has_hint;
        let use_list = use_list && visible_rows > 0;
        let use_status = use_status && input.has_status;

        let y_start = top_pad + header_h + header_gap;
        let st_h = if use_status { full_status_h } else { 0 };
        let footer_reserve = footer_h
            + if use_status {
                status_gap + st_h + bottom_pad
            } else {
                bottom_pad
            };
        let budget = client_h - y_start - footer_gap - footer_reserve;

        let min_edit = if use_edit { edit_min } else { 0 };
        let min_trans = if use_trans { trans_min } else { 0 };
        let min_hint = if use_hint { pref_hint } else { 0 };
        let min_list = if use_list { row_height } else { 0 };
        let count = usize::from(use_edit)
            + usize::from(use_trans)
            + usize::from(use_hint)
            + usize::from(use_list);
        let gaps = count.saturating_sub(1) as i32 * sec_gap;
        let min_total = min_edit + min_trans + min_hint + min_list + gaps;
        if budget < min_total {
            return None;
        }

        let mut extra = budget - min_total;
        let mut list_h = min_list;
        if use_list {
            let add = extra.min(pref_list - min_list);
            list_h += add;
            extra -= add;
        }
        let mut edit_h = min_edit;
        if use_edit {
            let add = extra.min(pref_edit - min_edit);
            edit_h += add;
            extra -= add;
        }
        let mut trans_h = min_trans;
        if use_trans {
            let add = extra.min(pref_trans - min_trans);
            trans_h += add;
        }
        Some(Packed {
            top_pad,
            header_gap,
            sec_gap,
            footer_gap,
            status_gap,
            bottom_pad,
            edit_h,
            trans_h,
            hint_h: min_hint,
            list_h,
            status_h: st_h,
        })
    };

    let c_pad = px(4);
    let c_gap = px(4);
    // Progressive degradation under constrained height:
    // 1) Normal chrome, all sections (compressed down to >=1 full row)
    // 2) Compact chrome, all sections
    // 3) Compact chrome, collapse secondary translation preview
    // 4) Compact chrome, collapse translation + status strip
    // 5) Compact chrome, keep full action row + editor (collapse hint if items exist)
    // 6) Extreme floor: never render a half-row sliver (< row_height); keep editor or clean footer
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
        true,
    )
    .or_else(|| try_pack(c_pad, c_gap, c_gap, c_gap, c_gap, c_pad, true, true, true, true, true))
    .or_else(|| try_pack(c_pad, c_gap, c_gap, c_gap, c_gap, c_pad, true, false, true, true, true))
    .or_else(|| try_pack(c_pad, c_gap, c_gap, c_gap, c_gap, c_pad, true, false, true, true, false))
    .or_else(|| try_pack(c_pad, c_gap, c_gap, c_gap, c_gap, c_pad, true, false, false, true, false))
    .or_else(|| try_pack(c_pad, c_gap, c_gap, c_gap, c_gap, c_pad, true, false, false, false, false))
    .unwrap_or(Packed {
        top_pad: c_pad,
        header_gap: c_gap,
        sec_gap: c_gap,
        footer_gap: c_gap,
        status_gap: c_gap,
        bottom_pad: c_pad,
        edit_h: 0,
        trans_h: 0,
        hint_h: 0,
        list_h: 0,
        status_h: 0,
    });

    let more_w = px(58).min((content_w / 4).max(1));
    let more_x = (client_w - gutter - more_w).max(gutter);
    let title_w = (more_x - gap - gutter).max(1);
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

    let edit = place_section(packed.edit_h);
    let translation = place_section(packed.trans_h);
    let hint = place_section(packed.hint_h);
    let list = place_section(packed.list_h);
    let content_bottom = y;

    let footer_reserve = footer_h
        + if packed.status_h > 0 {
            packed.status_gap + packed.status_h + packed.bottom_pad
        } else {
            packed.bottom_pad
        };
    let footer_y = if client_h >= y_start + footer_reserve {
        (client_h - footer_reserve).max(content_bottom + packed.footer_gap.min((client_h - footer_reserve - content_bottom).max(0)))
    } else {
        content_bottom + packed.footer_gap
    };
    let back_w = px(92).min((content_w / 3).max(1));
    let side_w = px(60).min((content_w / 4).max(1));
    let right_x = (client_w - gutter - side_w).max(gutter + back_w + gap);
    let mid_left = gutter + back_w + gap;
    let mid_avail = (right_x - gap - mid_left).max(1);
    let manual_w = px(84).min(mid_avail);
    let copy_w = px(60).min(mid_avail);

    let back = LayoutRect {
        x: gutter,
        y: footer_y,
        width: back_w,
        height: footer_h,
    };
    let manual = LayoutRect {
        x: mid_left,
        y: footer_y,
        width: manual_w,
        height: footer_h,
    };
    let copy = LayoutRect {
        x: mid_left,
        y: footer_y,
        width: copy_w,
        height: footer_h,
    };
    let cancel = LayoutRect {
        x: right_x,
        y: footer_y,
        width: side_w,
        height: footer_h,
    };
    let pin = LayoutRect {
        x: right_x,
        y: footer_y,
        width: side_w,
        height: footer_h,
    };

    let status_y = footer_y + footer_h + packed.status_gap;
    let status = LayoutRect {
        x: gutter,
        y: status_y,
        width: content_w,
        height: packed.status_h,
    };

    PanelLayout {
        window_width: preferred_client_w + PANEL_BORDER_PX * 2,
        window_height: preferred_client_h + PANEL_BORDER_PX * 2,
        client_width: client_w,
        client_height: client_h,
        row_height,
        visible_rows,
        title,
        more,
        edit,
        translation,
        hint,
        list,
        back,
        manual,
        copy,
        cancel,
        pin,
        status,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::host_input::{ImageFormat, ImageMetadata};

    fn snapshot<'a>() -> PanelSnapshot<'a> {
        PanelSnapshot {
            manual_input_visible: false,
            text: "",
            object: &HostInput::None,
            folders: None,
            error: None,
            has_items: true,
            translating: false,
        }
    }

    #[test]
    fn file_drop_requires_opt_in_and_stays_with_the_first_explorer() {
        assert!(!PanelDropMode::Off.is_armed());
        assert!(!PanelDropMode::Off.accepts_explorer(10));
        assert!(!PanelDropMode::Ready.accepts_explorer(0));
        assert!(PanelDropMode::Ready.accepts_explorer(10));
        let bound = PanelDropMode::Explorer(10);
        assert!(bound.is_armed() && bound.accepts_explorer(10));
        assert!(!bound.accepts_explorer(11));
    }

    #[test]
    fn distinguishes_no_input_shortcut_menu_from_unavailable_selection() {
        let no_input = build_view(&snapshot());
        assert_eq!(no_input.state, PanelState::NoInput);
        assert_eq!(no_input.title, "快捷菜单");
        assert_eq!(no_input.reason, None);
        assert!(no_input.show_manual_button);
        assert!(!no_input.show_manual_edit);
        assert!(!no_input.show_copy_button);
        assert!(!no_input.show_hint);
        assert!(no_input.show_list);

        let unavailable = build_view(&PanelSnapshot {
            error: Some("没有可读选区。可手动复制并粘贴。"),
            ..snapshot()
        });
        assert_eq!(unavailable.state, PanelState::Unavailable);
        assert_eq!(unavailable.title, "未能读取选区");
        assert_eq!(unavailable.reason.as_deref(), Some("没有可读选区"));
        assert_eq!(unavailable.hint_text(), "没有可读选区");
        assert!(unavailable.show_manual_button);
        assert!(unavailable.show_hint);
        assert!(unavailable.show_list);
        assert_ne!(no_input.title, unavailable.title);
    }

    #[test]
    fn unavailable_reasons_stay_compact_single_line_and_bounded() {
        for (raw, expected) in [
            ("不读取密码字段。", "不读取密码字段"),
            ("没有可读选区。可手动复制并粘贴。", "没有可读选区"),
            ("上次选区读取尚未结束。可手动复制并粘贴。", "上次选区读取尚未结束"),
            ("无法确认选区。未向原应用发送复制，请手动复制并粘贴。", "无法确认选区"),
            ("剪贴板含非纯文本，未自动覆盖；请改用手动复制粘贴。", "剪贴板含非纯文本，未自动覆盖"),
            ("没有复制到文本，可手动复制并粘贴。", "没有复制到文本"),
            (" \r\n\t\0 ", "未能读取当前选区"),
        ] {
            let reason = compact_reason(raw);
            assert_eq!(reason, expected, "raw={raw:?}");
            assert!(!reason.chars().any(char::is_control));
            assert!(reason.chars().count() <= MAX_REASON_CHARS + 1);
        }

        let long = format!("这是一段非常长的错误说明\n包含换行\t并且超过二十二个字符限制的详细诊断");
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
            error: Some("旧错误不应盖过已读到状态"),
            ..snapshot()
        });
        assert_eq!(text_view.state, PanelState::Ready);
        assert_eq!(text_view.title, format!("已选中 {} 个字符", secret_url.chars().count()));
        assert!(!text_view.title.contains("example.invalid"));
        assert!(!text_view.title.contains("secret-value-99"));
        assert_eq!(text_view.reason, None);
        assert!(!text_view.show_manual_button);
        assert!(text_view.show_copy_button);

        let root = std::env::temp_dir().join("private-secret-folder");
        let file = HostInput::files(vec![root.join("report-with-very-long-name-2026.txt")]).unwrap();
        let file_view = build_view(&PanelSnapshot {
            object: &file,
            folders: Some(0),
            ..snapshot()
        });
        assert_eq!(file_view.state, PanelState::Ready);
        assert!(file_view.title.starts_with("已选中文件："));
        assert!(file_view.title.ends_with('…'));
        assert!(!file_view.title.contains("private-secret-folder"));
        assert!(!file_view.show_manual_button);
        assert!(!file_view.show_copy_button);

        let mixed = HostInput::files(vec![root.join("dir-a"), root.join("note.md")]).unwrap();
        let mixed_view = build_view(&PanelSnapshot {
            object: &mixed,
            folders: Some(1),
            ..snapshot()
        });
        assert_eq!(mixed_view.title, "已选中 2 项（1 个文件夹）");
        assert!(!mixed_view.title.contains("note.md"));

        let pasted = build_view(&PanelSnapshot { object: &mixed, ..snapshot() });
        assert_eq!(pasted.title, "已接收 2 项");
        let single_paste = build_view(&PanelSnapshot { object: &file, ..snapshot() });
        assert!(single_paste.title.starts_with("已接收项目："));
        assert!(!single_paste.title.contains("private-secret-folder"));

        let image = HostInput::image(ImageMetadata::new(1920, 1080, ImageFormat::Png).unwrap());
        let image_view = build_view(&PanelSnapshot {
            object: &image,
            ..snapshot()
        });
        assert_eq!(image_view.title, "已选中图片 · 1920 × 1080");
        assert!(!image_view.show_manual_button);
    }

    #[test]
    fn whitespace_only_selection_falls_back_to_no_input() {
        let view = build_view(&PanelSnapshot {
            text: "  \r\n\t ",
            ..snapshot()
        });
        assert_eq!(view.state, PanelState::NoInput);
        assert_eq!(view.title, "快捷菜单");
        assert!(view.show_manual_button);
        assert!(!view.show_copy_button);
    }

    #[test]
    fn manual_input_clears_unavailable_reason_and_focuses_blank_editor() {
        let view = build_view(&PanelSnapshot {
            manual_input_visible: true,
            text: "",
            error: Some("没有可读选区。可手动复制并粘贴。"),
            has_items: false,
            ..snapshot()
        });
        assert_eq!(view.state, PanelState::ManualInput);
        assert_eq!(view.title, "手动输入");
        assert_eq!(view.reason, None);
        assert_eq!(view.hint_text(), "输入文字后显示匹配动作。");
        assert!(view.show_manual_edit);
        assert!(!view.show_manual_button);
        assert_eq!(initial_focus(&view), PickFocus::ManualEdit);
    }

    #[test]
    fn keyboard_can_enter_blank_manual_input_without_clobbering_ready_selection() {
        assert!(can_open_manual_input(false, "", InputKind::None));
        assert!(can_open_manual_input(false, " \t\n", InputKind::None));
        assert!(!can_open_manual_input(true, "", InputKind::None));
        assert!(!can_open_manual_input(false, "hello", InputKind::None));
        assert!(!can_open_manual_input(false, "", InputKind::FileList));

        let empty_unavailable = build_view(&PanelSnapshot {
            error: Some("不读取密码字段。"),
            has_items: false,
            ..snapshot()
        });
        assert_eq!(initial_focus(&empty_unavailable), PickFocus::ManualButton);
        assert!(keyboard_opens_manual_input(
            empty_unavailable.show_manual_button,
            PickFocus::ManualButton,
            PickKey::Enter,
            false,
            false,
            false,
            false,
        ));
        assert!(!keyboard_opens_manual_input(
            empty_unavailable.show_manual_button,
            PickFocus::ManualButton,
            PickKey::Enter,
            false,
            false,
            false,
            true,
        ));
        assert!(keyboard_opens_manual_input(
            empty_unavailable.show_manual_button,
            PickFocus::Other,
            PickKey::KeyI,
            true,
            false,
            false,
            false,
        ));
        assert!(!keyboard_opens_manual_input(
            empty_unavailable.show_manual_button,
            PickFocus::ManualEdit,
            PickKey::KeyI,
            true,
            false,
            false,
            false,
        ));

        let with_items = build_view(&snapshot());
        assert_eq!(initial_focus(&with_items), PickFocus::List);
        assert!(keyboard_opens_manual_input(
            with_items.show_manual_button,
            PickFocus::List,
            PickKey::KeyI,
            true,
            false,
            false,
            false,
        ));
        assert!(!keyboard_opens_manual_input(
            with_items.show_manual_button,
            PickFocus::List,
            PickKey::Enter,
            false,
            false,
            false,
            false,
        ));
        assert!(!keyboard_opens_manual_input(
            with_items.show_manual_button,
            PickFocus::List,
            PickKey::KeyI,
            true,
            true,
            false,
            false,
        ));

        let ready_empty = build_view(&PanelSnapshot {
            text: "https://example.invalid/a?x=1",
            has_items: false,
            ..snapshot()
        });
        assert_eq!(initial_focus(&ready_empty), PickFocus::More);
        assert!(!keyboard_opens_manual_input(
            ready_empty.show_manual_button,
            PickFocus::List,
            PickKey::KeyI,
            true,
            false,
            false,
            false,
        ));
    }

    #[test]
    fn captured_cjk_over_64kib_and_nul_map_to_unavailable_with_manual_recovery() {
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
        assert!(cjk_view.show_manual_button);
        assert!(cjk_view.show_list);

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
            assert!(nul_view.show_manual_button);
            assert!(nul_view.show_list);
        }

        assert_eq!(validate_captured_text(Ok(Some(" \r\n\t ".to_owned()))), Ok(None));
    }

    fn assert_inside(outer_w: i32, outer_h: i32, rect: LayoutRect, label: &str) {
        assert!(rect.width > 0, "{label}: width <= 0 ({rect:?})");
        assert!(rect.height > 0, "{label}: height <= 0 ({rect:?})");
        assert!(rect.x >= 0, "{label}: x < 0 ({rect:?})");
        assert!(rect.y >= 0, "{label}: y < 0 ({rect:?})");
        assert!(rect.right() <= outer_w, "{label}: right {} > {outer_w}", rect.right());
        assert!(rect.bottom() <= outer_h, "{label}: bottom {} > {outer_h}", rect.bottom());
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
        assert_eq!(layout.title.y, layout.more.y, "{label}: header y misaligned");
        assert_eq!(layout.title.height, layout.more.height, "{label}: header h misaligned");
        assert!(layout.title.right() < layout.more.x, "{label}: title overlaps more");

        let mut cursor_bottom = layout.title.bottom();
        if input.has_manual_edit && (!allow_collapse || layout.edit.height > 0) {
            assert_inside(w, h, layout.edit, &format!("{label}.edit"));
            assert!(cursor_bottom <= layout.edit.y, "{label}: edit overlaps header");
            cursor_bottom = layout.edit.bottom();
        } else {
            assert_eq!(layout.edit.height, 0, "{label}: hidden edit must collapse");
        }
        if input.has_translation && (!allow_collapse || layout.translation.height > 0) {
            assert_inside(w, h, layout.translation, &format!("{label}.translation"));
            assert!(cursor_bottom <= layout.translation.y, "{label}: translation overlaps previous");
            cursor_bottom = layout.translation.bottom();
        } else {
            assert_eq!(layout.translation.height, 0, "{label}: hidden translation must collapse");
        }
        if input.has_hint && (!allow_collapse || layout.hint.height > 0) {
            assert_inside(w, h, layout.hint, &format!("{label}.hint"));
            assert!(cursor_bottom <= layout.hint.y, "{label}: hint overlaps previous");
            cursor_bottom = layout.hint.bottom();
        } else {
            assert_eq!(layout.hint.height, 0, "{label}: hidden hint must collapse");
        }
        if input.item_count > 0 && (!allow_collapse || layout.list.height > 0) {
            assert_inside(w, h, layout.list, &format!("{label}.list"));
            assert!(cursor_bottom <= layout.list.y, "{label}: list overlaps previous");
            assert!(
                layout.list.height >= layout.row_height,
                "{label}: visible list height {} must fit at least one full row {}",
                layout.list.height,
                layout.row_height
            );
            cursor_bottom = layout.list.bottom();
        } else {
            assert_eq!(layout.list.height, 0, "{label}: empty/collapsed list must be 0");
        }

        for (name, rect) in [
            ("back", layout.back),
            ("manual", layout.manual),
            ("copy", layout.copy),
            ("cancel", layout.cancel),
            ("pin", layout.pin),
        ] {
            assert_inside(w, h, rect, &format!("{label}.{name}"));
            assert!(cursor_bottom <= rect.y, "{label}: {name} overlaps content");
        }
        assert!(layout.back.right() < layout.manual.x, "{label}: back overlaps manual");
        assert!(layout.back.right() < layout.copy.x, "{label}: back overlaps copy");
        assert!(layout.manual.right() < layout.pin.x, "{label}: manual overlaps pin");
        assert!(layout.copy.right() < layout.cancel.x, "{label}: copy overlaps cancel");
        assert!(layout.copy.right() < layout.pin.x, "{label}: copy overlaps pin");

        if input.has_status && (!allow_collapse || layout.status.height > 0) {
            assert_inside(w, h, layout.status, &format!("{label}.status"));
            assert!(layout.back.bottom() < layout.status.y, "{label}: status overlaps footer");
        } else {
            assert_eq!(layout.status.height, 0, "{label}: empty/collapsed status must be 0");
        }
    }

    #[test]
    fn compact_panel_layout_shrinks_by_content_and_avoids_overlap_across_dpis() {
        for dpi in [96u32, 120, 144, 192] {
            let min_track_w = 216 * dpi as i32 / 96;
            let min_track_h = PANEL_MIN_HEIGHT_DIP * dpi as i32 / 96;

            let no_match = PanelLayoutInput {
                dpi,
                item_count: 0,
                has_manual_edit: false,
                has_translation: false,
                has_hint: true,
                has_status: false,
            };
            let no_input_short = PanelLayoutInput {
                dpi,
                item_count: 3,
                has_manual_edit: false,
                has_translation: false,
                has_hint: false,
                has_status: false,
            };
            let ready_text = PanelLayoutInput {
                dpi,
                item_count: 4,
                has_manual_edit: false,
                has_translation: false,
                has_hint: false,
                has_status: false,
            };
            let unavailable = PanelLayoutInput {
                dpi,
                item_count: 3,
                has_manual_edit: false,
                has_translation: false,
                has_hint: true,
                has_status: false,
            };
            let manual_with_status = PanelLayoutInput {
                dpi,
                item_count: 4,
                has_manual_edit: true,
                has_translation: false,
                has_hint: false,
                has_status: true,
            };
            let long_six = PanelLayoutInput {
                dpi,
                item_count: 6,
                has_manual_edit: false,
                has_translation: false,
                has_hint: false,
                has_status: false,
            };
            let long_twelve = PanelLayoutInput {
                dpi,
                item_count: 12,
                has_manual_edit: false,
                has_translation: false,
                has_hint: false,
                has_status: false,
            };
            let with_translation = PanelLayoutInput {
                dpi,
                item_count: 4,
                has_manual_edit: false,
                has_translation: true,
                has_hint: false,
                has_status: true,
            };

            for (name, input) in [
                ("no_match", no_match),
                ("no_input_short", no_input_short),
                ("ready_text", ready_text),
                ("unavailable", unavailable),
                ("manual_with_status", manual_with_status),
                ("long_six", long_six),
                ("long_twelve", long_twelve),
                ("with_translation", with_translation),
            ] {
                let layout = compute_layout(input, None);
                assert!(
                    layout.window_width >= min_track_w && layout.window_height >= min_track_h,
                    "dpi={dpi} {name}: window {}x{} below WM_GETMINMAXINFO floor {min_track_w}x{min_track_h}",
                    layout.window_width,
                    layout.window_height
                );
                assert_valid_layout(input, layout, false, &format!("dpi={dpi}:{name}"));

                // Re-running with explicit GetClientRect dimensions must reproduce exact coordinates.
                let from_client = compute_layout(input, Some((layout.client_width, layout.client_height)));
                assert_eq!(layout, from_client, "dpi={dpi} {name}: preferred vs explicit client mismatch");
            }

            let l_nomatch = compute_layout(no_match, None);
            let l_short = compute_layout(no_input_short, None);
            let l_text = compute_layout(ready_text, None);
            let l_unavail = compute_layout(unavailable, None);
            let l_manual = compute_layout(manual_with_status, None);
            let l_six = compute_layout(long_six, None);
            let l_twelve = compute_layout(long_twelve, None);
            let l_status = compute_layout(PanelLayoutInput { has_status: true, ..ready_text }, None);

            // Shrink-to-content monotonicity and 6-row visible cap.
            assert!(l_nomatch.window_height < l_short.window_height, "dpi={dpi}: no-match must be shorter than 3 rows");
            assert!(l_short.window_height < l_text.window_height, "dpi={dpi}: 3 rows must be shorter than 4 rows");
            assert!(l_short.window_height < l_unavail.window_height, "dpi={dpi}: unavailable reason adds space cleanly");
            assert!(l_text.window_height < l_status.window_height, "dpi={dpi}: collapsed empty status saves vertical space");
            assert!(l_text.window_height < l_manual.window_height, "dpi={dpi}: manual input expands for edit + status");
            assert!(l_text.window_height < l_six.window_height, "dpi={dpi}: 6 rows taller than 4 rows");
            assert_eq!(l_six.window_height, l_twelve.window_height, "dpi={dpi}: long list caps visible height at 6 rows");
            assert_eq!(l_twelve.visible_rows, PANEL_MAX_VISIBLE_ROWS);

            // Narrow minimum track width & slightly clamped height must still keep controls non-overlapping.
            let narrow = compute_layout(unavailable, Some((min_track_w - 2, l_unavail.client_height - 2)));
            assert_valid_layout(unavailable, narrow, true, &format!("dpi={dpi}:narrow_clamped"));
        }
    }

    #[test]
    fn clamped_height_keeps_full_action_row_or_clean_alternative_at_150_percent_and_all_dpis() {
        // Explicit regression for 150% DPI, 225px client, manual + translation + 6 items + status:
        // list must fit at least one full 51px row (never a 20px sliver) alongside edit and footer.
        let exact_150 = PanelLayoutInput {
            dpi: 144,
            item_count: 6,
            has_manual_edit: true,
            has_translation: true,
            has_hint: false,
            has_status: true,
        };
        let l150 = compute_layout(exact_150, Some((PANEL_WIDTH_DIP * 144 / 96, 225)));
        assert_valid_layout(exact_150, l150, true, "dpi=144:225px");
        assert_eq!(l150.row_height, 51);
        assert!(l150.list.height >= l150.row_height, "150% 225px list={} < row={}", l150.list.height, l150.row_height);
        assert!(l150.edit.height >= 36, "150% 225px edit={}", l150.edit.height);
        assert!(l150.back.bottom() <= 225);
        assert_eq!(l150.translation.height, 0);
        assert_eq!(l150.status.height, 0);

        for dpi in [96u32, 120, 144, 192] {
            let full = PanelLayoutInput {
                dpi,
                item_count: 6,
                has_manual_edit: true,
                has_translation: true,
                has_hint: false,
                has_status: true,
            };
            let pref = compute_layout(full, None);
            for dip_h in [110i32, 130, 150, 180, 220, 260] {
                let clamped_h = (dip_h * dpi as i32 / 96).min(pref.client_height - 1);
                let layout = compute_layout(full, Some((pref.client_width, clamped_h)));
                assert_valid_layout(full, layout, true, &format!("dpi={dpi}:clamped_{dip_h}dip"));
                assert!(layout.back.bottom() <= clamped_h);
                assert!(
                    layout.list.height == 0 || layout.list.height >= layout.row_height,
                    "dpi={dpi} {dip_h}dip: list must be either >= 1 full row or cleanly collapsed (got {} vs row {})",
                    layout.list.height,
                    layout.row_height
                );
                if dip_h >= 150 {
                    assert!(
                        layout.list.height >= layout.row_height && layout.edit.height > 0,
                        "dpi={dpi} {dip_h}dip: must keep both editor and >=1 full action row"
                    );
                } else {
                    // Below 150 DIP with manual edit active, footer + header + edit remain usable without sub-row slivers.
                    assert!(layout.edit.height > 0 || layout.list.height == 0);
                }
            }
        }
    }
}
