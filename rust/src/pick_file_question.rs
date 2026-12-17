//! Deliberate one-file actions in the passive Explorer Super Panel.
//! UTF-8, PNG and JPEG grants are independent; other input paths never read a file.

use super::*;
use crate::{
    anywhere_file_text::{self, FileContentRule, Format, Profile},
    anywhere_question::{Document, DocumentId, VisionSource},
    explorer_selection::{self, ExplorerReadSource, FileAttachment, FileReadKind},
};
use std::time::Instant;
use windows_sys::Win32::System::SystemInformation::GetTickCount;

pub(super) const TIMER: usize = 32;
const STALE: &str = "原文件选区、动作或窗口已改变，未打开草稿。";

#[derive(Clone, Copy, PartialEq, Eq)]
pub(super) enum ImageFile { Png, Jpeg }

impl ImageFile {
    fn source(self, direct: bool) -> VisionSource {
        match (self, direct) {
            (Self::Png, false) => VisionSource::SuperPanelPng,
            (Self::Png, true) => VisionSource::SuperPanelPngDirect,
            (Self::Jpeg, false) => VisionSource::SuperPanelJpeg,
            (Self::Jpeg, true) => VisionSource::SuperPanelJpegDirect,
        }
    }

    fn label(self, direct: bool) -> &'static str {
        match (self, direct) {
            (Self::Png, false) => "PNG 图片草稿",
            (Self::Png, true) => "直发 PNG 图片 · 先确认",
            (Self::Jpeg, false) => "JPEG 图片草稿",
            (Self::Jpeg, true) => "直发 JPEG 图片 · 先确认",
        }
    }
}

#[derive(Clone, PartialEq, Eq)]
pub(super) enum Candidate {
    Text { profile: Profile, format: Format },
    Vision { kind: ImageFile, preset: core::Preset, target: core::VisionTarget, direct: bool, allow_downsample: bool },
}

impl Candidate {
    fn read_kind(&self) -> FileReadKind {
        match self {
            Self::Text { .. } => FileReadKind::Utf8Text,
            Self::Vision { kind: ImageFile::Png, .. } => FileReadKind::Png,
            Self::Vision { kind: ImageFile::Jpeg, preset, direct, allow_downsample, .. } => FileReadKind::Jpeg {
                allow_downsample: *allow_downsample,
                allow_progressive: ImageFile::Jpeg.source(*direct).permits_progressive_jpeg(preset),
            },
        }
    }

    fn is_direct(&self) -> bool {
        match self {
            Self::Text { profile, .. } => !profile.is_compose(),
            Self::Vision { direct, .. } => *direct,
        }
    }

    fn checked(&self, app: &App) -> Res<()> {
        match self {
            Self::Text { profile, .. } => {
                if !profile.is_compose() && !core::EXPLORER_DIRECT_FILE_PREVIEW_READY {
                    return Err("当前版本未启用 TXT/MD 直发。".into());
                }
                app.checked_file_body_profile(profile).map(|_| ())
            }
            Self::Vision { kind, preset, target, direct, allow_downsample } => {
                let source = kind.source(*direct);
                anywhere_integration::attachment_destination(target.provider())?;
                // checked_vision_configuration binds the complete preset in
                // memory and on disk. It includes this separately saved grant.
                app.checked_vision_configuration(preset, target, source)?;
                if *allow_downsample != (core::EXPLORER_LARGE_JPEG_PREVIEW_READY && source.permits_jpeg_downsample(preset)) {
                    return Err(STALE.into());
                }
                Ok(())
            }
        }
    }
}

#[derive(Default)]
pub(super) struct State {
    serial: u64,
    // A canceled binding cannot release the OS worker's single-flight lease.
    worker: Option<u64>,
    pending: Option<Claim>,
}

struct Claim {
    row: RowKey,
    stamp: ActionStamp,
    candidate: Candidate,
    original: HostInput,
    origin: PickOrigin,
    focus: usize,
    authorized_at: Instant,
    independent_press_from: u32,
    cancel: Arc<AtomicBool>,
}

impl App {
    fn passive_explorer_file_source(&self) -> Option<(PickOrigin, usize)> {
        let origin = self.pick_origin?;
        let focus = self.pick_source_focus.filter(|&focus| focus != 0)?;
        let root = origin.target()?;
        (self.view == View::Pick && self.pick_is_passive() && self.pick_retry_focus.is_none()
            && self.selection_error.is_none() && self.selection_read.is_none() && self.selection_input.is_empty()
            && unsafe { GetForegroundWindow() == root } && explorer_selection::is_file_explorer(root)
            && capture_focus_matches(root, focus)).then_some((origin, focus))
    }

