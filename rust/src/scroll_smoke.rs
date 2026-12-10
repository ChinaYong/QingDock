//! Only installed on the hosted smoke fixture's native results control.
use std::{cell::RefCell, ptr::null_mut, time::Instant};
use windows_sys::Win32::{
    Foundation::{HWND, LPARAM, LRESULT, RECT, WPARAM},
    Graphics::Gdi::GetUpdateRect,
    UI::{
        Controls::{LVIR_BOUNDS, LVM_GETITEMRECT},
        Shell::{DefSubclassProc, RemoveWindowSubclass, SetWindowSubclass},
        WindowsAndMessaging::*,
    },
};

const SUBCLASS: usize = 8;
const CAPACITY: usize = 128;
pub const WHEEL_TAG: usize = 0x5144_0000;

#[derive(Clone, Copy)]
pub enum Input {
    Wheel { tag: usize, delta: i16 },
    Thumb { message_pos: u16, track_pos: Option<i32>, cursor_y: i16 },
}

pub struct Sample {
    pub at: Instant,
    pub input: Input,
    pub motion: Option<(Instant, i32)>,
    pub offset_after: Option<i32>,
    pub painted: Option<Instant>,
    pub superseded: bool,
}

pub struct Trace {
    pub origin: i32,
    pub offset: i32,
    pub samples: Vec<Sample>,
    pub icons: Vec<(Instant, Instant)>,
    pub dropped: usize,
    pending_paint: Option<usize>,
}

thread_local! {
    static TRACE: RefCell<Option<Trace>> = const { RefCell::new(None) };
}

pub fn content_top(h: HWND) -> Option<i32> {
    let mut rect = RECT { left: LVIR_BOUNDS as i32, top: 0, right: 0, bottom: 0 };
    (unsafe { SendMessageW(h, LVM_GETITEMRECT, 0, &mut rect as *mut RECT as LPARAM) } != 0)
        .then_some(rect.top)
}

impl Trace {
    fn input(&mut self, input: Input, at: Instant) -> Option<usize> {
        if self.samples.len() == CAPACITY {
            self.dropped += 1;
            return None;
        }
        let index = self.samples.len();
        self.samples.push(Sample {
            at, input, motion: None, offset_after: None, painted: None, superseded: false,
        });
        Some(index)
    }

    fn offset(&mut self, offset: i32, at: Instant) {
        if offset == self.offset {
            return;
        }
        self.offset = offset;
        let Some(index) = self.samples.len().checked_sub(1) else { return; };
        if self.dropped != 0 {
            return;
        }
        let sample = &mut self.samples[index];
        if sample.motion.is_some() {
            return;
        }
        sample.motion = Some((at, offset));
        if let Some(old) = self.pending_paint.replace(index) {
            self.samples[old].superseded = true;
        }
    }
}

pub fn start(h: HWND) -> bool {
    let Some(origin) = content_top(h) else { return false; };
    if unsafe { SetWindowSubclass(h, Some(observe), SUBCLASS, 0) } == 0 {
        return false;
    }
    TRACE.set(Some(Trace {
        origin, offset: origin,
        samples: Vec::with_capacity(CAPACITY),
        icons: Vec::with_capacity(CAPACITY),
        dropped: 0,
        pending_paint: None,
    }));
    true
}

pub fn finish(h: HWND) -> Option<Trace> {
    let removed = unsafe { RemoveWindowSubclass(h, Some(observe), SUBCLASS) } != 0;
    TRACE.take().filter(|_| removed)
}

pub fn icons_start() -> Option<Instant> {
    TRACE.with(|slot| slot.borrow().is_some().then(Instant::now))
}

pub fn icons_finish(start: Instant) {
    let end = Instant::now();
    TRACE.with(|slot| {
        if let Some(trace) = slot.borrow_mut().as_mut() {
            if trace.icons.len() < CAPACITY {
                trace.icons.push((start, end));
            }
        }
    });
}

fn sample_offset(h: HWND) -> Option<(i32, Option<usize>)> {
    // One native item rectangle also works for clipped and offscreen row zero.
    let offset = content_top(h)?;
    let at = Instant::now();
    TRACE.with(|slot| {
        let mut state = slot.borrow_mut();
        let trace = state.as_mut()?;
        trace.offset(offset, at);
        Some((offset, trace.pending_paint))
    })
}

unsafe extern "system" fn observe(
    h: HWND, msg: u32, w: WPARAM, l: LPARAM, _: usize, _: usize,
) -> LRESULT {
    let input = match msg {
        WM_MOUSEWHEEL => Some(Input::Wheel { tag: GetMessageExtraInfo() as usize, delta: (w >> 16) as i16 }),
        WM_VSCROLL if w as u16 as i32 == SB_THUMBTRACK => {
            let mut info = SCROLLINFO {
                cbSize: std::mem::size_of::<SCROLLINFO>() as u32,
                fMask: SIF_TRACKPOS,
                ..std::mem::zeroed()
            };
            Some(Input::Thumb {
                message_pos: (w >> 16) as u16,
                track_pos: (GetScrollInfo(h, SB_VERT, &mut info) != 0).then_some(info.nTrackPos),
                cursor_y: (GetMessagePos() >> 16) as i16,
            })
        }
        _ => None,
    };
    if let Some(input) = input {
        let at = Instant::now();
        let index = TRACE.with(|slot| slot.borrow_mut().as_mut()?.input(input, at));
        let result = DefSubclassProc(h, msg, w, l);
        if let (Some(index), Some((offset, _))) = (index, sample_offset(h)) {
            TRACE.with(|slot| {
                if let Some(sample) = slot.borrow_mut().as_mut().and_then(|trace| trace.samples.get_mut(index)) {
                    sample.offset_after = Some(offset);
                }
            });
        }
        return result;
    }

    // A native scroll may paint within its own dispatch. Read geometry before
    // the actual paint, without forcing an invalidation or calling UpdateWindow.
    if msg == WM_PAINT && GetUpdateRect(h, null_mut(), 0) != 0 {
        let pending = sample_offset(h).and_then(|(_, pending)| pending);
        let result = DefSubclassProc(h, msg, w, l);
        let end = Instant::now();
        if let Some(pending) = pending {
            TRACE.with(|slot| {
                if let Some(trace) = slot.borrow_mut().as_mut().filter(|t| t.pending_paint == Some(pending)) {
                    trace.samples[pending].painted = Some(end);
                    trace.pending_paint = None;
                }
            });
        }
        return result;
    }
    DefSubclassProc(h, msg, w, l)
}
