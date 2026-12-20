//! Host discovery preferences for saved entries; changing a row never executes it.
use super::*;

const PER_PAGE: usize = 18;
const PREV: usize = 1000;
const NEXT: usize = 1001;

fn shortcut_visibility_session_current(opened: ActionStamp, now: ActionStamp) -> bool {
    opened == now && !has_pending_session_event_since(0)
        && !EVENTS.with(|queue| queue.borrow().iter().any(|event| matches!(event,
            Event::Tray(_) | Event::RecheckPluginFocus(_) | Event::ShortcutVisibility { .. }
            | Event::Command(DO | CANCEL | NAV_PLUGIN_SETTINGS | NAV_PLUGIN_IMPORT
                | NAV_PLUGIN_HOME_VISIBILITY | NAV_PLUGIN_PANEL_VISIBILITY, 0))))
}

#[derive(Clone, Copy)]
enum Target<'a> {
    Shortcut(&'a core::Shortcut),
    TextPreset(&'a core::Preset),
}

impl<'a> Target<'a> {
    fn label(self) -> (&'a str, &'a str) {
        match self {
            Self::Shortcut(item) => (&item.name, &item.keyword),
            Self::TextPreset(item) => (&item.name, &item.keyword),
        }
    }

    fn id(self) -> Option<&'a str> {
        match self {
            Self::Shortcut(item) => item.history_id.as_deref(),
            Self::TextPreset(item) => item.history_id.as_deref(),
        }
    }

    fn verify(self, settings: &Settings) -> bool {
        let id = self.id();
        if id.is_none() { return false; }
        match self {
            Self::Shortcut(expected) => {
                let mut rows = settings.shortcuts.iter().filter(|c| c.history_id.as_deref() == id);
                rows.next() == Some(expected) && rows.next().is_none()
            }
            Self::TextPreset(expected) => {
                let mut rows = settings.presets.iter().filter(|p| p.history_id.as_deref() == id);
                rows.next() == Some(expected) && rows.next().is_none()
            }
        }
    }
}

