//! App-owned authority for the independent temporary Anywhere window.
//! The native window can't authorize a host selection, start a worker or
//! grant itself access to a model configuration.
use super::*;
use crate::{
    anywhere_question::{Document, DocumentId, ReplyOwner},
    anywhere_question_window::{Action as QuestionAction, QuestionWindow, Receipt},
    plugin_frame::FrameEvent,
};

pub(super) struct ContextPaste {
    pub(super) id: u64,
    receipt: Receipt,
    sequence: u32,
    deadline: std::time::Instant,
}

impl App {
    pub(super) fn detached_question_open(
        &mut self, text: String, source: core::QuestionContext, provider: Option<Provider>,
    ) -> Res<()> {
        let stamp = self.action_stamp();
        let caller = self.view;
        let focus = unsafe { GetFocus() };
        let current = |app: &Self| !app.quit && app.action_stamp() == stamp
            && app.view == caller && !has_pending_session_event_since(0)
            && unsafe { GetForegroundWindow() == app.h && IsWindowVisible(app.h) != 0
                && GetFocus() == focus && !focus.is_null()
                && (focus == app.h || IsChild(app.h, focus) != 0) };
        if !current(self) { return Err("原窗口或选区已改变，未打开临时提问。".into()); }
        self.require_question_plugin(source)?;
        if self.anywhere_question.is_none() {
            self.anywhere_question = Some(QuestionWindow::create(self.h, self.icon)?);
        }
        if !current(self) { return Err("原窗口或选区已改变，未打开临时提问。".into()); }
        let already_open = self.anywhere_question.as_ref().is_some_and(|target| target.document().is_some());
        let doc = if already_open { None } else {
            Some(Document::new(DocumentId::allocate(&mut self.next_anywhere_document)?, text, source, provider)?)
        };
        let target = self.anywhere_question.as_mut().unwrap();
        target.reveal();
        if !target.foreground() {
            target.abandon_unopened();
            return Err("Windows 未切到 AI Anywhere，未导入背景。请重试。".into());
        }
        if let Some(doc) = doc {
            target.show_document(doc)?;
        } else {
            // The old question remains intact. Restore the actual native
            // edit focus for a host-requested recall, without moving its range.
            target.focus_editor_on_recall();
            target.status("已有临时提问，未替换原问题或背景。");
        }
        self.remember();
        self.hide_after_open();
        // Do not focus a hidden Host control after focusing the question.
        // The next *explicit* Host summon resets a stale Answer page. Pick
        // already resets to Home in the existing launcher recall path.
        self.detached_return_home = caller == View::Answer;
        Ok(())
    }

    pub(super) fn retire_detached_question(&mut self) {
        self.cancel_detached_question_paste();
        if let Some(owner) = self.anywhere_question.as_mut().and_then(QuestionWindow::close) {
            if let Some(active) = self.busy.as_mut().filter(|x| x.anywhere == Some(owner)) {
                active.stale = true;
                active.cancel.store(true, Ordering::Relaxed);
            }
        }
    }

    pub(super) fn process_detached_question(&mut self) {
        loop {
            let Some(event) = self.anywhere_question.as_ref().and_then(QuestionWindow::take_frame_event) else { break; };
            match event {
                FrameEvent::Layout => if let Some(w) = &mut self.anywhere_question { w.layout(); },
                FrameEvent::Close => self.retire_detached_question(),
                FrameEvent::Destroyed => {
                    self.retire_detached_question();
                    self.anywhere_question = None;
                    break;
                }
            }
        }
        let Some(receipt) = self.anywhere_question.as_ref().and_then(QuestionWindow::take_action) else { return; };
        if let Err(error) = self.apply_detached_question_action(receipt) {
            if let Some(window) = &self.anywhere_question {
                if window.foreground() { window.status(&error); }
            }
        }
    }

