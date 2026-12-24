//! Temporary AI Anywhere document. Its receipts do not identify an HWND,
//! a Recent conversation, or the launcher's mutable selection.
use crate::{
    anywhere_file_text::{Format as FileFormat, Profile as FileProfile, Utf8Text},
    core::{self, Preset, Provider, QuestionContext, Res, TextDispatchMode, Turn},
    host_input::MAX_TEXT_BYTES,
};
#[cfg(windows)]
use crate::{
    anywhere_vision::PreparedVision,
    anywhere_wic::NormalizedPng,
    core::{Settings, VisionTarget},
};
#[cfg(windows)]
use std::sync::Arc;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) struct DocumentId(u64);

impl DocumentId {
    // Allocations belong to one UI broker; close/reopen must not reset it.
    pub(crate) fn allocate(counter: &mut u64) -> Res<Self> {
        *counter = counter.checked_add(1).ok_or("临时提问编号已用尽。")?;
        Ok(Self(*counter))
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) struct DraftStamp {
    document: DocumentId,
    revision: u64,
}

impl DraftStamp {
    pub(crate) fn document_id(self) -> DocumentId {
        self.document
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) struct ReplyOwner {
    pub(crate) document: DocumentId,
    pub(crate) request: u64,
}

pub(crate) struct PreparedSend {
    pub(crate) owner: DraftStamp,
    pub(crate) provider: Provider,
    pub(crate) turns: Vec<Turn>,
}

#[cfg(windows)]
pub(crate) struct PreparedVisionSend {
    pub(crate) owner: DraftStamp,
    pub(crate) request: PreparedVision,
}

struct FileDraft {
    profile: FileProfile,
    format: FileFormat,
    local_basename: Option<String>, // Presentation only; never included in the prepared turns.
    body: Utf8Text,
}

#[cfg(windows)]
#[derive(Clone, Copy, PartialEq, Eq)]
pub(crate) enum VisionSource {
    Home,
    SuperPanelPng,
    SuperPanelPngDirect,
    SuperPanelJpeg,
    SuperPanelJpegDirect,
}

/// The fixed user part has no filename, filesystem path, or editor input.
#[cfg(windows)]
pub(crate) const DIRECT_IMAGE_INSTRUCTION: &str = "请按预设指令处理这张图片。";

#[cfg(windows)]
impl VisionSource {
    pub(crate) fn is_panel_direct(self) -> bool {
        matches!(self, Self::SuperPanelPngDirect | Self::SuperPanelJpegDirect)
    }

    pub(crate) fn permits_jpeg_downsample(self, preset: &Preset) -> bool {
        preset.web_url.is_none()
            && preset.text_dispatch.is_some_and(|policy| {
                policy.super_panel_jpeg_downsample
                    && match self {
                        Self::SuperPanelJpeg => {
                            policy.mode == TextDispatchMode::Compose && policy.super_panel_jpeg
                        }
                        Self::SuperPanelJpegDirect => {
                            policy.mode == TextDispatchMode::Direct
                                && policy.super_panel_jpeg_direct
                        }
                        _ => false,
                    }
            })
    }

    pub(crate) fn permits_progressive_jpeg(self, preset: &Preset) -> bool {
        core::EXPLORER_PROGRESSIVE_JPEG_COMPOSE_PREVIEW_READY
            && core::EXPLORER_JPEG_COMPOSE_PREVIEW_READY
            && self == Self::SuperPanelJpeg
            && preset.web_url.is_none()
            && preset.text_dispatch.is_some_and(|policy| {
                policy.mode == TextDispatchMode::Compose && policy.super_panel_jpeg
            })
    }

    pub(crate) fn enabled_in_preview(self) -> bool {
        match self {
            Self::SuperPanelPngDirect => core::EXPLORER_DIRECT_PNG_PREVIEW_READY,
            Self::SuperPanelJpeg => core::EXPLORER_JPEG_COMPOSE_PREVIEW_READY,
            Self::SuperPanelJpegDirect => core::EXPLORER_DIRECT_JPEG_PREVIEW_READY,
            _ => true,
        }
    }

