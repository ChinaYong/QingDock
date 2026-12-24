use crate::core::{hotkey, Res, Settings};
use windows_sys::Win32::{
    Foundation::HWND,
    UI::Input::KeyboardAndMouse::{RegisterHotKey, UnregisterHotKey},
};

type Combo = (u32, u32);
type Slots = [Option<Binding>; 2];
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct Binding {
    id: i32,
    combo: Combo,
}

#[derive(Default)]
pub struct Hotkeys {
    held: Slots,
    actions: Vec<(String, Binding)>,
    serial: i32,
}

impl Hotkeys {
    pub fn desired(s: &Settings) -> Res<[Combo; 2]> {
        let a = hotkey(&s.launcher_hotkey).ok_or("启动器快捷键格式无效。")?;
        let b = hotkey(&s.selection_hotkey).ok_or("超级面板快捷键格式无效。")?;
        if a == b {
            return Err("启动器和超级面板不能使用同一快捷键。".into());
        }
        if s.action_hotkeys
            .values()
            .filter_map(|raw| hotkey(raw))
            .any(|combo| combo == a || combo == b)
        {
            return Err("启动器或超级面板快捷键与动作全局快捷键冲突，请更换。".into());
        }
        Ok([a, b])
    }

    pub(crate) fn validate_action_hotkey(
        s: &Settings,
        action_id: &str,
        raw: &str,
    ) -> Res<Option<(String, Combo)>> {
        let trimmed = raw.trim();
        if trimmed.is_empty() {
            return Ok(None);
        }
        let combo = hotkey(trimmed).ok_or(
            "全局快捷键格式无效，请使用 Ctrl/Alt/Shift/Win 加字母、数字、F1–F24 或 Space。",
        )?;
        let canonical = crate::core::canonical_hotkey(trimmed).ok_or("全局快捷键格式无效。")?;
        if hotkey(&s.launcher_hotkey) == Some(combo) {
            return Err("该快捷键与启动器主快捷键冲突。".into());
        }
        if hotkey(&s.selection_hotkey) == Some(combo) {
            return Err("该快捷键与超级面板快捷键冲突。".into());
        }
        if let Some((other, _)) = s
            .action_hotkeys
            .iter()
            .find(|(id, text)| id.as_str() != action_id && hotkey(text) == Some(combo))
        {
            return Err(format!("该快捷键已被其他动作（{other}）占用。"));
        }
        Ok(Some((canonical, combo)))
    }

    pub(crate) fn desired_actions(
        s: &Settings,
        mut eligible: impl FnMut(&str) -> bool,
    ) -> Vec<(String, Combo)> {
        let host = [hotkey(&s.launcher_hotkey), hotkey(&s.selection_hotkey)];
        let mut seen = Vec::new();
        let mut out = Vec::new();
        for (id, raw) in &s.action_hotkeys {
            if !eligible(id) {
                continue;
            }
            let Some(combo) = hotkey(raw) else {
                continue;
            };
            if host.contains(&Some(combo)) || seen.contains(&combo) {
                continue;
            }
            seen.push(combo);
            out.push((id.clone(), combo));
        }
        out
    }

    fn missing(&self, desired: [Combo; 2]) -> [bool; 2] {
        std::array::from_fn(|slot| {
            !self.held[slot].is_some_and(|binding| binding.combo == desired[slot])
        })
    }

