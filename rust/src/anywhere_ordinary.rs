//! The native ordinary AI Anywhere lane owns its draft and reply state.
//! It shares only the App's existing job broker, not the host conversation.
use super::*;
use crate::{anywhere_question_window::{Action as QuestionAction, Receipt}, core::Preset};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct OrdinaryOwner { session: u64, pub(super) request: u64 }

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum ReplyTarget { Temporary(ReplyOwner), Ordinary(OrdinaryOwner) }

#[derive(Clone, Copy)]
pub(crate) struct WorkspaceBookmark {
    pub(crate) question: (u32, u32),
    pub(crate) answer: (u32, u32),
    pub(crate) first_line: isize,
}

pub(crate) struct OrdinaryPaint {
    pub(crate) session: u64,
    pub(crate) title: String,
    pub(crate) destination: String,
    pub(crate) status: String,
    pub(crate) quick: bool,
    pub(crate) can_send: bool,
    pub(crate) pending: Option<OrdinaryOwner>,
    pub(crate) canceling: bool,
    pub(crate) partial: bool,
    pub(crate) exportable: bool,
}

#[derive(Default)]
pub(super) struct OrdinaryLane {
    session: u64,
    conversation: Conversation,
    recent: Recent,
    bookmark: Option<WorkspaceBookmark>,
    pending: Option<OrdinaryOwner>,
    canceling: bool,
    quick: bool,
    status: String,
}

impl App {
    fn ordinary_destination(&self, preset: &Preset) -> Res<Provider> {
        self.require_anywhere_use_enabled()?;
        let disk = ConfigRevision::read(&self.config)?.settings()?;
        let exactly_saved = |settings: &Settings| {
            preset.web_url.is_none()
                && settings.presets.iter().filter(|p| p.keyword.eq_ignore_ascii_case(&preset.keyword)).count() == 1
                && settings.presets.iter().any(|p| p == preset)
        };
        if !exactly_saved(&disk) || !exactly_saved(&self.settings) {
            return Err("AI 预设已改变。请从启动器重新选择。".into());
        }
        let provider_id = preset.provider.as_deref().unwrap_or("");
        let unique_endpoint = |settings: &Settings| settings.providers.iter()
            .filter(|p| p.id.eq_ignore_ascii_case(provider_id)).count() == 1;
        let provider = self.settings.provider(provider_id)?;
        if !unique_endpoint(&disk) || !unique_endpoint(&self.settings)
            || disk.provider(provider_id).as_ref() != Ok(&provider)
        {
            return Err("模型连接已改变。请重新选择预设。".into());
        }
        provider.endpoint()?;
        Ok(provider)
    }

    fn ordinary_paint(&self) -> OrdinaryPaint {
        let configured = self.ordinary_anywhere.conversation.preset.as_ref().and_then(|preset| {
            if !self.registry.enabled(plugins::ANYWHERE) || preset.web_url.is_some() { return None; }
            let provider = self.settings.provider(preset.provider.as_deref().unwrap_or("")).ok()?;
            let endpoint = provider.endpoint().ok()?;
            let port = endpoint.port().map_or_else(String::new, |port| format!(":{port}"));
            let destination = format!("{} · {} @ {}", consent_identity(&provider.id, 24),
                consent_identity(&provider.model, 28),
                consent_identity(&format!("{}{port}", endpoint.host_str()?), 42));
            Some(destination)
        });
        OrdinaryPaint {
            session: self.ordinary_anywhere.session,
            title: self.ordinary_anywhere.conversation.preset.as_ref().map_or_else(|| "AI Anywhere".into(),
                |preset| format!("AI Anywhere　·　{}", consent_identity(&preset.name, 40))),
            destination: configured.clone().unwrap_or_else(||
                "未连接模型。可打开设置，或从启动器选择已配置的 AI 预设。".into()),
            status: self.ordinary_anywhere.status.clone(),
            quick: self.ordinary_anywhere.quick,
            can_send: configured.is_some(),
            pending: self.ordinary_anywhere.pending,
            canceling: self.ordinary_anywhere.canceling,
            partial: self.ordinary_anywhere.conversation.incomplete(),
            exportable: self.ordinary_answer().is_ok(),
        }
    }