    pub(crate) fn configured_target(
        self,
        settings: &Settings,
        preset: &Preset,
    ) -> Option<VisionTarget> {
        match self {
            Self::Home => settings.question_image_target(preset),
            Self::SuperPanelPng => settings.super_panel_png_target(preset),
            Self::SuperPanelPngDirect => settings.super_panel_direct_png_target(preset),
            Self::SuperPanelJpeg => settings.super_panel_jpeg_target(preset),
            Self::SuperPanelJpegDirect => settings.super_panel_direct_jpeg_target(preset),
        }
    }
}

#[cfg(windows)]
struct VisionDraft {
    preset: Preset,
    target: VisionTarget,
    png: Arc<NormalizedPng>,
    source: VisionSource,
    local_basename: Option<String>, // Only for the Explorer draft's local UI.
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum ReplyPhase {
    Draft,
    Receiving { job: u64, cancelled: bool },
    Partial,
    Complete,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum PresetTextSource {
    Home,
    SuperPanel,
}

pub(crate) struct Document {
    id: DocumentId,
    revision: u64,
    background: String,
    source: QuestionContext,
    plugin_local: bool,
    provider: Option<Provider>,
    text_preset: Option<(PresetTextSource, Preset)>,
    file_body: Option<FileDraft>,
    #[cfg(windows)]
    vision: Option<VisionDraft>,
    preview: bool,
    phase: ReplyPhase,
    sent: bool,
    answer: String,
    // Only the current document's pending Compose retry can hold this body.
    // It is not the displayed answer and is never included in prepared turns.
    retry_fallback: Option<String>,
    // The native editor revision witnesses the exact sent question and rejects
    // edit/undo as well. Background, attachments and fixed preset are immutable after Send.
    answer_editor_revision: Option<u64>,
    notice: Option<String>,
}

impl Document {
    pub(crate) fn new(
        id: DocumentId,
        text: String,
        source: QuestionContext,
        provider: Option<Provider>,
    ) -> Res<Self> {
        validate_background(&text)?;
        Self::with_background(id, text, source, provider)
    }

    fn with_background(
        id: DocumentId,
        text: String,
        source: QuestionContext,
        provider: Option<Provider>,
    ) -> Res<Self> {
        if let Some(p) = &provider {
            p.endpoint()?;
        }
        Ok(Self {
            id,
            revision: 0,
            background: text,
            source,
            plugin_local: false,
            provider,
            text_preset: None,
            file_body: None,
            preview: false,
            #[cfg(windows)]
            vision: None,
            phase: ReplyPhase::Draft,
            sent: false,
            answer: String::new(),
            retry_fallback: None,
            answer_editor_revision: None,
            notice: None,
        })
    }
    pub(crate) fn from_plugin_clipboard(
        id: DocumentId,
        text: String,
        provider: Option<Provider>,
    ) -> Res<Self> {
        let mut doc = Self::new(id, text, QuestionContext::Clipboard, provider)?;
        doc.plugin_local = true;
        Ok(doc)
    }

    pub(crate) fn from_text_preset(
        id: DocumentId,
        body: String,
        from: PresetTextSource,
        preset: Preset,
        provider: Provider,
    ) -> Res<Self> {
        let policy = preset.text_dispatch.ok_or("没有可用的文字预设规则。")?;
        let applies = match from {
            PresetTextSource::Home => policy.home,
            PresetTextSource::SuperPanel => policy.super_panel,
        };
        if !applies
            || preset.web_url.is_some()
            || preset
                .provider
                .as_ref()
                .is_none_or(|id| !id.eq_ignore_ascii_case(&provider.id))
        {
            return Err("预设或连接不接受此输入。".into());
        }
        let source = match from {
            PresetTextSource::Home => QuestionContext::Clipboard,
            PresetTextSource::SuperPanel => QuestionContext::Selection,
        };
        let mut doc = Self::new(id, body, source, Some(provider))?;
        doc.text_preset = Some((from, preset));
        Ok(doc)
    }

    #[cfg(windows)]
    pub(crate) fn from_home_vision(
        id: DocumentId,
        exact_question: String,
        preset: Preset,
        target: VisionTarget,
        png: Arc<NormalizedPng>,
    ) -> Res<Self> {
        if png.scaled_jpeg_original().is_some()
            || png.is_progressive_jpeg()
            || preset.web_url.is_some()
            || !preset.text_dispatch.is_some_and(|p| p.question_image)
            || preset
                .provider
                .as_deref()
                .is_none_or(|id| !id.eq_ignore_ascii_case(&target.provider().id))
        {
            return Err("此预设不接受主页图片。".into());
        }
        let mut doc = Self::new(
            id,
            exact_question,
            QuestionContext::Clipboard,
            Some(target.provider().clone()),
        )?;
        doc.vision = Some(VisionDraft {
            preset,
            target,
            png,
            source: VisionSource::Home,
            local_basename: None,
        });
        Ok(doc)
    }

    #[cfg(windows)]
    pub(crate) fn from_home_pasted_compose(
        id: DocumentId,
        preset: Preset,
        target: VisionTarget,
        png: Arc<NormalizedPng>,
    ) -> Res<Self> {
        if png.scaled_jpeg_original().is_some()
            || png.is_progressive_jpeg()
            || preset.web_url.is_some()
            || !preset
                .text_dispatch
                .is_some_and(|p| p.question_image && p.mode == TextDispatchMode::Compose)
            || preset
                .provider
                .as_deref()
                .is_none_or(|id| !id.eq_ignore_ascii_case(&target.provider().id))
        {
            return Err("此预设不接受主页图片草稿。".into());
        }
        // No question is inferred from the Home object filter. The existing
        // explicit Send path requires a nonblank question from the editor.
        let mut doc = Self::with_background(
            id,
            String::new(),
            QuestionContext::Clipboard,
            Some(target.provider().clone()),
        )?;
        doc.vision = Some(VisionDraft {
            preset,
            target,
            png,
            source: VisionSource::Home,
            local_basename: None,
        });
        Ok(doc)
    }

    #[cfg(windows)]
    pub(crate) fn from_panel_png(
        id: DocumentId,
        preset: Preset,
        target: VisionTarget,
        local_basename: Option<String>,
        png: Arc<NormalizedPng>,
    ) -> Res<Self> {
        Self::from_panel_image(
            id,
            preset,
            target,
            local_basename,
            png,
            VisionSource::SuperPanelPng,
        )
    }

    #[cfg(windows)]
    pub(crate) fn from_direct_panel_png(
        id: DocumentId,
        preset: Preset,
        target: VisionTarget,
        png: Arc<NormalizedPng>,
    ) -> Res<Self> {
        Self::from_panel_image(
            id,
            preset,
            target,
            None,
            png,
            VisionSource::SuperPanelPngDirect,
        )
    }

    #[cfg(windows)]
    pub(crate) fn from_panel_image(
        id: DocumentId,
        preset: Preset,
        target: VisionTarget,
        local_basename: Option<String>,
        png: Arc<NormalizedPng>,
        source: VisionSource,
    ) -> Res<Self> {
        let allowed = preset.text_dispatch.is_some_and(|policy| match source {
            VisionSource::SuperPanelPng => {
                policy.super_panel_png && policy.mode == TextDispatchMode::Compose
            }
            VisionSource::SuperPanelPngDirect => {
                policy.super_panel_png_direct
                    && policy.mode == TextDispatchMode::Direct
                    && !preset.system_prompt.trim().is_empty()
            }
            VisionSource::SuperPanelJpeg => {
                policy.super_panel_jpeg && policy.mode == TextDispatchMode::Compose
            }
            VisionSource::SuperPanelJpegDirect => {
                policy.super_panel_jpeg_direct
                    && policy.mode == TextDispatchMode::Direct
                    && !preset.system_prompt.trim().is_empty()
            }
            VisionSource::Home => false,
        });
        if !allowed
            || preset.web_url.is_some()
            || (source.is_panel_direct() && local_basename.is_some())
            || (png.scaled_jpeg_original().is_some() && !source.permits_jpeg_downsample(&preset))
            || (png.is_progressive_jpeg() && !source.permits_progressive_jpeg(&preset))
            || preset
                .provider
                .as_deref()
                .is_none_or(|id| !id.eq_ignore_ascii_case(&target.provider().id))
        {
            return Err("此预设不接受该超级面板图片操作。".into());
        }
        let mut doc = Self::with_background(
            id,
            String::new(),
            QuestionContext::Selection,
            Some(target.provider().clone()),
        )?;
        doc.vision = Some(VisionDraft {
            preset,
            target,
            png,
            source,
            local_basename,
        });
        Ok(doc)
    }

    #[cfg(windows)]
    pub(crate) fn vision_source(&self) -> Option<VisionSource> {
        self.vision.as_ref().map(|vision| vision.source)
    }

    #[cfg(windows)]
    pub(crate) fn vision_local_basename(&self) -> Option<&str> {
        self.vision.as_ref()?.local_basename.as_deref()
    }

    pub(crate) fn is_vision(&self) -> bool {
        #[cfg(windows)]
        {
            self.vision.is_some()
        }
        #[cfg(not(windows))]
        {
            false
        }
    }

    pub(crate) fn from_panel_file(
        id: DocumentId,
        profile: FileProfile,
        format: FileFormat,
        local_basename: Option<String>,
        body: Utf8Text,
    ) -> Res<Self> {
        if !profile.is_compose() {
            return Err("此文件预设必须单独确认直发。".into());
        }
        Self::with_file_body(id, profile, format, local_basename, body)
    }

    pub(crate) fn from_direct_panel_file(
        id: DocumentId,
        profile: FileProfile,
        format: FileFormat,
        body: Utf8Text,
    ) -> Res<Self> {
        if profile.is_compose() {
            return Err("打开草稿不授权直发。".into());
        }
        Self::with_file_body(id, profile, format, None, body)
    }

    fn with_file_body(
        id: DocumentId,
        profile: FileProfile,
        format: FileFormat,
        local_basename: Option<String>,
        body: Utf8Text,
    ) -> Res<Self> {
        let mut doc = Self::with_background(
            id,
            String::new(),
            QuestionContext::Selection,
            Some(profile.provider().clone()),
        )?;
        doc.file_body = Some(FileDraft {
            profile,
            format,
            local_basename,
            body,
        });
        Ok(doc)
    }

    pub(crate) fn file_profile(&self) -> Option<&FileProfile> {
        self.file_body.as_ref().map(|file| &file.profile)
    }

    pub(crate) fn is_direct_file(&self) -> bool {
        if self
            .file_profile()
            .is_some_and(|profile| !profile.is_compose())
        {
            return true;
        }
        #[cfg(windows)]
        {
            self.vision_source()
                .is_some_and(VisionSource::is_panel_direct)
        }
        #[cfg(not(windows))]
        {
            false
        }
    }

    pub(crate) fn direct_file_waiting(&self) -> bool {
        self.is_direct_file() && !self.sent && self.phase == ReplyPhase::Draft
    }

    pub(crate) fn prepare_confirmed_direct_file(
        &self,
        expected: DraftStamp,
        live: &FileProfile,
        disk: &FileProfile,
    ) -> Res<PreparedSend> {
        let file = self.file_body.as_ref().ok_or("文件确认已关闭。")?;
        if self.stamp() != expected || !self.direct_file_waiting() || self.preview {
            return Err("文件确认已改变，未发送。".into());
        }
        let req = file
            .profile
            .prepare_direct(Some(live), Some(disk), &file.body)?;
        Ok(PreparedSend {
            owner: expected,
            provider: req.provider,
            turns: req.turns,
        })
    }

    pub(crate) fn file_summary(&self) -> Option<(FileFormat, usize)> {
        self.file_body
            .as_ref()
            .map(|file| (file.format, file.body.body().len()))
    }

    pub(crate) fn file_local_basename(&self) -> Option<&str> {
        self.file_body.as_ref()?.local_basename.as_deref()
    }

    pub(crate) fn confirm_attachment_send(&self) -> bool {
        self.is_vision() || self.file_body.is_some()
    }

    pub(crate) fn has_fixed_preset(&self) -> bool {
        self.text_preset.is_some() || self.confirm_attachment_send()
    }

    pub(crate) fn prepare_file_send(
        &self,
        expected: DraftStamp,
        raw_question: &str,
        live: Option<&FileProfile>,
        disk: Option<&FileProfile>,
    ) -> Res<PreparedSend> {
        let file = self.file_body.as_ref().ok_or("文件草稿已关闭。")?;
        if self.stamp() != expected || !self.can_send() || self.preview {
            return Err("文件草稿或状态已改变，未发送。".into());
        }
        if raw_question.trim().is_empty() {
            return Err("请先填写要带着文件问的问题。".into());
        }
        let prepared =
            file.profile
                .prepare_after_compose_send(live, disk, raw_question, &file.body)?;
        Ok(PreparedSend {
            owner: expected,
            provider: prepared.provider,
            turns: prepared.turns,
        })
    }

    #[cfg(windows)]
    pub(crate) fn vision_preset(&self) -> Option<(&Preset, &VisionTarget)> {
        self.vision
            .as_ref()
            .map(|vision| (&vision.preset, &vision.target))
    }

    #[cfg(windows)]
    pub(crate) fn vision_preview_image(&self) -> Option<&Arc<NormalizedPng>> {
        let vision = self.vision.as_ref()?;
        (!self.sent
            && self.phase == ReplyPhase::Draft
            && matches!(
                vision.source,
                VisionSource::Home | VisionSource::SuperPanelPng | VisionSource::SuperPanelJpeg
            )
            && vision
                .preset
                .text_dispatch
                .is_some_and(|policy| policy.mode == TextDispatchMode::Compose))
        .then_some(&vision.png)
    }

    #[cfg(windows)]
    pub(crate) fn scaled_jpeg_original(&self) -> Option<(u32, u32)> {
        self.vision.as_ref()?.png.scaled_jpeg_original()
    }

    #[cfg(windows)]
    pub(crate) fn scaled_jpeg_scope(&self) -> Option<String> {
        let (original_w, original_h) = self.scaled_jpeg_original()?;
        let (w, h) = self.vision_size()?;
        Some(format!(
            "JPEG 原图（方向校正后）：{original_w}×{original_h}；发送缩小后 PNG：{w}×{h}"
        ))
    }

    #[cfg(windows)]
    pub(crate) fn vision_size(&self) -> Option<(u32, u32)> {
        self.vision.as_ref().map(|vision| {
            let img = vision.png.metadata();
            (img.width(), img.height())
        })
    }

    #[cfg(windows)]
    pub(crate) fn prepare_vision_send(
        &self,
        expected: DraftStamp,
        raw_question: &str,
        live: &Settings,
        disk: &Settings,
        direct: bool,
    ) -> Res<PreparedVisionSend> {
        let vision = self.vision.as_ref().ok_or("图片提问已关闭。")?;
        if self.stamp() != expected
            || !self.can_send()
            || self.preview
            || vision.source.is_panel_direct()
            || (vision.png.is_progressive_jpeg()
                && !vision.source.permits_progressive_jpeg(&vision.preset))
            || (direct
                && (vision.source != VisionSource::Home
                    || self.sent
                    || self.phase != ReplyPhase::Draft
                    || !vision
                        .preset
                        .text_dispatch
                        .is_some_and(|p| p.mode == TextDispatchMode::Direct)))
            || vision
                .source
                .configured_target(live, &vision.preset)
                .as_ref()
                != Some(&vision.target)
            || vision
                .source
                .configured_target(disk, &vision.preset)
                .as_ref()
                != Some(&vision.target)
        {
            return Err("图片提问、连接或预设已改变。没有发送。".into());
        }
        let question =
            if raw_question == self.background.replace("\r\n", "\n").replace('\n', "\r\n") {
                self.background.clone()
            } else {
                raw_question.to_owned()
            };
        let system =
            (!vision.preset.system_prompt.is_empty()).then(|| vision.preset.system_prompt.clone());
        let request = PreparedVision::for_explicit_send(
            &vision.target,
            live,
            disk,
            question,
            system,
            vision.png.clone(),
        )?;
        Ok(PreparedVisionSend {
            owner: expected,
            request,
        })
    }

    #[cfg(windows)]
    pub(crate) fn prepare_confirmed_direct_image(
        &self,
        expected: DraftStamp,
        live: &Settings,
        disk: &Settings,
    ) -> Res<PreparedVisionSend> {
        let vision = self.vision.as_ref().ok_or("图片确认已关闭。")?;
        if self.stamp() != expected
            || !self.direct_file_waiting()
            || self.preview
            || !vision.source.is_panel_direct()
            || vision.png.is_progressive_jpeg()
            || vision
                .source
                .configured_target(live, &vision.preset)
                .as_ref()
                != Some(&vision.target)
            || vision
                .source
                .configured_target(disk, &vision.preset)
                .as_ref()
                != Some(&vision.target)
        {
            return Err("图片确认、预设或连接已改变，未发送。".into());
        }
        let request = PreparedVision::for_explicit_send(
            &vision.target,
            live,
            disk,
            DIRECT_IMAGE_INSTRUCTION.into(),
            Some(vision.preset.system_prompt.clone()),
            vision.png.clone(),
        )?;
        Ok(PreparedVisionSend {
            owner: expected,
            request,
        })
    }

    pub(crate) fn text_preset(&self) -> Option<(PresetTextSource, &Preset)> {
        self.text_preset
            .as_ref()
            .map(|(from, preset)| (*from, preset))
    }

    pub(crate) fn initial_question(&self) -> &str {
        if self.is_vision()
            || self
                .text_preset()
                .is_some_and(|(from, _)| from == PresetTextSource::Home)
        {
            &self.background
        } else {
            ""
        }
    }

    pub(crate) fn plugin_local(&self) -> bool {
        self.plugin_local
    }
    pub(crate) fn stamp(&self) -> DraftStamp {
        DraftStamp {
            document: self.id,
            revision: self.revision,
        }
    }
    pub(crate) fn source(&self) -> QuestionContext {
        self.source
    }
    pub(crate) fn context(&self) -> &str {
        self.file_body
            .as_ref()
            .map_or(self.background.as_str(), |file| file.body.body())
    }
    pub(crate) fn provider(&self) -> Option<&Provider> {
        self.provider.as_ref()
    }
    pub(crate) fn answer(&self) -> &str {
        &self.answer
    }
    pub(crate) fn notice(&self) -> Option<&str> {
        self.notice.as_deref()
    }
    pub(crate) fn preview_open(&self) -> bool {
        self.preview
    }
    pub(crate) fn terminal_is_partial(&self) -> bool {
        self.phase == ReplyPhase::Partial
    }
    pub(crate) fn can_replace(&self) -> bool {
        !self.has_fixed_preset() && !self.sent && self.phase == ReplyPhase::Draft
    }
    pub(crate) fn can_copy_context(&self) -> bool {
        self.can_replace() && !self.preview
    }
    pub(crate) fn can_send(&self) -> bool {
        self.provider.is_some() && matches!(self.phase, ReplyPhase::Draft | ReplyPhase::Partial)
    }
    fn uses_compose_retry(&self) -> bool {
        if self.is_direct_file() {
            return false;
        }
        if let Some((_, preset)) = self.text_preset() {
            return preset
                .text_dispatch
                .is_some_and(|policy| policy.mode == TextDispatchMode::Compose);
        }
        #[cfg(windows)]
        if let Some((preset, _)) = self.vision_preset() {
            return preset
                .text_dispatch
                .is_some_and(|policy| policy.mode == TextDispatchMode::Compose);
        }
        // Detached ad-hoc questions and Compose file drafts use an editable Send.
        true
    }
    fn can_retry_with_fallback(&self, editor_revision: Option<u64>) -> bool {
        editor_revision.is_some()
            && self.answer_editor_revision == editor_revision
            && self.terminal_is_partial()
            && !self.answer.trim().is_empty()
            && self.uses_compose_retry()
    }
    pub(crate) fn retry_in_flight(&self) -> bool {
        self.retry_fallback.is_some()
    }
    pub(crate) fn pending(&self) -> Option<ReplyOwner> {
        let ReplyPhase::Receiving { job, .. } = self.phase else {
            return None;
        };
        Some(ReplyOwner {
            document: self.id,
            request: job,
        })
    }
    pub(crate) fn can_cancel(&self) -> bool {
        matches!(
            self.phase,
            ReplyPhase::Receiving {
                cancelled: false,
                ..
            }
        )
    }
    pub(crate) fn display(&self) -> &str {
        if self.preview {
            self.context()
        } else {
            &self.answer
        }
    }
    pub(crate) fn answer_available(&self) -> bool {
        !self.preview && !self.answer.trim().is_empty()
    }
    pub(crate) fn exportable_answer(&self) -> Option<&str> {
        (self.answer_available() && self.pending().is_none()).then_some(self.answer.as_str())
    }

    pub(crate) fn change_preview(&mut self, open: bool) -> bool {
        if self.is_vision()
            || self.is_direct_file()
            || self.pending().is_some()
            || self.preview == open
        {
            return false;
        }
        self.preview = open;
        self.advance();
        true
    }
    pub(crate) fn replace(&mut self, expected: DraftStamp, text: String) -> Res<bool> {
        if expected != self.stamp() || !self.can_replace() {
            return Ok(false);
        }
        validate_background(&text)?;
        self.background = text;
        self.source = QuestionContext::Clipboard;
        self.advance();
        Ok(true)
    }
    pub(crate) fn change_model(
        &mut self,
        expected: DraftStamp,
        next: Provider,
        disk: Option<&Provider>,
    ) -> Res<bool> {
        if expected != self.stamp() || !self.can_send() || self.has_fixed_preset() {
            return Ok(false);
        }
        if self.provider.as_ref() == Some(&next) {
            return Ok(false);
        }
        if disk != Some(&next) {
            return Err("模型连接已改变，未切换。".into());
        }
        next.endpoint()?;
        self.provider = Some(next);
        self.answer_editor_revision = None;
        self.answer.clear();
        self.notice = None;
        self.advance();
        Ok(true)
    }
    pub(crate) fn for_clipboard(&self, expected: DraftStamp, exact_question: &str) -> Res<String> {
        if expected != self.stamp() || !self.can_copy_context() {
            return Err("提问或背景已改变，未复制。".into());
        }
        core::selection_question_payload(exact_question, &self.background, self.source)
            .map_err(|error| error.replace("未发送", "未复制"))
    }
    pub(crate) fn prepare_send(
        &self,
        expected: DraftStamp,
        raw_question: &str,
        live: Option<&Provider>,
        disk: Option<&Provider>,
    ) -> Res<PreparedSend> {
        if self.confirm_attachment_send()
            || expected != self.stamp()
            || !matches!(self.phase, ReplyPhase::Draft | ReplyPhase::Partial)
        {
            return Err("提问或状态已改变，未发送。".into());
        }
        let configured = self
            .provider
            .as_ref()
            .ok_or("未连接模型。可复制问题和背景，到网页提问。")?;
        if live != Some(configured) || disk != Some(configured) {
            return Err("模型连接已改变，未发送。请重新选择模型或重开提问。".into());
        }
        configured.endpoint()?;
        if let Some((from, preset)) = self.text_preset() {
            let input = match from {
                PresetTextSource::Home => {
                    // A native CRLF round trip must not silently rewrite the original prompt.
                    if raw_question == self.background.replace("\r\n", "\n").replace('\n', "\r\n") {
                        self.background.clone()
                    } else {
                        raw_question.to_owned()
                    }
                }
                PresetTextSource::SuperPanel
                    if raw_question.trim().is_empty()
                        && !preset.system_prompt.trim().is_empty() =>
                {
                    self.background.clone()
                }
                PresetTextSource::SuperPanel => core::selection_question_payload(
                    raw_question,
                    &self.background,
                    QuestionContext::Selection,
                )?,
            };
            let turns = Self::preset_turns(preset, &input)?;
            return Ok(PreparedSend {
                owner: expected,
                provider: configured.clone(),
                turns,
            });
        }
        let input = core::selection_question_payload(raw_question, &self.background, self.source)?;
        Ok(PreparedSend {
            owner: expected,
            provider: configured.clone(),
            turns: vec![Turn::new("user", &input)],
        })
    }

    // This plan is callable only after a separate, current Host activation.
    // It cannot manufacture a native selection/foreground authorization.
    pub(crate) fn prepare_preset_direct(&self) -> Res<PreparedSend> {
        let (_, preset) = self.text_preset().ok_or("预设已失效。")?;
        if self.phase != ReplyPhase::Draft
            || self.sent
            || self.preview
            || !preset
                .text_dispatch
                .is_some_and(|policy| policy.mode == TextDispatchMode::Direct)
        {
            return Err("此操作需要在草稿中显式发送。".into());
        }
        let provider = self.provider.as_ref().ok_or("请先配置模型连接。")?.clone();
        let turns = Self::preset_turns(preset, &self.background)?;
        Ok(PreparedSend {
            owner: self.stamp(),
            provider,
            turns,
        })
    }

    fn preset_turns(preset: &Preset, input: &str) -> Res<Vec<Turn>> {
        if input.trim().is_empty()
            || input.contains('\0')
            || preset.system_prompt.contains('\0')
            || input.len().saturating_add(preset.system_prompt.len()) > MAX_TEXT_BYTES
        {
            return Err("文字或预设提示词不可用，或合计超过 64 KiB。未发送。".into());
        }
        let mut turns = Vec::with_capacity(2);
        if !preset.system_prompt.is_empty() {
            turns.push(Turn::new("system", &preset.system_prompt));
        }
        turns.push(Turn::new("user", input));
        Ok(turns)
    }
    pub(crate) fn begin(
        &mut self,
        expected: DraftStamp,
        request: u64,
        editor_revision: Option<u64>,
    ) -> Option<ReplyOwner> {
        if expected != self.stamp() || !self.can_send() {
            return None;
        }
        self.sent = true;
        self.preview = false;
        self.retry_fallback = if self.can_retry_with_fallback(editor_revision) {
            Some(std::mem::take(&mut self.answer))
        } else {
            self.answer.clear();
            None
        };
        self.answer_editor_revision = editor_revision;
        self.notice = None;
        self.phase = ReplyPhase::Receiving {
            job: request,
            cancelled: false,
        };
        self.advance();
        self.pending()
    }

    pub(crate) fn chunk(&mut self, owner: ReplyOwner, chunk: &str) -> bool {
        if self.pending() != Some(owner)
            || !self.can_cancel()
            || chunk.contains('\0')
            || self.answer.len().saturating_add(chunk.len()) > core::MAX_ANSWER
        {
            return false;
        }
        self.answer.push_str(chunk);
        true
    }
    pub(crate) fn cancel(&mut self, owner: ReplyOwner) -> bool {
        if self.pending() != Some(owner) || !self.can_cancel() {
            return false;
        }
        self.phase = ReplyPhase::Receiving {
            job: owner.request,
            cancelled: true,
        };
        self.notice = Some(
            if self.retry_in_flight() {
                "正在取消重试……"
            } else {
                "正在取消；已收到的回答会保留。"
            }
            .into(),
        );
        self.advance();
        true
    }
    pub(crate) fn finish(
        &mut self,
        owner: ReplyOwner,
        result: Res<String>,
        editor_revision: Option<u64>,
    ) -> bool {
        if self.pending() != Some(owner) {
            return false;
        }
        let cancelled = !self.can_cancel();
        let result = if cancelled {
            Err(if self.answer.trim().is_empty() {
                "已取消，未收到回答正文。"
            } else {
                "已取消，已保留收到的正文。"
            }
            .into())
        } else {
            result.and_then(|text| {
                if text.contains('\0') || text.len() > core::MAX_ANSWER {
                    Err("回答超过可显示范围或包含无效字符，已保留收到的部分。".into())
                } else if self.retry_in_flight() && text.trim().is_empty() {
                    Err("未返回完整正文。".into())
                } else {
                    Ok(text)
                }
            })
        };
        let fallback = self.retry_fallback.take().filter(|_| {
            editor_revision.is_some() && self.answer_editor_revision == editor_revision
        });
        match result {
            Ok(text) => {
                self.answer = text;
                self.notice = Some("完成。此提问不会加入普通对话。".into());
                self.phase = ReplyPhase::Complete;
            }
            Err(error) => {
                self.notice = Some(
                    if let Some(previous) = fallback.filter(|_| self.answer.trim().is_empty()) {
                        self.answer = previous;
                        format!("已恢复上次的片段。本次重试：{error}")
                    } else {
                        error
                    },
                );
                self.phase = ReplyPhase::Partial;
            }
        }
        self.advance();
        true
    }
    fn advance(&mut self) {
        self.revision = self.revision.wrapping_add(1);
    }
}

fn validate_background(text: &str) -> Res<()> {
    if text.trim().is_empty() || text.contains('\0') || text.len() > MAX_TEXT_BYTES {
        return Err("没有可用的文字背景；请使用不超过 64 KiB 的非空文字。".into());
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    const QUESTION: &str = "  为什么？\r\n\t🦊  ";
    const BACKGROUND: &str = "\t原文 🐈\r\n下一行\n  ";

    fn connection() -> Provider {
        Provider {
            id: "synthetic".into(),
            url: "http://127.0.0.1:1/v1/chat/completions".into(),
            model: "fixture".into(),
            token_env: None,
        }
    }

    #[test]
    fn local_question_exports_exact_text_without_provider_and_refuses_stale_context() {
        let mut counter = 0;
        let id = DocumentId::allocate(&mut counter).unwrap();
        let mut doc =
            Document::new(id, BACKGROUND.into(), QuestionContext::Selection, None).unwrap();
        let initial = doc.stamp();
        let expected = format!(
            "问题：\n{QUESTION}\n\n以下是用户附带的选区，仅供回答问题时参考：\n{BACKGROUND}"
        );
        assert_eq!(doc.for_clipboard(initial, QUESTION).unwrap(), expected);
        assert!(doc.for_clipboard(initial, " \n\t").is_err());
        assert!(doc.prepare_send(initial, QUESTION, None, None).is_err());
        assert!(doc.change_preview(true));
        assert!(doc.for_clipboard(initial, QUESTION).is_err());
        assert!(doc.for_clipboard(doc.stamp(), QUESTION).is_err());
        assert!(doc.change_preview(false));
        assert!(doc.replace(doc.stamp(), "\t更新\n  ".into()).unwrap());
        assert!(doc.for_clipboard(initial, QUESTION).is_err());
        assert!(doc
            .for_clipboard(doc.stamp(), QUESTION)
            .unwrap()
            .ends_with("\t更新\n  "));
    }

    #[test]
    fn opted_in_requests_are_one_shot_exact_and_compose_is_not_direct() {
        let provider = connection();
        let mut next = 0;
        let profile = |mode| Preset {
            history_id: None,
            name: "文字预设".into(),
            keyword: "fixture-preset".into(),
            system_prompt: "合成预设提示".into(),
            provider: Some(provider.id.clone()),
            web_url: None,
            quick_reply: true,
            text_dispatch: Some(core::TextDispatch {
                mode,
                home: true,
                super_panel: true,
                question_image: false,
                super_panel_file_body: false,
                super_panel_file_direct: false,
                super_panel_png: false,
                super_panel_png_direct: false,
                super_panel_jpeg: false,
                super_panel_jpeg_direct: false,
                super_panel_jpeg_downsample: false,
            }),
        };
        let mut direct = Document::from_text_preset(
            DocumentId::allocate(&mut next).unwrap(),
            BACKGROUND.into(),
            PresetTextSource::SuperPanel,
            profile(TextDispatchMode::Direct),
            provider.clone(),
        )
        .unwrap();
        let ready = direct.prepare_preset_direct().unwrap();
        assert_eq!(
            ready
                .turns
                .iter()
                .map(|part| (part.role, part.content.as_str()))
                .collect::<Vec<_>>(),
            [("system", "合成预设提示"), ("user", BACKGROUND)]
        );
        assert!(!direct.can_replace() && !direct.can_copy_context());
        let first = direct.begin(ready.owner, 1, Some(0)).unwrap();
        assert!(direct.chunk(first, OLD_PARTIAL));
        assert!(direct.finish(first, Err("首次中断".into()), Some(0)));
        assert!(!direct.can_retry_with_fallback(Some(0)));
        assert!(direct.prepare_preset_direct().is_err());
        let manual = direct
            .prepare_send(direct.stamp(), QUESTION, Some(&provider), Some(&provider))
            .unwrap();
        let retry = direct.begin(manual.owner, 2, Some(0)).unwrap();
        assert!(!direct.retry_in_flight());
        assert!(direct.finish(retry, Err("再次中断".into()), Some(0)));
        assert!(direct.exportable_answer().is_none());

        let compose = Document::from_text_preset(
            DocumentId::allocate(&mut next).unwrap(),
            BACKGROUND.into(),
            PresetTextSource::Home,
            profile(TextDispatchMode::Compose),
            provider.clone(),
        )
        .unwrap();
        assert_eq!(compose.initial_question(), BACKGROUND);
        assert!(compose.prepare_preset_direct().is_err());
        let windows = BACKGROUND.replace("\r\n", "\n").replace('\n', "\r\n");
        let edited = compose
            .prepare_send(compose.stamp(), &windows, Some(&provider), Some(&provider))
            .unwrap();
        assert_eq!(edited.turns.len(), 2);
        assert_eq!(edited.turns.last().unwrap().content, BACKGROUND);
        let mut changed = provider.clone();
        changed.model = "not-authorized".into();
        assert!(compose
            .prepare_send(compose.stamp(), QUESTION, Some(&provider), Some(&changed))
            .is_err());
    }

    #[test]
    fn file_draft_preserves_exact_local_body_and_requires_deliberate_compose_send() {
        use crate::anywhere_file_text::FileContentRule;

        let provider = connection();
        let mut preset = core::Settings::default().presets.remove(0);
        preset.provider = Some(provider.id.clone());
        preset.text_dispatch = serde_json::from_value(serde_json::json!({
            "Mode": "Compose", "Home": false, "SuperPanel": false, "SuperPanelFileBody": true,
        }))
        .unwrap();
        let profile =
            FileProfile::checked(FileContentRule::SingleUtf8Text, &preset, &provider).unwrap();
        let raw = "\u{feff}\t原文 🐈\r\n非统一换行\n  ";
        let mut next = 0;
        let mut doc = Document::from_panel_file(
            DocumentId::allocate(&mut next).unwrap(),
            profile.clone(),
            FileFormat::Markdown,
            Some("只在本地见到的标签.md".into()),
            Utf8Text::from_bytes(raw.as_bytes().to_vec()).unwrap(),
        )
        .unwrap();
        let stamp = doc.stamp();
        assert_eq!(doc.initial_question(), "");
        assert_eq!(doc.context(), raw);
        assert!(doc.confirm_attachment_send());
        assert!(!doc.can_replace() && !doc.can_copy_context() && doc.pending().is_none());
        assert!(doc.prepare_preset_direct().is_err());
        assert!(doc
            .prepare_send(stamp, QUESTION, Some(&provider), Some(&provider))
            .is_err());
        assert!(doc
            .prepare_file_send(stamp, " \t", Some(&profile), Some(&profile))
            .is_err());
        assert!(doc
            .prepare_file_send(stamp, QUESTION, Some(&profile), None)
            .is_err());
        assert!(doc.change_preview(true));
        assert_eq!(doc.display(), raw);
        assert!(doc.exportable_answer().is_none());
        assert!(doc
            .prepare_file_send(doc.stamp(), QUESTION, Some(&profile), Some(&profile))
            .is_err());
        assert!(doc.change_preview(false));

        assert!(doc
            .prepare_file_send(stamp, QUESTION, Some(&profile), Some(&profile))
            .is_err());
        let plan = doc
            .prepare_file_send(doc.stamp(), QUESTION, Some(&profile), Some(&profile))
            .unwrap();
        assert_eq!(plan.turns.len(), 2);
        assert!(plan.turns[1].content.contains(QUESTION) && plan.turns[1].content.ends_with(raw));
        assert_eq!(doc.file_local_basename(), Some("只在本地见到的标签.md"));
        assert!(plan
            .turns
            .iter()
            .all(|turn| !turn.content.contains("只在本地见到的标签.md")));
        let first = doc.begin(plan.owner, 18, Some(0)).unwrap();
        assert!(doc.chunk(first, OLD_PARTIAL));
        assert!(doc.finish(first, Err("首次中断".into()), Some(0)));
        let plan = doc
            .prepare_file_send(doc.stamp(), QUESTION, Some(&profile), Some(&profile))
            .unwrap();
        assert!(plan
            .turns
            .iter()
            .all(|turn| !turn.content.contains(OLD_PARTIAL)));
        let retry = doc.begin(plan.owner, 19, Some(0)).unwrap();
        assert!(doc.retry_in_flight() && doc.exportable_answer().is_none());
        assert!(doc.finish(retry, Err("重试中断".into()), Some(0)));
        assert_eq!(doc.exportable_answer(), Some(OLD_PARTIAL));
        let plan = doc
            .prepare_file_send(doc.stamp(), QUESTION, Some(&profile), Some(&profile))
            .unwrap();
        let reply = doc.begin(plan.owner, 20, Some(0)).unwrap();
        assert!(doc.finish(reply, Ok("合成回答".into()), Some(0)));
        assert_eq!(doc.exportable_answer(), Some("合成回答"));
        assert!(doc
            .prepare_file_send(doc.stamp(), QUESTION, Some(&profile), Some(&profile))
            .is_err());
    }

    #[cfg(windows)]
    #[test]
    fn home_pasted_image_requires_compose_and_explicit_nonblank_current_question() {
        use crate::{
            anywhere_vision::fixture_profile,
            anywhere_wic::{normalize_png, PNG_FIXTURE},
        };

        let mut settings = fixture_profile("http://127.0.0.1:1/v1/chat/completions");
        settings.presets[0].text_dispatch = serde_json::from_value(serde_json::json!({
            "Mode": "Compose", "Home": false, "SuperPanel": false, "QuestionImage": true,
        }))
        .unwrap();
        let preset = settings.presets[0].clone();
        let target = settings.question_image_target(&preset).unwrap();
        let image = Arc::new(normalize_png(PNG_FIXTURE.to_vec()).unwrap());
        let mut next = 0;
        let mut doc = Document::from_home_pasted_compose(
            DocumentId::allocate(&mut next).unwrap(),
            preset.clone(),
            target.clone(),
            image.clone(),
        )
        .unwrap();
        assert_eq!(doc.initial_question(), "");
        assert!(
            doc.pending().is_none()
                && doc
                    .vision_preview_image()
                    .is_some_and(|p| Arc::ptr_eq(p, &image))
        );
        assert!(doc
            .prepare_vision_send(doc.stamp(), " ", &settings, &settings, false)
            .is_err());
        assert!(doc
            .prepare_vision_send(doc.stamp(), QUESTION, &settings, &settings, true)
            .is_err());
        let plan = doc
            .prepare_vision_send(doc.stamp(), QUESTION, &settings, &settings, false)
            .unwrap();
        let first = doc.begin(plan.owner, 1, Some(0)).unwrap();
        assert!(doc.chunk(first, OLD_PARTIAL));
        assert!(doc.finish(first, Err("首次中断".into()), Some(0)));
        assert!(doc.can_retry_with_fallback(Some(0)));

        let mut direct = preset;
        direct.text_dispatch.as_mut().unwrap().mode = TextDispatchMode::Direct;
        assert!(Document::from_home_pasted_compose(
            DocumentId::allocate(&mut next).unwrap(),
            direct.clone(),
            target.clone(),
            image.clone()
        )
        .is_err());
        settings.presets[0] = direct.clone();
        let mut doc = Document::from_home_vision(
            DocumentId::allocate(&mut next).unwrap(),
            QUESTION.into(),
            direct,
            target,
            image,
        )
        .unwrap();
        assert!(!doc.is_direct_file());
        let plan = doc
            .prepare_vision_send(doc.stamp(), QUESTION, &settings, &settings, true)
            .unwrap();
        let first = doc.begin(plan.owner, 2, Some(0)).unwrap();
        assert!(doc.chunk(first, OLD_PARTIAL));
        assert!(doc.finish(first, Err("首次中断".into()), Some(0)));
        assert!(!doc.can_retry_with_fallback(Some(0)));
    }

    #[cfg(windows)]
    #[test]
    fn explorer_png_draft_is_distinct_from_home_and_keeps_filename_out_of_the_wire() {
        use crate::{
            anywhere_vision::fixture_profile,
            anywhere_wic::{normalize_png, PNG_FIXTURE},
        };

        let mut settings = fixture_profile("http://127.0.0.1:1/v1/chat/completions");
        settings.presets[0].text_dispatch = serde_json::from_value(serde_json::json!({
            "Mode": "Compose", "Home": false, "SuperPanel": false, "SuperPanelPng": true,
        }))
        .unwrap();
        let preset = settings.presets[0].clone();
        let target = settings.super_panel_png_target(&preset).unwrap();
        let image = Arc::new(normalize_png(PNG_FIXTURE.to_vec()).unwrap());
        let mut next = 0;
        let doc = Document::from_panel_png(
            DocumentId::allocate(&mut next).unwrap(),
            preset.clone(),
            target,
            Some("本地不发送.png".into()),
            image,
        )
        .unwrap();
        assert_eq!(doc.initial_question(), "");
        assert!(doc.vision_source() == Some(VisionSource::SuperPanelPng));
        assert_eq!(doc.vision_local_basename(), Some("本地不发送.png"));
        assert!(doc.pending().is_none() && !doc.can_replace() && !doc.can_copy_context());
        assert!(doc
            .prepare_vision_send(doc.stamp(), "", &settings, &settings, false)
            .is_err());
        assert!(doc
            .prepare_vision_send(doc.stamp(), QUESTION, &settings, &settings, true)
            .is_err());
        let mut home_only = settings.clone();
        let policy = home_only.presets[0].text_dispatch.as_mut().unwrap();
        policy.super_panel_png = false;
        policy.question_image = true;
        assert!(doc
            .prepare_vision_send(doc.stamp(), QUESTION, &settings, &home_only, false)
            .is_err());

        let plan = doc
            .prepare_vision_send(doc.stamp(), QUESTION, &settings, &settings, false)
            .unwrap();
        let (_, bytes) = plan.request.into_wire().unwrap();
        let json: serde_json::Value = serde_json::from_slice(&bytes).unwrap();
        let topics = json["messages"].as_array().unwrap();
        assert_eq!(topics.len(), 2);
        assert_eq!(topics[1]["content"][0]["text"], QUESTION);
        let uri = topics[1]["content"][1]["image_url"]["url"]
            .as_str()
            .unwrap();
        assert!(uri.starts_with("data:image/png;base64,") && !uri.contains("本地不发送.png"));
        assert!(!String::from_utf8(bytes).unwrap().contains("本地不发送.png"));
    }

    #[cfg(windows)]
    #[test]
    fn selected_jpeg_draft_uses_normalized_pixels_and_cannot_borrow_a_png_grant() {
        use crate::{
            anywhere_vision::fixture_profile,
            anywhere_wic::{normalize_jpeg, JPEG_FIXTURE},
        };

        let mut settings = fixture_profile("http://127.0.0.1:1/v1/chat/completions");
        settings.presets[0].text_dispatch = serde_json::from_value(serde_json::json!({
            "Mode": "Compose", "Home": false, "SuperPanel": false, "SuperPanelJpeg": true,
        }))
        .unwrap();
        settings.presets[0].system_prompt = "按问题看图。".into();
        let preset = settings.presets[0].clone();
        let target = settings.super_panel_jpeg_target(&preset).unwrap();
        let image = Arc::new(normalize_jpeg(JPEG_FIXTURE.to_vec()).unwrap());
        let mut next = 0;
        let doc = Document::from_panel_image(
            DocumentId::allocate(&mut next).unwrap(),
            preset,
            target,
            Some("本地文件名.jpg".into()),
            image.clone(),
            VisionSource::SuperPanelJpeg,
        )
        .unwrap();
        assert!(doc.pending().is_none() && doc.initial_question().is_empty());
        assert!(doc
            .vision_preview_image()
            .is_some_and(|preview| Arc::ptr_eq(preview, &image)));
        assert!(doc
            .prepare_vision_send(doc.stamp(), QUESTION, &settings, &settings, true)
            .is_err());

        let mut png_only = settings.clone();
        let policy = png_only.presets[0].text_dispatch.as_mut().unwrap();
        policy.super_panel_jpeg = false;
        policy.super_panel_png = true;
        assert!(doc
            .prepare_vision_send(doc.stamp(), QUESTION, &settings, &png_only, false)
            .is_err());
        let (preset, target) = doc.vision_preset().unwrap();
        let (_, expected) = PreparedVision::for_explicit_send(
            target,
            &settings,
            &settings,
            QUESTION.into(),
            Some(preset.system_prompt.clone()),
            image,
        )
        .unwrap()
        .into_wire()
        .unwrap();
        let plan = doc
            .prepare_vision_send(doc.stamp(), QUESTION, &settings, &settings, false)
            .unwrap();
        let (_, wire) = plan.request.into_wire().unwrap();
        assert_eq!(wire, expected);
        let json: serde_json::Value = serde_json::from_slice(&wire).unwrap();
        assert_eq!(json["messages"][1]["content"][0]["text"], QUESTION);
        assert!(json["messages"][1]["content"][1]["image_url"]["url"]
            .as_str()
            .unwrap()
            .starts_with("data:image/png;base64,"));
        assert!(!String::from_utf8(wire).unwrap().contains("本地文件名.jpg"));
    }

    #[cfg(windows)]
    #[test]
    fn selected_jpeg_direct_requires_its_exact_separate_grant_and_cannot_use_compose_send() {
        use crate::{
            anywhere_vision::fixture_profile,
            anywhere_wic::{normalize_jpeg, JPEG_FIXTURE},
        };

        let mut settings = fixture_profile("http://127.0.0.1:1/v1/chat/completions");
        settings.presets[0].system_prompt = "按预设核对图片。".into();
        settings.presets[0].text_dispatch = serde_json::from_value(serde_json::json!({
            "Mode": "Direct", "Home": false, "SuperPanel": false, "SuperPanelJpegDirect": true,
        }))
        .unwrap();
        let preset = &settings.presets[0];
        let target = settings.super_panel_direct_jpeg_target(preset).unwrap();
        assert!(settings.super_panel_jpeg_target(preset).is_none());
        assert!(settings.super_panel_direct_png_target(preset).is_none());
        let image = Arc::new(normalize_jpeg(JPEG_FIXTURE.to_vec()).unwrap());
        let mut next = 0;
        let doc = Document::from_panel_image(
            DocumentId::allocate(&mut next).unwrap(),
            preset.clone(),
            target.clone(),
            None,
            image.clone(),
            VisionSource::SuperPanelJpegDirect,
        )
        .unwrap();
        assert!(
            doc.direct_file_waiting()
                && doc.pending().is_none()
                && doc.vision_preview_image().is_none()
        );
        assert!(doc
            .prepare_vision_send(doc.stamp(), QUESTION, &settings, &settings, false)
            .is_err());

        let mut other = settings.clone();
        let policy = other.presets[0].text_dispatch.as_mut().unwrap();
        policy.super_panel_jpeg_direct = false;
        policy.super_panel_png_direct = true;
        policy.super_panel_jpeg = true;
        assert!(doc
            .prepare_confirmed_direct_image(doc.stamp(), &settings, &other)
            .is_err());

        let (_, exact) = PreparedVision::for_explicit_send(
            &target,
            &settings,
            &settings,
            DIRECT_IMAGE_INSTRUCTION.into(),
            Some(preset.system_prompt.clone()),
            image,
        )
        .unwrap()
        .into_wire()
        .unwrap();
        let plan = doc
            .prepare_confirmed_direct_image(doc.stamp(), &settings, &settings)
            .unwrap();
        let (_, wire) = plan.request.into_wire().unwrap();
        assert_eq!(wire, exact);
    }

    #[cfg(windows)]
    #[test]
    fn selected_png_direct_uses_only_fixed_text_and_exact_normalized_image_after_confirmation() {
        use crate::{
            anywhere_vision::fixture_profile,
            anywhere_wic::{normalize_png, PNG_FIXTURE},
        };

        const SYSTEM: &str = "保留 Unicode🦊 和换行\r\n组织三句摘要。  ";
        let mut settings = fixture_profile("http://127.0.0.1:1/v1/chat/completions");
        settings.presets[0].text_dispatch = serde_json::from_value(serde_json::json!({
            "Mode": "Direct", "Home": false, "SuperPanel": false, "SuperPanelPngDirect": true,
        }))
        .unwrap();
        settings.presets[0].system_prompt = SYSTEM.into();
        let preset = &settings.presets[0];
        let target = settings.super_panel_direct_png_target(preset).unwrap();
        let image = Arc::new(normalize_png(PNG_FIXTURE.to_vec()).unwrap());
        let mut next = 0;
        assert!(Document::from_panel_png(
            DocumentId::allocate(&mut next).unwrap(),
            preset.clone(),
            target.clone(),
            Some("仅本地.png".into()),
            image.clone()
        )
        .is_err());
        let (_, exact_wire) = PreparedVision::for_explicit_send(
            &target,
            &settings,
            &settings,
            DIRECT_IMAGE_INSTRUCTION.into(),
            Some(SYSTEM.into()),
            image.clone(),
        )
        .unwrap()
        .into_wire()
        .unwrap();
        let mut doc = Document::from_direct_panel_png(
            DocumentId::allocate(&mut next).unwrap(),
            preset.clone(),
            target,
            image,
        )
        .unwrap();
        let stamp = doc.stamp();
        assert!(
            doc.direct_file_waiting()
                && doc.pending().is_none()
                && doc.initial_question().is_empty()
        );
        assert!(
            doc.vision_local_basename().is_none()
                && !doc.can_replace()
                && !doc.change_preview(true)
        );
        assert!(doc
            .prepare_vision_send(stamp, QUESTION, &settings, &settings, false)
            .is_err());
        assert!(doc
            .prepare_vision_send(stamp, QUESTION, &settings, &settings, true)
            .is_err());
        let mut disk = settings.clone();
        disk.presets[0]
            .text_dispatch
            .as_mut()
            .unwrap()
            .super_panel_png_direct = false;
        assert!(doc
            .prepare_confirmed_direct_image(stamp, &settings, &disk)
            .is_err());

        let plan = doc
            .prepare_confirmed_direct_image(stamp, &settings, &settings)
            .unwrap();
        let (provider, wire) = plan.request.into_wire().unwrap();
        assert_eq!(provider, settings.providers[0]);
        assert_eq!(wire, exact_wire);
        let request: serde_json::Value = serde_json::from_slice(&wire).unwrap();
        let turns = request["messages"].as_array().unwrap();
        assert_eq!(turns.len(), 2);
        assert_eq!(
            turns[0],
            serde_json::json!({"role": "system", "content": SYSTEM})
        );
        assert_eq!(turns[1]["role"], "user");
        let parts = turns[1]["content"].as_array().unwrap();
        assert_eq!(parts.len(), 2);
        assert_eq!(
            parts[0],
            serde_json::json!({"type": "text", "text": DIRECT_IMAGE_INSTRUCTION})
        );
        assert_eq!(parts[1]["type"], "image_url");
        assert!(parts[1]["image_url"]["url"]
            .as_str()
            .unwrap()
            .starts_with("data:image/png;base64,"));
        assert!(!String::from_utf8(wire).unwrap().contains("仅本地.png"));
        let owner = doc.begin(plan.owner, 38, Some(0)).unwrap();
        assert!(doc.finish(owner, Err("本地合成失败".into()), Some(0)));
        assert!(doc
            .prepare_confirmed_direct_image(doc.stamp(), &settings, &settings)
            .is_err());
    }

    #[test]
    fn direct_file_is_one_confirmed_fixed_prompt_without_a_compose_grant() {
        use crate::anywhere_file_text::FileContentRule;
        let mut settings = core::Settings::default();
        let encoded = "\u{feff}一行\r\n二行  ";
        let policy: core::TextDispatch = serde_json::from_str(
            r#"{"Mode":"Direct","Home":false,"SuperPanel":false,"SuperPanelFileBody":true}"#,
        )
        .unwrap();
        settings.presets[0].text_dispatch = Some(policy);
        assert!(settings
            .super_panel_direct_file_provider(&settings.presets[0])
            .is_none());
        settings.presets[0].text_dispatch = Some(core::TextDispatch {
            super_panel_file_body: false,
            super_panel_file_direct: true,
            ..policy
        });
        let preset = &settings.presets[0];
        let provider = settings.super_panel_direct_file_provider(preset).unwrap();
        assert!(settings.super_panel_file_body_provider(preset).is_none());
        let profile =
            FileProfile::checked(FileContentRule::SingleUtf8Text, preset, &provider).unwrap();
        let mut count = 0;
        let mut doc = Document::from_direct_panel_file(
            DocumentId::allocate(&mut count).unwrap(),
            profile.clone(),
            FileFormat::Markdown,
            Utf8Text::from_bytes(encoded.as_bytes().to_vec()).unwrap(),
        )
        .unwrap();
        let stamp = doc.stamp();
        assert!(doc.direct_file_waiting() && doc.pending().is_none());
        assert!(doc
            .prepare_file_send(stamp, QUESTION, Some(&profile), Some(&profile))
            .is_err());
        assert!(!doc.change_preview(true));
        let mut changed = settings.clone();
        changed.presets[0].system_prompt.push_str("改变");
        let changed = FileProfile::checked(
            FileContentRule::SingleUtf8Text,
            &changed.presets[0],
            &provider,
        )
        .unwrap();
        assert!(doc
            .prepare_confirmed_direct_file(stamp, &profile, &changed)
            .is_err());
        let plan = doc
            .prepare_confirmed_direct_file(stamp, &profile, &profile)
            .unwrap();
        assert_eq!(plan.turns.len(), 2);
        assert_eq!(plan.turns[0].content, preset.system_prompt);
        assert!(
            plan.turns[1].content.ends_with(encoded) && !plan.turns[1].content.contains(QUESTION)
        );
        let owner = doc.begin(plan.owner, 29, Some(0)).unwrap();
        assert!(doc.finish(owner, Err("本地合成失败".into()), Some(0)));
        assert!(doc
            .prepare_confirmed_direct_file(doc.stamp(), &profile, &profile)
            .is_err());
    }

    const OLD_PARTIAL: &str = "  旧片段 🐈\r\n下一行\n\t ";
    const NEW_PARTIAL: &str = "\t本次片段 🦊\n  ";

    fn partial_question(counter: &mut u64) -> (Document, ReplyOwner) {
        let provider = connection();
        let mut doc = Document::new(
            DocumentId::allocate(counter).unwrap(),
            BACKGROUND.into(),
            QuestionContext::Clipboard,
            Some(provider.clone()),
        )
        .unwrap();
        let plan = doc
            .prepare_send(doc.stamp(), QUESTION, Some(&provider), Some(&provider))
            .unwrap();
        let first = doc.begin(plan.owner, 1, Some(0)).unwrap();
        assert!(doc.chunk(first, OLD_PARTIAL));
        assert!(doc.finish(first, Err("首次中断".into()), Some(0)));
        assert_eq!(doc.exportable_answer(), Some(OLD_PARTIAL));
        (doc, first)
    }

    #[test]
    fn compose_retry_restores_exact_prior_body_only_at_terminal_failure() {
        let terminals: [Res<String>; 3] = [
            Err("合成断线".into()),
            Ok(" \n\t".into()),
            Ok("无效\0正文".into()),
        ];
        for terminal in terminals {
            let (mut doc, first) = partial_question(&mut 0);
            let provider = connection();
            let stamp = doc.stamp();
            let plan = doc
                .prepare_send(stamp, QUESTION, Some(&provider), Some(&provider))
                .unwrap();
            assert_eq!(plan.turns.len(), 1);
            assert_eq!(plan.turns[0].role, "user");
            assert!(plan.turns[0].content.contains(QUESTION));
            assert!(plan.turns[0].content.contains(BACKGROUND));
            assert!(!plan.turns[0].content.contains(OLD_PARTIAL));
            assert!(doc
                .begin(
                    DraftStamp {
                        revision: stamp.revision - 1,
                        ..stamp
                    },
                    2,
                    Some(0)
                )
                .is_none());
            assert_eq!(doc.exportable_answer(), Some(OLD_PARTIAL));

            let retry = doc.begin(plan.owner, 2, Some(0)).unwrap();
            assert_ne!(retry, first);
            assert!(doc.retry_in_flight());
            assert_eq!(doc.display(), "");
            assert!(doc.exportable_answer().is_none());
            assert!(!doc.chunk(first, "迟到的首次片段"));
            assert!(!doc.finish(first, Ok("迟到的首次答案".into()), Some(0)));
            assert!(doc.chunk(retry, "\n\t "));
            assert_eq!(doc.display(), "\n\t ");
            assert!(doc.exportable_answer().is_none());

            let reason = match &terminal {
                Err(_) => "合成断线",
                Ok(text) if text.contains('\0') => "包含无效字符",
                Ok(_) => "未返回完整正文",
            };
            assert!(doc.finish(retry, terminal, Some(0)));
            assert!(!doc.retry_in_flight());
            assert!(doc.terminal_is_partial());
            assert!(doc.can_retry_with_fallback(Some(0)));
            assert_eq!(doc.exportable_answer(), Some(OLD_PARTIAL));
            let notice = doc.notice().unwrap();
            assert!(notice.contains("已恢复上次的片段") && notice.contains(reason));
        }
    }

    #[test]
    fn edited_question_even_if_undone_cannot_inherit_previous_partial() {
        for question in ["修改过的问题", QUESTION] {
            let (mut doc, _) = partial_question(&mut 0);
            let provider = connection();
            let plan = doc
                .prepare_send(doc.stamp(), question, Some(&provider), Some(&provider))
                .unwrap();
            let retry = doc.begin(plan.owner, 2, Some(1)).unwrap();
            assert!(!doc.retry_in_flight() && doc.exportable_answer().is_none());
            assert!(doc.finish(retry, Err("本次重试中断".into()), Some(1)));
            assert!(doc.exportable_answer().is_none());
            assert_eq!(doc.notice(), Some("本次重试中断"));
        }
    }

    #[test]
    fn pending_retry_cannot_restore_after_editor_or_authorized_scope_changes() {
        for changed_scope in [Some(1), None] {
            let (mut doc, _) = partial_question(&mut 0);
            let retry = doc.begin(doc.stamp(), 2, Some(0)).unwrap();
            assert!(doc.retry_in_flight());
            assert!(doc.finish(retry, Err("本次重试中断".into()), changed_scope));
            assert!(doc.exportable_answer().is_none());
            assert_eq!(doc.notice(), Some("本次重试中断"));
        }

        let (mut doc, _) = partial_question(&mut 0);
        let mut next = connection();
        next.model = "different".into();
        assert!(doc
            .change_model(doc.stamp(), next.clone(), Some(&next))
            .unwrap());
        let plan = doc
            .prepare_send(doc.stamp(), QUESTION, Some(&next), Some(&next))
            .unwrap();
        let retry = doc.begin(plan.owner, 2, Some(0)).unwrap();
        assert_eq!(doc.pending(), Some(retry));
        assert!(!doc.retry_in_flight());
    }

    #[test]
    fn cancelled_retry_uses_new_body_if_usable_or_restores_previous_one() {
        for incoming in [" \n\t", NEW_PARTIAL] {
            let (mut doc, _) = partial_question(&mut 0);
            let retry = doc.begin(doc.stamp(), 2, Some(0)).unwrap();
            assert!(doc.chunk(retry, incoming));
            assert!(doc.cancel(retry));
            assert!(doc.exportable_answer().is_none());
            assert!(!doc.chunk(retry, "不接收取消后的新片段"));
            assert!(doc.finish(retry, Ok("不接收取消后的完成正文".into()), Some(0)));
            let restored = incoming.trim().is_empty();
            assert_eq!(
                doc.exportable_answer(),
                Some(if restored { OLD_PARTIAL } else { incoming })
            );
            assert_eq!(doc.notice().unwrap().contains("已恢复上次的片段"), restored);
            assert!(doc.notice().unwrap().contains("已取消"));
        }
    }

    #[test]
    fn usable_new_reply_replaces_previous_without_merging() {
        for (terminal, expected, partial) in [
            (
                Ok("  本次完整回答\r\n ".into()),
                "  本次完整回答\r\n ",
                false,
            ),
            (Err("合成断线".into()), NEW_PARTIAL, true),
            (Ok("\n  ".into()), NEW_PARTIAL, true),
        ] {
            let (mut doc, _) = partial_question(&mut 0);
            let retry = doc.begin(doc.stamp(), 2, Some(0)).unwrap();
            assert!(doc.chunk(retry, NEW_PARTIAL));
            assert_eq!(doc.display(), NEW_PARTIAL);
            assert!(doc.exportable_answer().is_none());
            assert!(doc.finish(retry, terminal, Some(0)));
            assert_eq!(doc.exportable_answer(), Some(expected));
            assert_eq!(doc.terminal_is_partial(), partial);
            assert!(!doc.notice().unwrap().contains("已恢复上次的片段"));
        }
    }

    #[test]
    fn retired_retry_cannot_restore_into_unrelated_document() {
        let mut counter = 0;
        let (mut doc, _) = partial_question(&mut counter);
        let old_retry = doc.begin(doc.stamp(), 2, Some(0)).unwrap();
        drop(doc);

        let mut new_doc = Document::new(
            DocumentId::allocate(&mut counter).unwrap(),
            "另一段背景".into(),
            QuestionContext::Clipboard,
            Some(connection()),
        )
        .unwrap();
        let new_request = new_doc
            .begin(new_doc.stamp(), old_retry.request, Some(0))
            .unwrap();
        assert!(!new_doc.chunk(old_retry, "串到另一问"));
        assert!(!new_doc.finish(old_retry, Err("旧重试中断".into()), Some(0)));
        assert!(new_doc.finish(new_request, Err("本次中断".into()), Some(0)));
        assert!(new_doc.display().is_empty());
        assert!(new_doc.exportable_answer().is_none());
        assert_eq!(new_doc.notice(), Some("本次中断"));
    }

    #[test]
    fn exact_provider_send_cancel_and_retired_reply_are_independent() {
        let provider = connection();
        let mut count = 0;
        let mut doc = Document::new(
            DocumentId::allocate(&mut count).unwrap(),
            BACKGROUND.into(),
            QuestionContext::Clipboard,
            Some(provider.clone()),
        )
        .unwrap();
        let mut different = provider.clone();
        different.model = "changed".into();
        assert!(doc
            .prepare_send(doc.stamp(), QUESTION, Some(&provider), Some(&different))
            .is_err());
        let ready = doc
            .prepare_send(doc.stamp(), QUESTION, Some(&provider), Some(&provider))
            .unwrap();
        assert_eq!(ready.turns.len(), 1);
        let reply = doc.begin(ready.owner, 12, Some(0)).unwrap();
        assert!(doc.chunk(reply, "收到的片段"));
        assert!(doc.cancel(reply));
        assert!(!doc.chunk(reply, "迟到片段"));
        assert!(doc.exportable_answer().is_none());
        assert!(doc.finish(reply, Ok("不接受取消后的完成".into()), Some(0)));
        assert_eq!(doc.exportable_answer(), Some("收到的片段"));
        assert!(!doc.can_copy_context());
        assert!(doc.can_send());

        let mut other = Document::new(
            DocumentId::allocate(&mut count).unwrap(),
            BACKGROUND.into(),
            QuestionContext::Selection,
            Some(provider),
        )
        .unwrap();
        let current = other.begin(other.stamp(), reply.request, Some(0)).unwrap();
        assert!(!other.chunk(reply, "旧问题"));
        assert!(!other.finish(reply, Ok("旧回答".into()), Some(0)));
        assert!(other.finish(current, Ok("当前回答".into()), Some(0)));
        assert_eq!(other.exportable_answer(), Some("当前回答"));
    }
}
