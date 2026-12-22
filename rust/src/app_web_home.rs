use super::*;
use crate::web_ui::{self, Endpoint, Input, MenuCommand, MenuItem, Preview, Request, Row, Snapshot};
use std::sync::mpsc;
use tauri::{PhysicalPosition, PhysicalSize, WebviewWindow};

pub(super) struct Home {
    window: WebviewWindow,
    pub(super) hwnd: usize,
    requests: mpsc::Receiver<Request>,
    pub(super) native_home: bool,
    handoff: Option<(String, NativeAction)>,
    visible: bool,
    session: u64,
    published: Option<Snapshot>,
    pub(super) recent_count: usize,
}

enum NativeAction {
    Activate(usize),
    EditShortcut(usize),
    Paste,
}

impl App {
    pub(super) fn attach_web_home(&mut self, window: WebviewWindow, hwnd: usize) {
        let (queue, requests) = mpsc::sync_channel(16);
        self.icons.enable_web_icons();
        web_ui::connect(&window, Endpoint { host: self.h as usize, queue });
        self.web_home = Some(Home {
            window, hwnd, requests, native_home: false, handoff: None,
            visible: false, session: 0, published: None, recent_count: 0,
        });
        if self.config_revision == Some(ConfigRevision::Missing) {
            self.settings.result_layout = ResultLayout::Grouped;
            self.render();
        }
    }

    pub(super) fn web_home_owns_foreground(&self) -> bool {
        self.web_home.as_ref().is_some_and(|home| {
            home.visible && unsafe { GetForegroundWindow() == home.hwnd as HWND }
        })
    }

    pub(super) fn web_home_is_visible(&self) -> bool {
        self.web_home.as_ref().is_some_and(|home| home.visible)
    }

    pub(super) fn reveal_web_home(&mut self) -> bool {
        let Some(home) = &mut self.web_home else { return false };
        if self.view != View::Home || home.native_home { return false; }
        if !home.visible {
            unsafe {
                let mut rect: RECT = std::mem::zeroed();
                if GetWindowRect(self.h, &mut rect) != 0 {
                    let work = monitor_work(MonitorFromRect(&rect, MONITOR_DEFAULTTONEAREST));
                    let dpi = GetDpiForWindow(self.h).max(96) as i32;
                    rect.right = rect.left + web_ui::HOME_WIDTH as i32 * dpi / 96;
                    let (x, y, w, h) = fit_rect(rect, work);
                    let _ = home.window.set_position(PhysicalPosition::new(x, y));
                    let _ = home.window.set_size(PhysicalSize::new(w.max(1) as u32, h.max(1) as u32));
                }
            }
            if let Err(error) = home.window.show() {
                web_startup_error(&error.to_string());
                return true;
            }
            home.visible = true;
            home.session = home.session.wrapping_add(1);
        }
        // Focus follows the same Windows activation policy as the old launcher.
        let _ = home.window.set_focus();
        show(self.h, false);
        self.request_visible_icons();
        self.refresh_inline_preview();
        self.publish_web_home();
        true
    }

    pub(super) fn hide_web_home(&mut self) {
        if let Some(home) = &mut self.web_home {
            home.handoff = None;
            if home.visible {
                home.visible = false;
                let _ = home.window.hide();
            }
        }
    }

    fn web_revision(&self) -> String {
        format!("{}:{}:{}:{}", self.web_home.as_ref().map_or(0, |home| home.session),
            INPUT_EPOCH.with(InputEpoch::current), HOME_RESULT_ROWS.with(Cell::get), self.catalog_revision)
    }

    fn web_snapshot(&self) -> Option<Snapshot> {
        let home = self.web_home.as_ref()?;
        let visible = self.view == View::Home && home.visible;
        Some(Snapshot {
            version: home.published.as_ref().map_or(0, |state| state.version),
            revision: self.web_revision(),
            query: get(self.search),
            selected: visible.then(|| usize::try_from(self.selected_row()).ok()).flatten(),
            rows: if visible { self.items.iter().map(|(label, action)| self.web_row(label, action)).collect() } else { Vec::new() },
            feedback: if visible { get(self.status) } else { String::new() },
            preview: (visible && self.preview_shown).then(|| Preview {
                title: get(self.preview_heading), body: get(self.preview_body),
            }),
            object: if visible { Self::object_label(&self.launcher_object) } else { String::new() },
            recent_count: home.recent_count,
            recents_expanded: self.home_recents_expanded,
            font_family: self.settings.interface_font.family().to_owned(),
            font_size: self.settings.interface_font.size(),
            theme: match self.settings.ui_theme {
                launcher_theme::ThemeChoice::Dark => "dark",
                launcher_theme::ThemeChoice::Light => "light",
                launcher_theme::ThemeChoice::System => "system",
            },
            grid: self.settings.result_layout == ResultLayout::Grouped,
            visible,
        })
    }