    fn ordinary_answer(&self) -> Res<&str> {
        if self.ordinary_anywhere.pending.is_some() {
            return Err("回答尚未结束，不能整段复制或保存。".into());
        }
        if self.ordinary_anywhere.conversation.last.trim().is_empty() { return Err("没有可以复制或保存的回答。".into()); }
        Ok(&self.ordinary_anywhere.conversation.last)
    }

    // Expected callers: exact native preset/ordinary-open proof and this
    // window's own test. Opening is deliberately not authorization to send.
    fn prepare_ordinary_session(&mut self, preset: Option<Preset>) -> Res<()> {
        self.require_anywhere_use_enabled()?;
        if self.anywhere_question.as_ref().is_some_and(|w| w.document().is_some()) {
            return Err("已有临时提问，请先完成或关闭；未替换草稿。".into());
        }
        if let Some(preset) = &preset { self.ordinary_destination(preset)?; }
        let switching = self.ordinary_anywhere.session == 0
            || preset.as_ref().is_some_and(|new| self.ordinary_anywhere.conversation.preset.as_ref() != Some(new));
        if switching {
            if self.ordinary_anywhere.pending.is_some() { return Err("请先等待或取消当前回答。".into()); }
            let session = self.ordinary_anywhere.session.checked_add(1).ok_or("提问会话数量过多。")?;
            self.park_ordinary_composer()?;
            let OrdinaryLane { mut conversation, mut recent, .. } = std::mem::take(&mut self.ordinary_anywhere);
            if let Some(preset) = preset {
                // Preserve existing bounded draft parking without borrowing the host lane.
                recent.select(&mut conversation, preset);
            }
            self.ordinary_anywhere = OrdinaryLane { session, conversation, recent, ..OrdinaryLane::default() };
        }
        Ok(())
    }

    fn reveal_ordinary_composer(&mut self) -> Res<()> {
        self.ensure_anywhere_frame()?;
        let state = self.ordinary_paint();
        let window = self.anywhere_question.as_mut().unwrap();
        window.reveal();
        if !window.foreground() {
            window.abandon_unopened();
            return Err("Windows 未切到 AI Anywhere。".into());
        }
        window.park_settings(&self.settings);
        window.show_ordinary(state, &self.ordinary_anywhere.conversation.draft, &self.ordinary_anywhere.conversation.last, self.ordinary_anywhere.bookmark)?;
        self.sync_ordinary_composer(false, false);
        Ok(())
    }

    pub(super) fn park_ordinary_composer(&mut self) -> Res<()> {
        let Some(window) = &mut self.anywhere_question else { return Ok(()); };
        if window.ordinary_session().is_some_and(|session| session != self.ordinary_anywhere.session) {
            return Err("AI Anywhere 会话已切换。".into());
        }
        if let Some((session, draft, bookmark)) = window.park_ordinary(&self.settings)? {
            if session != self.ordinary_anywhere.session { return Err("AI Anywhere 会话已切换。".into()); }
            self.ordinary_anywhere.conversation.draft = draft;
            self.ordinary_anywhere.bookmark = Some(bookmark);
        }
        Ok(())
    }

    pub(super) fn sync_ordinary_composer(&mut self, render: bool, follow_new: bool) {
        let session = self.ordinary_anywhere.session;
        if !self.anywhere_question.as_ref().is_some_and(|w| w.ordinary_session() == Some(session)) { return; }
        let paint = self.ordinary_paint();
        let window = self.anywhere_question.as_mut().unwrap();
        window.install_ordinary_status(paint);
        if render { window.render_ordinary_answer(session, &self.ordinary_anywhere.conversation.last, follow_new); }
    }

