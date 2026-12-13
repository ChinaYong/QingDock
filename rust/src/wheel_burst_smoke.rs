//! Hosted-only wheel diagnostic. Never drives the application's window procedures directly.
use std::{
    cell::RefCell,
    mem::{size_of, zeroed},
    ptr::null_mut,
    sync::{Arc, atomic::{AtomicBool, Ordering}},
    thread,
    time::{Duration, Instant},
};
use windows_sys::Win32::{
    Foundation::{HWND, LPARAM, LRESULT, POINT, RECT, WPARAM},
    Graphics::Gdi::{ClientToScreen, GetUpdateRect},
    System::SystemInformation::GetTickCount,
    UI::{
        Controls::{LVIR_BOUNDS, LVM_GETITEMRECT, LVM_REDRAWITEMS},
        Input::KeyboardAndMouse::{
            GetFocus, SendInput, INPUT, INPUT_0, INPUT_MOUSE, MOUSEEVENTF_WHEEL, MOUSEINPUT,
        },
        Shell::{DefSubclassProc, RemoveWindowSubclass, SetWindowSubclass},
        WindowsAndMessaging::*,
    },
};

const DELTAS: [i16; 6] = [-120, -120, -120, 120, 120, 120];
const SUBCLASS: usize = 14;
const TIMEOUT_TIMER: usize = 906;
const WAIT_MS: u32 = 1000;