    pub(super) fn web_row(&self, label: &str, action: &Action) -> Row {
        let label = label.strip_prefix("★  ").unwrap_or(label);
        let (title, owner, glyph, icon, pinned) = match action {
            Action::App(path) => {
                let local = self.settings.local_launch.as_slice().iter().any(|item| item.path() == path);
                (label, if local { "本地启动" } else { "应用" },
                    if local && path.extension().is_none() { "folder" } else { "app" },
                    self.icons.web_icon(path).map(str::to_owned), self.app_history.launcher.contains(path))
            }
            Action::Registered(hit) => {
                let owner = self.registry.packages.iter().find(|package| package.id == hit.plugin)
                    .map_or("轻坞", |package| package.name.as_str());
                let (owner, glyph) = match &hit.run {
                    Run::Translation | Run::ConfigureTranslation => ("内置翻译", "translate"),
                    Run::Preset(_) | Run::TextPreset(_) => (owner, "sparkles"),
                    Run::Shortcut(_) => (owner, "terminal"),
                    Run::CopyObject(_) => (owner, "copy"),
                    Run::ReopenProcessOutput { .. } => (owner, "clock"),
                    Run::OpenQuickWorkbench => (owner, "terminal"),
                    Run::System => (owner, "activity"),
                    _ => (owner, "action"),
                };
                (hit.title.as_str(), owner, glyph, None, self.pins.pinned(hit.surface, &hit.id))
            }
            _ => (label, "轻坞", "action", None, false),
        };
        Row { title: title.into(), owner: owner.into(), glyph, icon, pinned, menu: self.web_menu(action) }
    }

    fn web_menu(&self, action: &Action) -> Vec<MenuItem> {
        use MenuCommand::*;
        let mut menu = Vec::new();
        let mut push = |command, label, separator| menu.push(MenuItem { command, label, separator });
        match action {
            Action::App(path) => {
                push(Open, "打开", false);
                if context::supports_elevation(path) { push(Elevate, "以管理员身份运行", false); }
                push(Reveal, "打开所在位置", false);
                push(PinHome, if self.app_history.launcher.contains(path) { "取消固定到搜索框" } else { "固定到搜索框" }, true);
                push(PinPanel, if self.app_history.panel.contains(path) { "取消固定到超级面板" } else { "固定到超级面板" }, false);
                if self.app_history.recent.contains(path) { push(RemoveRecent, "移除最近记录", true); }
            }
            Action::Registered(hit) => {
                if self.registry.action_supports(&hit.id, Surface::Launcher) {
                    push(PinHome, if self.pins.pinned(Surface::Launcher, &hit.id) { "取消固定到搜索框" } else { "固定到搜索框" }, false);
                }
                if self.registry.action_supports(&hit.id, Surface::Selection) {
                    push(PinPanel, if self.pins.pinned(Surface::Selection, &hit.id) { "取消固定到超级面板" } else { "固定到超级面板" }, false);
                }
                if self.launcher_object.kind() == InputKind::None && self.home_shortcut_index(hit).is_some() {
                    push(EditShortcut, "编辑这条指令…", true);
                }
            }
            _ => {}
        }
        menu
    }