    pub(super) fn apply_ordinary_action(&mut self, receipt: Receipt) -> Res<()> {
        let Some(session) = receipt.ordinary else { return Ok(()); };
        if self.quit || session != self.ordinary_anywhere.session || has_pending_session_event_since(0)
            || !self.anywhere_question.as_ref().is_some_and(|w|
                w.ordinary_is_showing(session) && w.current(receipt))
        {
            return Ok(());
        }
        match receipt.action {
            // Reuse the same frame/panel with an ordinary return mode.
            QuestionAction::Settings => {
                self.prepare_anywhere_settings()?;
                return self.enter_anywhere_settings();
            }
            QuestionAction::Back => {
                self.park_ordinary_composer()?;
                self.retire_detached_question();
                return Ok(());
            }
            _ => {}
        }
        self.require_anywhere_use_enabled()?;
        match receipt.action {
            QuestionAction::Send => {
                let raw = self.anywhere_question.as_ref().unwrap().raw_question()?;
                let preset = self.ordinary_anywhere.conversation.preset.clone().ok_or("请先选择一个 AI 预设。")?;
                let provider = self.ordinary_destination(&preset)?;
                let mut typed = String::new();
                let input = ai_submission(&mut typed, Some(raw.clone()), false)?;
                let current = self.anywhere_question.as_ref().is_some_and(|w|
                    w.ordinary_is_showing(session) && w.current(receipt) && w.raw_question().as_ref() == Ok(&raw));
                if !current || has_pending_session_event_since(0) { return Ok(()); }
                self.send_ordinary_turn(session, input, provider, None, false)
            }
            QuestionAction::Preview if self.ordinary_anywhere.quick => {
                let follows_tail = self.anywhere_question.as_ref().is_some_and(|window| {
                    let (start, end) = edit_selection(window.output());
                    start == end && reply_output_at_bottom(window.output())
                });
                self.ordinary_anywhere.quick = false;
                self.sync_ordinary_composer(false, false);
                // Expanding changes only layout. An active output selection
                // remains visibly copyable rather than jumping to the editor.
                if let Some(window) = &self.anywhere_question {
                    let (start, end) = edit_selection(window.output());
                    if follows_tail { send(window.output(), WM_VSCROLL, SB_BOTTOM as usize, 0); }
                    if start == end {
                        window.focus_ordinary_after_recall();
                    } else if window.foreground() {
                        unsafe { SetFocus(window.output()); }
                        if window.foreground() && unsafe { GetFocus() == window.output() } {
                            send(window.output(), EM_SETSEL, start as usize, end as isize);
                        }
                    }
                }
                Ok(())
            }
            QuestionAction::Cancel => {
                if let Some(owner) = self.ordinary_anywhere.pending.filter(|o| o.session == session) {
                    if let Some(active) = self.busy.as_ref().filter(|j| !j.is_stale()
                        && j.kind == Job::Assistant && j.anywhere == Some(ReplyTarget::Ordinary(owner)))
                    {
                        active.cancel.store(true, Ordering::Relaxed);
                        self.ordinary_anywhere.canceling = true;
                        self.ordinary_anywhere.status = "正在取消；已收到的回答会保留。".into();
                        self.sync_ordinary_composer(false, false);
                    }
                }
                Ok(())
            }
            QuestionAction::CopyReply => self.copy_ordinary_answer(receipt),
            QuestionAction::SaveReply => self.save_ordinary_answer(receipt),
            _ => Ok(()),
        }
    }