    fn apply_detached_question_action(&mut self, receipt: Receipt) -> Res<()> {
        let Some(window) = &self.anywhere_question else { return Ok(()); };
        if self.quit || !window.current(receipt) || has_pending_session_event_since(0) { return Ok(()); }
        // Back/Cancel remain possible even after a plugin is revoked.
        match receipt.action {
            QuestionAction::Back => {
                if let Some(window) = self.anywhere_question.as_mut().filter(|w| w.document().is_some_and(Document::preview_open)) {
                    if window.preview() { return Ok(()); }
                }
                self.retire_detached_question();
                return Ok(());
            }
            QuestionAction::Cancel => {
                let owner = window.document().and_then(Document::pending);
                if let Some(job) = self.busy.as_mut().filter(|j| j.anywhere.is_some() && j.anywhere == owner) {
                    let window = self.anywhere_question.as_mut().unwrap();
                    if window.document_mut().is_some_and(|doc| doc.cancel(job.anywhere.unwrap())) {
                        job.cancel.store(true, Ordering::Relaxed);
                        window.changed();
                        window.status("正在取消；已收到的回答会保留。");
                    }
                }
                return Ok(());
            }
            _ => {}
        }
        let Some(doc) = window.document() else { return Ok(()); };
        self.require_question_plugin(doc.source())?;
        match receipt.action {
            QuestionAction::CopyContext => window.copy_context(receipt,
                |source| self.require_question_plugin(source),
                || !self.paste_busy && !self.object_copy_busy && !self.quit && !has_pending_session_event_since(0)),
            QuestionAction::Send => self.send_detached_question(receipt),
            QuestionAction::Preview => {
                if let Some(w) = &mut self.anywhere_question { w.preview(); }
                Ok(())
            }
            QuestionAction::Replace => self.replace_detached_question_background(receipt),
            QuestionAction::Model => self.detached_question_models(receipt),
            QuestionAction::CopyReply => {
                let content = doc.exportable_answer().ok_or("回答尚未完成，不能整段复制。")?;
                let sequence = receipt.clipboard_sequence.ok_or("剪贴板已改变，没有复制。")?;
                if self.paste_busy || self.object_copy_busy { return Err("其他剪贴板操作仍在进行。".into()); }
                native::copy_if_unchanged(window.hwnd(), content, sequence,
                    || window.current(receipt) && !self.quit && !self.paste_busy && !self.object_copy_busy
                        && !has_pending_session_event_since(0))?;
                window.status("已复制回答。");
                Ok(())
            }
            QuestionAction::SaveReply => self.save_detached_question_reply(receipt),
            QuestionAction::Back | QuestionAction::Cancel => unreachable!(),
        }
    }

    fn send_detached_question(&mut self, receipt: Receipt) -> Res<()> {
        if self.user_job_active() { return Err("已有操作执行中，可等待或取消。".into()); }
        if self.anywhere_paste.is_some() { return Err("背景仍在读取，请稍后发送。".into()); }
        let window = self.anywhere_question.as_ref().filter(|w| w.current(receipt)).ok_or("提问已改变。")?;
        let doc = window.document().ok_or("提问已关闭。")?;
        let provider = doc.provider().ok_or("未连接模型，可手动复制到网页。")?;
        let raw = window.raw_question()?;
        let disk = ConfigRevision::read(&self.config).and_then(|revision| revision.settings())
            .map_err(|_| "无法验证模型配置，未发送。")?;
        let prepared = doc.prepare_send(receipt.draft, &raw, self.settings.provider(&provider.id).ok().as_ref(),
            disk.provider(&provider.id).ok().as_ref())?;
        if !window.current(receipt) || window.raw_question()? != raw
            || has_pending_session_event_since(0) || self.quit { return Err("窗口或问题已改变，未发送。".into()); }
        self.require_question_plugin(doc.source())?;
        let request = self.next.checked_add(1).ok_or("本次启动已用尽请求编号。")?;
        let owner = ReplyOwner { document: prepared.owner.document_id(), request };
        let (id, stop) = self.begin_targeted(Job::Assistant, String::new(), None, Some(owner))?;
        let window = self.anywhere_question.as_mut().unwrap();
        if id != request || window.document_mut().and_then(|d| d.begin(prepared.owner, id)) != Some(owner) {
            self.busy.take();
            return Err("提问已改变，未发送。".into());
        }
        window.changed();
        window.render_new_output();
        window.status(&format!("连接 {}……", consent_identity(&prepared.provider.id, 24)));
        self.spawn_question_worker(Job::Assistant, prepared.provider, prepared.turns, None, true, id, stop);
        Ok(())
    }

