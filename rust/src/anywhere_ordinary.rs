//! The native ordinary AI Anywhere lane owns its draft and reply state.
//! It shares only the App's existing job broker, not the host conversation.
use super::*;
use crate::anywhere_question_window::{Action as QuestionAction, Receipt};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct OrdinaryOwner {
    session: u64,
    pub(super) request: u64,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum ReplyTarget {
    Temporary(ReplyOwner),
    Ordinary(OrdinaryOwner),
}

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
    pub(crate) can_choose_model: bool,
    pub(crate) pending: Option<OrdinaryOwner>,
    pub(crate) canceling: bool,
    pub(crate) partial: bool,
    pub(crate) exportable: bool,
}

#[derive(Default)]
pub(super) struct OrdinaryLane {
    session: u64,
    conversation: Conversation,
    model: Option<Provider>,
    bookmark: Option<WorkspaceBookmark>,
    pending: Option<OrdinaryOwner>,
    canceling: bool,
    quick: bool,
    status: String,
}

impl App {
    fn saved_ordinary_provider(settings: &Settings, chosen: &Provider) -> bool {
        let mut matches = settings
            .providers
            .iter()
            .filter(|provider| provider.id.eq_ignore_ascii_case(&chosen.id));
        matches.next() == Some(chosen) && matches.next().is_none()
    }

    fn checked_ordinary_provider(&self, chosen: &Provider) -> Res<()> {
        self.require_anywhere_use_enabled()?;
        let disk = ConfigRevision::read(&self.config)?.settings()?;
        if !Self::saved_ordinary_provider(&self.settings, chosen)
            || !Self::saved_ordinary_provider(&disk, chosen)
        {
            return Err("模型连接已改变。请重新选择模型，旧对话不会发送。".into());
        }
        anywhere_integration::attachment_destination(chosen)?;
        Ok(())
    }

    fn ordinary_paint(&self) -> OrdinaryPaint {
        let lane = &self.ordinary_anywhere;
        let available = self.registry.enabled(plugins::ANYWHERE);
        let destination = lane
            .model
            .as_ref()
            .filter(|p| available && Self::saved_ordinary_provider(&self.settings, p))
            .and_then(|p| anywhere_integration::attachment_destination(p).ok())
            .map(|(origin, model, _)| format!("{model} @ {origin}"));
        let can_send = destination.is_some();
        OrdinaryPaint {
            session: lane.session,
            title: "AI Anywhere · 提问".into(),
            destination: destination.unwrap_or_else(|| {
                if !available {
                    "AI Anywhere 已停用，仍可管理设置。".into()
                } else if lane.model.is_some() {
                    "模型连接已改变，请重新选择。".into()
                } else {
                    "先从「模型」选择连接。没有可用连接时，可在设置中添加。".into()
                }
            }),
            status: lane.status.clone(),
            quick: lane.quick,
            can_send,
            can_choose_model: available && lane.pending.is_none(),
            pending: lane.pending,
            canceling: lane.canceling,
            partial: lane.conversation.incomplete(),
            exportable: self.ordinary_answer().is_ok(),
        }
    }

    fn ordinary_answer(&self) -> Res<&str> {
        if self.ordinary_anywhere.pending.is_some() {
            return Err("回答尚未结束，不能整段复制或保存。".into());
        }
        if self.ordinary_anywhere.conversation.last.trim().is_empty() {
            return Err("没有可以复制或保存的回答。".into());
        }
        Ok(&self.ordinary_anywhere.conversation.last)
    }

    /// Named Home Tools entry or the exact current confirmed-empty Panel row.
    /// Opening a local editor supplies neither a model nor a question.
    pub(super) fn open_ordinary_from_host(&mut self, pick: Option<&plugins::Match>) -> Res<()> {
        let stamp = self.action_stamp();
        let session = self.pick_session();
        let generation = self.pick_generation;
        let origin = self.pick_origin;
        let current = |app: &Self| {
            if app.quit
                || stamp != app.action_stamp()
                || unsafe { IsWindowVisible(app.h) } == 0
                || has_pending_session_event_since(0)
                || EVENTS.with(|events| {
                    events
                        .borrow()
                        .iter()
                        .any(|event| matches!(event, Event::Tray(_)))
                })
            {
                return false;
            }
            if let Some(hit) = pick {
                app.view == View::Pick
                    && app.selection_read.is_none()
                    && app.pick_session() == session
                    && app.pick_generation == generation
                    && app.items_pick_session == Some(session)
                    && app.pick_origin == origin
                    && !has_pending_pick_change(&app.hotkeys)
                    && app.pick_input().as_ref() == Ok(&HostInput::None)
                    && app.pick_selection_item_kinds().is_empty()
                    && hit.surface == Surface::Selection
                    && hit.id == "core/panel/conversation"
                    && matches!(hit.run, Run::OpenConversation)
                    && matches!(app.items.get(app.selected_row() as usize),
                        Some((_, Action::Registered(item))) if item.as_ref() == hit)
            } else {
                app.view == View::Home
            }
        };
        let changed = || "原入口已改变，没有打开 AI 对话。".to_owned();
        if !current(self) || unsafe { GetForegroundWindow() } != self.h {
            return Err(changed());
        }
        self.require_anywhere_use_enabled()?;
        if self
            .anywhere_question
            .as_ref()
            .is_some_and(|w| w.document().is_some())
        {
            return Err("已有临时提问。请先完成或关闭，原草稿未被替换。".into());
        }
        self.ensure_anywhere_frame()?;
        if !current(self) || unsafe { GetForegroundWindow() } != self.h {
            return Err(changed());
        }
        if self.ordinary_anywhere.session == 0 {
            self.ordinary_anywhere.session = 1;
        }
        let was_visible = self
            .anywhere_question
            .as_ref()
            .is_some_and(QuestionWindow::frame_visible);
        self.reveal_ordinary_composer()?;
        if !current(self)
            || !self
                .anywhere_question
                .as_ref()
                .is_some_and(QuestionWindow::foreground)
        {
            if !was_visible {
                if let Some(window) = self.anywhere_question.as_ref().filter(|w| w.foreground()) {
                    window.hide_ordinary_for_recall();
                }
            }
            return Err(changed());
        }
        if pick.is_some() {
            self.dismiss();
        } else {
            show(self.h, false);
        }
        Ok(())
    }