    fn send_ordinary_turn(&mut self, session: u64, input: String, provider: Provider,
                          launcher_use: Option<RegisteredId>, quick: bool) -> Res<()> {
        if session != self.ordinary_anywhere.session || self.ordinary_anywhere.pending.is_some() {
            return Err("AI Anywhere 会话已切换，或仍在生成。".into());
        }
        if self.ordinary_anywhere.conversation.text.len() >= MAX_TRANSCRIPT_BEFORE_SEND {
            return Err("本次对话过长，未发送；当前草稿和回答仍保留。".into());
        }
        let request = self.next.checked_add(1).ok_or("请求数量过多。")?;
        let owner = OrdinaryOwner { session, request };
        let messages = self.ordinary_anywhere.conversation.request(&input);
        let (id, stop) = self.begin_anywhere_target(Job::Assistant, input.clone(), None,
            Some(ReplyTarget::Ordinary(owner)))?;
        if let Some(active) = &mut self.busy { active.launcher_use = launcher_use; }
        self.ordinary_anywhere.pending = Some(owner);
        self.ordinary_anywhere.quick = quick;
        self.ordinary_anywhere.status = "正在生成…".into();
        self.ordinary_anywhere.canceling = false;
        self.ordinary_anywhere.conversation.begin_ordinary_turn(&input);
        if let Some(window) = self.anywhere_question.as_ref().filter(|w| w.ordinary_is_showing(session)) {
            set(window.editor(), "");
        }
        self.sync_ordinary_composer(true, true);
        if quick {
            if let Some(window) = self.anywhere_question.as_ref().filter(|w| w.ordinary_is_showing(session)) {
                window.focus_ordinary_after_recall();
            }
        }
        self.spawn_question_worker(Job::Assistant, provider, messages, None, false, id, stop);
        Ok(())
    }

    pub(super) fn append_ordinary_answer(&mut self, owner: OrdinaryOwner, text: &str) {
        if self.ordinary_anywhere.pending != Some(owner) || owner.session != self.ordinary_anywhere.session
            || self.ordinary_anywhere.canceling
        {
            return;
        }
        self.ordinary_anywhere.conversation.append_ordinary_chunk(text);
        // Streaming UI work stays on the existing batched Worker callback.
        // Don't repaint buttons, model labels, or layout for every chunk.
        if let Some(window) = &mut self.anywhere_question {
            window.render_ordinary_answer(owner.session, &self.ordinary_anywhere.conversation.last, false);
        }
    }

    pub(super) fn finish_ordinary_answer(&mut self, owner: OrdinaryOwner, job: Active, result: Res<String>,
                                         complete_answer: bool) {
        if self.ordinary_anywhere.pending != Some(owner) || owner.session != self.ordinary_anywhere.session
            || job.id != owner.request
        {
            return;
        }
        self.ordinary_anywhere.pending = None;
        let canceled = job.cancel.load(Ordering::Relaxed) || self.ordinary_anywhere.canceling;
        self.ordinary_anywhere.canceling = false;
        match result {
            Ok(answer) if !canceled && complete_answer => {
                self.ordinary_anywhere.conversation.complete_ordinary_turn(job.input, answer);
                self.ordinary_anywhere.status = "完成。".into();
                if let Err(error) = self.record_registered_use(job.launcher_use, true) {
                    self.ordinary_anywhere.status = format!("回答已完成；最近使用未保存：{error}");
                }
            }
            result => {
                let error = if canceled { "已取消；仅保留已收到的内容。".into() }
                    else { result.err().unwrap_or_else(|| "本次回答未完整结束。".into()) };
                self.ordinary_anywhere.conversation.mark_incomplete(error.clone());
                let native_edit = self.anywhere_question.as_ref()
                    .filter(|w| w.ordinary_session() == Some(owner.session));
                let safe_draft = match native_edit {
                    Some(window) => match window.raw_question() {
                        Ok(draft) => { self.ordinary_anywhere.conversation.draft = draft; true }
                        Err(_) => false,
                    },
                    None => true,
                };
                if safe_draft && self.ordinary_anywhere.conversation.draft.is_empty() {
                    self.ordinary_anywhere.conversation.draft = job.input;
                    if let Some(window) = native_edit { set(window.editor(), &lines(&self.ordinary_anywhere.conversation.draft)); }
                }
                self.ordinary_anywhere.status = error;
            }
        }
        self.sync_ordinary_composer(true, false);
    }