    pub(super) fn apply_web_menu(&mut self, row: usize, command: MenuCommand) -> Res<()> {
        let Some((_, action)) = self.items.get(row) else { return Ok(()) };
        if !self.web_menu(action).iter().any(|entry| entry.command == command) {
            return Err("此结果已不支持该操作。".into());
        }
        use MenuCommand::*;
        match action.clone() {
            Action::App(path) => {
                let mut next = self.app_history.clone();
                match command {
                    Open => return self.open_app(path, false),
                    Elevate => return self.open_app(path, true),
                    Reveal => return context::open_location(&path),
                    RemoveRecent => next.forget_app(&path),
                    PinHome => AppHistory::toggle(&mut next.launcher, path.clone()),
                    PinPanel => AppHistory::toggle(&mut next.panel, path.clone()),
                    EditShortcut => return Ok(()),
                }
                self.save_app_history(next)?;
                self.rebuild_with_selection(RebuildSelection::Restore(Some(&Action::App(path))));
            }
            Action::Registered(hit) => match command {
                PinHome => self.change_action_pin(&hit.id, Surface::Launcher)?,
                PinPanel => self.change_action_pin(&hit.id, Surface::Selection)?,
                EditShortcut => self.enter_native_home(NativeAction::EditShortcut(row))?,
                _ => {}
            },
            _ => {}
        }
        Ok(())
    }

    fn measure_web_home(&self, height: u32) {
        let Some(home) = self.web_home.as_ref().filter(|home| home.visible) else { return };
        unsafe {
            let hwnd = home.hwnd as HWND;
            let mut rect: RECT = std::mem::zeroed();
            if GetWindowRect(hwnd, &mut rect) == 0 { return; }
            let dpi = GetDpiForWindow(hwnd).max(96) as i32;
            let work = monitor_work(MonitorFromRect(&rect, MONITOR_DEFAULTTONEAREST));
            let old = rect;
            rect.right = rect.left + web_ui::HOME_WIDTH as i32 * dpi / 96;
            rect.bottom = rect.top + height.clamp(110, 600) as i32 * dpi / 96;
            let (x, y, w, h) = fit_rect(rect, work);
            if (x, y) != (old.left, old.top) { let _ = home.window.set_position(PhysicalPosition::new(x, y)); }
            if (w, h) != (old.right - old.left, old.bottom - old.top) {
                let _ = home.window.set_size(PhysicalSize::new(w.max(1) as u32, h.max(1) as u32));
            }
        }
    }

    fn publish_web_home(&mut self) {
        let Some(mut state) = self.web_snapshot() else { return };
        let Some(home) = &mut self.web_home else { return };
        if home.published.as_ref() != Some(&state) {
            state.version += 1;
            web_ui::publish(&home.window, &state);
            home.published = Some(state);
        }
    }

    fn enter_native_home(&mut self, action: NativeAction) -> Res<()> {
        let revision = self.web_revision();
        let Some(home) = &mut self.web_home else { return Ok(()) };
        home.native_home = true;
        home.handoff = Some((revision, action));
        let window = home.window.clone();
        let browser = home.hwnd;
        let host = self.h as usize;
        self.reveal_native();
        if unsafe { GetForegroundWindow() == self.h } {
            return self.finish_native_home();
        }
        // Let the foreground GUI thread request activation. Wait for the
        // native host to actually own the foreground before hiding or acting.
        if window.run_on_main_thread(move || unsafe {
            if GetForegroundWindow() == browser as HWND {
                SetForegroundWindow(host as HWND);
            }
            PostMessageW(host as HWND, web_ui::NATIVE_HOME_ACTIVATION, 0, 0);
        }).is_err() {
            self.cancel_native_home();
        }
        Ok(())
    }

    fn finish_native_home(&mut self) -> Res<()> {
        let Some((revision, action)) = self.web_home.as_mut().and_then(|home| home.handoff.take()) else {
            return Ok(());
        };
        self.hide_web_home();
        if self.view != View::Home || self.web_revision() != revision || unsafe { GetForegroundWindow() != self.h } {
            return Ok(());
        }
        self.focus();
        match action {
            NativeAction::Activate(row) if self.selected_row() == row as isize => self.activate_home_result(true),
            NativeAction::Activate(_) => Ok(()),
            NativeAction::EditShortcut(row) => {
                let Some((_, Action::Registered(hit))) = self.items.get(row) else { return Ok(()) };
                match self.home_shortcut_edit_witness(row, hit) {
                    Some(edit) => self.open_home_shortcut_editor(edit),
                    None => Ok(()),
                }
            }
            NativeAction::Paste => {
                self.launch_paste(host_clipboard::launcher_clipboard_sequence(), false, false);
                if let Some(home) = &mut self.web_home { home.native_home = false; }
                Ok(())
            }
        }
    }