    pub(super) fn pick_file_body_rows(&self, input: &HostInput) -> Vec<(i32, Item)> {
        // Rules use only the already captured Shell kind and lexical suffix.
        // No model config on disk, stat, open, thumbnail, or clipboard here.
        if !self.registry.plugin_visible(plugins::ANYWHERE, Surface::Selection)
            || self.passive_explorer_file_source().is_none() { return Vec::new(); }
        let file = anywhere_file_text::candidate(input, &self.selection_item_kinds);
        let image = if explorer_selection::png_file_candidate(input, &self.selection_item_kinds).is_some() {
            Some(ImageFile::Png)
        } else if (core::EXPLORER_JPEG_COMPOSE_PREVIEW_READY || core::EXPLORER_DIRECT_JPEG_PREVIEW_READY)
            && explorer_selection::jpeg_file_candidate(input, &self.selection_item_kinds).is_some()
        {
            Some(ImageFile::Jpeg)
        } else { None };
        if file.is_none() && image.is_none() { return Vec::new(); }
        let mut rows: Vec<_> = self.settings.presets.iter().filter_map(|preset| {
            let (scope, candidate) = if let Some(file) = &file {
                let provider = self.settings.super_panel_file_body_provider(preset)
                    .or_else(|| core::EXPLORER_DIRECT_FILE_PREVIEW_READY.then(||
                        self.settings.super_panel_direct_file_provider(preset)).flatten())?;
                let profile = Profile::checked(FileContentRule::SingleUtf8Text, preset, &provider)?;
                let scope = if profile.is_compose() {
                    anywhere_integration::attachment_destination(profile.provider()).ok()?;
                    "文件正文草稿"
                } else {
                    anywhere_integration::validate_direct_file_identity(preset, profile.provider()).ok()?;
                    "直发文件正文 · 先确认"
                };
                (scope, Candidate::Text { profile, format: file.format() })
            } else {
                let kind = image?;
                let (target, direct) = [false, true].into_iter().find_map(|direct| {
                    let source = kind.source(direct);
                    if !source.enabled_in_preview() { return None; }
                    Some((source.configured_target(&self.settings, preset)?, direct))
                })?;
                if direct { anywhere_integration::validate_direct_file_identity(preset, target.provider()).ok()?; }
                else { anywhere_integration::attachment_destination(target.provider()).ok()?; }
                let allow_downsample = core::EXPLORER_LARGE_JPEG_PREVIEW_READY && kind.source(direct).permits_jpeg_downsample(preset);
                (kind.label(direct), Candidate::Vision { kind, preset: preset.clone(), target, direct, allow_downsample })
            };
            let title = format!("{scope} · {} [{}]", consent_identity(&preset.name, 80),
                consent_identity(&preset.keyword, 36));
            Some((title, candidate))
        }).collect();
        let mut counts = std::collections::BTreeMap::new();
        for (label, _) in &rows { *counts.entry(label.to_lowercase()).or_insert(0usize) += 1; }
        rows.retain(|(label, _)| counts.get(&label.to_lowercase()) == Some(&1));
        rows.into_iter().map(|(title, candidate)| (85, (title, Action::FileBody(Box::new(candidate))))).collect()
    }

