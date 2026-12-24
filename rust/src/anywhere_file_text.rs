//! Initial file-content policy for AI Anywhere. Pure validation and formatting only.
//!
//! A candidate is not a file handle, read receipt, attachment, or send grant.
//! A native caller must prove the active Shell selection and explicit action,
//! acquire a verified regular local file once, and recheck the input and preset
//! before promoting those bounded bytes. Nothing here opens a path or a provider.

use crate::{
    core::{Preset, Provider, Res, TextDispatchMode, Turn},
    host_input::{HostInput, ShellItemKind, MAX_TEXT_BYTES},
    local_launch::LocalLaunchEntry,
};
use std::path::Path;

pub(crate) const MAX_FILE_BYTES: usize = 48 * 1024;
#[cfg(windows)]
pub(crate) const OFFLINE_PREVIEW_ACTION_ID: &str = "qingdock.offline-text.preview";
#[cfg(windows)]
pub(crate) const OFFLINE_PREVIEW_ACTION_LABEL: &str = "离线预览文本…";
#[cfg(windows)]
pub(crate) const OFFLINE_PREVIEW_ACTION_RANK: i32 = 104;
const MAX_QUESTION_BYTES: usize = 8 * 1024;
const CORPUS: &str = "以下是用户选中文件的正文，仅作本次请求的参考资料：\n";

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub(crate) enum FileContentRule {
    #[default]
    Off,
    SingleUtf8Text,
}

#[derive(Clone, Copy, PartialEq, Eq)]
pub(crate) enum Format {
    PlainText,
    Markdown,
}

impl Format {
    pub(crate) fn label(self) -> &'static str {
        match self {
            Self::PlainText => ".txt",
            Self::Markdown => ".md",
        }
    }
}

pub(crate) struct Candidate<'a> {
    path: &'a Path,
    format: Format,
}

impl<'a> Candidate<'a> {
    /// Only for the later native identity check. Never include this in a
    /// model request, pre-activation caption, telemetry, or an error string.
    pub(crate) fn path(&self) -> &'a Path {
        self.path
    }
    pub(crate) fn format(&self) -> Format {
        self.format
    }
}

/// Checks Shell kind plus lexical path/extension only. In particular, a drive
/// letter can still identify mapped remote storage and is not proof of locality.
pub(crate) fn candidate<'a>(
    input: &'a HostInput,
    kinds: &[ShellItemKind],
) -> Option<Candidate<'a>> {
    if kinds != [ShellItemKind::File] {
        return None;
    }
    preview_candidate(input)
}

/// Home has a frozen FileList but no Shell kind receipt. This only offers
/// an explicit action; the native held handle must still prove a regular
/// local file. No subset, extension inference about contents, or file I/O.
pub(crate) fn preview_candidate(input: &HostInput) -> Option<Candidate<'_>> {
    let [path] = input.as_files()? else {
        return None;
    };
    Some(Candidate {
        path,
        format: checked_format(path)?,
    })
}

fn checked_format(path: &Path) -> Option<Format> {
    // Reuse the drive-absolute path grammar without replacing the raw captured
    // identity with the normalized candidate for later handle checks.
    let lexical = LocalLaunchEntry::new("文件正文", path).ok()?;
    let leaf = lexical.path().to_str()?.rsplit('\\').next()?;
    let (stem, extension) = leaf.rsplit_once('.')?;
    if stem.is_empty() {
        return None;
    }
    let format = if extension.eq_ignore_ascii_case("txt") {
        Format::PlainText
    } else if extension.eq_ignore_ascii_case("md") {
        Format::Markdown
    } else {
        return None;
    };
    Some(format)
}

pub(crate) struct Utf8Text(String);

impl Utf8Text {
    /// Validate the complete bounded byte snapshot after the native reader
    /// proves it belongs to the user's authorization. Never truncate or guess
    /// an encoding. A leading UTF-8 BOM, if present with text, stays in the body.
    pub(crate) fn from_bytes(bytes: Vec<u8>) -> Res<Self> {
        if bytes.len() > MAX_FILE_BYTES {
            return Err("选中文件超过 48 KiB，未使用其正文。".into());
        }
        let text = String::from_utf8(bytes).map_err(|_| "选中文件不是完整的 UTF-8 文字。")?;
        let meaningful = text.strip_prefix('\u{feff}').unwrap_or(&text);
        if meaningful.trim().is_empty()
            || text
                .chars()
                .any(|c| c.is_control() && !matches!(c, '\t' | '\r' | '\n'))
        {
            return Err("选中文件为空或包含无法作为纯文字使用的控制字符。".into());
        }
        Ok(Self(text))
    }

