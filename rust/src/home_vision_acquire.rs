//! Exact native Home draft and acquisition only. Direct/Compose authorization
//! remains separate; a current attachment never grants permission to send.
use super::*;
use crate::anywhere_wic::{self, NormalizedPng};
pub(super) use crate::plugins::HomeVisionMatch as VisionCandidate;
use crate::{explorer_selection, plugins::HomeVisionScope};
use std::sync::atomic::AtomicU64;
use windows_sys::Win32::UI::Input::KeyboardAndMouse::IsWindowEnabled;

#[path = "home_vision_object.rs"]
mod home_vision_object;
pub(super) use home_vision_object::{HomePngMode, PreparedHomePng};
use home_vision_object::{OfflineImageGesture, OfflineImageKey, OfflineImageMode, OFFLINE_READING};

pub(super) const OPEN: u16 = 147;
pub(super) const PASTE: u16 = 148;
pub(super) const EXIT_MODE: u16 = 149;
pub(super) const OPEN_WITH_TEXT: u16 = 150;
pub(super) const USE_PASTED: u16 = 151;
pub(super) const TIMER: usize = 31;
const NOT_READY: &str = "用 Ctrl+V 粘贴剪贴板 PNG 或普通位图；不会发送。";
const READING: &str = "正在读取图片，不会发送。";
const EXPIRED: &str = "读取图片超时，已保留原背景。可重新复制图片。";
const BAD_IMAGE: &str = "无法接收图片。请复制 PNG 或普通位图；过大的图片可先裁剪。";
const PASTED_CHANGED: &str = "剪贴板图片已变化，请重新粘贴图片。";
const COMPOSE_READING: &str = "正在准备图片草稿；不会发送。";
const COMPOSE_STALE: &str = "主页图片、焦点或预设已改变，未打开草稿。";
pub(super) const PASTED_PROMPT: &str = "用这张图写问题…";
pub(super) const PREPASTE_PROMPT: &str = "用粘贴前的文字和这张图提问…";
const PROMPT_READING: &str = "正在准备图片和问题输入；不会发送。";
const PROMPT_STALE: &str = "主页图片、焦点或预设已改变，未打开问题输入。";

static RESULT_FOCUS: AtomicU64 = AtomicU64::new(0);

pub(super) fn note_pasted_compose_results_focus_lost() {
    RESULT_FOCUS.fetch_add(1, Ordering::AcqRel);
}

thread_local! {
    pub(super) static SEARCH_FOCUS: Cell<u64> = const { Cell::new(0) };
    pub(super) static VISION_EDIT: Cell<usize> = const { Cell::new(0) };
}

#[derive(Default)]
pub(super) struct State {
    next: u64,
    draft: Option<Draft>,
    // Outstanding OS Clipboard or WIC work remains single-flight even after
    // its authorization is revoked or the owned Home draft has been closed.
    read: Option<Read>,
    enter: Option<Activation>,
    pointer: Option<Activation>,
    offline: OfflineImageGesture,
    compose_enter: Option<PastedImageAction>,
    compose_pointer: Option<PastedImageAction>,
    prompt_escape_held: bool,
}
impl State {
    fn allocate(&mut self) -> Res<u64> {
        self.next = self
            .next
            .checked_add(1)
            .ok_or("本次启动的图片提问编号已用尽。")?;
        Ok(self.next)
    }
}

struct Draft {
    id: u64,
    prior: LauncherObjectReturn,
    old_feedback: String,
    image: Option<(u64, Arc<NormalizedPng>)>,
    object: Option<ReturnedObject>,
    // The paste-first row admits only the saved vision presets that matched
    // when its explicitly selected source was frozen.
    prompt_grants: Option<Vec<VisionCandidate>>,
}

// Only the explicitly chosen pasted-result lane can supply this seed.
struct PastedQuestionDraft {
    grants: Vec<VisionCandidate>,
    question: Option<LauncherDraft>,
}

struct ReturnedObject {
    input: HostInput,
    thumbnail: Option<Thumbnail>,
    original: LauncherObjectReturn,
}

pub(super) struct PastedMenuSeed {
    raster: host_clipboard::PastedRaster,
    edit: LauncherDraft,
}
impl PastedMenuSeed {
    pub(super) fn is_current(&self) -> bool {
        self.raster.is_current()
    }
}

#[derive(Clone, Copy)]
enum ReadTarget {
    Draft(u64, u32),
    Pasted(host_clipboard::PastedRaster),
    PastedAction(PastedComposeKey),
    Offline(OfflineImageKey),
}

struct Read {
    request: u64,
    target: ReadTarget,
    pasted: Option<PastedRead>,
    stamp: ActionStamp,
    focus: u64,
    question: Vec<u16>,
    range: (u32, u32),
    until: std::time::Instant,
    revoked: Arc<AtomicBool>,
}

#[derive(Clone, Copy, PartialEq, Eq)]
struct PastedComposeKey {
    raster: host_clipboard::PastedRaster,
    metadata: crate::host_input::ImageMetadata,
    field: usize,
    focus: u64,
    rows: u64,
    row: usize,
    layout: ResultLayout,
    bounds: (i32, i32, i32, i32),
}

#[derive(PartialEq, Eq)]
pub(super) struct PastedInputProof {
    key: PastedComposeKey,
    stamp: ActionStamp,
    units: Vec<u16>,
    range: (u32, u32),
    prepaste_question: Option<LauncherDraft>,
}

#[derive(PartialEq, Eq)]
pub(super) struct PastedComposeActivation {
    input: PastedInputProof,
    pub(super) candidate: VisionCandidate,
}

#[derive(PartialEq, Eq)]
pub(super) enum PastedImageAction {
    Compose(PastedComposeActivation),
    Prompt(PastedInputProof),
}
impl PastedImageAction {
    fn input(&self) -> &PastedInputProof {
        match self {
            Self::Compose(claim) => &claim.input,
            Self::Prompt(claim) => claim,
        }
    }
    fn stale(&self) -> &'static str {
        match self {
            Self::Compose(_) => COMPOSE_STALE,
            Self::Prompt(_) => PROMPT_STALE,
        }
    }
}

struct PastedRead {
    action: PastedImageAction,
    grants: Vec<VisionCandidate>, // Nonempty for Prompt only.
}
impl PastedRead {
    fn feedback(&self) -> &'static str {
        match &self.action {
            PastedImageAction::Compose(_) => COMPOSE_READING,
            PastedImageAction::Prompt(_) => PROMPT_READING,
        }
    }
}

#[derive(Clone, PartialEq, Eq)]
struct DraftWitness {
    session: u64,
    image: u64,
    stamp: ActionStamp,
    question: String,
}

#[derive(Clone, PartialEq, Eq)]
pub(super) struct Activation {
    rows: u64,
    row: usize,
    prompt_focus: Option<u64>,
    witness: DraftWitness,
    pub(super) candidate: VisionCandidate,
}

fn same_image_dimensions(
    a: crate::host_input::ImageMetadata,
    b: crate::host_input::ImageMetadata,
) -> bool {
    (a.width(), a.height()) == (b.width(), b.height())
}

fn checked_question(units: &[u16]) -> Option<String> {
    let question = String::from_utf16(units).ok()?;
    if question.trim().is_empty()
        || question.contains('\0')
        || question.len() > crate::host_input::MAX_TEXT_BYTES
    {
        return None;
    }
    Some(question)
}

impl App {
    pub(super) fn home_vision_active(&self) -> bool {
        self.view == View::Home && self.home_vision.draft.is_some()
    }

    pub(super) fn home_vision_uses_pasted_object(&self) -> bool {
        self.home_vision
            .draft
            .as_ref()
            .is_some_and(|draft| draft.object.is_some())
    }

    fn home_vision_scope(compose_only: bool) -> HomeVisionScope {
        if compose_only {
            HomeVisionScope::ComposeOnly
        } else {
            HomeVisionScope::QuestionAndImage
        }
    }

    fn home_vision_has_target(&self, compose_only: bool) -> bool {
        !self
            .registry
            .query_home_vision(
                &self.settings,
                Self::home_vision_scope(compose_only),
                "",
                consent_identity,
            )
            .is_empty()
    }

    fn home_vision_compose_only(&self) -> bool {
        self.home_vision
            .draft
            .as_ref()
            .is_some_and(|draft| draft.object.is_some() && draft.prompt_grants.is_none())
    }

    pub(super) fn show_home_vision_menu(&self) -> bool {
        self.view == View::Home
            && self.launcher_object.kind() == InputKind::None
            && self.home_vision_has_target(self.home_vision_compose_only())
    }

    pub(super) fn pasted_raster(&self) -> Option<host_clipboard::PastedRaster> {
        if self.view != View::Home
            || self.home_vision_active()
            || self.launcher_object.kind() != InputKind::Image
        {
            return None;
        }
        self.launcher_draft.as_ref()?.raster
    }

    pub(super) fn capture_home_prepaste_question(&self) -> Option<LauncherDraft> {
        let text = self.home_vision_edit_units()?;
        checked_question(&text)?;
        let selection = self.search_selection();
        (selection.0 <= selection.1 && selection.1 as usize <= text.len())
            .then_some(LauncherDraft { text, selection })
    }