    fn file_body_claim_is_current(&self, claim: &Claim, stay_in_explorer: bool) -> bool {
        let raw_selected = self.selection_object.as_files().and_then(|paths| {
            let [path] = paths else { return None; };
            Some(path.as_os_str())
        });
        let raw_original = claim.original.as_files().and_then(|paths| {
            let [path] = paths else { return None; };
            Some(path.as_os_str())
        });
        !self.quit && self.view == View::Pick && self.items_view == Some(View::Pick)
            && self.items_pick_session == Some(claim.row.session) && self.pick_session == claim.row.session
            && self.pick_generation == claim.row.generation && self.action_stamp() == claim.stamp
            && self.selected_row() == claim.row.index as isize
            && self.pick_grid.as_ref().is_none_or(|grid| grid.selected(claim.row.index))
            && self.pick_is_passive() && unsafe { IsWindowVisible(self.h) != 0 }
            && self.pick_origin == Some(claim.origin) && claim.origin.target().is_some()
            && self.pick_source_focus == Some(claim.focus) && self.pick_retry_focus.is_none()
            && self.selection_error.is_none() && self.selection_read.is_none() && self.selection_input.is_empty()
            && self.selection_item_kinds.as_slice() == [ShellItemKind::File]
            && raw_original.is_some() && raw_selected == raw_original
            && !self.user_job_active() && self.anywhere_paste.is_none()
            && !has_pending_pick_change(&self.hotkeys) && !has_pending_session_event_since(0)
            && matches!(self.items.get(claim.row.index), Some((_, Action::FileBody(active))) if active.as_ref() == &claim.candidate)
            && (!stay_in_explorer || (self.panel_fallback_source == claim.origin.window
                && self.passive_explorer_file_source() == Some((claim.origin, claim.focus))))
            && !claim.cancel.load(Ordering::Acquire) && claim.authorized_at.elapsed() < claim.candidate.read_kind().window()
    }

    /// Only the existing native same-row down/release path calls this method.
    /// Selecting a row, bare Enter, pin/menu actions and generic DO cannot read.
    pub(super) fn start_pick_file_body(&mut self, row: RowKey) -> Res<bool> {
        let Some((_, Action::FileBody(candidate))) = self.items.get(row.index) else { return Ok(false); };
        let (origin, focus) = self.passive_explorer_file_source().ok_or(STALE)?;
        if self.pick_file_body.worker.is_some() {
            if self.pick_file_body.pending.as_ref().is_some_and(|claim| claim.row == row) { return Ok(true); }
            return Err("上次文件读取尚未结束，请稍后再试。".into());
        }
        if self.anywhere_question.as_ref().is_some_and(|w| w.document().is_some()) {
            return Err("AI Anywhere 已有提问；没有读取文件或替换原草稿。".into());
        }
        let claim = Claim { row, stamp: self.action_stamp(), candidate: candidate.as_ref().clone(),
            original: self.selection_object.clone(), origin, focus, authorized_at: Instant::now(),
            independent_press_from: unsafe { GetTickCount().wrapping_add(GetDoubleClickTime().saturating_add(64)) },
            cancel: Arc::new(AtomicBool::new(false)) };
        if claim.candidate.is_direct() && !Self::text_preset_plain_modifiers()
        {
            return Err(STALE.into());
        }
        if !self.file_body_claim_is_current(&claim, true) { return Err(STALE.into()); }
        claim.candidate.checked(self)?;
        if !self.file_body_claim_is_current(&claim, true) { return Err(STALE.into()); }

        let id = self.pick_file_body.serial.checked_add(1).ok_or("文件读取编号已用尽。")?;
        self.pick_file_body.serial = id;
        let abort = claim.cancel.clone();
        let original = claim.original.clone();
        let root = ExplorerReadSource { root: origin.window, focus, process: origin.process, thread: origin.thread };
        let authorized_at = claim.authorized_at;
        let read_kind = claim.candidate.read_kind();
        let current = INPUT_EPOCH.with(InputEpoch::guard);
        let bridge = self.bridge.clone();
        if unsafe { SetTimer(self.h, TIMER, 80, None) } == 0 {
            return Err("无法开始读取文件。".into());
        }
        if thread::Builder::new().name("qingdock-one-file-body".into()).spawn(move || {
            let result = explorer_selection::read_explicit_file_attachment(root, &original, &[ShellItemKind::File],
                read_kind, authorized_at, &abort, current);
            bridge.send(Worker::AnywhereFileBody(id, result));
        }).is_err() {
            unsafe { KillTimer(self.h, TIMER); }
            return Err("无法开始读取文件。".into());
        }
        self.pick_file_body.worker = Some(id);
        self.pick_file_body.pending = Some(claim);
        // A new status line can resize the passive Pick and invalidate its
        // just-stamped row. Keep geometry stable during this bounded read.
        Ok(true)
    }

    pub(super) fn revoke_pick_file_body(&mut self) {
        if let Some(claim) = self.pick_file_body.pending.take() {
            claim.cancel.store(true, Ordering::Release);
            unsafe { KillTimer(self.h, TIMER); }
        }
    }