    fn cancel_native_home(&mut self) {
        if let Some(home) = &mut self.web_home {
            home.handoff = None;
            home.native_home = false;
        }
        if self.web_home_owns_foreground() {
            show(self.h, false);
            self.status("未能切换窗口，请重试。");
        } else {
            self.dismiss();
        }
    }

    pub(super) fn apply_web_query(&mut self, value: String) -> Res<()> {
        if value.contains(['\0', '\r', '\n']) || value.encode_utf16().count() > 32_768 {
            return Err("搜索框最多接收 32768 个 UTF-16 代码单元的单行文字。".into());
        }
        if get(self.search) != value {
            INPUT_EPOCH.with(InputEpoch::invalidate);
            set(self.search, &value);
            self.event(Event::Command(SEARCH, EN_CHANGE_CODE))?;
        }
        Ok(())
    }

    fn handle_web_home(&mut self, input: Input) -> Res<()> {
        match input {
            Input::Snapshot => return Ok(()),
            Input::Measure { height, revision } => {
                if revision == self.web_revision() { self.measure_web_home(height); }
                return Ok(());
            }
            Input::Hide => {
                if self.web_home.as_ref().is_some_and(|home| home.visible) { self.dismiss(); }
                return Ok(());
            }
            _ => {}
        }
        if self.view != View::Home || !self.web_home_owns_foreground()
            || self.web_home.as_ref().is_some_and(|home| home.handoff.is_some()) { return Ok(()); }
        match input {
            Input::Query { value } => self.apply_web_query(value)?,
            Input::Select { row, ref revision } | Input::Activate { row, ref revision }
            | Input::Menu { row, ref revision, .. } => {
                if self.items_view != Some(View::Home) || *revision != self.web_revision() || row >= self.items.len() {
                    return Err("结果已更新，请重新选择。".into());
                }
                self.select_row(row);
                self.refresh_inline_preview();
                match input {
                    Input::Activate { .. } if matches!(self.items[row].1, Action::App(_)) => self.activate()?,
                    Input::Activate { .. } => self.enter_native_home(NativeAction::Activate(row))?,
                    Input::Menu { command, .. } => self.apply_web_menu(row, command)?,
                    _ => {}
                }
            }
            Input::ToggleRecents { revision } => {
                if revision == self.web_revision() && self.home_recent_scope() {
                    let previous = self.items.get(self.selected_row() as usize).map(|(_, action)| action.clone());
                    self.home_recents_expanded = !self.home_recents_expanded;
                    self.rebuild_with_selection(RebuildSelection::Restore(previous.as_ref()));
                }
            }
            Input::ClearObject { revision } if revision == self.web_revision() => self.restore_launcher_draft(),
            Input::Settings => self.graphical_settings()?,
            Input::Paste => self.enter_native_home(NativeAction::Paste)?,
            Input::Hide | Input::Snapshot | Input::Measure { .. } | Input::ClearObject { .. } => {}
        }
        Ok(())
    }

    pub(super) fn update_web_home(&mut self, message: u32) {
        if self.web_home.is_none() { return; }
        if self.web_home.as_ref().is_some_and(|home| home.handoff.is_some()) {
            if unsafe { GetForegroundWindow() == self.h } {
                if let Err(error) = self.finish_native_home() { self.status(&error); }
            } else if matches!(message, web_ui::BLUR | web_ui::NATIVE_HOME_ACTIVATION) {
                self.cancel_native_home();
            }
        }
        if message == web_ui::BLUR && self.web_home.as_ref().is_some_and(|home| home.visible)
            && !self.web_home_owns_foreground()
        {
            self.dismiss();
        }
        for _ in 0..16 {
            let Some(request) = self.web_home.as_ref().and_then(|home| home.requests.try_recv().ok()) else { break };
            let result = self.handle_web_home(request.input);
            self.publish_web_home();
            let result = result.map(|()| self.web_home.as_ref().and_then(|home| home.published.clone()));
            let _ = request.answer.try_send(result);
        }
        if self.view == View::Home && !self.paste_busy && self.paste_target.is_none()
            && self.web_home.as_ref().is_some_and(|home| !home.visible && !home.native_home)
            && unsafe { IsWindowVisible(self.h) != 0 && GetForegroundWindow() == self.h }
        {
            self.reveal_web_home();
        }
        self.publish_web_home();
    }
}