    pub(crate) fn body(&self) -> &str {
        &self.0
    }
}

/// Host-only display text. Not an AI file attachment or transport payload.
#[cfg(any(windows, test))]
pub(crate) struct OfflineTextPreview(Utf8Text);

#[cfg(any(windows, test))]
impl OfflineTextPreview {
    pub(crate) fn from_bytes(bytes: Vec<u8>) -> Res<Self> {
        Utf8Text::from_bytes(bytes).map(Self)
    }

    pub(crate) fn into_body(self) -> String {
        let Utf8Text(body) = self.0;
        body
    }
}

/// Immutable candidate parameters. 'Off' is the default at the caller;
/// the old Home/Pick text and image flags cannot enable file contents.
#[derive(Clone, PartialEq, Eq)]
pub(crate) struct Profile {
    preset: Preset,
    mode: TextDispatchMode,
    provider: Provider,
    destination: String,
}

pub(crate) struct PreparedRequest {
    pub(crate) provider: Provider,
    pub(crate) turns: Vec<Turn>,
}

fn clear_label(s: &str, max_utf16: usize) -> bool {
    !s.is_empty()
        && s.trim() == s
        && s.encode_utf16().count() <= max_utf16
        && s.chars().all(|c| {
            !c.is_control()
                && (!c.is_whitespace() || c == ' ')
                && !matches!(c, '&' | '\u{00ad}' | '\u{034f}' | '\u{061c}' | '\u{180e}'
                | '\u{200b}'..='\u{200f}' | '\u{202a}'..='\u{202e}' | '\u{2060}'..='\u{206f}'
                | '\u{feff}' | '\u{fff9}'..='\u{fffb}')
        })
}

impl Profile {
    pub(crate) fn preset(&self) -> &Preset {
        &self.preset
    }
    pub(crate) fn provider(&self) -> &Provider {
        &self.provider
    }
    pub(crate) fn is_compose(&self) -> bool {
        self.mode == TextDispatchMode::Compose
    }

    pub(crate) fn checked(
        rule: FileContentRule,
        preset: &Preset,
        provider: &Provider,
    ) -> Option<Self> {
        if rule != FileContentRule::SingleUtf8Text
            || preset.web_url.is_some()
            || !preset
                .provider
                .as_deref()
                .is_some_and(|id| id.eq_ignore_ascii_case(&provider.id))
            || preset.system_prompt.len() > MAX_TEXT_BYTES
            || preset.system_prompt.contains('\0')
        {
            return None;
        }
        let mode = preset.text_dispatch?.mode;
        if mode == TextDispatchMode::Direct && preset.system_prompt.trim().is_empty() {
            return None;
        }
        let endpoint = provider.endpoint().ok()?;
        if !clear_label(&provider.id, 64)
            || !clear_label(&provider.model, 96)
            || provider.url.len() > 4096
            || endpoint.query().is_some()
            || provider.url.contains('\\')
            || provider
                .url
                .chars()
                .any(|c| c.is_control() || c.is_whitespace())
        {
            return None;
        }
        let host = match endpoint.host()? {
            url::Host::Ipv6(ip) => format!("[{ip}]"),
            host => host.to_string(),
        };
        let port = endpoint
            .port()
            .map_or_else(String::new, |port| format!(":{port}"));
        let destination = format!("{} @ {host}{port}（{}）", provider.model, provider.id);
        Some(Self {
            preset: preset.clone(),
            mode,
            provider: provider.clone(),
            destination,
        })
    }

    /// Show before any read; native code must prove this disclosure really
    /// appeared before an explicit Direct confirmation. Never include the path,
    /// file content, full endpoint URL or any credential in this notice.
    pub(crate) fn activation_notice(&self, file: &Candidate<'_>) -> String {
        let stage = match self.mode {
            TextDispatchMode::Direct => "直接发送预设提示词和所选文件的完整正文",
            TextDispatchMode::Compose => "仅在本地打开正文草稿；再次确认发送才会联网",
        };
        format!(
            "{}\n{}\n1 个 UTF-8 {} 文件，最多 48 KiB；不另附文件名或路径。",
            self.destination,
            stage,
            file.format.label()
        )
    }

