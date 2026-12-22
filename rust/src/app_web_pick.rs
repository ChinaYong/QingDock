use super::*;
use crate::web_ui::{self, Endpoint, MenuCommand, PickInput, PickSnapshot, Preview, Request, TranslationCommand};
use std::sync::{atomic::AtomicUsize, mpsc};
use tauri::WebviewWindow;

pub(super) struct Pick {
    window: WebviewWindow,
    pub(super) hwnd: usize,
    pub(super) native_pick: bool,
    requests: mpsc::Receiver<Request<PickInput, PickSnapshot>>,
    operation: Arc<AtomicUsize>,
    pending: Option<(usize, usize)>,
    hiding: Option<usize>,
    visible: bool,
    published: Option<PickSnapshot>,
    source_name: String,
}

fn pick_source_name(origin: PickOrigin) -> Option<String> {
    origin.target()?;
    let mut path = [0u16; 1024];
    let mut len = path.len() as u32;
    unsafe {
        let process = OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION, 0, origin.process);
        if process.is_null() { return None; }
        let ok = QueryFullProcessImageNameW(process, 0, path.as_mut_ptr(), &mut len);
        CloseHandle(process);
        if ok == 0 { return None; }
    }
    let path = String::from_utf16_lossy(&path[..len as usize]);
    let stem = Path::new(&path).file_stem()?.to_str()?;
    Some(match stem.to_ascii_lowercase().as_str() {
        "notepad" => "记事本",
        "msedge" => "Microsoft Edge",
        "chrome" => "Google Chrome",
        "firefox" => "Firefox",
        "explorer" => "文件资源管理器",
        _ => stem,
    }.chars().take(45).collect())
}

impl App {
    pub(super) fn attach_web_pick(&mut self, window: WebviewWindow, hwnd: usize) {
        let (queue, requests) = mpsc::sync_channel(16);
        web_ui::connect_pick(&window, Endpoint { host: self.h as usize, queue });
        self.web_pick = Some(Pick { window, hwnd, native_pick: false, requests,
            operation: Arc::new(AtomicUsize::new(0)), pending: None, hiding: None, visible: false, published: None,
            source_name: String::new() });
    }

    pub(super) fn web_pick_is_visible(&self) -> bool {
        self.web_pick.as_ref().is_some_and(|pick| pick.visible)
    }

    fn web_pick_placement(&self, height: u32) -> Option<(i32, i32, i32, i32)> {
        unsafe {
            let mut bounds: RECT = std::mem::zeroed();
            if GetWindowRect(self.h, &mut bounds) == 0 { return None; }
            let (x, y) = match self.panel_anchor {
                Some((x, y, true)) => (x.saturating_add(12), y.saturating_add(14)),
                _ => (bounds.left, bounds.top),
            };
            let dpi = GetDpiForWindow(self.h).max(96) as i32;
            let monitor = MonitorFromPoint(POINT { x, y }, MONITOR_DEFAULTTONEAREST);
            let wanted = RECT { left: x, top: y, right: x.saturating_add(web_ui::PICK_WIDTH as i32 * dpi / 96),
                bottom: y.saturating_add(height.clamp(104, 575) as i32 * dpi / 96) };
            Some(fit_rect(wanted, monitor_work(monitor)))
        }
    }