    pub(super) fn ordinary_has_foreground(&self) -> bool {
        let session = self.ordinary_anywhere.session;
        session != 0
            && self
                .anywhere_question
                .as_ref()
                .is_some_and(|window| window.foreground() && window.ordinary_is_showing(session))
    }

    fn reveal_ordinary_composer(&mut self) -> Res<()> {
        self.ensure_anywhere_frame()?;
        let state = self.ordinary_paint();
        let window = self.anywhere_question.as_mut().unwrap();
        let was_visible = window.frame_visible();
        window.reveal();
        if !window.foreground() {
            if !was_visible {
                window.abandon_unopened();
            }
            return Err("Windows 未切到 AI Anywhere。".into());
        }
        window.park_settings(&self.settings);
        window.show_ordinary(
            state,
            &self.ordinary_anywhere.conversation.draft,
            &self.ordinary_anywhere.conversation.last,
            self.ordinary_anywhere.bookmark,
        )?;
        self.sync_ordinary_composer(false, false);
        Ok(())
    }

    pub(super) fn park_ordinary_composer(&mut self) -> Res<()> {
        let Some(window) = &mut self.anywhere_question else {
            return Ok(());
        };
        if window
            .ordinary_session()
            .is_some_and(|session| session != self.ordinary_anywhere.session)
        {
            return Err("AI Anywhere 会话已切换。".into());
        }
        if let Some((session, draft, bookmark)) = window.park_ordinary(&self.settings)? {
            if session != self.ordinary_anywhere.session {
                return Err("AI Anywhere 会话已切换。".into());
            }
            self.ordinary_anywhere.conversation.draft = draft;
            self.ordinary_anywhere.bookmark = Some(bookmark);
        }
        Ok(())
    }

    pub(super) fn sync_ordinary_composer(&mut self, render: bool, follow_new: bool) {
        let session = self.ordinary_anywhere.session;
        if !self
            .anywhere_question
            .as_ref()
            .is_some_and(|w| w.ordinary_session() == Some(session))
        {
            return;
        }
        let paint = self.ordinary_paint();
        let window = self.anywhere_question.as_mut().unwrap();
        window.install_ordinary_status(paint);
        if render {
            window.render_ordinary_answer(
                session,
                &self.ordinary_anywhere.conversation.last,
                follow_new,
            );
        }
    }