    fn prepaste_question(&self) -> Option<(&[u16], (u32, u32))> {
        self.pasted_raster()?;
        let before = self
            .launcher_draft
            .as_ref()
            .filter(|draft| draft.prepaste_question)?;
        let text = before.edit.text.strip_suffix(&[0])?;
        let selection = before.edit.selection;
        (selection.0 <= selection.1 && selection.1 as usize <= text.len())
            .then_some((text, selection))
    }

    fn pasted_prompt_label(&self) -> &'static str {
        if self.prepaste_question().is_some() {
            PREPASTE_PROMPT
        } else {
            PASTED_PROMPT
        }
    }

    pub(super) fn retire_home_prepaste_question(&mut self) {
        if let Some(draft) = &mut self.launcher_draft {
            if std::mem::take(&mut draft.prepaste_question) {
                self.revoke_pasted_home_image_read();
                self.rebuild_with_selection(RebuildSelection::Restore(None));
            }
        }
    }

    fn retire_stale_home_prepaste_question(&mut self) -> bool {
        if self.prepaste_question().is_some()
            && self
                .pasted_raster()
                .is_some_and(|raster| !raster.is_current())
        {
            self.retire_home_prepaste_question();
            self.status(PASTED_CHANGED);
            return true;
        }
        false
    }

    pub(super) fn home_vision_object_seed(&self) -> Option<PastedMenuSeed> {
        let raster = self.pasted_raster()?;
        if !self.home_vision_foreground()
            || !self.registry.enabled(plugins::ANYWHERE)
            || !self.home_vision_has_target(true)
        {
            return None;
        }
        let text = self.home_vision_edit_units()?;
        let selection = self.search_selection();
        (selection.0 <= selection.1 && selection.1 as usize <= text.len()).then_some(
            PastedMenuSeed {
                raster,
                edit: LauncherDraft { text, selection },
            },
        )
    }

    fn home_vision_foreground(&self) -> bool {
        self.view == View::Home
            && !self.quit
            && !self.ime_blocks_focus(self.search)
            && unsafe { IsWindowVisible(self.h) != 0 && GetForegroundWindow() == self.h }
            && !has_pending_session_event_since(0)
            && !EVENTS.with(|events| events.borrow().iter().any(|e| matches!(e, Event::Tray(_))))
    }

    fn home_vision_edit_units(&self) -> Option<Vec<u16>> {
        let length = usize::try_from(unsafe { GetWindowTextLengthW(self.search) }).ok()?;
        if length > core::MAX_TEXT {
            return None;
        }
        let units = get_units(self.search);
        (units.len() == length).then_some(units)
    }

    fn require_home_vision(&self) -> Res<()> {
        if !self.show_home_vision_menu() {
            return Err("没有可用于图片提问的 API 连接。".into());
        }
        self.require_home_vision_config()
    }

    fn require_pasted_home_vision(&self) -> Res<()> {
        if !self.registry.enabled(plugins::ANYWHERE) || !self.home_vision_has_target(true) {
            return Err("没有为此图片启用「打开草稿」的图片预设。".into());
        }
        self.require_home_vision_config()
    }

    fn require_home_vision_config(&self) -> Res<()> {
        let user = self.config.parent().ok_or("找不到配置目录。")?;
        self.require_plugin_visible(plugins::ANYWHERE, Surface::Launcher)?;
        if !Registry::enabled_on_disk(user, plugins::ANYWHERE, true)? {
            return Err("AI Anywhere 已停用。".into());
        }
        self.ensure_config_revision()
    }

    pub(super) fn home_vision_menu_seed(&self) -> Option<LauncherDraft> {
        if self.home_vision_active()
            || !self.home_vision_foreground()
            || !self.show_home_vision_menu()
            || !self.registry.enabled(plugins::ANYWHERE)
        {
            return None;
        }
        let text = self.home_vision_edit_units()?;
        checked_question(&text)?;
        let selection = self.search_selection();
        (selection.0 <= selection.1 && selection.1 as usize <= text.len())
            .then_some(LauncherDraft { text, selection })
    }

    pub(super) fn home_vision_menu_choice(
        &mut self,
        id: u16,
        stamp: ActionStamp,
        seed: Option<LauncherDraft>,
    ) -> Res<()> {
        if stamp != self.action_stamp() || !self.home_vision_foreground() {
            return Ok(());
        }
        if id == EXIT_MODE {
            self.retire_home_vision(true);
            return Ok(());
        }
        // These IDs are only handled from a matching owned TrackPopupMenu
        // result, never through the generic WM_COMMAND dispatcher.
        if id == OPEN {
            return self.enter_home_vision(None);
        }
        if id == OPEN_WITH_TEXT {
            if let Some(seed) = seed {
                return self.enter_home_vision(Some(seed));
            }
            return Ok(());
        }
        if id == PASTE && self.home_vision_active() {
            let prior = self.search_selection();
            unsafe {
                SetFocus(self.search);
            }
            if unsafe { GetFocus() } == self.search {
                send(self.search, EM_SETSEL, prior.0 as usize, prior.1 as isize);
                return self.start_home_vision_paste();
            }
        }
        Ok(())
    }

    fn enter_home_vision(&mut self, seed: Option<LauncherDraft>) -> Res<()> {
        if !self.home_vision_foreground() || self.home_vision_active() {
            return Ok(());
        }
        if self.paste_busy || self.question_paste.is_some() || self.anywhere_paste_worker.is_some()
        {
            return Err("请等当前粘贴结束后再打开图片提问。".into());
        }
        self.require_home_vision()?;
        if !self.home_vision_foreground() {
            return Ok(());
        }
        self.enter_home_vision_inner(seed, None, None)
    }

    fn enter_home_vision_inner(
        &mut self,
        seed: Option<LauncherDraft>,
        imported: Option<(u64, NormalizedPng)>,
        pasted: Option<PastedQuestionDraft>,
    ) -> Res<()> {
        let writing = pasted.is_some();
        if writing && (imported.is_none() || seed.is_some()) {
            return Err(PROMPT_STALE.into());
        }
        let (prompt_grants, prepaste_question) = pasted.map_or((None, None), |pasted| {
            (Some(pasted.grants), pasted.question)
        });
        if prepaste_question.as_ref().is_some_and(|before| {
            checked_question(&before.text).is_none()
                || self.prepaste_question() != Some((before.text.as_slice(), before.selection))
        }) {
            return Err(PROMPT_STALE.into());
        }
        let mut text = self
            .home_vision_edit_units()
            .ok_or("无法完整保留原搜索文字。")?;
        let selection = self.search_selection();
        if selection.0 > selection.1 || selection.1 as usize > text.len() {
            return Err("无法确认原搜索文字的选择范围。".into());
        }
        // Caret movement alone need not advance the shared input epoch.
        // Use only the exact text/range from when this menu was opened.
        let keep_text = seed.is_some();
        if seed.is_some_and(|before| {
            before.text != text
                || before.selection != selection
                || !self.registry.enabled(plugins::ANYWHERE)
                || checked_question(&text).is_none()
        }) {
            return Ok(());
        }
        let id = self.home_vision.allocate()?;
        text.push(0);
        let prior = LauncherObjectReturn {
            edit: LauncherDraft { text, selection },
            layout: self.home_layout_snapshot(),
            raster: None,
            prepaste_question: false,
            native_drop: None,
        };
        let object = if imported.is_some() {
            let original = self.launcher_draft.take().ok_or("原图片已不在主页中。")?;
            Some(ReturnedObject {
                input: std::mem::replace(&mut self.launcher_object, HostInput::None),
                thumbnail: INLINE_THUMBNAIL.with(|stored| stored.borrow_mut().take()),
                original,
            })
        } else {
            None
        };
        let image = imported.map(|(request, image)| (request, Arc::new(image)));
        let image_size = image.as_ref().map(|(_, image)| image.metadata());
        let mut old_feedback = self.home_feedback.borrow().clone();
        if object.is_some() && matches!(old_feedback.as_str(), READING | PROMPT_READING) {
            old_feedback = HOME_OBJECT_READY.into();
        }
        self.home_vision.draft = Some(Draft {
            id,
            prior,
            old_feedback,
            image,
            object,
            prompt_grants,
        });
        VISION_EDIT.with(|owner| owner.set(self.search as usize));
        self.home_clear_undo = None;
        self.home_keyboard_choice = None;
        self.grouped_arrow_navigation = false;
        self.home_text_preset_press = None;
        self.direct_preset_enter = None;
        self.paste_target = None;
        INPUT_EPOCH.with(InputEpoch::invalidate);
        self.show_focused_home_help(false);
        let seeded_range = prepaste_question.as_ref().map(|before| before.selection);
        let initial = if keep_text {
            None
        } else {
            let mut initial = prepaste_question.map_or_else(Vec::new, |before| before.text);
            initial.push(0);
            if unsafe { SetWindowTextW(self.search, initial.as_ptr()) } == 0 {
                self.retire_home_vision(false);
                return Err("无法打开图片提问。".into());
            }
            Some(initial)
        };
        send(self.search, EM_EMPTYUNDOBUFFER, 0, 0);
        send(
            self.search,
            0x1501,
            1,
            wide("输入提问正文，不是搜索关键词").as_ptr() as isize,
        );
        if let Some(size) = image_size {
            set(
                self.home_view.home_object_chip,
                &format!("图片 {}×{}", size.width(), size.height()),
            );
        } else {
            set(self.home_view.home_object_chip, "问题＋图片");
        }
        set(self.home_view.home_object_clear, "退出");
        set(self.home_view.home_search_clear, "清空问题");
        self.rebuild_with_selection(RebuildSelection::Restore(None));
        self.layout();
        self.focus();
        if let Some((from, to)) = seeded_range.or(keep_text.then_some(selection)) {
            send(self.search, EM_SETSEL, from as usize, to as isize);
        }
        let seed_written = seeded_range.is_none_or(|range| {
            self.search_selection() == range
                && self.home_vision_edit_units().as_deref()
                    == initial
                        .as_deref()
                        .and_then(|units| units.strip_suffix(&[0]))
        });
        if writing
            && (!seed_written
                || unsafe { GetForegroundWindow() != self.h || GetFocus() != self.search })
        {
            self.retire_home_vision(false);
            let error = "没有切换到问题输入框，已保留主页原图。";
            self.status(error);
            return Err(error.into());
        }
        self.status(if seeded_range.is_some() {
            "已带入粘贴前的文字和原图。可修改问题，再选择预设；不会自动发送。"
        } else if writing {
            "已带入原图。先写问题，再选择预设；不会自动发送。"
        } else if image_size.is_some() {
            "已带入原图。输入问题后选择草稿预设，不会直接发送。"
        } else {
            NOT_READY
        });
        Ok(())
    }

    pub(super) fn retire_home_vision(&mut self, focus: bool) {
        self.home_vision.offline.clear();
        let Some(draft) = self.home_vision.draft.take() else {
            self.revoke_pasted_home_image_read();
            return;
        };
        VISION_EDIT.with(|owner| {
            if owner.get() == self.search as usize {
                owner.set(0);
            }
        });
        self.revoke_home_vision_read();
        self.home_clear_undo = None;
        self.home_keyboard_choice = None;
        self.home_vision.enter = None;
        self.home_vision.pointer = None;
        INPUT_EPOCH.with(InputEpoch::invalidate);
        let (cue, clear) = if let Some(object) = draft.object {
            set(
                self.home_view.home_object_chip,
                &Self::object_label(&object.input),
            );
            self.launcher_object = object.input;
            self.launcher_draft = Some(object.original);
            INLINE_THUMBNAIL.with(|stored| *stored.borrow_mut() = object.thumbnail);
            ("筛选针对该对象的动作…", "清空筛选")
        } else {
            (HOME_SEARCH_CUE, "清空搜索")
        };
        send(self.search, 0x1501, 1, wide(cue).as_ptr() as isize);
        set(self.home_view.home_object_clear, "清除对象");
        set(self.home_view.home_search_clear, clear);
        let LauncherObjectReturn { edit, layout, .. } = draft.prior;
        let restored = unsafe { SetWindowTextW(self.search, edit.text.as_ptr()) } != 0
            && get_units(self.search).as_slice() == &edit.text[..edit.text.len() - 1];
        if focus && self.view == View::Home && unsafe { GetForegroundWindow() } == self.h {
            self.focus();
        }
        send(self.search, EM_EMPTYUNDOBUFFER, 0, 0);
        if restored {
            send(
                self.search,
                EM_SETSEL,
                edit.selection.0 as usize,
                edit.selection.1 as isize,
            );
        }
        self.status(&draft.old_feedback);
        if self.view == View::Home {
            self.rebuild_with_selection(RebuildSelection::Restore(None));
            self.layout();
            if let Some(layout) = layout.filter(|_| restored) {
                if self.restore_home_layout_with(
                    layout,
                    Action::same_launcher_bookmark,
                    Action::same_launcher_bookmark,
                    true,
                ) {
                    self.status("原选中项已不在结果中，请重新选择。");
                }
            }
        }
    }

    pub(super) fn home_vision_empty_message(&self) -> Option<&'static str> {
        let draft = self
            .home_vision
            .draft
            .as_ref()
            .filter(|_| self.view == View::Home)?;
        Some(
            if draft.prompt_grants.as_ref().is_some_and(|grants| {
                !self.pasted_compose_plugin_visible()
                    || !grants.iter().any(|grant| {
                        self.settings.question_image_target(&grant.preset).as_ref()
                            == Some(&grant.target)
                    })
            }) {
                "图片预设或模型已改变。问题和原图仍保留；可退出后重试。"
            } else if draft.image.is_some() {
                "输入问题后，选择可使用图片的预设。"
            } else {
                "在框中输入要问的正文，Ctrl+V 粘贴一张图片。"
            },
        )
    }

    pub(super) fn start_home_vision_paste(&mut self) -> Res<()> {
        if self.home_vision_uses_pasted_object() {
            return Err("此草稿使用原图。需要换图时，请退出并重新粘贴。".into());
        }
        if !self.home_vision_active()
            || !self.home_vision_foreground()
            || unsafe { GetFocus() } != self.search
        {
            return Ok(());
        }
        if self.home_vision.read.is_some()
            || self.paste_busy
            || self.object_copy_busy
            || self.question_paste.is_some()
            || self.anywhere_paste_worker.is_some()
        {
            return Err("仍有剪贴板工作进行中，请稍后再试。".into());
        }
        self.require_home_vision()?;
        let sequence = host_clipboard::launcher_clipboard_sequence();
        if sequence == 0 {
            return Err("无法确认当前剪贴板。".into());
        }
        let session = self
            .home_vision
            .draft
            .as_ref()
            .ok_or("图片提问已关闭。")?
            .id;
        self.queue_home_vision_read(ReadTarget::Draft(session, sequence))
    }

    pub(super) fn start_pasted_home_image(
        &mut self,
        seed: PastedMenuSeed,
        stamp: ActionStamp,
    ) -> Res<()> {
        let unchanged = |app: &Self| {
            stamp == app.action_stamp()
                && app.home_vision_foreground()
                && app.pasted_raster() == Some(seed.raster)
                && app.search_selection() == seed.edit.selection
                && app.home_vision_edit_units().as_ref() == Some(&seed.edit.text)
        };
        if !unchanged(self) {
            return Ok(());
        }
        if !seed.is_current() {
            return Err(PASTED_CHANGED.into());
        }
        if self.home_vision.read.is_some()
            || self.paste_busy
            || self.object_copy_busy
            || self.question_paste.is_some()
            || self.anywhere_paste_worker.is_some()
        {
            return Err("仍有剪贴板工作进行中，请稍后再试。".into());
        }
        self.require_pasted_home_vision()?;
        if !unchanged(self) {
            return Ok(());
        }
        if !seed.is_current() {
            return Err(PASTED_CHANGED.into());
        }
        self.focus();
        send(
            self.search,
            EM_SETSEL,
            seed.edit.selection.0 as usize,
            seed.edit.selection.1 as isize,
        );
        if unsafe { GetFocus() } != self.search || !unchanged(self) {
            return Ok(());
        }
        self.queue_home_vision_read(ReadTarget::Pasted(seed.raster))
    }

    fn queue_home_vision_read(&mut self, target: ReadTarget) -> Res<()> {
        self.queue_home_image_read(target, None)
    }

    fn queue_home_image_read(&mut self, target: ReadTarget, pasted: Option<PastedRead>) -> Res<()> {
        let request = self.home_vision.allocate()?;
        let revoked = Arc::new(AtomicBool::new(false));
        let authorized_at = std::time::Instant::now();
        let dropped = match target {
            ReadTarget::Offline(key) => key
                .dropped_read_kind()
                .map(|kind| (self.launcher_object.clone(), key.mode, kind)),
            _ => None,
        };
        let until = authorized_at
            + dropped
                .as_ref()
                .map_or(std::time::Duration::from_secs(8), |(_, _, kind)| {
                    kind.window()
                });
        let feedback = pasted.as_ref().map_or(
            if matches!(target, ReadTarget::Offline(_)) {
                OFFLINE_READING
            } else {
                READING
            },
            PastedRead::feedback,
        );
        let read = Read {
            request,
            target,
            pasted,
            stamp: self.action_stamp(),
            focus: SEARCH_FOCUS.with(Cell::get),
            question: self
                .home_vision_edit_units()
                .ok_or("问题超过可接收的范围。")?,
            range: self.search_selection(),
            revoked: revoked.clone(),
            until,
        };
        if unsafe { SetTimer(self.h, TIMER, 150, None) } == 0 {
            return Err("无法开始读取图片。".into());
        }
        self.home_vision.read = Some(read);
        self.home_vision.enter = None;
        self.home_vision.pointer = None;
        self.home_vision.compose_enter = None;
        self.home_vision.compose_pointer = None;
        if matches!(target, ReadTarget::Draft(..)) {
            self.rebuild_with_selection(RebuildSelection::Restore(None));
        }
        let bridge = self.bridge.clone();
        let (owner, field) = (self.h as usize, self.search as usize);
        let strict = match target {
            ReadTarget::Offline(key) => Some((key.field, key.raster(), key.result_focus)),
            ReadTarget::PastedAction(key) => Some((key.field, Some(key.raster), Some(key.focus))),
            _ => None,
        }
        .map(|(field, raster, focus)| (field, raster, focus, INPUT_EPOCH.with(InputEpoch::guard)));
        let result_input = dropped
            .as_ref()
            .map(|_| home_text_preview::result_input_guard());
        if thread::Builder::new()
            .name("qingdock-home-image".into())
            .spawn(move || {
                let current = || {
                    !revoked.load(Ordering::Acquire)
                        && match &strict {
                            Some((field, raster, focus, epoch)) => {
                                epoch()
                                    && std::time::Instant::now() < until
                                    && unsafe { GetForegroundWindow() } == owner as HWND
                                    && native::focused_window(owner as HWND) == *field as HWND
                                    && raster.is_none_or(|raster| raster.is_current())
                                    && result_input.as_ref().is_none_or(|epoch| epoch())
                                    && focus.is_none_or(|then| {
                                        RESULT_FOCUS.load(Ordering::Acquire) == then
                                    })
                            }
                            None => {
                                !matches!(target, ReadTarget::Pasted(_))
                                    || (unsafe { GetForegroundWindow() } == owner as HWND
                                        && native::focused_window(owner as HWND) == field as HWND)
                            }
                        }
                };
                if let Some((input, mode, _)) = dropped {
                    match mode {
                        OfflineImageMode::Inspect => {
                            let outcome = explorer_selection::read_dropped_jpeg_summary(
                                &input,
                                authorized_at,
                                &revoked,
                                &current,
                            )
                            .ok();
                            bridge.send(Worker::HomeOfflineImage(
                                request,
                                outcome.filter(|_| current()),
                            ));
                        }
                        OfflineImageMode::CopyDrop(format) => {
                            let outcome = explorer_selection::read_dropped_image_copy(
                                &input,
                                format,
                                authorized_at,
                                &revoked,
                                &current,
                            );
                            bridge.send(Worker::HomeDroppedImageCopy(request, format, outcome));
                        }
                        OfflineImageMode::PreparePng(_) => unreachable!("clipboard raster only"),
                    }
                    return;
                }
                if let ReadTarget::Offline(key) = target {
                    if matches!(key.mode, OfflineImageMode::PreparePng(_)) {
                        // Exact previously stamped clipboard format only. Reuse
                        // the existing guard and close Clipboard before codec work.
                        let outcome = key
                            .raster()
                            .and_then(|raster| raster.read(&current))
                            .filter(|_| current())
                            .and_then(|raw| key.prepare_png(raw))
                            .filter(|_| current());
                        bridge.send(Worker::HomePngPrepared(request, outcome));
                        return;
                    }
                }
                let value = if revoked.load(Ordering::Acquire) {
                    None
                } else {
                    let from = match target {
                        ReadTarget::Draft(_, sequence) => {
                            host_clipboard::read_home_vision_clipboard(sequence, &current)
                        }
                        ReadTarget::Pasted(raster) => raster.read(&current),
                        ReadTarget::PastedAction(key) => key.raster.read(&current),
                        ReadTarget::Offline(key) => {
                            key.raster().and_then(|raster| raster.read(&current))
                        }
                    };
                    // Close the Clipboard before a decoder/encoder can run.
                    // Object rows keep the exact native window/receipt live
                    // while transforming pixels, without reading anything else.
                    match from.filter(|_| {
                        !revoked.load(Ordering::Acquire) && (strict.is_none() || current())
                    }) {
                        Some(host_clipboard::HomeVisionClipboard::Png(bytes)) => {
                            anywhere_wic::normalize_png(bytes).ok()
                        }
                        Some(host_clipboard::HomeVisionClipboard::PlainDib(bytes)) => {
                            anywhere_wic::normalize_plain_dib(bytes).ok()
                        }
                        None => None,
                    }
                };
                match target {
                    ReadTarget::Offline(key) => {
                        let outcome = value
                            .filter(|png| current() && key.matches_decoded_size(png.metadata()))
                            .and_then(|png| crate::offline_image::analyze(&png).ok());
                        bridge.send(Worker::HomeOfflineImage(
                            request,
                            outcome.filter(|_| current()),
                        ));
                    }
                    ReadTarget::PastedAction(key) => {
                        let outcome = value.filter(|png| {
                            current() && same_image_dimensions(key.metadata, png.metadata())
                        });
                        bridge.send(Worker::HomeVisionPasted(request, outcome));
                    }
                    _ => bridge.send(Worker::HomeVisionPasted(
                        request,
                        value.filter(|_| !revoked.load(Ordering::Acquire)),
                    )),
                }
            })
            .is_err()
        {
            self.home_vision.read = None;
            unsafe {
                KillTimer(self.h, TIMER);
            }
            if matches!(target, ReadTarget::Draft(..)) {
                self.rebuild_with_selection(RebuildSelection::Restore(None));
            }
            return Err("无法开始读取图片。".into());
        }
        self.status(feedback);
        Ok(())
    }

    pub(super) fn revoke_home_vision_read(&self) {
        if let Some(read) = &self.home_vision.read {
            read.revoked.store(true, Ordering::Release);
        }
        unsafe {
            KillTimer(self.h, TIMER);
        }
    }

    pub(super) fn revoke_pasted_home_image_read(&mut self) {
        self.home_vision.offline.clear();
        self.home_vision.compose_enter = None;
        self.home_vision.compose_pointer = None;
        if self.home_vision.read.as_ref().is_some_and(|read| {
            matches!(
                read.target,
                ReadTarget::Pasted(_) | ReadTarget::PastedAction(_) | ReadTarget::Offline(_)
            )
        }) {
            self.revoke_home_vision_read();
            if matches!(
                self.home_feedback.borrow().as_str(),
                READING | COMPOSE_READING | PROMPT_READING | OFFLINE_READING
            ) {
                self.status(HOME_OBJECT_READY);
            }
        }
    }

    fn owns_home_vision_read(&self, target: ReadTarget) -> bool {
        match target {
            ReadTarget::Draft(id, _) => self.home_vision.draft.as_ref().is_some_and(|d| d.id == id),
            ReadTarget::Pasted(raster) => self.pasted_raster() == Some(raster),
            ReadTarget::PastedAction(key) => self.owns_pasted_compose_key(key),
            ReadTarget::Offline(key) => self.owns_home_offline_image(key),
        }
    }

    pub(super) fn home_vision_question_changed(&mut self) {
        let owns = self.home_vision.read.as_ref().is_some_and(|read| {
            self.owns_home_vision_read(read.target)
                && !read.revoked.load(Ordering::Acquire)
                && (read.stamp != self.action_stamp()
                    || self.home_vision_edit_units().as_ref() != Some(&read.question))
        });
        if owns {
            self.revoke_home_vision_read();
            if matches!(
                self.home_feedback.borrow().as_str(),
                READING | COMPOSE_READING | PROMPT_READING | OFFLINE_READING
            ) {
                self.status(if self.home_vision_active() {
                    "问题已改变；已停止本次读取，保留原背景。"
                } else {
                    "筛选已改变；已停止读取，保留原图。"
                });
            }
        }
    }

    pub(super) fn home_vision_paste_tick(&mut self) {
        let Some(read) = self.home_vision.read.as_ref() else {
            return;
        };
        let expired = std::time::Instant::now() >= read.until;
        if let ReadTarget::Offline(key) = read.target {
            if !read.revoked.load(Ordering::Acquire)
                && (expired || !self.offline_read_is_current(read, key))
            {
                let owns = self.owns_home_offline_image(key);
                self.revoke_home_vision_read();
                if owns && self.home_feedback.borrow().as_str() == OFFLINE_READING {
                    self.status(if expired {
                        "离线图片读取超时；已保留原图。"
                    } else if !key.receipt_is_current() {
                        PASTED_CHANGED
                    } else {
                        HOME_OBJECT_READY
                    });
                }
            }
        } else if let Some(pasted) = read.pasted.as_ref() {
            if !read.revoked.load(Ordering::Acquire)
                && (expired
                    || !self.home_pasted_action_current(&pasted.action)
                    || !self.pasted_compose_has_room())
            {
                let key = pasted.action.input().key;
                let owns = self.owns_pasted_compose_key(key);
                self.revoke_home_vision_read();
                if owns && self.home_feedback.borrow().as_str() == pasted.feedback() {
                    self.status(if expired {
                        "读取图片超时；已保留原图。"
                    } else if !key.raster.is_current() {
                        PASTED_CHANGED
                    } else {
                        pasted.action.stale()
                    });
                }
                if owns && !key.raster.is_current() {
                    self.retire_stale_home_prepaste_question();
                }
            }
        } else if expired {
            let owns = self.owns_home_vision_read(read.target);
            self.revoke_home_vision_read();
            if owns && self.home_feedback.borrow().as_str() == READING {
                self.status(EXPIRED);
            }
        }
    }

    pub(super) fn finish_home_vision_paste(
        &mut self,
        request: u64,
        outcome: Option<NormalizedPng>,
    ) {
        if !self
            .home_vision
            .read
            .as_ref()
            .is_some_and(|r| r.request == request && !matches!(r.target, ReadTarget::Offline(_)))
        {
            return;
        }
        self.home_vision_paste_tick();
        let Some(read) = self.home_vision.read.take() else {
            return;
        };
        unsafe {
            KillTimer(self.h, TIMER);
        }
        if let Some(pasted) = read.pasted {
            let key = pasted.action.input().key;
            let feedback = pasted.feedback();
            if read.revoked.load(Ordering::Acquire) || !self.owns_pasted_compose_key(key) {
                return;
            }
            let result = if !self.home_pasted_action_current(&pasted.action) {
                Err((if key.raster.is_current() {
                    pasted.action.stale()
                } else {
                    PASTED_CHANGED
                })
                .into())
            } else if let Some(png) = outcome {
                match pasted.action {
                    PastedImageAction::Compose(claim) => {
                        self.publish_home_pasted_compose(claim, png)
                    }
                    PastedImageAction::Prompt(claim) => {
                        self.publish_pasted_prompt(claim, request, png, pasted.grants)
                    }
                }
            } else {
                Err(BAD_IMAGE.into())
            };
            if let Err(error) = result {
                if self.view == View::Home && self.home_feedback.borrow().as_str() == feedback {
                    self.status(&error);
                }
            }
            return;
        }
        if !self.owns_home_vision_read(read.target) {
            return;
        }
        let current = |app: &Self| {
            app.home_vision_foreground()
                && unsafe { GetFocus() } == app.search
                && app.action_stamp() == read.stamp
                && SEARCH_FOCUS.with(Cell::get) == read.focus
                && app.search_selection() == read.range
                && app.home_vision_edit_units().as_ref() == Some(&read.question)
                && app.owns_home_vision_read(read.target)
        };
        if let ReadTarget::Pasted(raster) = read.target {
            if read.revoked.load(Ordering::Acquire) {
                return;
            }
            let result = if !raster.is_current() {
                Err(PASTED_CHANGED.into())
            } else if !current(self) || self.paste_busy {
                Err("主页或筛选已改变，已保留原图。".into())
            } else if let Err(error) = self.require_pasted_home_vision() {
                Err(error)
            } else if !raster.is_current() {
                Err(PASTED_CHANGED.into())
            } else if !current(self) {
                Err("主页或筛选已改变，已保留原图。".into())
            } else if let Some(image) = outcome {
                self.enter_home_vision_inner(None, Some((request, image)), None)
            } else {
                Err(BAD_IMAGE.into())
            };
            if let Err(error) = result {
                if self.home_feedback.borrow().as_str() == READING {
                    self.status(&error);
                }
            }
            return;
        }
        self.rebuild_with_selection(RebuildSelection::Restore(None));
        if read.revoked.load(Ordering::Acquire) {
            return;
        }
        if !current(self) || self.require_home_vision().is_err() || !current(self) {
            if self.home_feedback.borrow().as_str() == READING {
                self.status("图片或提问状态已改变；保留原背景。");
            }
            return;
        }
        let Some(image) = outcome else {
            self.status(BAD_IMAGE);
            return;
        };
        let size = image.metadata();
        self.home_vision.draft.as_mut().unwrap().image = Some((request, Arc::new(image)));
        INPUT_EPOCH.with(InputEpoch::invalidate);
        set(
            self.home_view.home_object_chip,
            &format!("图片 {}×{}", size.width(), size.height()),
        );
        self.rebuild_with_selection(RebuildSelection::Restore(None));
        self.status("图片已保留在当前提问，没有发送。");
    }

    fn pasted_compose_plugin_visible(&self) -> bool {
        self.registry.enabled(plugins::ANYWHERE)
            && self
                .registry
                .plugin_visible(plugins::ANYWHERE, Surface::Launcher)
    }

    pub(super) fn home_pasted_compose_rows(&self, filter: &str) -> Vec<(i32, Item)> {
        // PastedRaster is an already-published receipt, not a Clipboard read.
        // The search filter never becomes the question.
        if self.pasted_raster().is_none() {
            return Vec::new();
        }
        self.registry
            .query_home_vision(
                &self.settings,
                HomeVisionScope::ComposeOnly,
                filter,
                consent_identity,
            )
            .into_iter()
            .map(|(label, candidate)| (103, (label, Action::PastedCompose(Box::new(candidate)))))
            .collect()
    }

    pub(super) fn home_pasted_prompt_row(&self, filter: &str) -> Option<(i32, Item)> {
        // Seeing the action grants no read. Both clipboard freshness and
        // durable policy are checked only on an explicit native activation.
        let filter = filter.trim();
        let label = self.pasted_prompt_label();
        (self.pasted_raster().is_some()
            && self.pasted_compose_plugin_visible()
            && self.home_vision_has_target(false)
            && (filter.is_empty()
                || label.contains(filter)
                || PASTED_PROMPT.contains(filter)
                || "图片提问".contains(filter)))
        .then(|| (105, (label.into(), Action::PastedPrompt)))
    }

    fn pasted_prompt_grants(&self, settings: &Settings) -> Vec<VisionCandidate> {
        self.registry
            .query_home_vision(
                settings,
                HomeVisionScope::QuestionAndImage,
                "",
                consent_identity,
            )
            .into_iter()
            .map(|(_, candidate)| candidate)
            .collect()
    }

    fn require_pasted_prompt_grants(&self, expected: &[VisionCandidate]) -> Res<()> {
        self.require_home_vision_config()?;
        let disk = ConfigRevision::read(&self.config)?.settings()?;
        if expected.is_empty()
            || self.pasted_prompt_grants(&self.settings).as_slice() != expected
            || self.pasted_prompt_grants(&disk).as_slice() != expected
        {
            return Err("图片预设或模型连接已改变，未打开问题输入。".into());
        }
        Ok(())
    }

    fn owns_pasted_compose_key(&self, key: PastedComposeKey) -> bool {
        self.pasted_raster() == Some(key.raster)
            && self.launcher_object.as_image() == Some(&key.metadata)
    }

    pub(super) fn pasted_compose_has_room(&self) -> bool {
        !self.user_job_active()
            && self.anywhere_paste.is_none()
            && self
                .anywhere_question
                .as_ref()
                .is_none_or(|window| window.document().is_none())
    }

    fn pasted_compose_result_bounds(&self, row: usize) -> Option<(i32, i32, i32, i32)> {
        let rect = self.results.visible_bounds(row)?;
        Some((rect.left, rect.top, rect.right, rect.bottom))
    }

    fn capture_home_pasted_action(&self, field: HWND) -> Option<PastedImageAction> {
        let row = usize::try_from(self.selected_row()).ok()?;
        let (label, item) = self.items.get(row)?;
        if !matches!(item, Action::PastedCompose(_) | Action::PastedPrompt) {
            return None;
        }
        let prepaste_question = if matches!(item, Action::PastedPrompt) {
            if label != self.pasted_prompt_label() {
                return None;
            }
            self.prepaste_question()
                .map(|(text, selection)| LauncherDraft {
                    text: text.to_vec(),
                    selection,
                })
        } else {
            None
        };
        let units = self.home_vision_edit_units()?;
        let range = self.search_selection();
        if range.0 > range.1 || range.1 as usize > units.len() {
            return None;
        }
        let key = PastedComposeKey {
            raster: self.pasted_raster()?,
            metadata: *self.launcher_object.as_image()?,
            field: field as usize,
            focus: RESULT_FOCUS.load(Ordering::Acquire),
            row,
            rows: HOME_RESULT_ROWS.with(Cell::get),
            layout: self.results.mode(),
            bounds: self.pasted_compose_result_bounds(row)?,
        };
        let input = PastedInputProof {
            key,
            stamp: self.action_stamp(),
            units,
            range,
            prepaste_question,
        };
        let action = match item {
            Action::PastedCompose(candidate) => {
                PastedImageAction::Compose(PastedComposeActivation {
                    input,
                    candidate: candidate.as_ref().clone(),
                })
            }
            Action::PastedPrompt => PastedImageAction::Prompt(input),
            _ => unreachable!(),
        };
        self.home_pasted_action_current(&action).then_some(action)
    }

    fn home_pasted_input_current(&self, claim: &PastedInputProof, handed_off: bool) -> bool {
        let key = claim.key;
        let field = key.field as HWND;
        let focus_now = RESULT_FOCUS.load(Ordering::Acquire);
        let native = unsafe {
            GetParent(field) == self.h
                && IsWindowVisible(self.h) != 0
                && IsWindowVisible(field) != 0
                && IsIconic(self.h) == 0
                && IsWindowEnabled(field) != 0
        };
        let focus_current = if handed_off {
            focus_now == key.focus || focus_now == key.focus.wrapping_add(1)
        } else {
            focus_now == key.focus
                && unsafe { GetForegroundWindow() == self.h && GetFocus() == field }
        };
        !self.quit
            && self.view == View::Home
            && self.items_view == Some(View::Home)
            && field == self.results.hwnd()
            && native
            && focus_current
            && !self.ime_blocks_focus(self.search)
            && self.selection_read.is_none()
            && !self.paste_busy
            && self.paste_target.is_none()
            && !self.object_copy_busy
            && self.question_paste.is_none()
            && self.anywhere_paste_worker.is_none()
            && !has_pending_session_event_since(0)
            && !EVENTS.with(|events| events.borrow().iter().any(|e| matches!(e, Event::Tray(_))))
            && self.action_stamp() == claim.stamp
            && HOME_RESULT_ROWS.with(Cell::get) == key.rows
            && self.selected_row() == key.row as isize
            && self.results.mode() == key.layout
            && self.pasted_compose_result_bounds(key.row) == Some(key.bounds)
            && self.owns_pasted_compose_key(key)
            && key.raster.is_current()
            && self.home_vision_edit_units().as_ref() == Some(&claim.units)
            && self.search_selection() == claim.range
    }

    // A separate role after the *intentional* handoff. Integration must also
    // require the exact detached foreground/editor before using that role.
    pub(super) fn home_pasted_compose_current(
        &self,
        claim: &PastedComposeActivation,
        handed_off: bool,
    ) -> bool {
        self.home_pasted_input_current(&claim.input, handed_off)
            && matches!(self.items.get(claim.input.key.row), Some((_, Action::PastedCompose(current))) if current.as_ref() == &claim.candidate)
            && self
                .registry
                .query_home_vision(
                    &self.settings,
                    HomeVisionScope::ComposeOnly,
                    &String::from_utf16_lossy(&claim.input.units),
                    consent_identity,
                )
                .iter()
                .any(|(_, candidate)| candidate == &claim.candidate)
    }

    fn home_pasted_prompt_current(&self, claim: &PastedInputProof) -> bool {
        self.home_pasted_input_current(claim, false)
            && matches!(self.items.get(claim.key.row),
                Some((label, Action::PastedPrompt)) if label == self.pasted_prompt_label())
            && self.prepaste_question()
                == claim
                    .prepaste_question
                    .as_ref()
                    .map(|before| (before.text.as_slice(), before.selection))
            && self.pasted_compose_plugin_visible()
    }

    fn home_pasted_action_current(&self, action: &PastedImageAction) -> bool {
        match action {
            PastedImageAction::Compose(claim) => self.home_pasted_compose_current(claim, false),
            PastedImageAction::Prompt(claim) => self.home_pasted_prompt_current(claim),
        }
    }

    pub(super) fn start_home_pasted_action(&mut self, action: PastedImageAction) -> Res<()> {
        let key = action.input().key;
        if !key.raster.is_current() {
            self.retire_stale_home_prepaste_question();
            return Err(PASTED_CHANGED.into());
        }
        if !Self::text_preset_plain_modifiers() || !self.home_pasted_action_current(&action) {
            return Err(action.stale().into());
        }
        if !self.pasted_compose_has_room() {
            return Err("AI Anywhere 已有提问或操作在运行；没有替换原草稿。".into());
        }
        if self.home_vision.read.is_some() {
            return Err("仍有图片读取进行中，请稍后再试。".into());
        }
        let grants = match &action {
            PastedImageAction::Compose(claim) => {
                self.checked_vision_configuration(
                    &claim.candidate.preset,
                    &claim.candidate.target,
                    crate::anywhere_question::VisionSource::Home,
                )?;
                Vec::new()
            }
            PastedImageAction::Prompt(_) => {
                let grants = self.pasted_prompt_grants(&self.settings);
                if grants.is_empty() {
                    return Err("没有可辨认且已启用的图片预设。".into());
                }
                self.require_pasted_prompt_grants(&grants)?;
                grants
            }
        };
        if !self.home_pasted_action_current(&action) || !self.pasted_compose_has_room() {
            return Err(action.stale().into());
        }
        self.queue_home_image_read(
            ReadTarget::PastedAction(key),
            Some(PastedRead { action, grants }),
        )
    }

    fn publish_pasted_prompt(
        &mut self,
        claim: PastedInputProof,
        request: u64,
        png: NormalizedPng,
        grants: Vec<VisionCandidate>,
    ) -> Res<()> {
        if !self.home_pasted_prompt_current(&claim) || !self.pasted_compose_has_room() {
            return Err(PROMPT_STALE.into());
        }
        self.require_pasted_prompt_grants(&grants)?;
        if !self.home_pasted_prompt_current(&claim)
            || !self.pasted_compose_has_room()
            || !same_image_dimensions(claim.key.metadata, png.metadata())
        {
            return Err(PROMPT_STALE.into());
        }
        self.enter_home_vision_inner(
            None,
            Some((request, png)),
            Some(PastedQuestionDraft {
                grants,
                question: claim.prepaste_question,
            }),
        )
    }

    pub(super) fn cancel_pasted_prompt_on_escape(&mut self, message: &MSG) -> bool {
        if message.wParam != usize::from(VK_ESCAPE) {
            return false;
        }
        if message.message == WM_KEYUP {
            self.home_vision.prompt_escape_held = false;
            return false;
        }
        if message.message != WM_KEYDOWN
            || !self.home_vision_foreground()
            || unsafe { GetFocus() != message.hwnd || GetAncestor(message.hwnd, GA_ROOT) != self.h }
            || !Self::text_preset_plain_modifiers()
        {
            return false;
        }
        if message.lParam & (1 << 30) != 0 {
            // A held Esc must not dismiss the restored Home object.
            return self.home_vision.prompt_escape_held;
        }
        self.home_vision.prompt_escape_held = false;
        if self
            .home_vision
            .draft
            .as_ref()
            .is_some_and(|draft| draft.prompt_grants.is_some())
        {
            self.retire_home_vision(true);
        } else if self.home_vision.read.as_ref().is_some_and(|read| {
            !read.revoked.load(Ordering::Acquire)
                && read.pasted.as_ref().is_some_and(|pasted| {
                    matches!(&pasted.action, PastedImageAction::Prompt(claim)
                if self.owns_pasted_compose_key(claim.key))
                })
        }) {
            self.revoke_home_vision_read();
            self.status("已取消问题输入，保留原图。");
        } else {
            return false;
        }
        self.home_vision.prompt_escape_held = true;
        true
    }

    pub(super) fn home_pasted_compose_enter_message(&mut self, message: &MSG) -> bool {
        if self.view != View::Home
            || message.wParam != VK_RETURN as usize
            || !matches!(message.message, WM_KEYDOWN | WM_KEYUP)
            || (message.hwnd != self.search && message.hwnd != self.results.hwnd())
            || !matches!(
                self.items.get(self.selected_row() as usize),
                Some((_, Action::PastedCompose(_) | Action::PastedPrompt))
            )
        {
            return false;
        }
        if self.ime_blocks_focus(unsafe { GetFocus() }) {
            self.home_vision.compose_enter = None;
            return false;
        }
        if message.message == WM_KEYDOWN
            && matches!(
                self.items.get(self.selected_row() as usize),
                Some((_, Action::PastedPrompt))
            )
            && self.retire_stale_home_prepaste_question()
        {
            return true;
        }
        if message.message == WM_KEYDOWN {
            if message.lParam & (1 << 30) == 0 {
                self.home_vision.compose_enter = if Self::text_preset_plain_modifiers() {
                    self.capture_home_pasted_action(message.hwnd)
                } else {
                    None
                };
                if message.hwnd == self.search {
                    if matches!(
                        self.items.get(self.selected_row() as usize),
                        Some((_, Action::PastedPrompt))
                    ) {
                        self.status(&format!(
                            "按 Tab 移到「{}」，再按 Enter。",
                            self.pasted_prompt_label()
                        ));
                    } else {
                        self.status("按 Tab 移到图片预设，再按 Enter。");
                    }
                }
            }
        } else if let Some(claim) = self.home_vision.compose_enter.take() {
            if message.hwnd as usize == claim.input().key.field
                && message.lParam & (3 << 30) == 3 << 30
                && unsafe { GetKeyState(VK_RETURN as i32) >= 0 }
            {
                if let Err(error) = self.start_home_pasted_action(claim) {
                    self.status(&error);
                }
            }
        }
        true
    }

    pub(super) fn home_pasted_compose_pointer_release(
        &mut self,
        message: &MSG,
    ) -> Option<PastedImageAction> {
        if message.message == WM_LBUTTONDBLCLK
            && message.hwnd == self.results.hwnd()
            && matches!(
                self.items.get(self.selected_row() as usize),
                Some((_, Action::PastedPrompt))
            )
            && self.retire_stale_home_prepaste_question()
        {
            return None;
        }
        let at = |app: &Self| {
            let claim = app.capture_home_pasted_action(message.hwnd)?;
            let key = claim.input().key;
            let point = POINT {
                x: message.lParam as u16 as i16 as i32,
                y: (message.lParam >> 16) as u16 as i32,
            };
            let (left, top, right, bottom) = key.bounds;
            (crate::result_layout::hit_item(message.hwnd, point) == Some(key.row)
                && point.x >= left
                && point.x < right
                && point.y >= top
                && point.y < bottom)
                .then_some(claim)
        };
        if matches!(
            message.message,
            WM_LBUTTONDOWN
                | WM_LBUTTONDBLCLK
                | WM_RBUTTONDOWN
                | WM_MBUTTONDOWN
                | WM_MOUSEWHEEL
                | WM_MOUSEHWHEEL
                | WM_KILLFOCUS
                | WM_CANCELMODE
                | WM_KEYDOWN
                | WM_SYSKEYDOWN
                | WM_IME_STARTCOMPOSITION
                | WM_IME_COMPOSITION
        ) && self
            .home_vision
            .read
            .as_ref()
            .is_some_and(|r| r.pasted.is_some())
        {
            self.revoke_home_vision_read();
            if matches!(
                self.home_feedback.borrow().as_str(),
                COMPOSE_READING | PROMPT_READING
            ) {
                self.status(HOME_OBJECT_READY);
            }
        }
        match message.message {
            WM_LBUTTONDBLCLK => {
                self.home_vision.compose_enter = None;
                self.home_vision.compose_pointer = if Self::text_preset_plain_modifiers() {
                    at(self)
                } else {
                    None
                };
                None
            }
            WM_LBUTTONUP => {
                let held = self.home_vision.compose_pointer.take()?;
                let now = at(self)?;
                (held == now && Self::text_preset_plain_modifiers()).then_some(held)
            }
            WM_MOUSEMOVE if self.home_vision.compose_pointer.is_some() => {
                if at(self).as_ref() != self.home_vision.compose_pointer.as_ref() {
                    self.home_vision.compose_pointer = None;
                }
                None
            }
            WM_LBUTTONDOWN
            | WM_RBUTTONDOWN
            | WM_MBUTTONDOWN
            | WM_MOUSEWHEEL
            | WM_MOUSEHWHEEL
            | WM_CAPTURECHANGED
            | WM_KILLFOCUS
            | WM_CANCELMODE
            | WM_KEYDOWN
            | WM_SYSKEYDOWN
            | WM_IME_STARTCOMPOSITION
            | WM_IME_COMPOSITION => {
                self.home_vision.compose_pointer = None;
                if message.message != WM_KEYDOWN || message.wParam != VK_RETURN as usize {
                    self.home_vision.compose_enter = None;
                }
                None
            }
            _ => None,
        }
    }

    fn home_vision_body(&self) -> Option<String> {
        checked_question(&self.home_vision_edit_units()?)
    }

    fn typed_vision_matches(&self, draft: &Draft) -> Vec<(String, VisionCandidate)> {
        let order = self.app_history.order();
        let eligible = self.settings.eligible_preset_history_ids();
        self.registry.query_home_vision_question(
            &self.settings,
            Self::home_vision_scope(self.home_vision_compose_only()),
            draft.prompt_grants.as_deref(),
            consent_identity,
            |preset| {
                launcher_history::home_vision_key(preset, &eligible)
                    .and_then(|key| order.action(key))
            },
        )
    }

    pub(super) fn home_vision_rows(&self) -> Vec<(i32, Item)> {
        // Only bounded in-memory state. No clipboard, disk, credential or
        // network reads while typing; the question never doubles as a filter.
        if self.view != View::Home
            || self.launcher_object.kind() != InputKind::None
            || self.home_vision.read.is_some()
            || self.home_vision_body().is_none()
        {
            return Vec::new();
        }
        let Some(draft) = self
            .home_vision
            .draft
            .as_ref()
            .filter(|draft| draft.image.is_some())
        else {
            return Vec::new();
        };
        self.typed_vision_matches(draft)
            .into_iter()
            .map(|(label, candidate)| (0, (label, Action::Vision(Box::new(candidate)))))
            .collect()
    }

    fn capture_home_vision(&self, owner: HWND) -> Option<Activation> {
        if !self.home_vision_foreground()
            || self.items_view != Some(View::Home)
            || unsafe {
                GetFocus() != owner || owner != self.results.hwnd() || IsWindowVisible(owner) == 0
            }
            || self.home_vision.read.is_some()
        {
            return None;
        }
        let row = usize::try_from(self.selected_row()).ok()?;
        let (_, Action::Vision(candidate)) = self.items.get(row)? else {
            return None;
        };
        let draft = self.home_vision.draft.as_ref()?;
        let (image, _) = draft.image.as_ref()?;
        Some(Activation {
            rows: HOME_RESULT_ROWS.with(Cell::get),
            row,
            candidate: candidate.as_ref().clone(),
            prompt_focus: draft
                .prompt_grants
                .is_some()
                .then(|| RESULT_FOCUS.load(Ordering::Acquire)),
            witness: DraftWitness {
                session: draft.id,
                image: *image,
                stamp: self.action_stamp(),
                question: self.home_vision_body()?,
            },
        })
    }

    pub(super) fn home_vision_source(
        &self,
        claim: &Activation,
    ) -> Option<(String, Arc<NormalizedPng>)> {
        // The caller checks the foreground explicitly on both sides of an
        // intentional activation of the Anywhere frame. Here keep the exact
        // original Home data/rows/generation unchanged across that transfer.
        if self.quit
            || self.view != View::Home
            || self.items_view != Some(View::Home)
            || self.home_vision.read.is_some()
            || self.selection_read.is_some()
            || self.action_stamp() != claim.witness.stamp
            || HOME_RESULT_ROWS.with(Cell::get) != claim.rows
            || self.selected_row() != claim.row as isize
            || self.ime_blocks_focus(self.search)
            || has_pending_session_event_since(0)
            || EVENTS.with(|events| events.borrow().iter().any(|e| matches!(e, Event::Tray(_))))
            || !matches!(self.items.get(claim.row), Some((_, Action::Vision(now))) if now.as_ref() == &claim.candidate)
        {
            return None;
        }
        let draft = self
            .home_vision
            .draft
            .as_ref()
            .filter(|d| d.id == claim.witness.session)?;
        if !self
            .typed_vision_matches(draft)
            .iter()
            .any(|(_, candidate)| candidate == &claim.candidate)
        {
            return None;
        }
        let (id, png) = draft.image.as_ref()?;
        let question = self.home_vision_body()?;
        (*id == claim.witness.image && question == claim.witness.question)
            .then(|| (question, png.clone()))
    }

    pub(super) fn home_vision_enter_message(&mut self, message: &MSG) -> bool {
        if !self.home_vision_active()
            || message.wParam != VK_RETURN as usize
            || !matches!(message.message, WM_KEYDOWN | WM_KEYUP)
            || (message.hwnd != self.search && message.hwnd != self.results.hwnd())
        {
            return false;
        }
        if message.message == WM_KEYDOWN {
            if self.ime_blocks_focus(unsafe { GetFocus() }) {
                return false;
            }
            if message.lParam & (1 << 30) == 0 {
                self.home_vision.enter = if Self::text_preset_plain_modifiers() {
                    self.capture_home_vision(message.hwnd)
                } else {
                    None
                };
                if message.hwnd == self.search {
                    self.status("按 Tab 进入预设，明确选择后再按 Enter。");
                }
            }
        } else if let Some(claim) = self.home_vision.enter.take() {
            if message.lParam & (3 << 30) == 3 << 30
                && unsafe { GetKeyState(VK_RETURN as i32) >= 0 }
                && Self::text_preset_plain_modifiers()
                && self.capture_home_vision(message.hwnd).as_ref() == Some(&claim)
            {
                if let Err(error) = self.open_home_vision_preset(claim) {
                    self.status(&error);
                }
            }
        }
        true
    }

    pub(super) fn home_vision_pointer_release(&mut self, message: &MSG) -> Option<Activation> {
        let at = |app: &Self| {
            let claim = app.capture_home_vision(message.hwnd)?;
            let point = POINT {
                x: message.lParam as u16 as i16 as i32,
                y: (message.lParam >> 16) as u16 as i16 as i32,
            };
            let rect = app.results.visible_bounds(claim.row)?;
            (crate::result_layout::hit_item(message.hwnd, point) == Some(claim.row)
                && point.x >= rect.left
                && point.x < rect.right
                && point.y >= rect.top
                && point.y < rect.bottom)
                .then_some(claim)
        };
        match message.message {
            WM_LBUTTONDBLCLK => {
                self.home_vision.enter = None;
                self.home_vision.pointer = at(self);
                None
            }
            WM_LBUTTONUP => {
                let held = self.home_vision.pointer.take()?;
                let now = at(self)?;
                (held == now && Self::text_preset_plain_modifiers()).then_some(held)
            }
            WM_MOUSEMOVE if self.home_vision.pointer.is_some() => {
                if at(self).as_ref() != self.home_vision.pointer.as_ref() {
                    self.home_vision.pointer = None;
                }
                None
            }
            WM_LBUTTONDOWN | WM_RBUTTONDOWN | WM_MBUTTONDOWN | WM_MOUSEWHEEL | WM_KILLFOCUS
            | WM_CAPTURECHANGED | WM_CANCELMODE | WM_KEYDOWN | WM_SYSKEYDOWN => {
                self.home_vision.pointer = None;
                if message.message != WM_KEYDOWN || message.wParam != VK_RETURN as usize {
                    self.home_vision.enter = None;
                }
                None
            }
            _ => None,
        }
    }
}