    pub(super) fn reveal_web_pick(&mut self, source: HWND, passive: bool) -> bool {
        if self.web_pick.as_ref().is_none_or(|pick| pick.native_pick) { return false; }
        if self.web_pick_is_visible() { return true; }
        let grid = self.settings.panel_grid && self.items.len() >= 4;
        let body = if grid { self.items.len().div_ceil(4) * 72 } else { self.items.len() * 42 };
        let height = 90 + body.clamp(44, 300) as u32;
        let Some((x, y, w, h)) = self.web_pick_placement(height) else { return false; };
        let source_name = self.pick_origin.and_then(pick_source_name).unwrap_or_default();
        let Some(pick) = &mut self.web_pick else { return false; };
        let operation = pick.operation.clone();
        let token = operation.fetch_add(1, Ordering::AcqRel).wrapping_add(1);
        let source = source as usize;
        let hwnd = pick.hwnd;
        let owner = self.h as usize;
        pick.pending = Some((token, source));
        pick.hiding = None;
        pick.visible = true;
        pick.source_name = source_name;
        let window = pick.window.clone();
        show(self.h, false);
        self.arm_pick_press_watch();
        self.publish_web_pick();
        if window.clone().run_on_main_thread(move || unsafe {
            if operation.load(Ordering::Acquire) != token { return; }
            let shown = if source != 0 && GetForegroundWindow() as usize == source {
                let hwnd = hwnd as HWND;
                let styles = GetWindowLongW(hwnd, GWL_EXSTYLE) as u32;
                let styles = if passive { styles | WS_EX_NOACTIVATE } else { styles & !WS_EX_NOACTIVATE };
                SetWindowLongW(hwnd, GWL_EXSTYLE, styles as i32);
                let shown = SetWindowPos(hwnd, HWND_TOPMOST, x, y, w, h,
                    SWP_SHOWWINDOW | SWP_NOACTIVATE | SWP_FRAMECHANGED);
                if shown != 0 && !passive && GetForegroundWindow() as usize == source {
                    SetForegroundWindow(hwnd);
                    if GetForegroundWindow() == hwnd { let _ = window.set_focus(); }
                }
                shown
            } else { 0 };
            PostMessageW(owner as HWND, web_ui::PICK_SHOWN, token, shown as isize);
        }).is_err() {
            self.dismiss();
        }
        true
    }

    fn web_pick_shown(&mut self, token: usize, shown: bool) {
        let Some(pick) = self.web_pick.as_mut() else { return; };
        let Some((pending, source)) = pick.pending else { return; };
        if token != pending { return; }
        pick.pending = None;
        let foreground = unsafe { GetForegroundWindow() };
        let panel = pick.hwnd as HWND;
        let passive = self.pick_is_passive();
        let valid_source = foreground as usize == source
            && self.pick_origin.and_then(PickOrigin::target) == Some(foreground)
            && !self.passive_pick_focus_changed(foreground) && !self.pick_retry_source_changed(foreground);
        if !shown || self.view != View::Pick || mouse::watched_panel_outside_press()
            || !(valid_source || !passive && foreground == panel)
        {
            self.dismiss();
            return;
        }
        self.panel_fallback_source = source;
        self.start_pick_visibility_timer();
        self.request_web_pick_icons();
        self.start_automatic_pick_translation();
    }

    pub(super) fn hide_web_pick(&mut self) {
        let Some(pick) = self.web_pick.as_mut().filter(|pick| pick.visible) else { return; };
        pick.visible = false;
        pick.pending = None;
        let token = pick.operation.fetch_add(1, Ordering::AcqRel).wrapping_add(1);
        pick.hiding = Some(token);
        let hwnd = pick.hwnd;
        let host = self.h as usize;
        if pick.window.run_on_main_thread(move || unsafe {
            ShowWindow(hwnd as HWND, SW_HIDE);
            PostMessageW(host as HWND, web_ui::PICK_HIDDEN, token, 0);
        }).is_err() {
            pick.hiding = None;
        }
    }

    pub(super) fn focus_web_pick_owner(&mut self) -> bool {
        if !self.pick_action_is_current() || has_pending_pick_change(&self.hotkeys)
            || mouse::watched_panel_outside_press() || self.pick_retry_focus.is_some()
        {
            return false;
        }
        unsafe {
            SetWindowPos(self.h, HWND_TOPMOST, 0, 0, 0, 0, SWP_SHOWWINDOW | SWP_NOACTIVATE | SWP_NOMOVE | SWP_NOSIZE);
            SetForegroundWindow(self.h);
            if GetForegroundWindow() != self.h {
                show(self.h, false);
                self.status("未能聚焦轻坞，请重试。");
                return false;
            }
        }
        self.stop_pick_watch();
        self.set_pick_passive(false);
        self.hide_web_pick();
        if let Some(pick) = &mut self.web_pick { pick.native_pick = true; }
        self.focus();
        true
    }

    fn request_web_pick_icons(&mut self) {
        self.icons.request(self.items.iter().filter_map(|(_, action)| match action {
            Action::App(path) => Some(path.as_path()), _ => None,
        }));
    }

