//! Unowned plugin windows share the host UI thread and one application pump.
use crate::{core::Res, native::wide};
use std::{
    cell::{Cell, RefCell},
    ptr::{null, null_mut},
};
use windows_sys::Win32::{
    Foundation::{GetLastError, ERROR_CLASS_ALREADY_EXISTS, HWND, LPARAM, LRESULT, WPARAM},
    Graphics::Gdi::{GetSysColorBrush, COLOR_WINDOW},
    System::LibraryLoader::GetModuleHandleW,
    UI::{Input::KeyboardAndMouse::IsWindowEnabled, WindowsAndMessaging::*},
};

const CLASS: &str = "QingDockPluginFrame";

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Kind {
    Shortcuts,
    Translation,
    #[allow(dead_code)] // Reserved for the Anywhere frame; never creates a placeholder.
    Anywhere,
}

impl Kind {
    fn title(self) -> &'static str {
        match self {
            Self::Shortcuts => "快捷指令",
            Self::Translation => "翻译结果",
            Self::Anywhere => "AI Anywhere",
        }
    }
}

#[derive(Clone, Copy)]
pub(crate) enum FrameEvent {
    Layout,
    Close,
    Destroyed,
}

struct Slot {
    hwnd: HWND,
    kind: Kind,
    generation: u64,
    wake: HWND,
    layout: bool,
    closed: bool,
    destroyed: bool,
}

thread_local! {
    static GENERATION: Cell<u64> = const { Cell::new(0) };
    static SLOTS: RefCell<Vec<Slot>> = const { RefCell::new(Vec::new()) };
}

pub(crate) fn is_plugin_frame(hwnd: HWND) -> bool {
    SLOTS.with(|slots| {
        slots
            .borrow()
            .iter()
            .any(|slot| slot.hwnd == hwnd && !slot.destroyed)
    })
}

pub(crate) fn owns_capture_source(hwnd: HWND) -> bool {
    !hwnd.is_null()
        && (is_plugin_frame(hwnd) || is_plugin_frame(unsafe { GetAncestor(hwnd, GA_ROOTOWNER) }))
}

#[derive(Clone, Copy)]
pub(crate) struct Identity {
    pub(crate) hwnd: HWND,
    kind: Kind,
    generation: u64,
}

pub(crate) fn identity(hwnd: HWND) -> Option<Identity> {
    SLOTS.with(|slots| {
        slots
            .borrow()
            .iter()
            .find(|slot| slot.hwnd == hwnd && !slot.destroyed)
            .map(|slot| Identity {
                hwnd,
                kind: slot.kind,
                generation: slot.generation,
            })
    })
}

impl Identity {
    pub(crate) fn is_kind(self, kind: Kind) -> bool {
        self.kind == kind
    }

    pub(crate) fn accepts_ui(self) -> bool {
        SLOTS.with(|slots| {
            slots.borrow().iter().any(|slot| {
                slot.hwnd == self.hwnd
                    && slot.kind == self.kind
                    && slot.generation == self.generation
                    && !slot.destroyed
                    && !slot.closed
            })
        }) && unsafe {
            GetForegroundWindow() == self.hwnd
                && IsWindowVisible(self.hwnd) != 0
                && IsWindowEnabled(self.hwnd) != 0
                && IsIconic(self.hwnd) == 0
        }
    }
}

unsafe extern "system" fn wnd(hwnd: HWND, message: u32, w: WPARAM, l: LPARAM) -> LRESULT {
    if matches!(message, WM_SIZE | WM_DPICHANGED | WM_CLOSE | WM_NCDESTROY) {
        let wake = SLOTS.with(|slots| {
            let mut slots = slots.borrow_mut();
            let slot = slots
                .iter_mut()
                .find(|slot| slot.hwnd == hwnd && !slot.destroyed)?;
            let pending = slot.layout || slot.closed;
            match message {
                WM_SIZE | WM_DPICHANGED => slot.layout = true,
                WM_CLOSE => slot.closed = true,
                WM_NCDESTROY => slot.destroyed = true,
                _ => {}
            }
            Some((!pending).then_some(slot.wake))
        });
        if let Some(wake) = wake {
            if let Some(owner) = wake {
                PostMessageW(owner, WM_NULL, 0, 0);
            }
            // Never quit the host. The outer pump owns park/destroy/draft transitions.
            if matches!(message, WM_CLOSE | WM_SIZE) {
                return 0;
            }
        }
    }
    DefWindowProcW(hwnd, message, w, l)
}

pub(crate) struct Frame {
    hwnd: HWND,
    kind: Kind,
    generation: u64,
}