#[derive(Clone, Copy, Default)]
struct Packet {
    arrival: Option<Instant>,
    queue_age_ms: Option<u32>,
    native: Option<(Instant, Instant)>,
    position: Option<(Instant, i32, i32)>,
    interior: bool,
    sync_paint: bool,
    superseded: bool,
    queued_paint: Option<(Instant, Instant)>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum TileQueries {
    Separate,
    Combined,
}

#[derive(Default, Debug)]
struct TileReads {
    tiles: usize,
    combined: usize,
    state_only: usize,
    image_only: usize,
    placeholder_draws: usize,
}

impl TileReads {
    fn proves(&self, arm: TileQueries) -> bool {
        self.tiles > 0 && self.placeholder_draws == self.tiles && match arm {
            TileQueries::Separate => self.combined == 0
                && self.state_only == self.tiles && self.image_only == self.tiles,
            TileQueries::Combined => self.combined == self.tiles
                && self.state_only == 0 && self.image_only == 0,
        }
    }
}

pub(crate) struct Burst {
    pub(crate) valid: bool,
    pub(crate) delta: [Option<i32>; DELTAS.len()],
    pub(crate) query_proof: bool,
    pub(crate) painted_tiles: usize,
}

struct Trace {
    results: usize,
    arm: Option<TileQueries>,
    reads: TileReads,
    native_paint_time: Span,
    queued_paint_time: Span,
    last: usize,
    bottom: i32,
    packet: [Packet; DELTAS.len()],
    active: Option<usize>,
    pending_paint: Option<usize>,
    in_wheel: bool,
    queued_paint: bool,
    native_paints: u32,
    other_sync_paints: u32,
    queued_paints: u32,
    redraw_rows: usize,
}

thread_local! {
    static TRACE: RefCell<Option<Trace>> = const { RefCell::new(None) };
}

pub(crate) fn tile_queries(hwnd: HWND) -> Option<TileQueries> {
    TRACE.with(|slot| {
        let trace = slot.borrow();
        let trace = trace.as_ref()?;
        if trace.results == hwnd as usize { trace.arm } else { None }
    })
}

pub(crate) fn record_tile_queries(
    combined: bool, state_only: bool, image_only: bool, placeholder_drawn: bool,
) {
    TRACE.with(|slot| {
        if let Some(trace) = slot.borrow_mut().as_mut() {
            trace.reads.tiles += 1;
            trace.reads.combined += usize::from(combined);
            trace.reads.state_only += usize::from(state_only);
            trace.reads.image_only += usize::from(image_only);
            trace.reads.placeholder_draws += usize::from(placeholder_drawn);
        }
    });
}

fn row(h: HWND, i: usize) -> Option<RECT> {
    let mut rect = RECT { left: LVIR_BOUNDS as i32, ..RECT::default() };
    (unsafe { SendMessageW(h, LVM_GETITEMRECT, i, &mut rect as *mut RECT as LPARAM) } != 0)
        .then_some(rect)
}

pub(crate) fn anchor(h: HWND) -> Option<i32> {
    row(h, 0).map(|rect| rect.top)
}

unsafe extern "system" fn observe(
    h: HWND, msg: u32, w: WPARAM, l: LPARAM, _id: usize, _data: usize,
) -> LRESULT {
    if msg == WM_MOUSEWHEEL {
        let scope = TRACE.with(|slot| {
            let trace = slot.borrow();
            let trace = trace.as_ref()?;
            Some((trace.active?, trace.last, trace.bottom))
        });
        if let Some((i, last, bottom)) = scope {
            let before = anchor(h);
            TRACE.with(|slot| slot.borrow_mut().as_mut().unwrap().in_wheel = true);
            let at = Instant::now();
            let result = DefSubclassProc(h, msg, w, l);
            let done = Instant::now();
            TRACE.with(|slot| slot.borrow_mut().as_mut().unwrap().in_wheel = false);
            let after = anchor(h);
            let sampled = Instant::now();
            let interior = after.is_some_and(|top| top < 0)
                && row(h, last).is_some_and(|tail| tail.bottom > bottom);
            TRACE.with(|slot| {
                let mut trace = slot.borrow_mut();
                let trace = trace.as_mut().unwrap();
                trace.packet[i].native = Some((at, done));
                trace.packet[i].position = before.zip(after).map(|(a, b)| (sampled, a, b));
                trace.packet[i].interior = interior;
                if before.zip(after).is_some_and(|(a, b)| a != b) {
                    if let Some(old) = trace.pending_paint.replace(i) {
                        trace.packet[old].superseded = true;
                    }
                }
            });
            return result;
        }
    }
    if msg == LVM_REDRAWITEMS && l >= 0 && l as usize >= w {
        TRACE.with(|slot| {
            if let Some(trace) = slot.borrow_mut().as_mut() {
                trace.redraw_rows += l as usize - w + 1;
            }
        });
    }
    if msg == WM_PAINT && GetUpdateRect(h, null_mut(), 0) != 0 {
        let (moved, queued) = TRACE.with(|slot| {
            let mut trace = slot.borrow_mut();
            let Some(trace) = trace.as_mut() else { return (None, false); };
            if std::mem::take(&mut trace.queued_paint) {
                trace.queued_paints += 1;
                (trace.pending_paint.take(), true)
            } else {
                if trace.in_wheel {
                    trace.native_paints += 1;
                    if let Some(i) = trace.active {
                        trace.packet[i].sync_paint = true;
                    }
                } else {
                    trace.other_sync_paints += 1;
                }
                (None, false)
            }
        });
        let started = Instant::now();
        let result = DefSubclassProc(h, msg, w, l);
        let finished = Instant::now();
        TRACE.with(|slot| {
            if let Some(trace) = slot.borrow_mut().as_mut() {
                if trace.arm.is_some() {
                    if queued {
                        trace.queued_paint_time.add(started, finished);
                    } else if trace.in_wheel {
                        trace.native_paint_time.add(started, finished);
                    }
                }
                if let Some(i) = moved {
                    trace.packet[i].queued_paint = Some((started, finished));
                }
            }
        });
        return result;
    }
    DefSubclassProc(h, msg, w, l)
}

#[derive(Default, Debug)]
struct Span {
    samples: usize,
    max_us: u128,
    sum_us: u128,
}

impl Span {
    fn add(&mut self, start: Instant, end: Instant) {
        let us = end.saturating_duration_since(start).as_micros();
        self.samples += 1;
        self.max_us = self.max_us.max(us);
        self.sum_us += us;
    }
}

pub(crate) fn run(
    owner: HWND, edit: HWND, results: HWND, last: usize, tag: usize,
    arm: Option<TileQueries>, mut dispatch: impl FnMut(&MSG),
) -> Result<Burst, &'static str> {
    let mut client = RECT::default();
    let mut saved = POINT::default();
    if unsafe {
        GetForegroundWindow() != owner || GetFocus() != edit || GetCursorPos(&mut saved) == 0
            || IsChild(owner, edit) == 0 || IsChild(owner, results) == 0
            || GetClientRect(results, &mut client) == 0
    } {
        return Err("ownership, edit focus or client geometry");
    }
    if anchor(results).ok_or("no first row rect")? >= 0
        || row(results, last).ok_or("no last row rect")?.bottom <= client.bottom
    {
        return Err("start has no headroom in both directions");
    }
    let mut point = POINT { x: client.right / 2, y: client.bottom / 2 };
    let ui_thread = unsafe { GetWindowThreadProcessId(owner, null_mut()) };
    if ui_thread == 0 || unsafe { ClientToScreen(results, &mut point) } == 0
        || unsafe { WindowFromPoint(point) } != results
    {
        return Err("point does not hit owned results");
    }
    let timer = unsafe { SetTimer(owner, TIMEOUT_TIMER, WAIT_MS, None) };
    if timer == 0 { return Err("timer"); }
    let h = results as usize;
    let window = owner as usize;
    let focus = edit as usize;
    let (x, y) = (point.x, point.y);
    if unsafe { SetWindowSubclass(results, Some(observe), SUBCLASS, 0) } == 0 {
        unsafe { KillTimer(owner, timer); }
        return Err("result observer");
    }
    TRACE.set(Some(Trace {
        results: h, arm, reads: TileReads::default(),
        native_paint_time: Span::default(), queued_paint_time: Span::default(),
        last, bottom: client.bottom, packet: [Packet::default(); DELTAS.len()],
        active: None, pending_paint: None, in_wheel: false, queued_paint: false,
        native_paints: 0, other_sync_paints: 0, queued_paints: 0, redraw_rows: 0,
    }));
    let cleanup = || unsafe {
        KillTimer(owner, timer);
        RemoveWindowSubclass(results, Some(observe), SUBCLASS);
        if GetForegroundWindow() == owner {
            SetCursorPos(saved.x, saved.y);
        }
    };
    if unsafe { SetCursorPos(x, y) } == 0 {
        cleanup();
        TRACE.set(None);
        return Err("cursor setup");
    }
    let stop = Arc::new(AtomicBool::new(false));
    let canceled = stop.clone();
    let producer = thread::Builder::new().spawn(move || {
        let mut sent = Vec::with_capacity(DELTAS.len());
        for (i, delta) in DELTAS.into_iter().enumerate() {
            let mut cursor = POINT::default();
            let mut info = GUITHREADINFO { cbSize: size_of::<GUITHREADINFO>() as u32,
                ..unsafe { zeroed() } };
            if canceled.load(Ordering::Acquire) || unsafe {
                GetForegroundWindow() as usize != window
                    || GetGUIThreadInfo(ui_thread, &mut info) == 0 || info.hwndFocus as usize != focus
                    || GetCursorPos(&mut cursor) == 0 || cursor.x != x || cursor.y != y
                    || WindowFromPoint(cursor) as usize != h
            } { break; }
            let input = INPUT { r#type: INPUT_MOUSE, Anonymous: INPUT_0 { mi: MOUSEINPUT {
                dwFlags: MOUSEEVENTF_WHEEL, mouseData: delta as u32, dwExtraInfo: tag + i,
                ..unsafe { zeroed() }
            } } };
            let at = Instant::now();
            if unsafe { SendInput(1, &input, size_of::<INPUT>() as i32) } != 1 { break; }
            sent.push(at);
            if i + 1 != DELTAS.len() { thread::sleep(Duration::from_millis(4)); }
        }
        sent
    });
    let Ok(producer) = producer else {
        cleanup();
        TRACE.set(None);
        return Err("input producer");
    };

    let mut pump_healthy = true;
    let mut received = 0;
    let mut invalid = 0;
    let mut other_wheel = 0;
    let mut dispatch_time = Span::default();
    let mut replies_during_receipts = Span::default();
    let mut replies_after_receipts = Span::default();
    let mut focus_kept = unsafe { GetForegroundWindow() == owner && GetFocus() == edit };
    let deadline = Instant::now() + Duration::from_millis(u64::from(WAIT_MS));
    while focus_kept && Instant::now() < deadline {
        let mut msg: MSG = unsafe { zeroed() };
        let read = unsafe { GetMessageW(&mut msg, null_mut(), 0, 0) };
        if read <= 0 || (msg.hwnd == owner && msg.message == WM_TIMER && msg.wParam == timer) {
            pump_healthy = read > 0;
            if read == 0 { unsafe { PostQuitMessage(msg.wParam as i32); } }
            break;
        }
        let at = Instant::now();
        let id = (msg.message == WM_MOUSEWHEEL).then(|| unsafe { GetMessageExtraInfo() } as usize)
            .and_then(|extra| extra.checked_sub(tag)).filter(|&i| i < DELTAS.len());
        if id.is_none() && msg.message == WM_MOUSEWHEEL && msg.hwnd == results {
            other_wheel += 1;
        }
        let paired = id.filter(|&i| {
            let valid = i == received && msg.hwnd == results && msg.pt.x == x && msg.pt.y == y
                && (msg.wParam >> 16) as i16 == DELTAS[i];
            received += 1;
            invalid += usize::from(!valid);
            valid
        });
        TRACE.with(|slot| {
            let mut trace = slot.borrow_mut();
            let trace = trace.as_mut().unwrap();
            trace.active = paired;
            trace.queued_paint = msg.hwnd == results && msg.message == WM_PAINT;
            if let Some(i) = paired {
                trace.packet[i].arrival = Some(at);
                trace.packet[i].queue_age_ms = Some(unsafe { GetTickCount() }.wrapping_sub(msg.time));
            }
        });
        dispatch(&msg);
        let done = Instant::now();
        if paired.is_some() { dispatch_time.add(at, done); }
        if msg.hwnd == owner && msg.message == crate::app_icons::ICONS_READY {
            if received < DELTAS.len() {
                replies_during_receipts.add(at, done);
            } else {
                replies_after_receipts.add(at, done);
            }
        }
        focus_kept = unsafe { GetForegroundWindow() == owner && GetFocus() == edit };
    }
    stop.store(true, Ordering::Release);
    let sent = producer.join().unwrap_or_default();
    cleanup();
    let trace = TRACE.with(|slot| slot.borrow_mut().take()).ok_or("no trace")?;
    let mut queue = Span::default();
    let mut native = Span::default();
    let mut motion = Span::default();
    let mut paint_wait = Span::default();
    let mut paint_time = Span::default();
    let (mut down, mut up, mut wrong, mut stationary, mut missing, mut superseded, mut unpainted) =
        (0, 0, 0, 0, 0, 0, 0);
    let mut interior = true;
    let mut displacement = [None; DELTAS.len()];
    let mut queue_us = [None; DELTAS.len()];
    let mut native_us = [None; DELTAS.len()];
    for (i, (&delta, sample)) in DELTAS.iter().zip(&trace.packet).enumerate() {
        if let Some((at, arrival)) = sent.get(i).copied().zip(sample.arrival) {
            queue.add(at, arrival);
            queue_us[i] = Some(arrival.saturating_duration_since(at).as_micros());
        }
        let Some(((entered, finished), (sampled, before, after))) = sample.native.zip(sample.position) else {
            missing += 1;
            continue;
        };
        native.add(entered, finished);
        native_us[i] = Some(finished.saturating_duration_since(entered).as_micros());
        interior &= sample.interior;
        displacement[i] = Some(after - before);
        if before == after { stationary += 1; continue; }
        if delta < 0 && after < before { down += 1; }
        else if delta > 0 && after > before { up += 1; }
        else { wrong += 1; }
        if let Some(&at) = sent.get(i) { motion.add(at, sampled); }
        if sample.superseded { superseded += 1; }
        if let Some((paint_start, paint_end)) = sample.queued_paint {
            paint_wait.add(sampled, paint_start);
            paint_time.add(paint_start, paint_end);
        } else if !sample.superseded && !sample.sync_paint {
            unpainted += 1;
        }
    }
    let intervals: Vec<_> = sent.windows(2).map(|pair| pair[1].duration_since(pair[0]).as_micros()).collect();
    let queue_age_ms = trace.packet.map(|packet| packet.queue_age_ms);
    let complete = pump_healthy && sent.len() == DELTAS.len() && received == sent.len() && invalid == 0
        && queue.samples == sent.len() && missing == 0 && other_wheel == 0;
    super::App::record_smoke(format_args!(
        "wheel burst: sent={} received={received} unmatched={} invalid={invalid} other_wheel={other_wheel} interval_us={intervals:?} queue_age_ms={queue_age_ms:?} delta_px={displacement:?} complete={complete} pump_healthy={pump_healthy} interior={interior} focus_kept={focus_kept} down={down} up={up} wrong={wrong} stationary={stationary} missing_geometry={missing} superseded={superseded} no_observed_paint={unpainted}",
        sent.len(), sent.len().saturating_sub(queue.samples),
    ));
    super::App::record_smoke(format_args!(
        "wheel burst spans (samples/max_us/sum_us): queue={queue:?} native={native:?} sent_to_motion={motion:?} total_dispatch={dispatch_time:?} queued_paint_wait={paint_wait:?} queued_paint={paint_time:?} native_sync_paints={} other_sync_paints={} queued_paints={} icon_replies_before_last_receipt={replies_during_receipts:?} icon_replies_tail={replies_after_receipts:?} icon_redraw_rows={}",
        trace.native_paints, trace.other_sync_paints, trace.queued_paints, trace.redraw_rows,
    ));
    let valid = complete && focus_kept && interior && down > 0 && up > 0 && wrong == 0;
    let query_proof = arm.is_some_and(|arm| trace.reads.proves(arm));
    if let Some(arm) = arm {
        super::App::record_smoke(format_args!(
            "tile lookup samples: arm={arm:?} query_proof={query_proof} reads={:?} queue_us={queue_us:?} native_us={native_us:?} native_paint={:?} queued_paint={:?}",
            trace.reads, trace.native_paint_time, trace.queued_paint_time,
        ));
    }
    Ok(Burst { valid, delta: displacement, query_proof, painted_tiles: trace.reads.tiles })
}