    pub fn registration_issue(&self, settings: &Settings) -> Option<&'static str> {
        let Ok(desired) = Self::desired(settings) else {
            return Some("快捷键配置无效，请在设置中修改。");
        };
        match self.missing(desired) {
            [false, false] => None,
            [true, false] => Some("启动器快捷键未启用，可从托盘打开设置。"),
            [false, true] => Some("超级面板快捷键未启用，可在设置中修改。"),
            [true, true] => Some("两个快捷键均未启用，可从托盘打开设置。"),
        }
    }

    fn register(&mut self, h: HWND, combo: Combo) -> Option<Binding> {
        self.serial = self.serial % 0xbfff + 1;
        while self.held.iter().flatten().any(|b| b.id == self.serial)
            || self.actions.iter().any(|(_, b)| b.id == self.serial)
        {
            self.serial = self.serial % 0xbfff + 1;
        }
        let id = self.serial;
        if unsafe { RegisterHotKey(h, id, combo.0, combo.1) } == 0 {
            return None;
        }
        Some(Binding { id, combo })
    }

    pub fn empty(&self) -> bool {
        self.held == [None, None]
    }

    // On first launch only, keep a working binding even when the other is taken.
    pub fn initial(&mut self, h: HWND, desired: [Combo; 2]) -> bool {
        if !self.empty() {
            return false;
        }
        for (slot, combo) in desired.into_iter().enumerate() {
            self.held[slot] = self.register(h, combo);
        }
        self.held.iter().all(Option::is_some)
    }

    pub fn replace(
        &mut self,
        h: HWND,
        desired: [Combo; 2],
        persist: impl FnOnce() -> Res<()>,
    ) -> Res<()> {
        let old = self.held;
        let mut result = [None; 2];
        let mut staged = [None; 2];
        let outcome = (|| {
            for (slot, combo) in desired.into_iter().enumerate() {
                // Reuse a registered combination even if its destination is swapped.
                result[slot] = if let Some(old) = old.iter().flatten().find(|b| b.combo == combo) {
                    Some(*old)
                } else {
                    let new = self.register(h, combo).ok_or_else(|| {
                        let name = if slot == 0 {
                            "启动器"
                        } else {
                            "超级面板"
                        };
                        format!("{name}的新快捷键被占用或被系统保留；原快捷键未更改。")
                    })?;
                    staged[slot] = Some(new);
                    Some(new)
                };
            }
            persist()
        })();
        if outcome.is_err() {
            Self::release(h, staged.into_iter().flatten());
            return outcome;
        }
        Self::release(
            h,
            old.into_iter()
                .flatten()
                .filter(|b| !result.contains(&Some(*b))),
        );
        self.held = result;
        Ok(())
    }

    pub(crate) fn sync_actions(&mut self, h: HWND, desired: &[(String, Combo)]) -> Vec<String> {
        let old = std::mem::take(&mut self.actions);
        let mut kept = Vec::new();
        let mut to_release = Vec::new();
        for (id, binding) in old {
            if desired
                .iter()
                .any(|(want_id, want_combo)| *want_id == id && *want_combo == binding.combo)
                && !self
                    .held
                    .iter()
                    .flatten()
                    .any(|host| host.combo == binding.combo)
            {
                kept.push((id, binding));
            } else {
                to_release.push(binding);
            }
        }
        Self::release(h, to_release.into_iter());
        self.actions = kept;
        let mut failed = Vec::new();
        for (id, combo) in desired {
            if self.actions.iter().any(|(existing, _)| existing == id) {
                continue;
            }
            if self.held.iter().flatten().any(|host| host.combo == *combo)
                || self
                    .actions
                    .iter()
                    .any(|(_, binding)| binding.combo == *combo)
            {
                failed.push(id.clone());
                continue;
            }
            if let Some(binding) = self.register(h, *combo) {
                self.actions.push((id.clone(), binding));
            } else {
                failed.push(id.clone());
            }
        }
        failed
    }

    pub(crate) fn replace_action(
        &mut self,
        h: HWND,
        action_id: &str,
        combo: Option<Combo>,
        persist: impl FnOnce() -> Res<()>,
    ) -> Res<()> {
        let existing = self.actions.iter().position(|(id, _)| id == action_id);
        match combo {
            None => {
                persist()?;
                if let Some(index) = existing {
                    let (_, binding) = self.actions.remove(index);
                    Self::release(h, std::iter::once(binding));
                }
                Ok(())
            }
            Some(target) => {
                if let Some(index) = existing {
                    if self.actions[index].1.combo == target {
                        return persist();
                    }
                }
                if self.held.iter().flatten().any(|b| b.combo == target)
                    || self
                        .actions
                        .iter()
                        .any(|(id, b)| id != action_id && b.combo == target)
                {
                    return Err("该全局快捷键已被其他快捷键占用；原快捷键未更改。".into());
                }
                let registered = self
                    .register(h, target)
                    .ok_or("该全局快捷键被其他程序占用或被系统保留；原快捷键未更改。")?;
                if let Err(error) = persist() {
                    Self::release(h, std::iter::once(registered));
                    return Err(error);
                }
                if let Some(index) = existing {
                    let (_, old) = self.actions.remove(index);
                    Self::release(h, std::iter::once(old));
                }
                self.actions.push((action_id.to_owned(), registered));
                Ok(())
            }
        }
    }

    pub(crate) fn holds(&self, mods: u32, key: u32) -> bool {
        self.held
            .iter()
            .flatten()
            .any(|b| (b.combo.0 & 15, b.combo.1) == (mods, key))
            || self
                .actions
                .iter()
                .any(|(_, b)| (b.combo.0 & 15, b.combo.1) == (mods, key))
    }

    pub fn action(&self, id: usize, packed: isize) -> Option<usize> {
        let mods = packed as u32 & 0xf;
        let key = (packed as u32 >> 16) & 0xffff;
        self.held.iter().position(|b| {
            b.is_some_and(|binding| {
                binding.id as usize == id && (binding.combo.0 & 0xf, binding.combo.1) == (mods, key)
            })
        })
    }
    pub(crate) fn fixture_message(&self, slot: usize) -> Option<(usize, isize)> {
        let binding = self.held.get(slot).copied().flatten()?;
        Some((
            binding.id as usize,
            ((binding.combo.1 << 16) | (binding.combo.0 & 0xf)) as isize,
        ))
    }

    pub(crate) fn action_id(&self, id: usize, packed: isize) -> Option<&str> {
        let mods = packed as u32 & 0xf;
        let key = (packed as u32 >> 16) & 0xffff;
        self.actions.iter().find_map(|(action, binding)| {
            (binding.id as usize == id && (binding.combo.0 & 0xf, binding.combo.1) == (mods, key))
                .then_some(action.as_str())
        })
    }

    pub(crate) fn matches_any(&self, id: usize, packed: isize) -> bool {
        self.action(id, packed).is_some() || self.action_id(id, packed).is_some()
    }

    #[cfg(test)]
    pub(crate) fn fixture_action_message(&self, action_id: &str) -> Option<(usize, isize)> {
        let (_, binding) = self.actions.iter().find(|(id, _)| id == action_id)?;
        Some((
            binding.id as usize,
            ((binding.combo.1 << 16) | (binding.combo.0 & 0xf)) as isize,
        ))
    }

    pub fn clear(&mut self, h: HWND) {
        Self::release(h, self.held.into_iter().flatten());
        Self::release(h, self.actions.drain(..).map(|(_, b)| b));
        self.held = [None; 2];
    }

    fn release(h: HWND, bindings: impl Iterator<Item = Binding>) {
        for b in bindings {
            unsafe { UnregisterHotKey(h, b.id) };
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::native::wide;
    use std::{cell::Cell, ptr::null_mut};
    use windows_sys::Win32::UI::WindowsAndMessaging::{CreateWindowExW, DestroyWindow};

    #[test]
    fn swapping_and_failed_rebind_keep_old_native_hotkeys() {
        let create = || unsafe {
            CreateWindowExW(
                0,
                wide("STATIC").as_ptr(),
                wide("key-test").as_ptr(),
                0,
                0,
                0,
                0,
                0,
                null_mut(),
                null_mut(),
                null_mut(),
                std::ptr::null(),
            )
        };
        let left = create();
        let right = create();
        assert!(!left.is_null() && !right.is_null());
        let [a, b, c, d] = [0x82, 0x83, 0x84, 0x85].map(|vk| (0x4007, vk));
        let mut keys = Hotkeys::default();
        assert!(keys.initial(left, [a, b]));
        let old = keys.held;
        assert_ne!(unsafe { RegisterHotKey(right, 1, d.0, d.1) }, 0);
        let wrote = Cell::new(false);
        assert!(keys
            .replace(left, [c, d], || {
                wrote.set(true);
                Ok(())
            })
            .is_err());
        assert!(!wrote.get());
        assert_eq!(keys.held, old);
        assert_ne!(unsafe { RegisterHotKey(right, 2, c.0, c.1) }, 0);
        unsafe { UnregisterHotKey(right, 2) };
        assert!(keys
            .replace(left, [c, b], || Err("假定保存失败".into()))
            .is_err());
        assert_eq!(keys.held, old);
        assert_ne!(unsafe { RegisterHotKey(right, 2, c.0, c.1) }, 0);
        keys.replace(left, [b, a], || Ok(())).unwrap();
        assert_eq!(keys.held, [old[1], old[0]]);
        let binding = old[0].unwrap();
        assert_eq!(
            keys.action(binding.id as usize, ((a.1 << 16) | (a.0 & 0xf)) as isize),
            Some(1)
        );
        keys.clear(left);
        assert!(
            !keys.initial(left, [a, d]),
            "startup collision must be reported"
        );
        assert_eq!(keys.missing([a, d]), [false, true]);
        assert_eq!(keys.missing([d, a]), [true, true]);
        unsafe { UnregisterHotKey(right, 1) };
        keys.replace(left, [a, d], || Ok(())).unwrap();
        assert_eq!(keys.missing([a, d]), [false, false]);
        keys.clear(left);
        unsafe {
            DestroyWindow(left);
            DestroyWindow(right);
        }
    }

    #[test]
    fn per_action_hotkeys_validate_register_rollback_and_sync() {
        let create = || unsafe {
            CreateWindowExW(
                0,
                wide("STATIC").as_ptr(),
                wide("action-key-test").as_ptr(),
                0,
                0,
                0,
                0,
                0,
                null_mut(),
                null_mut(),
                null_mut(),
                std::ptr::null(),
            )
        };
        let host = create();
        let other = create();
        assert!(!host.is_null() && !other.is_null());

        let mut settings = Settings::default();
        settings.launcher_hotkey = "Ctrl+Alt+Shift+F16".into();
        settings.selection_hotkey = "Ctrl+Alt+Shift+F17".into();
        let echo = "qingdock.shortcuts/echo";
        let wb = "core/panel/open-quick-workbench";

        assert!(Hotkeys::validate_action_hotkey(&settings, echo, "Ctrl+Alt+Shift+F16").is_err());
        assert!(Hotkeys::validate_action_hotkey(&settings, echo, "Ctrl+Alt+Shift+F17").is_err());
        let (canonical, combo) =
            Hotkeys::validate_action_hotkey(&settings, echo, "ctrl+alt+shift+f18")
                .unwrap()
                .unwrap();
        assert_eq!(canonical, "Ctrl+Alt+Shift+F18");
        settings
            .action_hotkeys
            .insert(echo.into(), canonical.clone());
        assert!(Hotkeys::validate_action_hotkey(&settings, wb, "Ctrl+Alt+Shift+F18").is_err());
        assert!(Hotkeys::validate_action_hotkey(&settings, echo, "")
            .unwrap()
            .is_none());

        let mut colliding = settings.clone();
        colliding.launcher_hotkey = "Ctrl+Alt+Shift+F18".into();
        assert!(Hotkeys::desired(&colliding).is_err());

        let mut keys = Hotkeys::default();
        let host_combos = Hotkeys::desired(&settings).unwrap();
        assert!(keys.initial(host, host_combos));

        // Rollback on persist failure must release the newly registered OS hotkey.
        assert!(keys
            .replace_action(host, echo, Some(combo), || Err("磁盘冲突".into()))
            .is_err());
        assert!(!keys.holds(combo.0 & 15, combo.1));
        assert_ne!(unsafe { RegisterHotKey(other, 1, combo.0, combo.1) }, 0);
        // OS collision by another window must fail before persist runs.
        let persisted = Cell::new(false);
        assert!(keys
            .replace_action(host, echo, Some(combo), || {
                persisted.set(true);
                Ok(())
            })
            .is_err());
        assert!(!persisted.get());
        unsafe { UnregisterHotKey(other, 1) };

        keys.replace_action(host, echo, Some(combo), || Ok(()))
            .unwrap();
        assert!(keys.holds(combo.0 & 15, combo.1));
        let (id, packed) = keys.fixture_action_message(echo).unwrap();
        assert_eq!(keys.action_id(id, packed), Some(echo));
        assert!(keys.matches_any(id, packed));

        // Syncing with action ineligible unregisters it cleanly.
        let desired_none = Hotkeys::desired_actions(&settings, |_| false);
        assert!(keys.sync_actions(host, &desired_none).is_empty());
        assert!(keys.fixture_action_message(echo).is_none());
        assert!(!keys.holds(combo.0 & 15, combo.1));

        // Re-syncing restores it.
        let desired_some = Hotkeys::desired_actions(&settings, |id| id == echo);
        assert!(keys.sync_actions(host, &desired_some).is_empty());
        assert!(keys.fixture_action_message(echo).is_some());

        keys.replace_action(host, echo, None, || Ok(())).unwrap();
        assert!(keys.fixture_action_message(echo).is_none());
        keys.clear(host);
        unsafe {
            DestroyWindow(host);
            DestroyWindow(other);
        }
    }
}
