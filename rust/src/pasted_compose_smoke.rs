//! Hosted-only native source -> named local draft -> explicit localhost Send.

use super::*;
use crate::{
    anywhere_question::VisionSource,
    anywhere_question_window::Action as QuestionAction,
    slow_clipboard_fixture,
};
use windows_sys::Win32::{
    System::DataExchange::RegisterClipboardFormatW,
    UI::Input::KeyboardAndMouse::{
        SendInput, INPUT, INPUT_0, INPUT_KEYBOARD, KEYBDINPUT, KEYEVENTF_KEYUP, VK_LWIN, VK_RWIN,
    },
};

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

fn paste_png(app: &mut App, attempt: &str) -> bool {
    const TAG: usize = 0x5144_7030;
    const V: u16 = b'V' as u16;
    let (host, search) = (app.h, app.search);
    let has_focus = || unsafe { GetForegroundWindow() == host && GetFocus() == search
        && IsWindowVisible(search) != 0 };
    let key_up = |key: u16| unsafe {
        GetAsyncKeyState(i32::from(key)) >= 0 && GetKeyState(i32::from(key)) >= 0
    };
    let owned = app.view == View::Home && !app.paste_busy && app.paste_target.is_none() && has_focus();
    let plain = [VK_CONTROL, VK_SHIFT, VK_MENU, VK_LWIN, VK_RWIN, V].into_iter().all(key_up);
    let packet = |key: u16, up: bool| INPUT { r#type: INPUT_KEYBOARD, Anonymous: INPUT_0 {
        ki: KEYBDINPUT { wVk: key, wScan: 0, dwFlags: if up { KEYEVENTF_KEYUP } else { 0 },
            time: 0, dwExtraInfo: TAG },
    } };
    let inject = |inputs: &[INPUT]| unsafe {
        SendInput(inputs.len() as u32, inputs.as_ptr(), std::mem::size_of::<INPUT>() as i32)
    };
    // This fixture is hosted-only. SetKeyboardState changes only the queue
    // table, but the actual Home Ctrl+V branch checks the async modifier.
    // Hold the tagged native keys until we have routed the real V down.
    let injected = if owned && plain { inject(&[packet(VK_CONTROL, false), packet(V, false)]) } else { 0 };
    let (mut native_v, mut async_ctrl, mut started) = (false, false, false);
    if injected == 2 {
        let deadline = std::time::Instant::now() + std::time::Duration::from_millis(650);
        let mut message: MSG = unsafe { std::mem::zeroed() };
        while std::time::Instant::now() < deadline && has_focus() {
            if unsafe { PeekMessageW(&mut message, null_mut(), 0, 0, PM_REMOVE) } == 0 {
                thread::sleep(std::time::Duration::from_millis(5));
                continue;
            }
            let key = message.message == WM_KEYDOWN && message.wParam == usize::from(V)
                && unsafe { GetMessageExtraInfo() } as usize == TAG;
            if key {
                native_v = message.hwnd == search && has_focus();
                async_ctrl = unsafe { GetAsyncKeyState(i32::from(VK_CONTROL)) < 0 };
                if native_v && async_ctrl {
                    app.dispatch_native_message(&message);
                    started = app.paste_busy && app.paste_target.as_ref().is_some_and(|t| t.keyboard_image);
                }
                break;
            }
            app.dispatch_native_message(&message);
        }
    }
    // Release every injected press, even after timeout, partial SendInput or
    // lost focus. Release the modifier last, outside the observation loop.
    let release = |key| inject(&[packet(key, true)]) == 1 || inject(&[packet(key, true)]) == 1;
    let v_released = injected != 2 || release(V);
    let ctrl_released = injected == 0 || release(VK_CONTROL);
    let settled = injected != 0 && app.pump_paste_test(1200, |app|
        !app.paste_busy && key_up(V) && key_up(VK_CONTROL));
    let exact_png = app.launcher_object.as_image().is_some_and(|meta|
        (meta.width(), meta.height(), meta.format()) == (2, 1, crate::host_input::ImageFormat::Png));
    let released = v_released && ctrl_released;
    let live = app.pasted_raster().is_some_and(|raster| raster.is_current());
    App::record_smoke(format_args!(
        "named pasted Compose: paste={attempt} focus={owned} plain={plain} injected={injected} native_v={native_v} async_ctrl={async_ctrl} started={started} released={released} settled={settled} exact_png={exact_png} live_raster={live}"
    ));
    started && released && settled && exact_png && has_focus()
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
            self.dispatch_native_message(&wake);
            let live = |app: &App| app.pasted_raster().is_some_and(|raster| raster.is_current());
            let first = ready && paste_png(self, "first");
            // Rendering a delayed clipboard format may change its sequence
            // once. A second actual gesture can observe the stable format.
            let pasted = first && (live(self) || (clip.requested() && clip.owns_clipboard()
                && paste_png(self, "materialized") && live(self)));
            let exact_row = named_row(self, &preset, &target).is_some();
            let matches = self.items.iter().filter(|(_, item)| matches!(item, Action::PastedCompose(_))).count();
            let discovered = pasted && exact_row && matches == 1;
            if !discovered {
                Self::record_smoke(format_args!(
                    "named pasted Compose: stage=discovery owned={ready} first={first} requested={} pasted={pasted} exact_row={exact_row} compose_rows={matches}",
                    clip.requested()
                ));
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
            // In the normal pump Home's activation wakes precede the user's
            // new gesture. Showing the Host isn't itself a dispatcher drain.
            let pending_before = has_pending_session_event_since(0);
            self.dispatch_native_message(&wake);
            let home_ready = !has_pending_session_event_since(0);
            let list = focus_row(self)?;
            let no_room = !self.pasted_compose_has_room();
            let parked_down = native_enter(self, list, WM_KEYDOWN);
            let parked_latch = self.home_vision.compose_enter.is_some();
            let parked_up = parked_down && native_enter(self, list, WM_KEYUP);
            let parked_quiet = self.home_vision.read.is_none() && quiet(self);
            let parked_notice = self.home_feedback.borrow().contains("没有替换原草稿");
            let (frame_kept, text_kept, doc_kept, image_kept) = self.anywhere_question.as_ref()
                .map(|w| (w.hwnd() == frame && !w.frame_visible(),
                    w.raw_question().ok().as_deref() == Some(QUESTION),
                    w.document().is_some_and(|doc| doc.stamp().document_id() == id),
                    w.document().and_then(|doc| doc.vision_preview_image())
                        .is_some_and(|image| Arc::ptr_eq(image, &frozen))))
                .unwrap_or_default();
            let parked = home_ready && no_room && parked_down && parked_latch && parked_up
                && parked_quiet && parked_notice && frame_kept && text_kept && doc_kept && image_kept;
            Self::record_smoke(format_args!(
                "named pasted Compose: parked pending_before={pending_before} home_ready={home_ready} no_room={no_room} down={parked_down} latch={parked_latch} up={parked_up} quiet={parked_quiet} notice={parked_notice} frame={frame_kept} text={text_kept} doc={doc_kept} image={image_kept}"
            ));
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
            let sent_up = armed && native_enter(self, button, WM_KEYUP);
            unsafe { KillTimer(frame, TIMER); }
            let consent = CONFIRMATION.with(|slot| slot.borrow_mut().take()
                .is_some_and(|receipt| receipt.accepted && !receipt.forced));
            let allocated = self.next == jobs + 1;
            let no_job = self.next == jobs;
            let foreground = unsafe { GetForegroundWindow() };
            let owner_foreground = foreground == frame;
            let owner_enabled = unsafe { IsWindowEnabled(frame) } != 0;
            let focus = unsafe { GetFocus() };
            let focus_role = if focus == button { "send" } else if focus == edit { "edit" }
                else if focus == frame { "owner" } else if focus.is_null() { "none" }
                else if unsafe { IsChild(frame, focus) } != 0 { "other_child" } else { "outside" };
            let queued_session = has_pending_session_event_since(0);
            let stale_window = unsafe { owned_dialog_scope_smoke(frame, "窗口或问题已改变，未发送。") };
            let stale_model = unsafe { owned_dialog_scope_smoke(frame, "图片预设或模型连接已改变。没有发送。") };
            let pending_reply = self.anywhere_question.as_ref().and_then(|w| w.document())
                .and_then(|doc| doc.pending()).is_some_and(|owner| owner.request == jobs + 1 && owner.document == id);
            Self::record_smoke(format_args!(
                "named pasted Compose: modal_return up={sent_up} owned_ok_posted={consent} job_allocated={allocated} job_unchanged={no_job} reply_pending={pending_reply} owner_foreground={owner_foreground} owner_enabled={owner_enabled} focus={focus_role} queued_session={queued_session} stale_window={stale_window} stale_model={stale_model}"
            ));
            let sent = sent_up && allocated;
            let received = sent && self.pump_paste_test(3500, |app| app.busy.is_none())
                && self.next == jobs + 1 && self.anywhere_question.as_ref().is_some_and(|w|
                    w.document().is_some_and(|doc| doc.exportable_answer() == Some(smoke::FIRST)));
            let server = probe.finish(received);

            // Reuse the same native Home clipboard receipt, invalidate it
            // between press/release only after the one completed wire case.
            self.retire_detached_question();
            self.reveal();
            self.dispatch_native_message(&wake);
            let stale_home_ready = !has_pending_session_event_since(0);
            let stale_key = focus_row(self).filter(|&list| stale_home_ready && native_enter(self, list, WM_KEYDOWN)
                && self.home_vision.compose_enter.is_some());
            let cleaned = clipboard_owner.take()?.finish();
            let stale_up = stale_key.is_some_and(|list| native_enter(self, list, WM_KEYUP));
            let stale_notice = self.home_feedback.borrow().contains(PASTED_CHANGED);
            let stale_quiet = self.home_vision.read.is_none() && self.pasted_compose_has_room();
            let stale = stale_up && stale_notice && stale_quiet && self.next == jobs + 1;
            Self::record_smoke(format_args!(
                "named pasted Compose: parked_kept={parked} explicit_down_no_wire={held} exact_modal={consent} exact_http={received} peer={}/{} stale_home_ready={stale_home_ready} stale_up={stale_up} stale_notice={stale_notice} stale_quiet={stale_quiet} stale_clipboard={stale} cleaned={cleaned}",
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
