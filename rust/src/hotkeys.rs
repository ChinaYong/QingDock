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
    serial: i32,
}

impl Hotkeys {
    pub fn desired(s: &Settings) -> Res<[Combo; 2]> {
        let a = hotkey(&s.launcher_hotkey).ok_or("启动器快捷键格式无效。")?;
        let b = hotkey(&s.selection_hotkey).ok_or("超级面板快捷键格式无效。")?;
        if a == b {
            return Err("启动器和超级面板不能使用同一快捷键。".into());
        }
        Ok([a, b])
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
        while self.held.iter().flatten().any(|b| b.id == self.serial) {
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

    pub(crate) fn holds(&self, mods: u32, key: u32) -> bool {
        self.held.iter().flatten().any(|b| (b.combo.0 & 15, b.combo.1) == (mods, key))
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
        Some((binding.id as usize, ((binding.combo.1 << 16) | (binding.combo.0 & 0xf)) as isize))
    }

    pub fn clear(&mut self, h: HWND) {
        Self::release(h, self.held.into_iter().flatten());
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
        assert!(!keys.initial(left, [a, d]), "startup collision must be reported");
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
}