#[path = "offline_home_smoke.rs"]
mod offline_home_smoke;
#[path = "pasted_compose_smoke.rs"]
mod pasted_compose_smoke;

impl App {
    pub(super) fn exercise_home_vision_carry(&mut self) -> bool {
        // Run inside the existing owned preset/profile smoke. The menu
        // observer selects a genuine native item without global input.
        const ORIGINAL: &str = "  >关键词 🦊 尾字  ";
        const RANGE: (u32, u32) = (2, 9);
        let jobs = self.next;
        let wake = MSG {
            hwnd: self.h,
            message: WM_NULL,
            ..unsafe { std::mem::zeroed() }
        };
        set(self.search, ORIGINAL);
        self.focus();
        send(self.search, EM_SETSEL, RANGE.0 as usize, RANGE.1 as isize);
        self.dispatch_native_message(&wake);
        let ready = self.home_vision_menu_seed().is_some() && self.search_selection() == RANGE;
        let chosen =
            ready && self.exercise_home_vision_native_menu("home-image-carry", OPEN_WITH_TEXT);
        let exact = self.home_vision_active()
            && self.home_vision_body().as_deref() == Some(ORIGINAL)
            && self.search_selection() == RANGE
            && unsafe { GetFocus() == self.search };
        let no_read = self
            .home_vision
            .draft
            .as_ref()
            .is_some_and(|draft| draft.image.is_none())
            && self.home_vision.read.is_none()
            && !self.paste_busy;
        let mut restored = false;
        if self.home_vision_active() {
            set(self.search, "修改后的临时问题");
            self.dispatch_native_message(&wake);
            let edited = self.home_vision_body().as_deref() == Some("修改后的临时问题");
            self.dispatch_native_message(&MSG {
                hwnd: self.search,
                message: WM_KEYDOWN,
                wParam: usize::from(VK_ESCAPE),
                lParam: 1,
                ..wake
            });
            restored = edited
                && !self.home_vision_active()
                && self.view == View::Home
                && get_units(self.search) == ORIGINAL.encode_utf16().collect::<Vec<_>>()
                && self.search_selection() == RANGE
                && unsafe { GetFocus() == self.search };
        }
        let quiet = self.next == jobs && self.busy.is_none() && self.anywhere_question.is_none();
        Self::record_smoke(format_args!(
            "home image carry: ready={ready} chosen={chosen} exact_text_range={exact} no_read={no_read} restored={restored} no_request={quiet}"
        ));
        chosen && exact && no_read && restored && quiet
    }

