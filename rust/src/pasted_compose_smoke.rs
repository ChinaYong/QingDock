//! Hosted-only native source -> named local draft -> explicit localhost Send.

use super::*;
use crate::{
    anywhere_question::VisionSource,
    anywhere_question_window::Action as QuestionAction,
    slow_clipboard_fixture,
};
use windows_sys::Win32::System::DataExchange::RegisterClipboardFormatW;

const LABEL: &str = "合成图片草稿 [named-png] · 打开图片草稿";
const FILTER: &str = "named-png";
const QUESTION: &str = "实际问题 🦊";
const SYSTEM: &str = "只用于合成图片验收的指令。";
const CONFIRM: &str = "确认发送图片提问";
const TIMER: usize = 937;
const UP: LPARAM = (3u32 << 30) as LPARAM | 1;

struct Confirmation {
    body: String,
    deadline: std::time::Instant,
    accepted: bool,
    forced: bool,
}
thread_local! {
    static CONFIRMATION: RefCell<Option<Confirmation>> = const { RefCell::new(None) };
}

unsafe extern "system" fn confirm_fixture(owner: HWND, _: u32, _: usize, _: u32) {
    if IsWindowEnabled(owner) != 0 { return; }
    let Some(dialog) = external_home::unique_owned_fixture_dialog(owner, CONFIRM) else { return; };
    CONFIRMATION.with(|state| {
        let mut state = state.borrow_mut();
        let Some(state) = state.as_mut() else { return; };
        if std::time::Instant::now() >= state.deadline {
            state.forced = true;
            external_home::post_owned_fixture_cancel(dialog);
            return; // Stay armed until MessageBoxW actually returns.
        }
        let default = send(dialog, DM_GETDEFID, 0, 0) as u32;
        if state.accepted || GetForegroundWindow() != dialog
            || default >> 16 != DC_HASDEFID || default & 0xffff != IDCANCEL as u32
            || !owned_dialog_scope_smoke(dialog, &state.body)
        { return; }
        let ok = GetDlgItem(dialog, IDOK);
        state.accepted = !ok.is_null() && GetParent(ok) == dialog
            && PostMessageW(dialog, WM_COMMAND, IDOK as usize, ok as isize) != 0;
    });
}

fn native_enter(app: &mut App, target: HWND, event: u32) -> bool {
    if unsafe { GetFocus() } != target { return false; }
    let bits = if event == WM_KEYUP { UP } else { 1 };
    let mut message: MSG = unsafe { std::mem::zeroed() };
    if unsafe { PostMessageW(target, event, usize::from(VK_RETURN), bits) } == 0
        || unsafe { PeekMessageW(&mut message, target, event, event, PM_REMOVE) } == 0
        || message.hwnd != target || message.wParam != usize::from(VK_RETURN) || message.lParam != bits
    { return false; }
    app.dispatch_native_message(&message);
    true
}

fn paste_png(app: &mut App) -> bool {
    let search = app.search;
    if unsafe { GetForegroundWindow() != app.h || GetFocus() != search } { return false; }
    let mut saved = [0u8; 256];
    if unsafe { GetKeyboardState(saved.as_mut_ptr()) } == 0 { return false; }
    let mut ctrl = saved;
    ctrl[VK_CONTROL as usize] |= 0x80;
    ctrl[VK_SHIFT as usize] &= 0x7f;
    ctrl[VK_MENU as usize] &= 0x7f;
    if unsafe { SetKeyboardState(ctrl.as_ptr()) } == 0 { return false; }
    app.dispatch_native_message(&MSG { hwnd: search, message: WM_KEYDOWN, wParam: b'V' as usize,
        lParam: 1, ..unsafe { std::mem::zeroed() } });
    let restored = unsafe { SetKeyboardState(saved.as_ptr()) } != 0;
    restored && app.pump_paste_test(1200, |app| !app.paste_busy)
        && app.launcher_object.kind() == InputKind::Image
}

fn named_row(app: &App, preset: &core::Preset, target: &core::VisionTarget) -> Option<usize> {
    app.items.iter().position(|(title, action)| title == LABEL
        && matches!(action, Action::PastedCompose(hit) if &hit.preset == preset && &hit.target == target))
}