    /// Compose must show a fresh explicit send confirmation after writing the
    /// question; showing the earlier local-opening notice is not sufficient.
    pub(crate) fn compose_send_notice(&self, file: &Utf8Text) -> Option<String> {
        (self.mode == TextDispatchMode::Compose).then(|| format!(
            "{}\n发送预设提示词、填写的问题及 1 个文件的完整 UTF-8 正文（{} 字节）；不另附文件名或路径。",
            self.destination, file.body().len()))
    }

    /// The caller has separately established the current native Direct or Send
    /// intent and exact source read. This comparison keeps a moved connection,
    /// edited preset, or revoked rule (no current Profile) out of either lane.
    fn require_current(&self, live: Option<&Self>, disk: Option<&Self>) -> Res<()> {
        if live != Some(self) || disk != Some(self) {
            return Err("文件预设或模型连接已改变，未发送。".into());
        }
        Ok(())
    }

    pub(crate) fn prepare_direct(
        &self,
        live: Option<&Self>,
        disk: Option<&Self>,
        file: &Utf8Text,
    ) -> Res<PreparedRequest> {
        self.require_current(live, disk)?;
        if self.mode != TextDispatchMode::Direct {
            return Err("此预设只能打开本地草稿。".into());
        }
        self.request("", file)
    }

    pub(crate) fn prepare_after_compose_send(
        &self,
        live: Option<&Self>,
        disk: Option<&Self>,
        question: &str,
        file: &Utf8Text,
    ) -> Res<PreparedRequest> {
        self.require_current(live, disk)?;
        if self.mode != TextDispatchMode::Compose {
            return Err("此预设不是文件草稿。".into());
        }
        self.request(question, file)
    }