    fn exercise_home_vision_native_menu(&mut self, case: &str, command: u16) -> bool {
        let wake = MSG {
            hwnd: self.h,
            message: WM_NULL,
            ..unsafe { std::mem::zeroed() }
        };
        let mut rect = RECT::default();
        if !unsafe {
            GetFocus() == self.search
                && IsWindowVisible(self.more) != 0
                && GetWindowRect(self.more, &mut rect) != 0
                && SetWindowSubclass(self.h, Some(menu_smoke_owner_proc), MENU_SMOKE_SUBCLASS, 0)
                    != 0
        } {
            return false;
        }
        let x = (rect.left + rect.right) / 2;
        let y = (rect.top + rect.bottom) / 2;
        let point = (x as u16 as u32 | (y as u16 as u32) << 16) as isize;
        let menu = run_with_menu_smoke(
            self,
            case,
            MenuSmokeMode::SelectHomeLayout(command),
            |app| {
                send(app.h, WM_CONTEXTMENU, app.more as usize, point);
                app.dispatch_native_message(&wake);
            },
        );
        let removed = unsafe {
            RemoveWindowSubclass(self.h, Some(menu_smoke_owner_proc), MENU_SMOKE_SUBCLASS) != 0
        };
        removed
            && menu.menu_seen
            && menu.acted
            && !menu.watchdog
            && menu.trace.track_calls == 1
            && menu.trace.layout_enter == Some(command)
            && menu
                .trace
                .track_returned
                .is_some_and(|(_, id)| id == i32::from(command))
    }