impl App {
    pub(in crate::app) fn exercise_owned_home_pasted_compose(&mut self, profile: &Path) -> bool {
        if !self.test || std::env::var_os("QINGDOCK_CI_CAPTURE").is_none()
            || std::env::var("GITHUB_ACTIONS").as_deref() != Ok("true")
            || std::env::var("RUNNER_ENVIRONMENT").as_deref() != Ok("github-hosted")
        { return true; }
        if self.config != profile.join("config.json") || self.view != View::Home
            || self.launcher_object.kind() != InputKind::None || !self.pasted_compose_has_room()
        { return false; }
        let Some(settings) = std::fs::read(&self.config).ok() else { return false; };
        let path = self.config.clone();
        let revision = self.config_revision.take();
        let original = self.settings.clone();
        let registry = std::mem::take(&mut self.registry);
        let wake = MSG { hwnd: self.h, message: WM_NULL, ..unsafe { std::mem::zeroed() } };
        let mut clipboard_owner = None;
        let result = (|| -> Option<bool> {
            let png = anywhere_wic::normalize_png(anywhere_wic::PNG_FIXTURE.to_vec()).ok()?;
            let format = unsafe { RegisterClipboardFormatW(wide("PNG").as_ptr()) };
            if format == 0 { return None; }
            clipboard_owner = slow_clipboard_fixture::start_data(format, anywhere_wic::PNG_FIXTURE.to_vec()).ok()?;
            let clip = clipboard_owner.as_mut()?;
            let ready = self.wait_paste_owner(clip) && clip.owns_clipboard();
            clip.release();
            let (provider, probe) = smoke::direct_png_exact_loopback(QUESTION, SYSTEM, png.encoded().to_vec()).ok()?;
            let preset = core::Preset {
                name: "合成图片草稿".into(), keyword: FILTER.into(), system_prompt: SYSTEM.into(),
                history_id: None, provider: Some(provider.id.clone()), web_url: None, quick_reply: false,
                text_dispatch: serde_json::from_value(serde_json::json!({
                    "Mode": "Compose", "Home": false, "SuperPanel": false, "QuestionImage": true,
                })).ok()?,
            };
            let mut direct = preset.clone();
            direct.name = "不应出现在粘贴图片上的直发".into();
            direct.keyword = "not-compose".into();
            direct.text_dispatch.as_mut()?.mode = core::TextDispatchMode::Direct;
            self.settings.providers = vec![provider.clone()];
            self.settings.vision_connections = vec![core::VisionConnection::for_provider(&provider).ok()?];
            self.settings.presets = vec![preset.clone(), direct];
            let target = self.settings.question_image_target(&preset)?;
            let exact_disk = serde_json::to_vec(&self.settings).ok()?;
            std::fs::write(&path, &exact_disk).ok()?;
            self.config_revision = ConfigRevision::read(&path).ok();
            self.refresh_registry();
            self.focus();
            let live = |app: &App| app.pasted_raster().is_some_and(|raster| raster.is_current());
            let pasted = ready && paste_png(self) && (live(self) || (clip.requested() && paste_png(self) && live(self)));
            let discovered = pasted && named_row(self, &preset, &target).is_some()
                && self.items.iter().filter(|(_, item)| matches!(item, Action::PastedCompose(_))).count() == 1;
            if !discovered {
                Self::record_smoke(format_args!("named pasted Compose: stage=discovery owned={ready} pasted={pasted} row={discovered}"));
                return None;
            }
            set(self.search, FILTER);
            self.dispatch_native_message(&wake);
            let focus_row = |app: &mut App| -> Option<HWND> {
                if app.view != View::Home || get(app.search) != FILTER { return None; }
                app.select_row(named_row(app, &preset, &target)?);
                let list = app.results.hwnd();
                unsafe { SetFocus(list); }
                (unsafe { GetForegroundWindow() == app.h && GetFocus() == list }).then_some(list)
            };
            let jobs = self.next;
            let quiet = |app: &App| app.next == jobs && app.busy.is_none() && probe.awaiting_first_request();
            let no_draft = |app: &App| app.home_vision.read.is_none() && app.pasted_compose_has_room() && quiet(app);
            let list = focus_row(self)?;
            let down = native_enter(self, list, WM_KEYDOWN) && self.home_vision.compose_enter.is_some() && no_draft(self);
            let moved = unsafe {
                SetFocus(self.search);
                let away = GetFocus() == self.search;
                SetFocus(list);
                away && GetFocus() == list
            };
            let lost_focus = down && moved && native_enter(self, list, WM_KEYUP) && no_draft(self)
                && self.home_feedback.borrow().contains("焦点或预设已改变");

            let mut changed = self.settings.clone();
            changed.providers[0].model = "changed-local-model".into();
            changed.vision_connections = vec![core::VisionConnection::for_provider(&changed.providers[0]).ok()?];
            std::fs::write(&path, serde_json::to_vec(&changed).ok()?).ok()?;
            let changed_model = native_enter(self, list, WM_KEYDOWN) && native_enter(self, list, WM_KEYUP)
                && no_draft(self) && self.home_feedback.borrow().contains("图片预设或模型连接已改变");
            std::fs::write(&path, &exact_disk).ok()?;
            let opened = native_enter(self, list, WM_KEYDOWN) && no_draft(self)
                && native_enter(self, list, WM_KEYUP)
                && self.pump_paste_test(1500, |app| app.home_vision.read.is_none());
            Self::record_smoke(format_args!(
                "named pasted Compose: discovery={discovered} down_no_read={down} lost_focus={lost_focus} same_alias_changed={changed_model} read_settled={opened} document={}",
                self.anywhere_question.as_ref().is_some_and(|window| window.document().is_some())
            ));
            let window = self.anywhere_question.as_ref()?;
            let (frame, edit, button) = (window.hwnd(), window.editor(), window.action_control(QuestionAction::Send));
            let doc = window.document()?;
            let id = doc.stamp().document_id();
            let frozen = doc.vision_preview_image()?.clone();
            let attached = opened && window.foreground() && unsafe { GetFocus() == edit }
                && window.raw_question().ok().as_deref() == Some("") && doc.vision_source() == Some(VisionSource::Home)
                && frozen.encoded() == png.encoded() && doc.pending().is_none() && quiet(self);
            Self::record_smoke(format_args!(
                "named pasted Compose: exact_blank_draft={attached}"
            ));
            if !attached { return None; }

            set(edit, QUESTION);
            self.dispatch_native_message(&wake);
            unsafe { ShowWindow(frame, SW_HIDE); }
            self.reveal();
            let list = focus_row(self)?;
            let parked = native_enter(self, list, WM_KEYDOWN) && native_enter(self, list, WM_KEYUP)
                && self.home_vision.read.is_none() && quiet(self)
                && self.home_feedback.borrow().contains("没有替换原草稿")
                && self.anywhere_question.as_ref().is_some_and(|w|
                    w.hwnd() == frame && !w.frame_visible() && w.raw_question().ok().as_deref() == Some(QUESTION)
                    && w.document().is_some_and(|doc| doc.stamp().document_id() == id
                        && doc.vision_preview_image().is_some_and(|image| Arc::ptr_eq(image, &frozen))));
            self.anywhere_question.as_ref()?.reveal();
            unsafe { SetFocus(button); }
            let expected = format!(concat!("发送这个图片提问？\n\n模型：qingdock-smoke\n连接：smoke-direct-png\n",
                "目标主机：{}\n预设：合成图片草稿\n\n发送 1 张 PNG（2×1）、完整问题和预设指令。\n",
                "问题预览：{}\n预设指令预览：{}\n\n点「确定」才发送。"),
                provider.url.strip_suffix("/v1/chat/completions")?, QUESTION, SYSTEM);
            let held = parked && native_enter(self, button, WM_KEYDOWN) && quiet(self);
            if held {
                CONFIRMATION.with(|slot| *slot.borrow_mut() = Some(Confirmation {
                    body: expected, deadline: std::time::Instant::now() + std::time::Duration::from_secs(2),
                    accepted: false, forced: false,
                }));
            }
            let armed = held && unsafe { SetTimer(frame, TIMER, 20, Some(confirm_fixture)) } != 0;
            let sent = armed && native_enter(self, button, WM_KEYUP) && self.next == jobs + 1;
            unsafe { KillTimer(frame, TIMER); }
            let consent = CONFIRMATION.with(|slot| slot.borrow_mut().take()
                .is_some_and(|receipt| receipt.accepted && !receipt.forced));
            let received = sent && self.pump_paste_test(3500, |app| app.busy.is_none())
                && self.next == jobs + 1 && self.anywhere_question.as_ref().is_some_and(|w|
                    w.document().is_some_and(|doc| doc.exportable_answer() == Some(smoke::FIRST)));
            let server = probe.finish(received);

            // Reuse the same native Home clipboard receipt, invalidate it
            // between press/release only after the one completed wire case.
            self.retire_detached_question();
            self.reveal();
            let stale_key = focus_row(self).filter(|&list| native_enter(self, list, WM_KEYDOWN)
                && self.home_vision.compose_enter.is_some());
            let cleaned = clipboard_owner.take()?.finish();
            let stale = stale_key.is_some_and(|list| native_enter(self, list, WM_KEYUP))
                && self.home_feedback.borrow().contains(PASTED_CHANGED)
                && self.home_vision.read.is_none() && self.pasted_compose_has_room() && self.next == jobs + 1;
            Self::record_smoke(format_args!(
                "named pasted Compose: parked_kept={parked} explicit_down_no_wire={held} exact_modal={consent} exact_http={received} peer={}/{} stale_clipboard={stale} cleaned={cleaned}",
                server.stage, server.state
            ));
            Some(lost_focus && changed_model && parked && held && consent && received
                && server.state == "served" && stale && cleaned)
        })();
        self.retire_detached_question();
        if self.view != View::Home { self.switch(View::Home); }
        self.reveal();
        self.restore_launcher_draft();
        self.settings = original;
        self.registry = registry;
        let restored = std::fs::write(&path, settings).is_ok();
        let released = clipboard_owner.is_none_or(slow_clipboard_fixture::Fixture::finish);
        self.config_revision = revision;
        self.dispatch_native_message(&wake);
        result == Some(true) && restored && released
    }
}
