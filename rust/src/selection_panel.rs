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
                None => ("已粘贴", "项目"),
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
                "已粘贴 1 项".to_owned()
            };
        }
        return match folders {
            Some(0) => format!("已选中 {} 个文件", files.len()),
            Some(n) if n == files.len() => format!("已选中 {n} 个文件夹"),
            Some(n) => format!("已选中 {} 项（{n} 个文件夹）", files.len()),
            None => format!("已粘贴 {} 项", files.len()),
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
        assert_eq!(pasted.title, "已粘贴 2 项");
        let single_paste = build_view(&PanelSnapshot { object: &file, ..snapshot() });
        assert!(single_paste.title.starts_with("已粘贴项目："));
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
}