    pub(super) fn append_detached_question(&mut self, owner: ReplyOwner, value: &str) {
        if let Some(w) = self.anywhere_question.as_mut().filter(|w| w.alive_document()) {
            if w.document_mut().is_some_and(|d| d.chunk(owner, value)) {
                w.render_output();
            }
        }
    }

    pub(super) fn finish_detached_question(&mut self, owner: ReplyOwner, result: Res<String>) {
        let Some(w) = self.anywhere_question.as_mut().filter(|w| w.alive_document()) else { return; };
        let Some(doc) = w.document_mut() else { return; };
        if doc.finish(owner, result) {
            let notice = doc.notice().unwrap_or("").to_owned();
            w.changed();
            w.render_output();
            w.status(&notice);
        }
    }

    fn replace_detached_question_background(&mut self, receipt: Receipt) -> Res<()> {
        if self.anywhere_paste.is_some() {
            self.cancel_detached_question_paste();
            if let Some(w) = &self.anywhere_question { w.status("已取消，保留原背景。"); }
            return Ok(());
        }
        if self.paste_busy || self.object_copy_busy { return Err("其他剪贴板操作仍在进行。".into()); }
        self.require_question_plugin(core::QuestionContext::Clipboard)?;
        let window = self.anywhere_question.as_ref().filter(|w| w.current(receipt)).ok_or("提问已改变。")?;
        if !window.document().is_some_and(Document::can_replace) { return Ok(()); }
        let sequence = receipt.clipboard_sequence.filter(|&n| n != 0)
            .ok_or("当前没有可读取的剪贴板文字。")?;
        if host_clipboard::launcher_clipboard_sequence() != sequence {
            return Err("剪贴板已改变，未替换背景。".into());
        }
        self.anywhere_paste_seq = self.anywhere_paste_seq.checked_add(1).ok_or("无法重新读取剪贴板。")?;
        let id = self.anywhere_paste_seq;
        if unsafe { SetTimer(self.h, QUESTION_PASTE_TIMER, QUESTION_PASTE_MS, None) } == 0 {
            return Err("无法开始读取剪贴板。".into());
        }
        self.anywhere_paste = Some(ContextPaste { id, receipt, sequence,
            deadline: std::time::Instant::now() + std::time::Duration::from_millis(QUESTION_PASTE_MS.into()) });
        self.anywhere_paste_worker = Some(id);
        self.paste_busy = true;
        let bridge = self.bridge.clone();
        if thread::Builder::new().name("qingdock-anywhere-background".into()).spawn(move || {
            bridge.send(Worker::AnywhereQuestionPaste(id, host_clipboard::read_question_clipboard_text(sequence)));
        }).is_err() {
            self.anywhere_paste_worker = None;
            self.paste_busy = false;
            self.cancel_detached_question_paste();
            return Err("无法开始读取剪贴板。".into());
        }
        if let Some(w) = &self.anywhere_question { w.status("正在读取剪贴板。再点「贴新背景」可取消。"); }
        Ok(())
    }

    pub(super) fn cancel_detached_question_paste(&mut self) {
        if self.anywhere_paste.take().is_some() { unsafe { KillTimer(self.h, QUESTION_PASTE_TIMER); } }
    }

    pub(super) fn detached_question_paste_tick(&mut self) {
        if self.anywhere_paste.as_ref().is_some_and(|p| std::time::Instant::now() >= p.deadline) {
            self.cancel_detached_question_paste();
            if let Some(w) = &self.anywhere_question { w.status("读取剪贴板已超时，原背景未变。"); }
        }
    }