    pub(super) fn exercise_pasted_home_image(&mut self) -> bool {
        use crate::slow_clipboard_fixture;
        const ORIGINAL: &str = "初始搜索 🦊 ";
        const FILTER: &str = "查看 🦊 ";
        let mut dib = vec![0; 64]; // 3×2, two 12-byte rows in 24bpp BI_RGB.
        dib[..4].copy_from_slice(&40u32.to_le_bytes());
        dib[4..8].copy_from_slice(&3i32.to_le_bytes());
        dib[8..12].copy_from_slice(&2i32.to_le_bytes());
        dib[12..14].copy_from_slice(&1u16.to_le_bytes());
        dib[14..16].copy_from_slice(&24u16.to_le_bytes());
        dib[20..24].copy_from_slice(&24u32.to_le_bytes());
        dib[40..].fill(0x55);
        let Ok(expected) = anywhere_wic::normalize_plain_dib(dib.clone()) else {
            return false;
        };
        let Ok(Some(mut owner)) = slow_clipboard_fixture::start_data(8, dib) else {
            return false;
        };
        let ready = self.wait_paste_owner(&mut owner) && owner.owns_clipboard();
        owner.release();
        let jobs = self.next;
        let wake = MSG {
            hwnd: self.h,
            message: WM_NULL,
            ..unsafe { std::mem::zeroed() }
        };
        set(self.search, ORIGINAL);
        self.focus();
        send(self.search, EM_SETSEL, 1, 4);
        self.dispatch_native_message(&wake);
        // Drive the ordinary keyboard-entry receipt/worker, not a posted
        // WM_PASTE. A delayed owner may render once before reuse is eligible.
        let paste = |app: &mut Self| {
            app.launch_paste(host_clipboard::launcher_clipboard_sequence(), true, true);
            app.pump_paste_test(1200, |s| !s.paste_busy)
                && app.launcher_object.kind() == InputKind::Image
        };
        let pasted = ready
            && paste(self)
            && (self.pasted_raster().is_some_and(|r| r.is_current())
                || (owner.requested()
                    && paste(self)
                    && self.pasted_raster().is_some_and(|r| r.is_current())));
        let original_object = self.launcher_object.clone();
        set(self.search, FILTER);
        send(self.search, EM_SETSEL, 1, 5);
        self.dispatch_native_message(&wake);
        let chosen =
            pasted && self.exercise_home_vision_native_menu("home-use-pasted-image", USE_PASTED);
        let attached = chosen
            && self.pump_paste_test(1500, |s| s.home_vision.read.is_none())
            && self
                .home_vision
                .draft
                .as_ref()
                .and_then(|d| d.image.as_ref())
                .is_some_and(|(_, image)| image.encoded() == expected.encoded())
            && self.home_vision_uses_pasted_object()
            && get_units(self.search).is_empty();
        if self.home_vision_active() {
            self.dispatch_native_message(&MSG {
                hwnd: self.search,
                message: WM_KEYDOWN,
                wParam: usize::from(VK_ESCAPE),
                lParam: 1,
                ..wake
            });
        }
        let returned = attached
            && self.launcher_object == original_object
            && get(self.search) == FILTER
            && self.search_selection() == (1, 5)
            && INLINE_THUMBNAIL.with(|thumb| thumb.borrow().is_some());
        let seed = self.home_vision_object_seed();
        let stamp = self.action_stamp();
        let cleaned = owner.finish(); // Closing the owned clipboard invalidates the captured sequence.
        let stale = seed.is_some_and(|seed| {
            !seed.is_current()
                && self.start_pasted_home_image(seed, stamp).err().as_deref()
                    == Some(PASTED_CHANGED)
                && self.home_vision.read.is_none()
                && !self.home_vision_active()
                && self.launcher_object == original_object
        });
        self.restore_launcher_draft();
        self.dispatch_native_message(&wake);
        let restored = self.launcher_object.kind() == InputKind::None
            && get(self.search) == ORIGINAL
            && self.search_selection() == (1, 4);
        let quiet = jobs == self.next
            && self.busy.is_none()
            && self
                .anywhere_question
                .as_ref()
                .is_none_or(|window| window.document().is_none());
        Self::record_smoke(format_args!(
            "home pasted image: ready={ready} pasted={pasted} chosen={chosen} attached={attached} returned={returned} stale={stale} restored={restored} quiet={quiet} cleaned={cleaned}"
        ));
        pasted && chosen && attached && returned && stale && restored && quiet && cleaned
    }
}