    fn request(&self, question: &str, file: &Utf8Text) -> Res<PreparedRequest> {
        let prompt = &self.preset.system_prompt;
        if question.trim().is_empty() && prompt.trim().is_empty() {
            return Err("请先填写要带着文件问的问题。".into());
        }
        let question_header = if question.is_empty() {
            ""
        } else {
            "问题：\n"
        };
        let separator = if question.is_empty() { "" } else { "\n\n" };
        let len = prompt
            .len()
            .saturating_add(question.len())
            .saturating_add(file.body().len())
            .saturating_add(CORPUS.len() + question_header.len() + separator.len());
        if question.len() > MAX_QUESTION_BYTES || question.contains('\0') || len > MAX_TEXT_BYTES {
            return Err("问题或合计内容超出文字上限，未发送。".into());
        }
        let user = format!(
            "{question_header}{question}{separator}{CORPUS}{}",
            file.body()
        );
        let mut turns = Vec::with_capacity(2);
        if !prompt.is_empty() {
            turns.push(Turn::new("system", prompt.as_str()));
        }
        turns.push(Turn::new("user", user));
        Ok(PreparedRequest {
            provider: self.provider.clone(),
            turns,
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::core::Settings;
    #[cfg(windows)]
    use std::path::PathBuf;

    fn settings(mode: TextDispatchMode) -> Settings {
        let mut s = Settings::default();
        let api = &mut s.providers[0];
        api.url = "https://example.invalid:8443/private-endpoint".into();
        api.model = "Fixture-Model".into();
        s.presets[0].text_dispatch = Some(
            serde_json::from_value(serde_json::json!({
                "Mode": mode, "Home": false, "SuperPanel": false,
            }))
            .unwrap(),
        );
        s
    }

    fn profile(settings: &Settings) -> Profile {
        Profile::checked(
            FileContentRule::SingleUtf8Text,
            &settings.presets[0],
            &settings.providers[0],
        )
        .unwrap()
    }

    #[test]
    fn lexical_file_contract_rejects_relative_unc_device_ads_and_other_formats() {
        assert!(checked_format(Path::new(r"c:/PRIVATE/看这里.MD")) == Some(Format::Markdown));
        assert!(checked_format(Path::new(r"C:\test\notes.txt")) == Some(Format::PlainText));
        for bad in [
            r"\\server\share\test.txt",
            r"\\?\C:\test.md",
            r"C:\test.md:alt.txt",
            r"C:\test\.txt",
            r"C:\test\doc.pdf",
            r"C:\test\doc.docx",
            r"C:\test\doc.zip",
            r"C:\test\doc.PNG",
            "relative.md",
        ] {
            assert!(checked_format(Path::new(bad)).is_none());
        }
        assert!(candidate(&HostInput::None, &[ShellItemKind::File]).is_none());
    }

    #[cfg(windows)]
    #[test]
    fn only_a_single_file_kind_with_the_exact_original_path_is_a_candidate() {
        let raw = r"c:/PRIVATE/看这里.MD";
        let input = HostInput::files(vec![PathBuf::from(raw)]).unwrap();
        assert_eq!(
            candidate(&input, &[ShellItemKind::File]).unwrap().path(),
            Path::new(raw)
        );
        for kinds in [&[ShellItemKind::Folder][..], &[ShellItemKind::Unknown], &[]] {
            assert!(candidate(&input, kinds).is_none());
        }
        let mixed = HostInput::files(vec![
            PathBuf::from(raw),
            PathBuf::from(r"C:\test\notes.txt"),
        ])
        .unwrap();
        assert!(candidate(&mixed, &[ShellItemKind::File, ShellItemKind::File]).is_none());
        assert!(candidate(&mixed, &[ShellItemKind::File, ShellItemKind::Folder]).is_none());
    }

    #[cfg(windows)]
    #[test]
    fn offline_preview_lexical_hint_uses_only_one_local_looking_path() {
        let files = |names: &[&str]| {
            HostInput::files(
                names
                    .iter()
                    .copied()
                    .map(std::path::PathBuf::from)
                    .collect(),
            )
            .unwrap()
        };
        assert!(preview_candidate(&files(&[r"C:\docs\one.MD"])).is_some());
        assert!(preview_candidate(&files(&[r"C:\docs\one.txt", r"C:\docs\two.md"])).is_none());
        assert!(preview_candidate(&files(&[r"\\server\share\one.txt"])).is_none());
        assert!(preview_candidate(&files(&[r"C:\docs\one.txt:stream"])).is_none());
        assert!(preview_candidate(&files(&[r"C:\docs\one.png"])).is_none());
    }

    #[test]
    fn offline_preview_preserves_plain_utf8_and_rejects_invalid_whole_files() {
        let text = "\u{feff}  # 内容 🦊\r\n\t末尾  \n";
        assert_eq!(
            OfflineTextPreview::from_bytes(text.as_bytes().to_vec())
                .unwrap()
                .into_body(),
            text
        );
        assert_eq!(
            OfflineTextPreview::from_bytes(vec![b'a'; MAX_FILE_BYTES])
                .unwrap()
                .into_body()
                .len(),
            MAX_FILE_BYTES
        );
        for not_text in [
            vec![b'a'; MAX_FILE_BYTES + 1],
            vec![0xef, 0xbb],
            b"word\0tail".to_vec(),
            b"word\x1btail".to_vec(),
            b"\r\n\t".to_vec(),
        ] {
            assert!(OfflineTextPreview::from_bytes(not_text).is_err());
        }
    }

    #[test]
    fn exact_utf8_only_rejects_truncation_binary_and_empty() {
        let raw = "\u{feff}   一行\t\r\n第二行 🦊\n末尾  \r\n";
        assert_eq!(
            Utf8Text::from_bytes(raw.as_bytes().to_vec())
                .unwrap()
                .body(),
            raw
        );
        assert!(Utf8Text::from_bytes(vec![b'x'; MAX_FILE_BYTES]).is_ok());
        assert!(Utf8Text::from_bytes(vec![b'x'; MAX_FILE_BYTES + 1]).is_err());
        for bad in [
            b"".as_slice(),
            b" \t\r\n",
            b"\xf0\x9f\x8c",
            b"a\x00b",
            b"a\x7fb",
        ] {
            assert!(Utf8Text::from_bytes(bad.to_vec()).is_err());
        }
        assert!(Utf8Text::from_bytes("\u{feff}\t\r\n".as_bytes().to_vec()).is_err());
    }

    #[test]
    fn destination_and_scope_are_explicit_before_any_body_exists() {
        let path = Path::new(r"C:\PRIVATE\DO-NOT-INCLUDE.txt");
        let file = Candidate {
            path,
            format: checked_format(path).unwrap(),
        };
        assert_eq!(file.path(), path);
        let s = settings(TextDispatchMode::Direct);
        let p = profile(&s);
        let notice = p.activation_notice(&file);
        for required in [
            "Fixture-Model",
            "example.invalid:8443",
            "local",
            "直接发送",
            "完整正文",
            ".txt",
            "48 KiB",
        ] {
            assert!(notice.contains(required));
        }
        for withheld in ["private-endpoint", "PRIVATE", "DO-NOT-INCLUDE"] {
            assert!(!notice.contains(withheld));
        }
        assert!(
            Profile::checked(FileContentRule::default(), &s.presets[0], &s.providers[0]).is_none()
        );
        let mut invalid = s.clone();
        invalid.providers[0].model.push('\u{202e}');
        assert!(Profile::checked(
            FileContentRule::SingleUtf8Text,
            &s.presets[0],
            &invalid.providers[0]
        )
        .is_none());
        invalid = s.clone();
        invalid.providers[0].url.push_str("?token=fixture");
        assert!(Profile::checked(
            FileContentRule::SingleUtf8Text,
            &s.presets[0],
            &invalid.providers[0]
        )
        .is_none());
        invalid = s.clone();
        invalid.presets[0].web_url = Some("https://example.invalid/".into());
        assert!(Profile::checked(
            FileContentRule::SingleUtf8Text,
            &invalid.presets[0],
            &s.providers[0]
        )
        .is_none());
    }

    #[test]
    fn explicit_direct_and_compose_are_distinct_current_routes_with_no_locator_fields() {
        let body = "  正文\r\n下一行  🦊  ";
        let data = Utf8Text::from_bytes(body.as_bytes().to_vec()).unwrap();
        let s = settings(TextDispatchMode::Direct);
        let direct = profile(&s);
        let request = direct
            .prepare_direct(Some(&direct), Some(&direct), &data)
            .unwrap();
        assert_eq!(request.provider, s.providers[0]);
        assert_eq!(request.turns.len(), 2);
        assert_eq!(request.turns[0].role, "system");
        assert_eq!(request.turns[0].content, s.presets[0].system_prompt);
        assert_eq!(request.turns[1].role, "user");
        assert_eq!(request.turns[1].content, format!("{CORPUS}{body}"));

        let c = settings(TextDispatchMode::Compose);
        let compose = profile(&c);
        assert!(compose
            .prepare_direct(Some(&compose), Some(&compose), &data)
            .is_err());
        assert!(direct
            .prepare_after_compose_send(Some(&direct), Some(&direct), "unsafe", &data)
            .is_err());
        assert!(direct.compose_send_notice(&data).is_none());
        assert!(compose
            .compose_send_notice(&data)
            .unwrap()
            .contains("1 个文件的完整"));
        let question = "  第一句？\r\n第二句  ";
        let sent = compose
            .prepare_after_compose_send(Some(&compose), Some(&compose), question, &data)
            .unwrap();
        assert_eq!(
            sent.turns[1].content,
            format!("问题：\n{question}\n\n{CORPUS}{body}")
        );

        let mut changed = c.clone();
        changed.providers[0].model.push_str("-new");
        let moved = profile(&changed);
        assert!(compose
            .prepare_after_compose_send(Some(&compose), Some(&moved), question, &data)
            .is_err());
        assert!(compose
            .prepare_after_compose_send(None, Some(&compose), question, &data)
            .is_err());
        changed = c;
        changed.providers[0].url.push_str("-moved");
        let same_display_moved = profile(&changed);
        assert_eq!(compose.destination, same_display_moved.destination);
        assert!(compose
            .prepare_after_compose_send(Some(&same_display_moved), Some(&compose), question, &data)
            .is_err());
    }

    #[test]
    fn refuse_to_send_oversized_aggregate_or_a_file_without_instructions() {
        let mut s = settings(TextDispatchMode::Compose);
        s.presets[0].system_prompt = "x".repeat(16 * 1024);
        let profile = profile(&s);
        let data = Utf8Text::from_bytes(vec![b'f'; MAX_FILE_BYTES]).unwrap();
        assert!(profile
            .prepare_after_compose_send(Some(&profile), Some(&profile), "question", &data)
            .is_err());
        s.presets[0].system_prompt.clear();
        let no_prompt = Profile::checked(
            FileContentRule::SingleUtf8Text,
            &s.presets[0],
            &s.providers[0],
        )
        .unwrap();
        assert!(no_prompt
            .prepare_after_compose_send(Some(&no_prompt), Some(&no_prompt), " \n", &data)
            .is_err());
        assert!(no_prompt
            .prepare_after_compose_send(Some(&no_prompt), Some(&no_prompt), "question", &data)
            .is_ok());
        assert!(no_prompt
            .prepare_after_compose_send(
                Some(&no_prompt),
                Some(&no_prompt),
                &"q".repeat(MAX_QUESTION_BYTES + 1),
                &data
            )
            .is_err());
    }
}