    fn copy_ordinary_answer(&self, receipt: Receipt) -> Res<()> {
        let content = self.ordinary_answer()?;
        let sequence = receipt.clipboard_sequence.ok_or("剪贴板已改变，没有复制。")?;
        if self.paste_busy || self.object_copy_busy { return Err("其他剪贴板操作仍在进行。".into()); }
        let window = self.anywhere_question.as_ref().ok_or("AI Anywhere 已关闭。")?;
        native::copy_if_unchanged(window.hwnd(), content, sequence, || {
            let session = self.ordinary_anywhere.session;
            receipt.action == QuestionAction::CopyReply && receipt.ordinary == Some(session)
                && !self.quit && !self.paste_busy && !self.object_copy_busy
                && self.require_anywhere_use_enabled().is_ok()
                && window.ordinary_is_showing(session) && window.current(receipt)
                && self.ordinary_answer().as_ref() == Ok(&content)
                && !has_pending_session_event_since(0)
        })?;
        window.status(if self.ordinary_anywhere.conversation.incomplete() { "已复制收到的部分。" } else { "已复制回答。" });
        Ok(())
    }

    fn save_ordinary_answer(&self, receipt: Receipt) -> Res<()> {
        let content = self.ordinary_answer()?;
        let window = self.anywhere_question.as_ref().ok_or("AI Anywhere 已关闭。")?;
        if Self::save_anywhere_text(window.hwnd(), content, || {
            if self.quit || has_pending_session_event_since(0) || !window.current(receipt)
                || self.ordinary_answer().as_ref() != Ok(&content)
            {
                return Err("提问窗口或回答已改变，未保存。".into());
            }
            self.require_anywhere_use_enabled()
        })? {
            window.status(if self.ordinary_anywhere.conversation.incomplete() { "已保存收到的部分。" } else { "已保存回答。" });
        }
        Ok(())
    }
}

