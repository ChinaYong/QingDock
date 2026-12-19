//! Host discovery preferences for saved commands; changing a row never runs the command.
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

impl App {
    pub(super) fn edit_shortcut_visibility(&mut self, row: isize, epoch: u64) -> Res<()> {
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
            && app.selected_plugin_package().is_some_and(|p| p.id == plugins::SHORTCUTS && p.enabled && p.problem.is_none())
            && native_current(app.catalog_revision);
        if !current(self) { return Ok(()); }
        self.ensure_config_revision()?;
        let rows = self.registry.command_visibility_rows();
        if rows.is_empty() { self.status("还没有已保存的指令，请先打开「快捷指令设置」。"); return Ok(()); }
        let mut page = 0;
        let (expected, surface, show_it) = loop {
            if !current(self) { return Ok(()); }
            let start = page * PER_PAGE;
            let options = &rows[start..rows.len().min(start + PER_PAGE)];
            let result = unsafe {
                let mut rect = RECT::default();
                if GetWindowRect(self.shortcut_visibility_button, &mut rect) == 0 { return Ok(()); }
                let menu = CreatePopupMenu();
                if menu.is_null() { return Err("无法打开指令入口菜单。".into()); }
                let add = |m, flags, id, title: &str| AppendMenuW(m, flags, id, wide(title).as_ptr()) != 0;
                let ok = (|| {
                    if !add(menu, MF_GRAYED, 0, "勾选 = 允许匹配；仍受插件总开关控制") { return false; }
                    for (index, (command, allowed)) in options.iter().enumerate() {
                        let label = format!("{} · {}", plugin_detail_text(&command.name, 50),
                            plugin_detail_text(&command.keyword, 60)).replace('&', "&&");
                        if command.history_id.is_none() {
                            if !add(menu, MF_GRAYED, 0, &format!("{label}（请先到快捷指令设置保存）")) { return false; }
                            continue;
                        }
                        let sub = CreatePopupMenu();
                        if sub.is_null() { return false; }
                        if !add(menu, MF_POPUP, sub as usize, &label) { DestroyMenu(sub); return false; }
                        for (side, caption) in ["在主页显示", "在超级面板显示"].iter().enumerate() {
                            let flag = if allowed[side] { MF_CHECKED } else { MF_UNCHECKED };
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
                if !ok { return Err("无法显示指令入口菜单。".into()); }
                picked as usize
            };
            match result {
                0 => return Ok(()),
                PREV if page > 0 => { page -= 1; continue; }
                NEXT if start + options.len() < rows.len() => { page += 1; continue; }
                id => {
                    let Some((cmd, allowed)) = options.get((id - 1) / 2) else { return Ok(()); };
                    if cmd.history_id.is_none() { return Ok(()); }
                    let side = (id - 1) % 2;
                    break ((*cmd).clone(), [Surface::Launcher, Surface::Selection][side], !allowed[side]);
                }
            }
        };
        if !current(self) { return Ok(()); }
        let config = &self.config;
        let revision = self.config_revision.as_ref().ok_or(SETTINGS_FILE_CONFLICT)?;
        let verify = || {
            let disk = ConfigRevision::read(config)?;
            if &disk != revision { return Err(SETTINGS_FILE_CONFLICT.into()); }
            let settings = disk.settings()?;
            let mut same_id = settings.shortcuts.iter().filter(|c| c.history_id == expected.history_id);
            if same_id.next() != Some(&expected) || same_id.next().is_some() {
                return Err("已保存的指令发生变化，请刷新后重试。".into());
            }
            // The catalog cannot be mutated while the outer App pump is suspended;
            // synchronous callbacks can still invalidate the native receipt.
            if !native_current(stamp.catalog) {
                return Err("插件页面或焦点已改变，未保存入口偏好。".into());
            }
            Ok(())
        };
        let user = config.parent().ok_or("找不到配置目录。")?;
        self.registry.set_command_visibility(user, expected.history_id.as_deref().ok_or("缺少指令身份。")?,
            surface, show_it, verify)?;
        self.invalidate_plugin_detail_receipts();
        self.invalidate_action_catalog();
        self.refresh_plugin_details();
        self.status(&format!("已保存「{}」的{}入口：{}。", plugin_detail_text(&expected.name, 32),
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