    fn web_pick_revision(&self) -> String {
        format!("{}:{}:{}:{}", self.pick_session, self.pick_generation,
            INPUT_EPOCH.with(InputEpoch::current), self.catalog_revision)
    }

    fn web_pick_snapshot(&self) -> Option<PickSnapshot> {
        let pick = self.web_pick.as_ref()?;
        let visible = self.view == View::Pick && pick.visible;
        let hidden = || PickSnapshot { version: pick.published.as_ref().map_or(0, |state| state.version),
            revision: self.web_pick_revision(), visible: false, passive: false, kind: "empty", title: String::new(),
            subtitle: String::new(), message: String::new(), feedback: String::new(), rows: Vec::new(), selected: None,
            manual_translation: None, translation: None, translation_receipt: 0, theme: "system", font_family: String::new(),
            font_size: 14, grid: false };
        if !visible { return Some(hidden()); }

        let view = self.pick_view();
        let (kind, title, subtitle) = if view.reason.is_some() {
            ("unavailable", "超级面板".into(), "选区不可用".into())
        } else if self.selection_object.kind() == InputKind::FileList {
            ("files", view.title.clone(), "文件资源管理器".into())
        } else if self.selection_object.kind() == InputKind::Image {
            ("image", view.title.clone(), "本次选区".into())
        } else if !self.selection_input.is_empty() {
            let mut subtitle = format!("{} 字", self.selection_input.chars().count());
            if !pick.source_name.is_empty() { subtitle.push_str(" · "); subtitle.push_str(&pick.source_name); }
            ("text", "已选文本".into(), subtitle)
        } else {
            ("empty", "快捷菜单".into(), "未选择内容".into())
        };
        let caption = get(self.title);
        let feedback = get(self.status);
        let feedback = if feedback.is_empty() && caption != view.title { caption } else { feedback };
        let translation = self.pick_translation_text().map(|text| {
            let engine = self.automatic_pick_translation.as_ref().map(|result| &result.engine);
            let title = match engine {
                Some(AutomaticTranslationEngine::Offline(_)) => "离线机翻",
                Some(AutomaticTranslationEngine::Online(_)) => "在线机翻",
                _ => "AI 翻译",
            };
            Preview { title: title.into(), body: text.to_owned() }
        });
        let rows = if view.show_list { self.items.iter().map(|(label, action)| self.web_row(label, action)).collect() } else { Vec::new() };
        let manual_translation = self.items.iter().position(|(_, action)| matches!(action, Action::Registered(hit)
            if matches!(hit.run, Run::Translation | Run::ConfigureTranslation))).filter(|index| *index < rows.len());
        Some(PickSnapshot { visible: true, passive: self.pick_is_passive(), kind, title, subtitle,
            message: view.reason.unwrap_or_else(|| if rows.is_empty() { view.empty_hint.into() } else { String::new() }),
            feedback, rows, selected: usize::try_from(self.selected_row()).ok(), manual_translation,
            translation, translation_receipt: PICK_TRANSLATION_EPOCH.with(InputEpoch::current),
            theme: match self.settings.ui_theme {
                launcher_theme::ThemeChoice::Dark => "dark",
                launcher_theme::ThemeChoice::Light => "light",
                launcher_theme::ThemeChoice::System => "system",
            }, font_family: self.settings.interface_font.family().to_owned(), font_size: self.settings.interface_font.size(),
            grid: self.settings.panel_grid, ..hidden() })
    }

    fn publish_web_pick(&mut self) {
        // Keep the last frame intact until the Tauri thread has hidden it.
        if self.web_pick.as_ref().is_some_and(|pick| pick.hiding.is_some()) { return; }
        let Some(mut state) = self.web_pick_snapshot() else { return; };
        let Some(pick) = &mut self.web_pick else { return; };
        if pick.published.as_ref() != Some(&state) {
            state.version += 1;
            web_ui::publish_pick(&pick.window, &state);
            pick.published = Some(state);
        }
    }