    pub(super) fn finish_detached_question_paste(&mut self, id: u64, result: Option<String>) -> Res<()> {
        if self.anywhere_paste_worker != Some(id) { return Ok(()); }
        self.anywhere_paste_worker = None;
        self.paste_busy = false;
        let Some(paste) = self.anywhere_paste.take().filter(|p| p.id == id) else { return Ok(()); };
        unsafe { KillTimer(self.h, QUESTION_PASTE_TIMER); }
        let Some(window) = self.anywhere_question.as_ref().filter(|w| w.current(paste.receipt)) else {
            if let Some(w) = &self.anywhere_question { w.status("提问窗口或输入已改变，原背景未变。"); }
            return Ok(());
        };
        if self.quit || std::time::Instant::now() >= paste.deadline
            || host_clipboard::launcher_clipboard_sequence() != paste.sequence
        { return Err("剪贴板或操作已改变，原背景未变。".into()); }
        let doc = window.document().ok_or("提问已关闭。")?;
        self.require_question_plugin(doc.source())?;
        self.require_question_plugin(core::QuestionContext::Clipboard)?;
        let text = selection_panel::validate_captured_text(Ok(result))?
            .ok_or("没有可用的文字，原背景未变。")?;
        let Some(window) = self.anywhere_question.as_mut().filter(|w| w.current(paste.receipt)) else { return Ok(()); };
        if let Some(doc) = window.document_mut() {
            if doc.replace(paste.receipt.draft, text)? {
                window.changed();
                window.render_output();
                window.status("已替换背景；问题和模型未变，未发送。");
            }
        }
        Ok(())
    }

    fn detached_question_models(&mut self, receipt: Receipt) -> Res<()> {
        if self.anywhere_paste.is_some() { return Err("请先结束背景读取。".into()); }
        let window = self.anywhere_question.as_ref().filter(|w| w.current(receipt)).ok_or("提问已改变。")?;
        let Some(doc) = window.document().filter(|d| d.can_send()) else { return Ok(()); };
        let original = doc.provider().cloned();
        let options = self.settings.providers.iter().filter_map(|provider|
            Self::question_model_host(provider).ok().map(|host| (provider, host))).collect::<Vec<_>>();
        let mut anchor = RECT::default();
        let selected = unsafe {
            if GetWindowRect(window.action_control(QuestionAction::Model), &mut anchor) == 0 { return Ok(()); }
            let menu = CreatePopupMenu();
            if menu.is_null() { return Err("无法打开模型菜单。".into()); }
            let ok = options.iter().enumerate().all(|(index, (provider, host))| {
                let label = format!("{} @ {} · {}", consent_identity(&provider.model, 36),
                    consent_identity(host, 52), consent_identity(&provider.id, 32)).replace('&', "&&");
                let check = if original.as_ref() == Some(*provider) { MF_CHECKED } else { MF_UNCHECKED };
                AppendMenuW(menu, MF_STRING | check, index + 1, wide(&label).as_ptr()) != 0
            });
            let chosen = if ok { TrackPopupMenu(menu, TPM_RETURNCMD | TPM_RIGHTBUTTON,
                anchor.left, anchor.bottom, 0, window.hwnd(), null()) } else { 0 };
            DestroyMenu(menu);
            if !ok { return Err("无法显示模型连接。".into()); }
            chosen
        };
        let Some((chosen, _)) = usize::try_from(selected).ok().and_then(|n| n.checked_sub(1))
            .and_then(|i| options.get(i)) else { return Ok(()); };
        let chosen: Provider = (**chosen).clone();
        if !window.current(receipt) || self.quit || has_pending_session_event_since(0) { return Ok(()); }
        self.require_question_plugin(doc.source())?;
        let disk = ConfigRevision::read(&self.config).and_then(|r| r.settings())
            .map_err(|_| "无法验证模型配置，未切换。")?;
        let Some(window) = self.anywhere_question.as_mut().filter(|w| w.current(receipt)) else { return Ok(()); };
        if let Some(doc) = window.document_mut() {
            let matched = disk.provider(&chosen.id).ok();
            if doc.change_model(receipt.draft, chosen, matched.as_ref())? {
                window.changed();
                window.render_output();
                window.status("模型已更换，原问题和背景保留，未发送。");
            }
        }
        Ok(())
    }