impl Frame {
    pub(crate) fn create(kind: Kind, wake: HWND, icon: HICON) -> Res<Self> {
        let hwnd = unsafe {
            let instance = GetModuleHandleW(null());
            let class = wide(CLASS);
            let atom = RegisterClassW(&WNDCLASSW {
                lpfnWndProc: Some(wnd),
                hInstance: instance,
                hIcon: icon,
                hCursor: LoadCursorW(null_mut(), IDC_ARROW),
                hbrBackground: GetSysColorBrush(COLOR_WINDOW),
                lpszClassName: class.as_ptr(),
                ..std::mem::zeroed()
            });
            if atom == 0 && GetLastError() != ERROR_CLASS_ALREADY_EXISTS {
                return Err("无法注册插件窗口。".into());
            }
            CreateWindowExW(
                WS_EX_APPWINDOW,
                class.as_ptr(),
                wide(kind.title()).as_ptr(),
                WS_OVERLAPPEDWINDOW | WS_CLIPCHILDREN,
                CW_USEDEFAULT,
                CW_USEDEFAULT,
                760,
                570,
                null_mut(),
                null_mut(),
                instance,
                null(),
            )
        };
        if hwnd.is_null() {
            return Err("无法打开插件窗口。".into());
        }
        let generation = GENERATION.with(|generation| {
            let next = generation.get().wrapping_add(1);
            generation.set(next);
            next
        });
        SLOTS.with(|slots| {
            slots.borrow_mut().push(Slot {
                hwnd,
                kind,
                generation,
                wake,
                layout: false,
                closed: false,
                destroyed: false,
            })
        });
        Ok(Self {
            hwnd,
            kind,
            generation,
        })
    }

    pub(crate) fn hwnd(&self) -> HWND {
        self.hwnd
    }
    pub(crate) fn owns(&self, hwnd: HWND) -> bool {
        !hwnd.is_null()
            && self.with_slot(|slot| !slot.destroyed).unwrap_or(false)
            && (hwnd == self.hwnd || unsafe { IsChild(self.hwnd, hwnd) } != 0)
    }
    fn with_slot<T>(&self, read: impl FnOnce(&Slot) -> T) -> Option<T> {
        SLOTS.with(|slots| {
            slots
                .borrow()
                .iter()
                .find(|slot| {
                    slot.hwnd == self.hwnd
                        && slot.generation == self.generation
                        && slot.kind == self.kind
                })
                .map(read)
        })
    }
    pub(crate) fn has_close_pending(&self) -> bool {
        self.with_slot(|slot| slot.closed || slot.destroyed)
            .unwrap_or(true)
    }
    pub(crate) fn is_visible(&self) -> bool {
        self.with_slot(|slot| !slot.destroyed).unwrap_or(false)
            && unsafe { IsWindowVisible(self.hwnd) } != 0
    }
    pub(crate) fn is_foreground(&self) -> bool {
        Identity {
            hwnd: self.hwnd,
            kind: self.kind,
            generation: self.generation,
        }
        .accepts_ui()
    }
    pub(crate) fn reveal(&self) {
        if self.has_close_pending() {
            return;
        }
        unsafe {
            ShowWindow(
                self.hwnd,
                if IsIconic(self.hwnd) != 0 {
                    SW_RESTORE
                } else {
                    SW_SHOWNOACTIVATE
                },
            );
            SetForegroundWindow(self.hwnd);
        }
    }
    pub(crate) fn hide(&self) {
        if self.is_visible() {
            unsafe {
                ShowWindow(self.hwnd, SW_HIDE);
            }
        }
    }
    pub(crate) fn take_event(&self) -> Option<FrameEvent> {
        SLOTS.with(|slots| {
            let mut slots = slots.borrow_mut();
            let slot = slots.iter_mut().find(|slot| {
                slot.hwnd == self.hwnd
                    && slot.generation == self.generation
                    && slot.kind == self.kind
            })?;
            if slot.destroyed {
                return Some(FrameEvent::Destroyed);
            }
            if std::mem::take(&mut slot.closed) {
                return Some(FrameEvent::Close);
            }
            std::mem::take(&mut slot.layout).then_some(FrameEvent::Layout)
        })
    }
}
impl Drop for Frame {
    fn drop(&mut self) {
        let live = SLOTS.with(|slots| {
            let mut slots = slots.borrow_mut();
            slots
                .iter()
                .position(|slot| slot.hwnd == self.hwnd && slot.generation == self.generation)
                .is_some_and(|index| !slots.remove(index).destroyed)
        });
        if live {
            unsafe {
                DestroyWindow(self.hwnd);
            }
        }
    }
}