    fn resize_web_pick(&self, height: u32) {
        let Some(pick) = self.web_pick.as_ref().filter(|pick| pick.visible) else { return; };
        let Some((x, y, w, h)) = self.web_pick_placement(height) else { return; };
        let hwnd = pick.hwnd;
        let token = pick.operation.load(Ordering::Acquire);
        let operation = pick.operation.clone();
        let _ = pick.window.run_on_main_thread(move || unsafe {
            if operation.load(Ordering::Acquire) != token { return; }
            let hwnd = hwnd as HWND;
            let mut bounds: RECT = std::mem::zeroed();
            if GetWindowRect(hwnd, &mut bounds) != 0 && (bounds.left, bounds.top, bounds.right, bounds.bottom) != (x, y, x + w, y + h) {
                SetWindowPos(hwnd, null_mut(), x, y, w, h, SWP_NOACTIVATE | SWP_NOZORDER);
            }
        });
    }

    fn handle_web_pick(&mut self, input: PickInput) -> Res<()> {
        let revision = match &input {
            PickInput::Snapshot => return Ok(()),
            PickInput::Select { revision, .. } | PickInput::Activate { revision, .. } | PickInput::Menu { revision, .. }
            | PickInput::Layout { revision, .. } | PickInput::Translation { revision, .. }
            | PickInput::Measure { revision, .. } | PickInput::Dismiss { revision } => revision,
        };
        if !self.web_pick_is_visible() || self.view != View::Pick || *revision != self.web_pick_revision() { return Ok(()); }
        if let PickInput::Measure { height, .. } = input { self.resize_web_pick(height); return Ok(()); }
        if matches!(input, PickInput::Dismiss { .. }) { self.dismiss_and_return(); return Ok(()); }
        if self.web_pick.as_ref().is_some_and(|pick| pick.pending.is_some())
            || !self.pick_pin_is_current() || mouse::watched_panel_outside_press()
        { return Ok(()); }

        match input {
            PickInput::Select { row, .. } if !self.pick_is_passive() && row < self.items.len() => self.select_row(row),
            PickInput::Activate { row, keyboard, .. } if row < self.items.len() && !(keyboard && self.pick_is_passive()) => {
                self.activate_pick_row(RowKey { session: self.pick_session, generation: self.pick_generation, index: row })?;
            }
            PickInput::Menu { row, command, .. } if row < self.items.len() && command != MenuCommand::EditShortcut => {
                self.select_row(row);
                self.apply_web_menu(row, command)?;
            }
            PickInput::Layout { grid, .. } if grid != self.settings.panel_grid && self.pick_retry_focus.is_none() => {
                self.apply_appearance(&AppearanceChange::PanelGrid(grid))?;
            }
            PickInput::Translation { receipt, command, .. } if receipt == PICK_TRANSLATION_EPOCH.with(InputEpoch::current) => {
                let id = match command { TranslationCommand::Copy => COPY_PICK_TRANSLATION,
                    TranslationCommand::Open => OPEN_PICK_TRANSLATION, TranslationCommand::Close => CLOSE_PICK_TRANSLATION };
                self.pick_translation_action(id, INPUT_EPOCH.with(InputEpoch::current))?;
            }
            _ => {}
        }
        Ok(())
    }

    pub(super) fn update_web_pick(&mut self, message: &MSG) {
        if self.web_pick.is_none() { return; }
        if message.message == web_ui::PICK_SHOWN { self.web_pick_shown(message.wParam, message.lParam != 0); }
        if message.message == web_ui::PICK_HIDDEN {
            if let Some(pick) = self.web_pick.as_mut().filter(|pick| pick.hiding == Some(message.wParam)) {
                pick.hiding = None;
            }
        }
        if message.message == web_ui::PICK_BLUR && self.web_pick.as_ref().is_some_and(|p| p.visible && p.pending.is_none()) {
            if message.wParam != 0 { self.dismiss_and_return(); }
            else { self.check_pick_visibility(); }
        }
        for _ in 0..16 {
            let Some(request) = self.web_pick.as_ref().and_then(|pick| pick.requests.try_recv().ok()) else { break; };
            let result = self.handle_web_pick(request.input);
            self.publish_web_pick();
            let _ = request.answer.try_send(result.map(|()| self.web_pick.as_ref().and_then(|pick| pick.published.clone())));
        }
        self.publish_web_pick();
    }
}