    pub(super) fn apply_ordinary_action(&mut self, receipt: Receipt) -> Res<()> {
        let Some(session) = receipt.ordinary else {
            return Ok(());
        };
        if self.quit
            || session != self.ordinary_anywhere.session
            || has_pending_session_event_since(0)
            || !self
                .anywhere_question
                .as_ref()
                .is_some_and(|w| w.ordinary_is_showing(session) && w.current(receipt))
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
            QuestionAction::Model => self.choose_ordinary_model(receipt),
            QuestionAction::Send => {
                let raw = self.anywhere_question.as_ref().unwrap().raw_question()?;
                let provider = self
                    .ordinary_anywhere
                    .model
                    .clone()
                    .ok_or("请先选择模型。")?;
                self.checked_ordinary_provider(&provider)?;
                let mut typed = String::new();
                let input = ai_submission(&mut typed, Some(raw.clone()), false)?;
                let current = self.anywhere_question.as_ref().is_some_and(|w| {
                    w.ordinary_is_showing(session)
                        && w.current(receipt)
                        && w.raw_question().as_ref() == Ok(&raw)
                });
                if !current || Self::ordinary_modal_stale() {
                    return Ok(());
                }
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
                    if follows_tail {
                        send(window.output(), WM_VSCROLL, SB_BOTTOM as usize, 0);
                    }
                    if start == end {
                        window.focus_ordinary_after_recall();
                    } else if window.foreground() {
                        unsafe {
                            SetFocus(window.output());
                        }
                        if window.foreground() && unsafe { GetFocus() == window.output() } {
                            send(window.output(), EM_SETSEL, start as usize, end as isize);
                        }
                    }
                }
                Ok(())
            }
            QuestionAction::Cancel => {
                if let Some(owner) = self
                    .ordinary_anywhere
                    .pending
                    .filter(|o| o.session == session)
                {
                    if let Some(active) = self.busy.as_ref().filter(|j| {
                        !j.is_stale()
                            && j.kind == Job::Assistant
                            && j.anywhere == Some(ReplyTarget::Ordinary(owner))
                    }) {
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

    fn ordinary_modal_stale() -> bool {
        has_pending_session_event_since(0)
            || EVENTS.with(|events| {
                events
                    .borrow()
                    .iter()
                    .any(|event| matches!(event, Event::Tray(_)))
            })
    }

    fn choose_ordinary_model(&mut self, receipt: Receipt) -> Res<()> {
        if self.ordinary_anywhere.pending.is_some() {
            return Ok(());
        }
        let window = self
            .anywhere_question
            .as_ref()
            .filter(|w| w.current(receipt))
            .ok_or("提问已改变。")?;
        let draft = window.raw_question()?;
        let disk = ConfigRevision::read(&self.config)?.settings()?;
        let options = self
            .settings
            .providers
            .iter()
            .filter_map(|provider| {
                if !Self::saved_ordinary_provider(&self.settings, provider)
                    || !Self::saved_ordinary_provider(&disk, provider)
                {
                    return None;
                }
                let (origin, model, alias) =
                    anywhere_integration::attachment_destination(provider).ok()?;
                Some((provider, format!("{model} @ {origin} · {alias}")))
            })
            .collect::<Vec<_>>();
        if options.is_empty() {
            return Err("没有可用的模型连接。请在「设置」中添加或检查。".into());
        }
        let mut anchor = RECT::default();
        let chosen = unsafe {
            if GetWindowRect(window.action_control(QuestionAction::Model), &mut anchor) == 0 {
                return Ok(());
            }
            let menu = CreatePopupMenu();
            if menu.is_null() {
                return Err("无法打开模型菜单。".into());
            }
            let ok = options
                .iter()
                .enumerate()
                .all(|(index, (provider, label))| {
                    let check = if self.ordinary_anywhere.model.as_ref() == Some(*provider) {
                        MF_CHECKED
                    } else {
                        MF_UNCHECKED
                    };
                    AppendMenuW(menu, MF_STRING | check, index + 1, wide(label).as_ptr()) != 0
                });
            let id = if ok {
                TrackPopupMenu(
                    menu,
                    TPM_RETURNCMD | TPM_RIGHTBUTTON,
                    anchor.left,
                    anchor.bottom,
                    0,
                    window.hwnd(),
                    null(),
                )
            } else {
                0
            };
            DestroyMenu(menu);
            if !ok {
                return Err("无法显示模型连接。".into());
            }
            id
        };
        let Some((provider, _)) = usize::try_from(chosen)
            .ok()
            .and_then(|id| id.checked_sub(1))
            .and_then(|index| options.get(index))
        else {
            return Ok(());
        };
        let chosen = (**provider).clone();
        self.commit_ordinary_model(receipt, chosen, &draft)
    }

    fn commit_ordinary_model(
        &mut self,
        receipt: Receipt,
        provider: Provider,
        draft: &str,
    ) -> Res<()> {
        let session = self.ordinary_anywhere.session;
        let current = |app: &Self| {
            receipt.action == QuestionAction::Model
                && receipt.ordinary == Some(session)
                && !app.quit
                && !Self::ordinary_modal_stale()
                && app.ordinary_anywhere.pending.is_none()
                && app.anywhere_question.as_ref().is_some_and(|w| {
                    w.ordinary_is_showing(session)
                        && w.current(receipt)
                        && w.raw_question().as_deref().ok() == Some(draft)
                })
        };
        if !current(self) {
            return Ok(());
        }
        self.checked_ordinary_provider(&provider)?;
        if !current(self) || self.ordinary_anywhere.model.as_ref() == Some(&provider) {
            return Ok(());
        }
        let lane = &mut self.ordinary_anywhere;
        let replacing = lane.model.is_some();
        lane.model = Some(provider);
        lane.conversation = Conversation::default();
        lane.conversation.draft = draft.to_owned();
        lane.bookmark = None;
        lane.status = if replacing {
            "模型已更换，当前草稿保留，旧对话不再发送。".into()
        } else {
            "模型已选择，尚未发送。".into()
        };
        if let Some(window) = &mut self.anywhere_question {
            window.invalidate_ordinary_actions(session);
        }
        self.sync_ordinary_composer(true, false);
        Ok(())
    }

    fn send_ordinary_turn(
        &mut self,
        session: u64,
        input: String,
        provider: Provider,
        launcher_use: Option<RegisteredId>,
        quick: bool,
    ) -> Res<()> {
        if session != self.ordinary_anywhere.session || self.ordinary_anywhere.pending.is_some() {
            return Err("AI Anywhere 会话已切换，或仍在生成。".into());
        }
        if self.ordinary_anywhere.conversation.text.len() >= MAX_TRANSCRIPT_BEFORE_SEND {
            return Err("本次对话过长，未发送；当前草稿和回答仍保留。".into());
        }
        let request = self.next.checked_add(1).ok_or("请求数量过多。")?;
        let owner = OrdinaryOwner { session, request };
        // Only this local conversation is included. A connection change resets
        // its old context before the new destination can receive a request.
        let messages = self.ordinary_anywhere.conversation.request(&input);
        let (id, stop) = self.begin_anywhere_target(
            Job::Assistant,
            input.clone(),
            None,
            Some(ReplyTarget::Ordinary(owner)),
        )?;
        if let Some(active) = &mut self.busy {
            active.launcher_use = launcher_use;
        }
        self.ordinary_anywhere.pending = Some(owner);
        self.ordinary_anywhere.quick = quick;
        self.ordinary_anywhere.status = "正在生成…".into();
        self.ordinary_anywhere.canceling = false;
        self.ordinary_anywhere
            .conversation
            .begin_ordinary_turn(&input);
        if let Some(window) = self
            .anywhere_question
            .as_ref()
            .filter(|w| w.ordinary_is_showing(session))
        {
            set(window.editor(), "");
        }
        self.sync_ordinary_composer(true, true);
        if quick {
            if let Some(window) = self
                .anywhere_question
                .as_ref()
                .filter(|w| w.ordinary_is_showing(session))
            {
                window.focus_ordinary_after_recall();
            }
        }
        self.spawn_question_worker(Job::Assistant, provider, messages, None, false, id, stop);
        Ok(())
    }

    pub(super) fn append_ordinary_answer(&mut self, owner: OrdinaryOwner, text: &str) {
        if self.ordinary_anywhere.pending != Some(owner)
            || owner.session != self.ordinary_anywhere.session
            || self.ordinary_anywhere.canceling
        {
            return;
        }
        self.ordinary_anywhere
            .conversation
            .append_ordinary_chunk(text);
        // Streaming UI work stays on the existing batched Worker callback.
        // Don't repaint buttons, model labels, or layout for every chunk.
        if let Some(window) = &mut self.anywhere_question {
            window.render_ordinary_answer(
                owner.session,
                &self.ordinary_anywhere.conversation.last,
                false,
            );
        }
    }

    pub(super) fn finish_ordinary_answer(
        &mut self,
        owner: OrdinaryOwner,
        job: Active,
        result: Res<String>,
        complete_answer: bool,
    ) {
        if self.ordinary_anywhere.pending != Some(owner)
            || owner.session != self.ordinary_anywhere.session
            || job.id != owner.request
        {
            return;
        }
        self.ordinary_anywhere.pending = None;
        let canceled = job.cancel.load(Ordering::Relaxed) || self.ordinary_anywhere.canceling;
        self.ordinary_anywhere.canceling = false;
        match result {
            Ok(answer) if !canceled && complete_answer => {
                self.ordinary_anywhere
                    .conversation
                    .complete_ordinary_turn(job.input, answer);
                self.ordinary_anywhere.status = "完成。".into();
                if let Err(error) = self.record_registered_use(job.launcher_use, true) {
                    self.ordinary_anywhere.status = format!("回答已完成；最近使用未保存：{error}");
                }
            }
            result => {
                let error = if canceled {
                    "已取消；仅保留已收到的内容。".into()
                } else {
                    result
                        .err()
                        .unwrap_or_else(|| "本次回答未完整结束。".into())
                };
                self.ordinary_anywhere
                    .conversation
                    .mark_incomplete(error.clone());
                let native_edit = self
                    .anywhere_question
                    .as_ref()
                    .filter(|w| w.ordinary_session() == Some(owner.session));
                let safe_draft = match native_edit {
                    Some(window) => match window.raw_question() {
                        Ok(draft) => {
                            self.ordinary_anywhere.conversation.draft = draft;
                            true
                        }
                        Err(_) => false,
                    },
                    None => true,
                };
                if safe_draft && self.ordinary_anywhere.conversation.draft.is_empty() {
                    self.ordinary_anywhere.conversation.draft = job.input;
                    if let Some(window) = native_edit {
                        set(
                            window.editor(),
                            &lines(&self.ordinary_anywhere.conversation.draft),
                        );
                    }
                }
                self.ordinary_anywhere.status = error;
            }
        }
        self.sync_ordinary_composer(true, false);
    }

    fn copy_ordinary_answer(&self, receipt: Receipt) -> Res<()> {
        let content = self.ordinary_answer()?;
        let sequence = receipt
            .clipboard_sequence
            .ok_or("剪贴板已改变，没有复制。")?;
        if self.paste_busy || self.object_copy_busy {
            return Err("其他剪贴板操作仍在进行。".into());
        }
        let window = self
            .anywhere_question
            .as_ref()
            .ok_or("AI Anywhere 已关闭。")?;
        native::copy_if_unchanged(window.hwnd(), content, sequence, || {
            let session = self.ordinary_anywhere.session;
            receipt.action == QuestionAction::CopyReply
                && receipt.ordinary == Some(session)
                && !self.quit
                && !self.paste_busy
                && !self.object_copy_busy
                && self.require_anywhere_use_enabled().is_ok()
                && window.ordinary_is_showing(session)
                && window.current(receipt)
                && self.ordinary_answer().as_ref() == Ok(&content)
                && !has_pending_session_event_since(0)
        })?;
        window.status(if self.ordinary_anywhere.conversation.incomplete() {
            "已复制收到的部分。"
        } else {
            "已复制回答。"
        });
        Ok(())
    }

    fn save_ordinary_answer(&self, receipt: Receipt) -> Res<()> {
        let content = self.ordinary_answer()?;
        let window = self
            .anywhere_question
            .as_ref()
            .ok_or("AI Anywhere 已关闭。")?;
        if Self::save_anywhere_text(window.hwnd(), content, || {
            if self.quit
                || has_pending_session_event_since(0)
                || !window.current(receipt)
                || self.ordinary_answer().as_ref() != Ok(&content)
            {
                return Err("提问窗口或回答已改变，未保存。".into());
            }
            self.require_anywhere_use_enabled()
        })? {
            window.status(if self.ordinary_anywhere.conversation.incomplete() {
                "已保存收到的部分。"
            } else {
                "已保存回答。"
            });
        }
        Ok(())
    }
}

impl App {
    pub(super) fn exercise_ordinary_anywhere(&mut self) -> bool {
        // Own profile, no account credentials. A manual --smoke run never
        // starts even the loopback worker or accesses the clipboard.
        if !self.test || self.busy.is_some() {
            return false;
        }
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
            unsafe {
                SetFocus(hwnd);
            }
            app.dispatch_native_message(&MSG {
                hwnd,
                message: WM_KEYDOWN,
                wParam: usize::from(key),
                ..unsafe { std::mem::zeroed() }
            });
        };
        let wake = MSG {
            hwnd: self.h,
            message: WM_NULL,
            ..unsafe { std::mem::zeroed() }
        };
        let start = self.next;
        const HOST_DRAFT: &str = "宿主未发送🪶\r\n第二行";
        const HOST_ANSWER: &str = "宿主已收到的回答";
        self.conv.draft = HOST_DRAFT.into();
        self.conv.last = HOST_ANSWER.into();
        let mut phase = "fixture_setup";
        let passed = (|| -> Option<bool> {
            let nonce = std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .ok()?
                .as_nanos();
            let path =
                std::env::temp_dir().join(format!("qd-ordinary-{}-{nonce}", std::process::id()));
            std::fs::create_dir(&path).ok()?;
            let owned = TempConfig(path);
            let (provider, loopback) = if hosted {
                let (provider, trace) = smoke::ordinary_loopback().ok()?;
                (provider, Some(trace))
            } else {
                (
                    Provider {
                        id: "ordinary-local-fixture".into(),
                        model: "owned-fixture".into(),
                        url: "http://127.0.0.1:1/v1/chat/completions".into(),
                        token_env: None,
                    },
                    None,
                )
            };
            self.settings.providers = vec![provider.clone()];
            self.settings.presets.clear();
            self.settings.auto_translate = false;
            self.config = owned.0.join("config.json");
            std::fs::write(&self.config, serde_json::to_vec(&self.settings).ok()?).ok()?;
            self.config_revision = ConfigRevision::read(&self.config).ok();
            self.registry = Registry::load(&self.settings, &owned.0, &owned.0);

            // Exercise the actual post-Tools command route; no menu pixels or
            // hardware keys are claimed by this owned fixture.
            self.event(Event::Command(NAV_ANSWER, 0)).ok()?;
            let (frame, edit, output, send_action, settings, use_tab, expand, cancel, model) = {
                let w = self.anywhere_question.as_ref()?;
                (
                    w.hwnd(),
                    w.editor(),
                    w.output(),
                    w.action_control(QuestionAction::Send),
                    w.action_control(QuestionAction::Settings),
                    w.action_control(QuestionAction::Use),
                    w.action_control(QuestionAction::Preview),
                    w.action_control(QuestionAction::Cancel),
                    w.action_control(QuestionAction::Model),
                )
            };
            let session = self.ordinary_anywhere.session;
            let opened = unsafe {
                GetWindow(frame, GW_OWNER).is_null()
                    && GetForegroundWindow() == frame
                    && GetFocus() == edit
                    && frame != self.h
            };
            let no_request = self.next == start
                && self.busy.is_none()
                && self.ordinary_anywhere.model.is_none()
                && unsafe {
                    windows_sys::Win32::UI::Input::KeyboardAndMouse::IsWindowEnabled(send_action)
                        == 0
                }
                && loopback
                    .as_ref()
                    .is_none_or(smoke::LoopbackProbe::awaiting_first_request);
            const DRAFT: &str = "新问题🦊\r\n保留第二行";
            set(edit, DRAFT);
            send(edit, EM_SETSEL, 1, 4);
            native_key(self, settings, VK_RETURN);
            let settings_seen = self
                .anywhere_question
                .as_ref()
                .is_some_and(|w| w.hwnd() == frame && w.settings_open());
            native_key(self, use_tab, VK_RETURN);
            let settings_preserved = settings_seen
                && get(edit) == DRAFT
                && edit_selection(edit) == (1, 4)
                && unsafe { GetFocus() == edit }
                && self.next == start;

            // Actually retain a non-Home Host page behind the foreground
            // ordinary frame. A callback that merely re-shows Host cannot pass.
            self.reveal_launcher();
            self.switch(View::Answer);
            set(self.edit, HOST_DRAFT);
            self.reveal_ordinary_composer().ok()?;
            self.dispatch_native_message(&wake);
            let retained_answer = self.view == View::Answer
                && get(self.edit) == HOST_DRAFT
                && self.ordinary_has_foreground()
                && unsafe { GetFocus() == edit };
            let temporary_hotkeys = hosted && self.hotkeys.empty();
            if temporary_hotkeys {
                self.hotkeys
                    .initial(self.h, [(0x4007, 0x86), (0x4007, 0x87)]);
            }
            let native_hotkey = self.hotkeys.fixture_message(0);
            let delivered = native_hotkey.map(|(id, combo)| unsafe {
                if PostMessageW(self.h, WM_HOTKEY, id, combo) == 0 {
                    return false;
                }
                let mut received: MSG = std::mem::zeroed();
                if PeekMessageW(&mut received, self.h, WM_HOTKEY, WM_HOTKEY, PM_REMOVE) == 0
                    || received.hwnd != self.h
                    || received.message != WM_HOTKEY
                    || received.wParam != id
                    || received.lParam != combo
                {
                    return false;
                }
                self.dispatch_native_message(&received);
                true
            });
            if temporary_hotkeys {
                self.hotkeys.clear(self.h);
            }
            let hotkey_home = delivered.map(|delivered| {
                retained_answer
                    && delivered
                    && self.view == View::Home
                    && self.conv.draft == HOST_DRAFT
                    && self.next == start
                    && unsafe { GetForegroundWindow() == self.h && GetFocus() == self.search }
            });
            Self::record_smoke(format_args!(
                "ordinary Anywhere launcher callback: retained_answer={retained_answer} delivered={delivered:?} home={hotkey_home:?}"));
            if hotkey_home != Some(true) {
                // Restore only setup for the remaining checks; never credit
                // a direct call as a registered hotkey acceptance.
                self.switch(View::Home);
                self.reveal_launcher();
            }
            // Switch out of an active Pick directly to the existing non-modal
            // editor. No action is selected; only the native activation can
            // dismiss the panel. This is an owned input, not a real capture.
            self.capture_done(Ok("合成选区".into()));
            let pick_session = self.pick_session();
            let moved = self.view == View::Pick
                && !self.pick_is_passive()
                && self.fixture_activate_existing_plugin(frame, edit);
            self.dispatch_native_message(&wake);
            let pick_hidden = moved
                && self.pick_session() != pick_session
                && unsafe {
                    IsWindowVisible(self.h) == 0
                        && GetForegroundWindow() == frame
                        && GetFocus() == edit
                }
                && get(edit) == DRAFT
                && edit_selection(edit) == (1, 4)
                && self.next == start
                && self.busy.is_none()
                && loopback
                    .as_ref()
                    .is_none_or(smoke::LoopbackProbe::awaiting_first_request);
            Self::record_smoke(format_args!(
                "independent plugin focus: anywhere_active_pick_hidden={pick_hidden}"
            ));
            phase = "confirmed_empty_panel_row";
            self.capture_done(Ok(String::new()));
            self.dispatch_native_message(&wake);
            let row = self.items.iter().position(|(_, action)| {
                matches!(action, Action::Registered(hit)
                if hit.id == "core/panel/conversation" && matches!(hit.run, Run::OpenConversation))
            })?;
            self.select_row(row);
            let pick_same_frame = self.exercise_key(VK_RETURN, self.active_results(), false)
                && self
                    .anywhere_question
                    .as_ref()
                    .is_some_and(|w| w.hwnd() == frame && w.ordinary_is_showing(session))
                && get(edit) == DRAFT
                && edit_selection(edit) == (1, 4)
                && self.next == start;
            send(frame, WM_CLOSE, 0, 0);
            self.dispatch_native_message(&wake);
            let closed = self
                .anywhere_question
                .as_ref()
                .is_some_and(|w| w.hwnd() == frame && !w.frame_visible());
            phase = "tools_reopen_after_close";
            self.reveal_launcher();
            let pending_session = has_pending_session_event_since(0);
            let pending_focus_loss = EVENTS.with(|events| {
                events
                    .borrow()
                    .iter()
                    .any(|event| matches!(event, Event::ForegroundLost(_)))
            });
            let home_before_reopen =
                self.view == View::Home && unsafe { GetForegroundWindow() == self.h };
            // Hiding the last visible window can enqueue ForegroundLost after
            // the close dispatch's drain. Give Home's real activation events
            // their usual pump before delivering a fresh Tools command.
            self.dispatch_native_message(&wake);
            let home_settled = !self.quit
                && self.view == View::Home
                && unsafe { GetForegroundWindow() == self.h && GetFocus() == self.search }
                && !Self::ordinary_modal_stale();
            let tools_posted = home_settled
                && unsafe { PostMessageW(self.h, WM_COMMAND, usize::from(NAV_ANSWER), 0) != 0 };
            let reopened = tools_posted
                && self.pump_paste_test(150, |app| {
                    app.anywhere_question.as_ref().is_some_and(|window| {
                        window.hwnd() == frame
                            && window.ordinary_is_showing(session)
                            && window.foreground()
                    })
                });
            Self::record_smoke(format_args!(
                "ordinary Anywhere Panel/close: panel_same_frame={pick_same_frame} close_seen={closed} home_before={home_before_reopen} pending_session={pending_session} pending_focus_loss={pending_focus_loss} home_settled={home_settled} tools_posted={tools_posted} tools_reopen={reopened}"));
            if !reopened {
                return None;
            }
            let close_recall = closed
                && get(edit) == DRAFT
                && edit_selection(edit) == (1, 4)
                && self
                    .anywhere_question
                    .as_ref()
                    .is_some_and(|w| w.hwnd() == frame && w.ordinary_is_showing(session));
            phase = "selected_text_panel_row";
            self.reveal_launcher();
            self.capture_done(Ok("仅用于临时视图的合成背景 🦊".into()));
            self.dispatch_native_message(&wake);
            let row = self.items.iter().position(|(_, action)| {
                matches!(action, Action::Registered(hit)
                if hit.id == plugins::ASK_ABOUT_SELECTION)
            })?;
            self.select_row(row);
            let temporary = self.exercise_key(VK_RETURN, self.active_results(), false)
                && self.anywhere_question.as_ref().is_some_and(|w| {
                    w.hwnd() == frame && w.document().is_some() && w.ordinary_session().is_none()
                });
            phase = "recall_after_temporary_escape";
            native_key(self, edit, VK_ESCAPE);
            let temporary_retired = self
                .anywhere_question
                .as_ref()
                .is_some_and(|window| window.document().is_none());
            let recalled = self.reveal_ordinary_composer();
            Self::record_smoke(format_args!(
                "ordinary Anywhere temporary: opened={temporary} retired={temporary_retired} recalled={}", recalled.is_ok()));
            recalled.ok()?;
            phase = "settle_after_temporary_escape";
            // An Escape that closed the last frame can leave the same
            // activation notification in the FIFO before the next gesture.
            self.dispatch_native_message(&wake);
            if !self.ordinary_has_foreground()
                || unsafe { GetFocus() } != edit
                || Self::ordinary_modal_stale()
            {
                return None;
            }
            let exact_recall = temporary
                && self
                    .anywhere_question
                    .as_ref()
                    .is_some_and(|w| w.hwnd() == frame && w.ordinary_is_showing(session))
                && get(edit) == DRAFT
                && edit_selection(edit) == (1, 4)
                && unsafe { GetFocus() == edit }
                && self.next == start;

            // The native popup itself is not driven by smoke. Exercise its
            // exact returned-provider commit under a real focused model button.
            phase = "initial_model_receipt";
            unsafe {
                SetFocus(model);
            }
            let model_receipt = self
                .anywhere_question
                .as_ref()?
                .ordinary_model_smoke_receipt();
            Self::record_smoke(format_args!(
                "ordinary Anywhere model admission: ordinary_foreground={} model_focus={} model_visible={} model_enabled={} receipt={}",
                self.ordinary_has_foreground(),
                unsafe { GetFocus() == model },
                unsafe { IsWindowVisible(model) != 0 },
                unsafe { windows_sys::Win32::UI::Input::KeyboardAndMouse::IsWindowEnabled(model) != 0 },
                model_receipt.is_some()));
            let model_receipt = model_receipt?;
            phase = "initial_model_commit";
            self.commit_ordinary_model(model_receipt, provider.clone(), DRAFT)
                .ok()?;
            let model_chosen_without_send = self.ordinary_anywhere.model.as_ref()
                == Some(&provider)
                && self.next == start
                && get(edit) == DRAFT
                && edit_selection(edit) == (1, 4)
                && loopback
                    .as_ref()
                    .is_none_or(smoke::LoopbackProbe::awaiting_first_request);
            let mut transport = None;
            let mut expansion = None;
            let mut cancellation = None;
            if let Some(probe) = loopback {
                set(edit, smoke::QUESTION);
                native_key(self, send_action, VK_RETURN);
                let first = self.pump_paste_test(3500, |app| app.busy.is_none())
                    && self.next == start + 1
                    && self.ordinary_answer().as_deref() == Ok(smoke::FIRST);
                // Existing Quick presentation in this same window; ordinary
                // explicit native Send is exercised above, never by prefill.
                let next = first
                    && self
                        .send_ordinary_turn(
                            session,
                            smoke::CONTINUED.into(),
                            provider.clone(),
                            None,
                            true,
                        )
                        .is_ok();
                let second = next
                    && self.pump_paste_test(3500, |app| app.busy.is_none())
                    && self.next == start + 2
                    && self.ordinary_answer().as_deref() == Ok(smoke::SECOND)
                    && self.ordinary_anywhere.quick;
                let server = probe.finish(second);
                transport = Some(first && second && server.state == "served");
                if second {
                    send(output, EM_SETSEL, 1, 3);
                    native_key(self, expand, VK_RETURN);
                    expansion = Some(
                        !self.ordinary_anywhere.quick
                            && get(output) == smoke::SECOND
                            && edit_selection(output) == (1, 3)
                            && unsafe { GetFocus() == output }
                            && self.next == start + 2,
                    );

                    phase = "synthetic_cancel_begin";
                    let owner = OrdinaryOwner {
                        session,
                        request: self.next + 1,
                    };
                    let (id, stop) = self
                        .begin_anywhere_target(
                            Job::Assistant,
                            "测试取消".into(),
                            None,
                            Some(ReplyTarget::Ordinary(owner)),
                        )
                        .ok()?;
                    self.ordinary_anywhere
                        .conversation
                        .begin_ordinary_turn("测试取消");
                    self.ordinary_anywhere.pending = Some(owner);
                    self.sync_ordinary_composer(true, true);
                    set(edit, "比已提交问题更新的草稿");
                    self.bridge.send(Worker::Chunk(id, "收到的部分".into()));
                    self.workers();
                    native_key(self, cancel, VK_RETURN);
                    self.bridge
                        .send(Worker::Chunk(id, "取消以后不能更新".into()));
                    self.bridge
                        .send(Worker::Done(id, Ok("不得替换部分回答".into()), true));
                    self.workers();
                    self.bridge
                        .send(Worker::Chunk(id, "不得回写已退役请求".into()));
                    self.workers();
                    cancellation = Some(
                        stop.load(Ordering::Relaxed)
                            && self.busy.is_none()
                            && self.ordinary_anywhere.pending.is_none()
                            && self.ordinary_anywhere.conversation.incomplete()
                            && self.ordinary_answer().as_deref() == Ok("收到的部分")
                            && get(edit) == "比已提交问题更新的草稿",
                    );
                }
                Self::record_smoke(format_args!(
                    "ordinary Anywhere owned loopback: first={first} second={second} server={}/{}",
                    server.stage, server.state
                ));
            }
            // Same alias, changed exact endpoint identity. No stale binding
            // can be sent; an explicit new selection keeps text and starts
            // with one plain user turn, even after the owned loopback turns.
            phase = "owned_endpoint_change";
            let mut changed = provider.clone();
            changed.url = if provider.endpoint().ok()?.port() == Some(1) {
                "http://127.0.0.1:2/v1/chat/completions"
            } else {
                "http://127.0.0.1:1/v1/chat/completions"
            }
            .into();
            self.settings.providers = vec![changed.clone()];
            std::fs::write(&self.config, serde_json::to_vec(&self.settings).ok()?).ok()?;
            let old_connection_blocked = self.checked_ordinary_provider(&provider).is_err();
            set(edit, DRAFT);
            send(edit, EM_SETSEL, 1, 4);
            phase = "replacement_model_receipt";
            unsafe {
                SetFocus(model);
            }
            let model_receipt = self
                .anywhere_question
                .as_ref()?
                .ordinary_model_smoke_receipt()?;
            phase = "replacement_model_commit";
            self.commit_ordinary_model(model_receipt, changed.clone(), DRAFT)
                .ok()?;
            phase = "aggregate";
            let turns = self.ordinary_anywhere.conversation.request("下一问");
            let reconnected_without_history = old_connection_blocked
                && self.ordinary_anywhere.model.as_ref() == Some(&changed)
                && turns.len() == 1
                && turns[0].role == "user"
                && turns[0].content == "下一问"
                && get(edit) == DRAFT
                && edit_selection(edit) == (1, 4);
            let host_untouched = self.conv.preset.is_none()
                && self.conv.draft == HOST_DRAFT
                && self.conv.last == HOST_ANSWER
                && self.recent.list().next().is_none();
            Self::record_smoke(format_args!(
                "ordinary Anywhere: opened={opened} no_request={no_request} settings_preserved={settings_preserved} home_hotkey={hotkey_home:?} callback={} panel_same_frame={pick_same_frame} close_recall={close_recall} temp_recall={exact_recall} chosen_no_send={model_chosen_without_send} reconnected_no_history={reconnected_without_history} host_untouched={host_untouched} loopback={transport:?} expanded={expansion:?} canceled={cancellation:?}", native_hotkey.is_some()
            ));
            Some(
                opened
                    && no_request
                    && settings_preserved
                    && retained_answer
                    && hotkey_home.unwrap_or(!hosted)
                    && pick_hidden
                    && pick_same_frame
                    && close_recall
                    && exact_recall
                    && model_chosen_without_send
                    && reconnected_without_history
                    && host_untouched
                    && (!hosted
                        || (transport == Some(true)
                            && expansion == Some(true)
                            && cancellation == Some(true))),
            )
        })() == Some(true);
        if !passed {
            Self::record_smoke(format_args!(
                "ordinary Anywhere early/failed phase: {phase}; host_foreground={} host_pick={} panel_ready={} has_rows={} ordinary_foreground={}",
                unsafe { GetForegroundWindow() == self.h }, self.view == View::Pick,
                self.items_pick_session == Some(self.pick_session()), !self.items.is_empty(),
                self.ordinary_has_foreground()));
        }
        if self
            .busy
            .as_ref()
            .is_some_and(|job| matches!(job.anywhere, Some(ReplyTarget::Ordinary(_))))
        {
            if let Some(job) = self.busy.take() {
                job.cancel.store(true, Ordering::Relaxed);
            }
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