impl App {
    pub(super) fn exercise_ordinary_anywhere(&mut self) -> bool {
        // Own profile, no account credentials. A manual --smoke run never
        // starts even the loopback worker or accesses the clipboard.
        if !self.test || self.busy.is_some() { return false; }
        struct TempConfig(PathBuf);
        impl Drop for TempConfig {
            fn drop(&mut self) {
                let _ = std::fs::remove_file(self.0.join("config.json"));
                let _ = std::fs::remove_dir(&self.0);
            }
        }
        let original_settings = self.settings.clone();
        let original_registry = std::mem::take(&mut self.registry);
        let original_config = self.config.clone();
        let original_revision = self.config_revision.take();
        let original_conv = std::mem::take(&mut self.conv);
        let original_recent = std::mem::take(&mut self.recent);
        let original_window = self.anywhere_question.take();
        let original_ordinary = std::mem::take(&mut self.ordinary_anywhere);
        let hosted = std::env::var_os("QINGDOCK_CI_CAPTURE").is_some()
            && std::env::var("GITHUB_ACTIONS").as_deref() == Ok("true")
            && std::env::var("RUNNER_ENVIRONMENT").as_deref() == Ok("github-hosted");
        let native_key = |app: &mut App, hwnd, key| {
            unsafe { SetFocus(hwnd); }
            app.dispatch_native_message(&MSG { hwnd, message: WM_KEYDOWN, wParam: usize::from(key),
                ..unsafe { std::mem::zeroed() } });
        };
        let wake = MSG { hwnd: self.h, message: WM_NULL, ..unsafe { std::mem::zeroed() } };
        let start = self.next;
        const HOST_DRAFT: &str = "宿主未发送🪶\r\n第二行";
        const HOST_ANSWER: &str = "宿主已收到的回答";
        self.conv.draft = HOST_DRAFT.into();
        self.conv.last = HOST_ANSWER.into();
        let passed = (|| -> Option<bool> {
            let nonce = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).ok()?.as_nanos();
            let path = std::env::temp_dir().join(format!("qd-ordinary-{}-{nonce}", std::process::id()));
            std::fs::create_dir(&path).ok()?;
            let owned = TempConfig(path);
            const SYSTEM: &str = "仅随显式请求发送的合成系统指令。";
            let (provider, loopback) = if hosted {
                let (provider, trace) = smoke::ordinary_loopback(SYSTEM).ok()?;
                (provider, Some(trace))
            } else {
                (Provider { id: "ordinary-local-fixture".into(), model: "owned-fixture".into(),
                    url: "http://127.0.0.1:1/v1/chat/completions".into(), token_env: None }, None)
            };
            let preset = Preset { history_id: None, name: "合成预设".into(), keyword: "qd-fixture".into(),
                system_prompt: SYSTEM.into(), provider: Some(provider.id.clone()),
                web_url: None, quick_reply: true, text_dispatch: None };
            self.settings.providers = vec![provider.clone()];
            self.settings.presets = vec![preset.clone()];
            self.settings.auto_translate = false;
            self.config = owned.0.join("config.json");
            std::fs::write(&self.config, serde_json::to_vec(&self.settings).ok()?).ok()?;
            self.config_revision = ConfigRevision::read(&self.config).ok();
            self.registry = Registry::load(&self.settings, &owned.0, &owned.0);

            self.prepare_ordinary_session(Some(preset)).ok()?;
            self.reveal_ordinary_composer().ok()?;
            let (frame, edit, output, send_action, settings, use_tab, expand, cancel) = {
                let w = self.anywhere_question.as_ref()?;
                (w.hwnd(), w.editor(), w.output(), w.action_control(QuestionAction::Send),
                    w.action_control(QuestionAction::Settings), w.action_control(QuestionAction::Use),
                    w.action_control(QuestionAction::Preview), w.action_control(QuestionAction::Cancel))
            };
            let session = self.ordinary_anywhere.session;
            let opened = unsafe { GetWindow(frame, GW_OWNER).is_null() && GetForegroundWindow() == frame
                && GetFocus() == edit && frame != self.h };
            let no_request = self.next == start && self.busy.is_none()
                && loopback.as_ref().is_none_or(smoke::LoopbackProbe::awaiting_first_request);
            const DRAFT: &str = "新问题🦊\r\n保留第二行";
            set(edit, DRAFT);
            send(edit, EM_SETSEL, 1, 4);
            native_key(self, settings, VK_RETURN);
            let settings_seen = self.anywhere_question.as_ref().is_some_and(|w| w.hwnd() == frame && w.settings_open());
            native_key(self, use_tab, VK_RETURN);
            let settings_preserved = settings_seen && get(edit) == DRAFT && edit_selection(edit) == (1, 4)
                && unsafe { GetFocus() == edit } && self.next == start;

            self.reveal_launcher();
            self.capture_done(Ok("仅用于临时视图的合成背景 🦊".into()));
            self.dispatch_native_message(&wake);
            let row = self.items.iter().position(|(_, action)| matches!(action, Action::Registered(hit)
                if hit.id == plugins::ASK_ABOUT_SELECTION))?;
            self.select_row(row);
            let temporary = self.exercise_key(VK_RETURN, self.active_results(), false)
                && self.anywhere_question.as_ref().is_some_and(|w| w.hwnd() == frame && w.document().is_some()
                    && w.ordinary_session().is_none());
            native_key(self, edit, VK_ESCAPE);
            self.reveal_ordinary_composer().ok()?;
            let exact_recall = temporary && self.anywhere_question.as_ref().is_some_and(|w|
                w.hwnd() == frame && w.ordinary_is_showing(session))
                && get(edit) == DRAFT && edit_selection(edit) == (1, 4) && unsafe { GetFocus() == edit }
                && self.next == start;

            let mut transport = None;
            let mut expansion = None;
            let mut cancellation = None;
            if let Some(probe) = loopback {
                set(edit, smoke::QUESTION);
                native_key(self, send_action, VK_RETURN);
                let first = self.pump_paste_test(3500, |app| app.busy.is_none())
                    && self.next == start + 1 && self.ordinary_answer().as_deref() == Ok(smoke::FIRST);
                // Existing Quick presentation in this same window; ordinary
                // explicit native Send is exercised above, never by prefill.
                let next = first && self.send_ordinary_turn(session, smoke::CONTINUED.into(),
                    provider, None, true).is_ok();
                let second = next && self.pump_paste_test(3500, |app| app.busy.is_none())
                    && self.next == start + 2 && self.ordinary_answer().as_deref() == Ok(smoke::SECOND)
                    && self.ordinary_anywhere.quick;
                let server = probe.finish(second);
                transport = Some(first && second && server.state == "served");
                if second {
                    send(output, EM_SETSEL, 1, 3);
                    native_key(self, expand, VK_RETURN);
                    expansion = Some(!self.ordinary_anywhere.quick && get(output) == smoke::SECOND
                        && edit_selection(output) == (1, 3) && unsafe { GetFocus() == output } && self.next == start + 2);

                    let owner = OrdinaryOwner { session, request: self.next + 1 };
                    let (id, stop) = self.begin_anywhere_target(Job::Assistant, "测试取消".into(),
                        None, Some(ReplyTarget::Ordinary(owner))).ok()?;
                    self.ordinary_anywhere.conversation.begin_ordinary_turn("测试取消");
                    self.ordinary_anywhere.pending = Some(owner);
                    self.sync_ordinary_composer(true, true);
                    set(edit, "比已提交问题更新的草稿");
                    self.bridge.send(Worker::Chunk(id, "收到的部分".into()));
                    self.workers();
                    native_key(self, cancel, VK_RETURN);
                    self.bridge.send(Worker::Chunk(id, "取消以后不能更新".into()));
                    self.bridge.send(Worker::Done(id, Ok("不得替换部分回答".into()), true));
                    self.workers();
                    self.bridge.send(Worker::Chunk(id, "不得回写已退役请求".into()));
                    self.workers();
                    cancellation = Some(stop.load(Ordering::Relaxed) && self.busy.is_none()
                        && self.ordinary_anywhere.pending.is_none() && self.ordinary_anywhere.conversation.incomplete()
                        && self.ordinary_answer().as_deref() == Ok("收到的部分")
                        && get(edit) == "比已提交问题更新的草稿");
                }
                Self::record_smoke(format_args!("ordinary Anywhere owned loopback: first={first} second={second} server={}/{}", server.stage, server.state));
            }
            let host_untouched = self.conv.preset.is_none() && self.conv.draft == HOST_DRAFT
                && self.conv.last == HOST_ANSWER && self.recent.list().next().is_none();
            Self::record_smoke(format_args!(
                "ordinary Anywhere: opened={opened} no_request={no_request} settings_preserved={settings_preserved} same_frame_recall={exact_recall} host_untouched={host_untouched} loopback={transport:?} expanded={expansion:?} canceled={cancellation:?}"
            ));
            Some(opened && no_request && settings_preserved && exact_recall && host_untouched && (!hosted
                || (transport == Some(true) && expansion == Some(true) && cancellation == Some(true))))
        })() == Some(true);
        if self.busy.as_ref().is_some_and(|job| matches!(job.anywhere, Some(ReplyTarget::Ordinary(_)))) {
            if let Some(job) = self.busy.take() { job.cancel.store(true, Ordering::Relaxed); }
        }
        self.retire_detached_question();
        self.anywhere_question = original_window;
        self.ordinary_anywhere = original_ordinary;
        self.settings = original_settings;
        self.registry = original_registry;
        self.config = original_config;
        self.config_revision = original_revision;
        self.conv = original_conv;
        self.recent = original_recent;
        self.switch(View::Home);
        self.reveal();
        passed
    }
}