    pub(super) fn pick_file_body_tick(&mut self) {
        if let Some(claim) = &self.pick_file_body.pending {
            if !self.file_body_claim_is_current(claim, true) {
                let expired = claim.authorized_at.elapsed() >= claim.candidate.read_kind().window()
                    && self.pick_session == claim.row.session && self.action_stamp() == claim.stamp
                    && self.passive_explorer_file_source() == Some((claim.origin, claim.focus));
                self.revoke_pick_file_body();
                if expired { self.status("文件读取超时，没有打开草稿。"); }
            }
        }
    }

    pub(super) fn finish_pick_file_body(&mut self, id: u64, result: Res<FileAttachment>) -> Res<()> {
        if self.pick_file_body.worker != Some(id) { return Ok(()); }
        self.pick_file_body.worker = None;
        let Some(claim) = self.pick_file_body.pending.take() else { return Ok(()); };
        unsafe { KillTimer(self.h, TIMER); }
        if !self.file_body_claim_is_current(&claim, true) { return Ok(()); }

        let body = result?;
        claim.candidate.checked(self)?;
        if !self.file_body_claim_is_current(&claim, true)
            || self.anywhere_question.as_ref().is_some_and(|w| w.document().is_some())
        { return Err(STALE.into()); }
        let draft = DocumentId::allocate(&mut self.next_anywhere_document)?;
        // The literal path was reattested on both sides of the same open
        // handle. Its basename (when fully displayable) is a local label,
        // not an assertion of a historical file ID or part of any request.
        let local_basename = if claim.candidate.is_direct() { None } else {
            claim.original.as_files().and_then(|files| files.first())
                .and_then(|path| path.file_name()).and_then(|name| name.to_str())
                .and_then(|name| anywhere_integration::exact_attachment_identity(name, 56).ok())
                .map(str::to_owned)
        };
        let document = match (&claim.candidate, body) {
            (Candidate::Text { profile, format }, FileAttachment::Text(body)) if profile.is_compose() =>
                Document::from_panel_file(draft, profile.clone(), *format, local_basename, body)?,
            (Candidate::Text { profile, format }, FileAttachment::Text(body)) =>
                Document::from_direct_panel_file(draft, profile.clone(), *format, body)?,
            (Candidate::Vision { kind: kind @ ImageFile::Png, preset, target, direct, allow_downsample }, FileAttachment::Png(png))
            | (Candidate::Vision { kind: kind @ ImageFile::Jpeg, preset, target, direct, allow_downsample }, FileAttachment::Jpeg(png)) => {
                if png.scaled_jpeg_original().is_some() && !*allow_downsample { return Err(STALE.into()); }
                Document::from_panel_image(draft, preset.clone(), target.clone(), local_basename,
                    Arc::new(png), kind.source(*direct))?
            }
            _ => return Err(STALE.into()),
        };
        let direct = document.is_direct_file();
        let disclosure = direct.then(|| self.direct_file_disclosure(&document)).transpose()?;
        self.ensure_anywhere_frame()?;
        if !self.file_body_claim_is_current(&claim, true) { return Err(STALE.into()); }
        let window = self.anywhere_question.as_ref().ok_or(STALE)?;
        window.reveal();
        // This is the first deliberate foreground handoff, after the worker
        // has exited and the verified handle/body have been frozen.
        if !window.foreground() || !self.file_body_claim_is_current(&claim, false)
            || claim.candidate.checked(self).is_err()
        {
            window.abandon_unopened();
            return Err(STALE.into());
        }
        self.park_ordinary_composer()?;
        {
            let window = self.anywhere_question.as_mut().ok_or(STALE)?;
            window.park_settings(&self.settings);
            let shown = if let Some(scope) = disclosure {
                window.show_direct_file_confirmation(document, scope, claim.independent_press_from)
            } else {
                window.show_document(document)
            };
            if let Err(error) = shown {
                let inserted = window.document().is_some_and(|doc| doc.stamp().document_id() == draft);
                if inserted { self.retire_detached_question(); }
                else { window.abandon_unopened(); }
                return Err(error);
            }
        }
        let owns = self.anywhere_question.as_ref().is_some_and(|window| window.foreground()
            && unsafe { GetFocus() == if direct {
                window.action_control(crate::anywhere_question_window::Action::Back)
            } else { window.editor() } }
            && window.document().is_some_and(|doc| doc.stamp().document_id() == draft));
        if !owns || !self.file_body_claim_is_current(&claim, false) {
            self.retire_detached_question();
            return Err(STALE.into());
        }
        self.hide_after_open();
        Ok(())
    }
}