    fn save_detached_question_reply(&self, receipt: Receipt) -> Res<()> {
        let Some(window) = self.anywhere_question.as_ref().filter(|w| w.current(receipt)) else { return Ok(()); };
        let Some(doc) = window.document() else { return Ok(()); };
        let text = doc.exportable_answer().ok_or("没有可保存的回答。")?;
        let mut path = wide("QingDock-result.txt");
        path.resize(4096, 0);
        let filter = wide("文本文件 (*.txt)\0*.txt\0\0");
        let suffix = wide("txt");
        let picked = unsafe {
            let mut ofn: OPENFILENAMEW = std::mem::zeroed();
            ofn.lStructSize = std::mem::size_of::<OPENFILENAMEW>() as u32;
            ofn.hwndOwner = window.hwnd();
            ofn.lpstrFilter = filter.as_ptr();
            ofn.lpstrFile = path.as_mut_ptr();
            ofn.nMaxFile = path.len() as u32;
            ofn.lpstrDefExt = suffix.as_ptr();
            ofn.Flags = OFN_OVERWRITEPROMPT | OFN_PATHMUSTEXIST | OFN_NOCHANGEDIR;
            GetSaveFileNameW(&mut ofn) != 0
        };
        if !picked { return Ok(()); }
        if !window.current(receipt) || self.quit || has_pending_session_event_since(0) {
            return Err("提问窗口或回答已改变，未保存。".into());
        }
        self.require_question_plugin(doc.source())?;
        use std::os::windows::ffi::OsStringExt;
        let name = PathBuf::from(std::ffi::OsString::from_wide(
            &path[..path.iter().position(|&unit| unit == 0).unwrap_or(path.len())],
        ));
        if !name.extension().is_some_and(|ext| ext.eq_ignore_ascii_case("txt")) {
            return Err("请选择扩展名为 .txt 的文件。".into());
        }
        // No write is permitted until normal focus and the same document
        // survived the native modal picker.
        std::fs::write(name, text.as_bytes()).map_err(|error| error.to_string())?;
        window.status("已保存回答。");
        Ok(())
    }
}