impl App {
    pub(super) fn edit_shortcut_visibility(&mut self, row: isize, epoch: u64) -> Res<()> {
        let Some(package) = self.selected_plugin_package() else { return Ok(()); };
        let plugin = match package.id.as_str() {
            plugins::ANYWHERE => plugins::ANYWHERE,
            plugins::SHORTCUTS => plugins::SHORTCUTS,
            _ => return Ok(()),
        };
        let is_preset = plugin == plugins::ANYWHERE;
        let stamp = self.action_stamp();
        let (owner, list, button) = (self.h, self.list, self.shortcut_visibility_button);
        // TrackPopupMenu can dispatch callbacks without running the outer App pump.
        // Focus may already have returned when it gives us a menu ID.
        let native_current = |catalog| {
            (unsafe { IsWindowVisible(button) != 0 && GetForegroundWindow() == owner })
                && send(list, LB_GETCURSEL, 0, 0) == row
                && PLUGIN_DETAIL_EPOCH.with(Cell::get) == epoch
                && shortcut_visibility_session_current(stamp, ActionStamp {
                    input: INPUT_EPOCH.with(InputEpoch::current), catalog,
                })
        };
        let current = |app: &App| app.view == View::Plugins && !app.quit
            && app.selected_plugin_package().is_some_and(|p| p.id == plugin && p.enabled && p.problem.is_none())
            && native_current(app.catalog_revision);
        if !current(self) { return Ok(()); }
        self.ensure_config_revision()?;
        let rows: Vec<_> = if is_preset {
            self.registry.text_preset_visibility_rows(&self.settings).into_iter()
                .map(|(item, editable, allowed)| (Target::TextPreset(item), editable, allowed)).collect()
        } else {
            self.registry.command_visibility_rows().into_iter().map(|(item, allowed)|
                (Target::Shortcut(item), item.history_id.is_some(), allowed.map(Some))).collect()
        };
        if rows.is_empty() {
            self.status(if is_preset { "没有已绑定连接且配置了文字入口的预设，请先打开 AI Anywhere 设置。"
                } else { "还没有已保存的指令，请先打开「快捷指令设置」。" });
            return Ok(());
        }
        let mut page = 0;
        let (expected, surface, show_it) = loop {
            if !current(self) { return Ok(()); }
            let start = page * PER_PAGE;
            let options = &rows[start..rows.len().min(start + PER_PAGE)];
            let result = unsafe {
                let mut rect = RECT::default();
                if GetWindowRect(self.shortcut_visibility_button, &mut rect) == 0 { return Ok(()); }
                let menu = CreatePopupMenu();
                if menu.is_null() { return Err("无法打开入口偏好菜单。".into()); }
                let add = |m, flags, id, title: &str| AppendMenuW(m, flags, id, wide(title).as_ptr()) != 0;
                let ok = (|| {
                    let help = if is_preset { "仅控制文字入口；仍受预设和插件总开关限制" }
                        else { "勾选 = 允许匹配；仍受插件总开关控制" };
                    if !add(menu, MF_GRAYED, 0, help) { return false; }
                    for (index, (target, editable, allowed)) in options.iter().enumerate() {
                        let (name, keyword) = target.label();
                        let label = if is_preset { format!("{} · {} · 第 {} 项", plugin_detail_text(name, 50),
                            plugin_detail_text(keyword, 60), start + index + 1) }
                            else { format!("{} · {}", plugin_detail_text(name, 50), plugin_detail_text(keyword, 60)) }
                            .replace('&', "&&");
                        if !editable {
                            let tip = if is_preset { "请先到 AI Anywhere 设置保存" } else { "请先到快捷指令设置保存" };
                            if !add(menu, MF_GRAYED, 0, &format!("{label}（{tip}）")) { return false; }
                            continue;
                        }
                        let sub = CreatePopupMenu();
                        if sub.is_null() { return false; }
                        if !add(menu, MF_POPUP, sub as usize, &label) { DestroyMenu(sub); return false; }
                        let captions = if is_preset { ["在主页显示文字入口", "在超级面板显示文字入口"] }
                            else { ["在主页显示", "在超级面板显示"] };
                        for (side, caption) in captions.iter().enumerate() {
                            let unconfigured = format!("{caption}（预设未配置）");
                            let caption = if allowed[side].is_none() { unconfigured.as_str() } else { caption };
                            let flag = match allowed[side] {
                                None => MF_GRAYED,
                                Some(true) => MF_CHECKED,
                                Some(false) => MF_UNCHECKED,
                            };
                            if !add(sub, flag | MF_STRING, index * 2 + side + 1, caption) { return false; }
                        }
                    }
                    (page == 0 || add(menu, MF_STRING, PREV, "上一页"))
                        && (start + options.len() == rows.len() || add(menu, MF_STRING, NEXT, "下一页"))
                })();
                let picked = if ok { TrackPopupMenu(menu, TPM_RETURNCMD | TPM_RIGHTBUTTON,
                    rect.left, rect.bottom, 0, self.h, null()) } else { 0 };
                DestroyMenu(menu);
                PostMessageW(self.h, WM_NULL, 0, 0);
                if !ok { return Err("无法显示入口偏好菜单。".into()); }
                picked as usize
            };
            match result {
                0 => return Ok(()),
                PREV if page > 0 => { page -= 1; continue; }
                NEXT if start + options.len() < rows.len() => { page += 1; continue; }
                id => {
                    let Some((target, editable, allowed)) = options.get((id - 1) / 2) else { return Ok(()); };
                    if !editable { return Ok(()); }
                    let side = (id - 1) % 2;
                    let Some(allowed) = allowed[side] else { return Ok(()); };
                    break (*target, [Surface::Launcher, Surface::Selection][side], !allowed);
                }
            }
        };
        if !current(self) { return Ok(()); }
        let shortcut;
        let preset;
        let expected = match expected {
            Target::Shortcut(item) => { shortcut = item.clone(); Target::Shortcut(&shortcut) }
            Target::TextPreset(item) => { preset = item.clone(); Target::TextPreset(&preset) }
        };
        let config = &self.config;
        let revision = self.config_revision.as_ref().ok_or(SETTINGS_FILE_CONFLICT)?;
        let verify = || {
            let disk = ConfigRevision::read(config)?;
            if &disk != revision { return Err(SETTINGS_FILE_CONFLICT.into()); }
            if !expected.verify(&disk.settings()?) {
                return Err("已保存的动作发生变化，请刷新后重试。".into());
            }
            // The catalog cannot be mutated while the outer App pump is suspended;
            // synchronous callbacks can still invalidate the native receipt.
            if !native_current(stamp.catalog) {
                return Err("插件页面或焦点已改变，未保存入口偏好。".into());
            }
            Ok(())
        };
        let user = config.parent().ok_or("找不到配置目录。")?;
        match expected {
            Target::Shortcut(item) => self.registry.set_command_visibility(user, item.history_id.as_deref()
                .ok_or("缺少指令身份。")?, surface, show_it, verify)?,
            Target::TextPreset(item) => self.registry.set_text_preset_visibility(user, item, surface,
                show_it, &self.settings, verify)?,
        }
        self.invalidate_plugin_detail_receipts();
        self.invalidate_action_catalog();
        self.refresh_plugin_details();
        self.status(&format!("已保存「{}」的{}入口：{}。", plugin_detail_text(expected.label().0, 32),
            if surface == Surface::Launcher { "主页" } else { "超级面板" },
            if show_it { "允许匹配" } else { "隐藏" }));
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn entry_menu_rejects_pending_navigation_and_focus_that_already_returned() {
        let stamp = || ActionStamp { input: INPUT_EPOCH.with(InputEpoch::current), catalog: 4 };
        assert!(shortcut_visibility_session_current(stamp(), stamp()));
        for pending in [
            Event::Hide, Event::ForegroundLost(7), Event::Shutdown,
            Event::Command(NAV_RELOAD, 0), Event::Command(NAV_HOME, 0),
            Event::Command(NAV_PLUGIN_SETTINGS, 0), Event::Tray(WM_RBUTTONUP as isize),
        ] {
            let opened = stamp();
            enqueue(pending);
            assert!(!shortcut_visibility_session_current(opened, stamp()));
            let at_delivery = stamp();
            assert!(!shortcut_visibility_session_current(at_delivery, at_delivery));
            EVENTS.with(|events| events.borrow_mut().clear());
        }

        let opened = stamp();
        enqueue(Event::ForegroundLost(7));
        EVENTS.with(|events| events.borrow_mut().clear());
        assert!(!shortcut_visibility_session_current(opened, stamp()));
        assert!(shortcut_visibility_session_current(stamp(), stamp()));
    }
}