impl App {
    pub(super) fn exercise_detached_question(&mut self) -> bool {
        use windows_sys::Win32::{System::DataExchange::GetClipboardOwner, UI::Input::KeyboardAndMouse::IsWindowEnabled};
        const BACKGROUND: &str = "  🦊选中字\t\r\n第二行\n  ";
        const QUESTION: &str = "  为什么？\r\n\t🦊  ";
        const EXPECTED: &str = concat!(
            "问题：\n", "  为什么？\r\n\t🦊  ",
            "\n\n以下是用户粘贴的文字背景，仅供回答问题时参考：\n", "  🦊选中字\t\r\n第二行\n  ");
        const PARKED: &str = "保留普通草稿";
        let saved_settings = self.settings.clone();
        let saved_registry = std::mem::take(&mut self.registry);
        let saved_config = self.config.clone();
        let saved_revision = self.config_revision.take();
        let saved_conversation = std::mem::take(&mut self.conv);
        let recent = self.recent.list().count();
        let blank = self.next;
        let owned = std::env::temp_dir().join("QingDock-CI-Empty");
        let hosted = self.test && std::env::var_os("QINGDOCK_CI_CAPTURE").is_some()
            && std::env::var("GITHUB_ACTIONS").as_deref() == Ok("true")
            && std::env::var("RUNNER_ENVIRONMENT").as_deref() == Ok("github-hosted");
        let native_key = |app: &mut Self, target, key| {
            unsafe { SetFocus(target); }
            app.dispatch_native_message(&MSG { hwnd: target, message: WM_KEYDOWN, wParam: usize::from(key),
                ..unsafe { std::mem::zeroed() } });
        };
        let wake = MSG { hwnd: self.h, message: WM_NULL, ..unsafe { std::mem::zeroed() } };
        let mut clipboard = None;
        let mut served = None;
        let mut cancellation = None;
        let passed = (|| -> Option<bool> {
            self.settings.providers.clear();
            self.settings.presets.clear();
            self.settings.auto_translate = false;
            self.registry = Registry::load(&self.settings, &owned, &owned);
            self.conv.draft = PARKED.into();
            self.switch(View::Home);
            self.reveal();
            self.capture_done(Ok(BACKGROUND.into()));
            self.dispatch_native_message(&wake);
            let row = self.items.iter().position(|(_, action)| matches!(action, Action::Registered(hit)
                if hit.id == plugins::ASK_ABOUT_SELECTION))?;
            self.select_row(row);
            if !self.exercise_key(VK_RETURN, self.active_results(), false) { return Some(false); }
            self.dispatch_native_message(&wake);
            let (frame, edit, copy, send_button, scoped) = {
                let window = self.anywhere_question.as_ref()?;
                (window.hwnd(), window.editor(), window.action_control(QuestionAction::CopyContext),
                    window.action_control(QuestionAction::Send),
                    window.foreground() && window.document().is_some_and(|doc| {
                        doc.source() == core::QuestionContext::Selection
                            && doc.context() == BACKGROUND && doc.provider().is_none()
                    }))
            };
            let focused = unsafe { GetFocus() == edit && GetWindow(frame, GW_OWNER).is_null() && frame != self.h
                && GetWindowLongW(frame, GWL_EXSTYLE) as u32 & WS_EX_APPWINDOW != 0
                && IsWindowEnabled(send_button) == 0 && IsWindowVisible(self.h) == 0 };
            set(edit, QUESTION);
            send(edit, EM_SETSEL, 1, 5);
            let stamp = self.anywhere_question.as_ref()?.document()?.stamp();
            self.reveal_launcher();
            self.capture_done(Ok("合成第二选区，不应覆盖".into()));
            self.dispatch_native_message(&wake);
            let second_row = self.items.iter().position(|(_, action)| matches!(action, Action::Registered(hit)
                if hit.id == plugins::ASK_ABOUT_SELECTION))?;
            self.select_row(second_row);
            let recalled = self.exercise_key(VK_RETURN, self.active_results(), false)
                && self.anywhere_question.as_ref().is_some_and(|w| w.hwnd() == frame && w.foreground()
                    && w.document().is_some_and(|doc| doc.stamp() == stamp && doc.context() == BACKGROUND))
                && get(edit) == QUESTION && edit_selection(edit) == (1, 5)
                && unsafe { IsWindowVisible(self.h) == 0 && GetFocus() == edit };
            let (preview_button, output) = {
                let w = self.anywhere_question.as_ref()?;
                (w.action_control(QuestionAction::Preview), w.output())
            };
            native_key(self, preview_button, VK_RETURN);
            let previewed = self.anywhere_question.as_ref().is_some_and(|w| w.document().is_some_and(Document::preview_open))
                && get(output) == lines(BACKGROUND);
            // Moving the caret during preview does not edit the text. On
            // return, keep the newer range rather than restoring (1, 5).
            send(edit, EM_SETSEL, 2, 6);
            native_key(self, output, VK_ESCAPE);
            let preview_return = previewed && unsafe { GetFocus() == edit } && edit_selection(edit) == (2, 6)
                && get(edit) == QUESTION && self.anywhere_question.as_ref().is_some_and(|w|
                    w.document().is_some_and(|d| !d.preview_open()));
            let edit_gate = self.anywhere_question.as_ref().and_then(QuestionWindow::ime_fixture);
            Self::record_smoke(format_args!(
                "detached Anywhere phase=selection opened={scoped} focused={focused} recalled={recalled} previewed={previewed} preview_return={preview_return} ime={edit_gate:?}"
            ));
            if hosted {
                let previous = host_clipboard::launcher_clipboard_sequence();
                // Even with focus, an arbitrary ordinary WM_COMMAND has no
                // native-button receipt and cannot commit the clipboard.
                unsafe { SetFocus(copy); }
                send(frame, WM_COMMAND, usize::from(unsafe { GetDlgCtrlID(copy) } as u16), copy as isize);
                self.dispatch_native_message(&wake);
                let ignored = previous == host_clipboard::launcher_clipboard_sequence();
                let copy_enabled = unsafe { IsWindowEnabled(copy) != 0 && IsWindowVisible(copy) != 0 };
                let copy_focus = unsafe { GetFocus() == copy && GetForegroundWindow() == frame };
                let gate = self.anywhere_question.as_ref().and_then(QuestionWindow::ime_fixture);
                native_key(self, copy, VK_RETURN);
                let sequence = host_clipboard::launcher_clipboard_sequence();
                let expected = core::selection_question_payload(QUESTION, BACKGROUND, core::QuestionContext::Selection).ok()?;
                let changed = sequence != previous;
                let own = changed && unsafe { GetClipboardOwner() == frame };
                let exact = own && host_clipboard::read_question_clipboard_text(sequence).as_deref() == Some(expected.as_str());
                clipboard = Some(ignored && copy_enabled && copy_focus && changed && own && exact);
                Self::record_smoke(format_args!(
                    "detached Anywhere phase=copy ignored_unowned={ignored} enabled_visible={copy_enabled} focused={copy_focus} sequence_changed={changed} own={own} exact={exact} ime={gate:?}"
                ));
            }
            native_key(self, edit, VK_ESCAPE);
            let retired_document = self.anywhere_question.as_ref().is_some_and(|w| w.document().is_none());
            let dismissed = unsafe { IsWindowVisible(frame) == 0 };
            let closed = retired_document && dismissed && self.next == blank && self.busy.is_none() && self.conv.draft == PARKED;
            Self::record_smoke(format_args!("detached Anywhere phase=close retired_document={retired_document} dismissed={dismissed} closed={closed}"));
            if hosted {
                struct OwnedConfig(PathBuf);
                impl Drop for OwnedConfig {
                    fn drop(&mut self) {
                        let _ = std::fs::remove_file(self.0.join("config.json"));
                        let _ = std::fs::remove_dir(&self.0);
                    }
                }
                // The selection fixture requires three real SSE deltas
                // of at most 4096 bytes each. A unique tail catches truncation.
                let expected_answer = "合成请求成功🦊\n".repeat(384) + "完整尾部🧭";
                let fixture = smoke::selection_loopback(EXPECTED, &expected_answer, false).ok()?;
                let (provider, probe) = fixture;
                let nonce = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).ok()?.as_nanos();
                let owned_path = std::env::temp_dir().join(format!("qd-owned-context-{}-{nonce}", std::process::id()));
                std::fs::create_dir(&owned_path).ok()?;
                let temp = OwnedConfig(owned_path);
                self.config = temp.0.join("config.json");
                self.settings.providers = vec![provider];
                std::fs::write(&self.config, serde_json::to_vec(&self.settings).ok()?).ok()?;
                self.config_revision = ConfigRevision::read(&self.config).ok();
                self.registry = Registry::load(&self.settings, &owned, &owned);

                self.reveal_launcher();
                set(self.search, "clip");
                self.dispatch_native_message(&wake);
                let row = self.items.iter().position(|(_, action)| matches!(action, Action::Registered(hit)
                    if hit.id == plugins::HOME_CLIPBOARD_QUESTION))?;
                self.select_row(row);
                let hit = match &self.items[row].1 { Action::Registered(hit) => hit.as_ref().clone(), _ => return None };
                unsafe { SetFocus(self.results.hwnd()); }
                let home = self.home_question_paste_witness(HomeQuestionPasteOrigin::Result(hit));
                let host_focus = unsafe { GetForegroundWindow() == self.h && GetFocus() == self.results.hwnd() };
                Self::record_smoke(format_args!("detached Anywhere phase=home_candidate host_focus={host_focus} valid_witness={}", home.is_some()));
                let home = home?;
                self.question_paste = Some(QuestionPaste { purpose: QuestionPastePurpose::Home, home: Some(home),
                    stamp: self.action_stamp(), expires: std::time::Instant::now() + std::time::Duration::from_secs(2) });
                let admitted = self.finish_question_paste(Some(BACKGROUND.into())).is_ok()
                    && self.anywhere_question.as_ref().is_some_and(|w| w.foreground() && w.hwnd() == frame
                        && w.document().is_some_and(|d| d.source() == core::QuestionContext::Clipboard));
                let no_autosend = probe.awaiting_first_request() && self.next == blank;
                let mut real_result = false;
                if admitted && no_autosend {
                    set(edit, QUESTION);
                    native_key(self, send_button, VK_RETURN);
                    real_result = self.pump_paste_test(3_500, |app| app.busy.is_none())
                        && self.next == blank + 1 && self.anywhere_question.as_ref().is_some_and(|w|
                            w.document().is_some_and(|d| d.exportable_answer() == Some(expected_answer.as_str())));
                }
                let attempted = self.next == blank + 1;
                let server = probe.finish(real_result);
                served = Some(admitted && no_autosend && server.state == "served" && real_result);
                Self::record_smoke(format_args!(
                    "detached Anywhere phase=home_paste closed_selection={closed} admitted={admitted} no_autosend={no_autosend} attempted={attempted} result={real_result} server={}/{}",
                    server.stage, server.state,
                ));
                native_key(self, edit, VK_ESCAPE);
                // Host a second document without contacting any provider.
                // Use the actual native Cancel/Back and production reducer;
                // deterministic late receipts must never update another view.
                if served == Some(true) {
                    self.reveal_launcher();
                    self.capture_done(Ok(BACKGROUND.into()));
                    self.dispatch_native_message(&wake);
                    let row = self.items.iter().position(|(_, action)| matches!(action, Action::Registered(hit)
                        if hit.id == plugins::ASK_ABOUT_SELECTION))?;
                    self.select_row(row);
                    if !self.exercise_key(VK_RETURN, self.active_results(), false) { return Some(false); }
                    let window = self.anywhere_question.as_ref()?;
                    let stamp = window.document()?.stamp();
                    let owner = ReplyOwner { document: stamp.document_id(), request: self.next + 1 };
                    let (request, stop) = self.begin_targeted(Job::Assistant, String::new(), None, Some(owner)).ok()?;
                    let window = self.anywhere_question.as_mut()?;
                    if window.document_mut()?.begin(stamp, request) != Some(owner) { return Some(false); }
                    let cancel = window.action_control(QuestionAction::Cancel);
                    window.changed();
                    window.render_new_output();
                    self.bridge.send(Worker::Chunk(request, "已收到的片段".into()));
                    self.workers();
                    let appended = get(output) == "已收到的片段"
                        && self.anywhere_question.as_ref().is_some_and(QuestionWindow::appended_last_frame);
                    send(output, EM_SETSEL, 0, 1);
                    self.bridge.send(Worker::Chunk(request, "\r\n下一行".into()));
                    self.workers();
                    let selection_held = get(output) == "已收到的片段\r\n下一行" && edit_selection(output) == (0, 1);
                    native_key(self, cancel, VK_RETURN);
                    let stopped = stop.load(Ordering::Relaxed) && self.anywhere_question.as_ref().is_some_and(|w|
                        w.document().is_some_and(|d| d.answer() == "已收到的片段\r\n下一行"
                            && d.pending() == Some(owner) && !d.can_cancel()));
                    native_key(self, edit, VK_ESCAPE);
                    self.bridge.send(Worker::Chunk(request, "不应出现的片段".into()));
                    self.bridge.send(Worker::Done(request, Ok("已结束的旧请求".into()), true));
                    self.workers();
                    cancellation = Some(appended && selection_held && stopped && self.busy.is_none()
                        && self.anywhere_question.as_ref().is_some_and(|w| w.document().is_none() && !w.foreground())
                        && self.conv.draft == PARKED && self.conv.last.is_empty());
                }
                self.config = saved_config.clone();
                drop(temp);
            }
            Some(scoped && focused && recalled && preview_return && closed && self.conv.draft == PARKED
                && self.recent.list().count() == recent && clipboard != Some(false) && served != Some(false)
                && (!hosted || cancellation == Some(true)))
        })() == Some(true);
        self.retire_detached_question();
        self.anywhere_question = None;
        self.settings = saved_settings;
        self.registry = saved_registry;
        self.config = saved_config;
        self.config_revision = saved_revision;
        self.conv = saved_conversation;
        self.switch(View::Home);
        self.reveal();
        Self::record_smoke(format_args!("detached Anywhere question: native={passed} owned_clipboard={clipboard:?} loopback={served:?} cancel_and_late={cancellation:?}"));
        passed
    }
}
