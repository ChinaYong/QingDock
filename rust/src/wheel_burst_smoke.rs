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

struct Trace {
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

type Position = (i32, i32);
type IconRows = [Option<(Position, Vec<usize>)>; DELTAS.len()];

#[derive(Default)]
pub(super) struct IconAudit {
    replay: Option<IconRows>,
    rows: IconRows,
    positions: [Option<Position>; DELTAS.len()],
    pub(super) scans: usize,
    pub(super) replays: usize,
    row_us: [Option<u128>; DELTAS.len()],
    submit_us: [Option<u128>; DELTAS.len()],
    queue_us: [Option<u128>; DELTAS.len()],
    dispatch_us: [Option<u128>; DELTAS.len()],
    after_motion_paint_us: [Option<u128>; DELTAS.len()],
}

thread_local! {
    static ICON_AUDIT: RefCell<Option<IconAudit>> = const { RefCell::new(None) };
}

impl IconAudit {
    pub(super) fn run<T>(source: Option<&Self>, exercise: impl FnOnce() -> T) -> (T, Self) {
        ICON_AUDIT.set(Some(Self {
            replay: source.map(|audit| audit.rows.clone()),
            ..Self::default()
        }));
        let result = exercise();
        (result, ICON_AUDIT.with(|slot| slot.borrow_mut().take().unwrap()))
    }

    pub(super) fn same_requests(&self, reference: &Self) -> bool {
        self.positions.iter().all(Option::is_some)
            && self.positions == reference.positions
            && self.rows == reference.rows
            && reference.scans > 0
            && self.scans + self.replays == reference.scans
    }

    pub(super) fn report(&self) {
        super::App::record_smoke(format_args!(
            "wheel icon A/B requests: scans={} replays={} plan_us={:?} submit_us={:?}",
            self.scans, self.replays, self.row_us, self.submit_us,
        ));
        super::App::record_smoke(format_args!(
            "wheel icon A/B latency: queue_us={:?} dispatch_us={:?} after_motion_paint_us={:?}",
            self.queue_us, self.dispatch_us, self.after_motion_paint_us,
        ));
    }
}

// Intercept only an icon request made in a measured scroll dispatch. Both arms
// use the unchanged request pipeline, with the same ordered row indices.
// The position key is valid only for the frozen smoke layout.
pub(super) fn icon_request(live: impl FnOnce() -> Vec<usize>, submit: impl FnOnce(&[usize])) {
    if !ICON_AUDIT.with(|slot| slot.borrow().is_some()) {
        submit(&live());
        return;
    }
    let started = Instant::now();
    let frame = TRACE.with(|slot| {
        let trace = slot.borrow();
        let trace = trace.as_ref()?;
        let packet = trace.active?;
        let (_, before, after) = trace.packet[packet].position?;
        Some((packet, (before, after)))
    });
    let Some((packet, position, replay)) = frame.and_then(|(packet, position)| {
        ICON_AUDIT.with(|slot| {
            let mut audit = slot.borrow_mut();
            let audit = audit.as_mut()?;
            let replay = audit.replay.as_mut().and_then(|rows| {
                let entry = &mut rows[packet];
                if entry.as_ref().is_some_and(|(expected, _)| *expected == position) {
                    entry.take().map(|(_, rows)| rows)
                } else { None }
            });
            Some((packet, position, replay))
        })
    }) else {
        submit(&live());
        return;
    };

    let hit = replay.is_some();
    let rows = replay.unwrap_or_else(live);
    let submitting = Instant::now();
    submit(&rows);
    let done = Instant::now();
    ICON_AUDIT.with(|slot| {
        if let Some(audit) = slot.borrow_mut().as_mut() {
            audit.scans += usize::from(!hit);
            audit.replays += usize::from(hit);
            audit.rows[packet] = Some((position, rows));
            audit.row_us[packet] = Some((submitting - started).as_micros());
            audit.submit_us[packet] = Some((done - submitting).as_micros());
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
        let moved = TRACE.with(|slot| {
            let mut trace = slot.borrow_mut();
            let trace = trace.as_mut()?;
            if std::mem::take(&mut trace.queued_paint) {
                trace.queued_paints += 1;
                trace.pending_paint.take()
            } else {
                if trace.in_wheel {
                    trace.native_paints += 1;
                    if let Some(i) = trace.active {
                        trace.packet[i].sync_paint = true;
                    }
                } else {
                    trace.other_sync_paints += 1;
                }
                None
            }
        });
        let started = Instant::now();
        let result = DefSubclassProc(h, msg, w, l);
        if let Some(i) = moved {
            let finished = Instant::now();
            TRACE.with(|slot| {
                slot.borrow_mut().as_mut().unwrap().packet[i].queued_paint = Some((started, finished));
            });
        }
        return result;
    }
    DefSubclassProc(h, msg, w, l)
}

#[derive(Default, Debug)]
struct Span {
    samples: usize,
    max_us: u128,
}

impl Span {
    fn add(&mut self, start: Instant, end: Instant) {
        self.samples += 1;
        self.max_us = self.max_us.max(end.saturating_duration_since(start).as_micros());
    }
}

pub(crate) fn run(
    owner: HWND, edit: HWND, results: HWND, last: usize, tag: usize,
    mut dispatch: impl FnMut(&MSG),
) -> Result<bool, &'static str> {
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
    let mut dispatch_us = [None; DELTAS.len()];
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
        if let Some(i) = paired {
            dispatch_time.add(at, done);
            dispatch_us[i] = Some((done - at).as_micros());
        }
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
    ICON_AUDIT.with(|slot| {
        if let Some(audit) = slot.borrow_mut().as_mut() {
            audit.positions = trace.packet.map(|packet| packet.position.map(|(_, a, b)| (a, b)));
            audit.dispatch_us = dispatch_us;
            for (i, packet) in trace.packet.iter().enumerate() {
                audit.queue_us[i] = sent.get(i).copied().zip(packet.arrival)
                    .map(|(sent, received)| received.saturating_duration_since(sent).as_micros());
                audit.after_motion_paint_us[i] = packet.position.zip(packet.queued_paint)
                    .map(|((motion, _, _), (paint, _))| paint.saturating_duration_since(motion).as_micros());
            }
        }
    });
    let mut queue = Span::default();
    let mut native = Span::default();
    let mut motion = Span::default();
    let mut paint_wait = Span::default();
    let mut paint_time = Span::default();
    let (mut down, mut up, mut wrong, mut stationary, mut missing, mut superseded, mut unpainted) =
        (0, 0, 0, 0, 0, 0, 0);
    let mut interior = true;
    let mut displacement = [None; DELTAS.len()];
    for (i, (&delta, sample)) in DELTAS.iter().zip(&trace.packet).enumerate() {
        if let Some((at, arrival)) = sent.get(i).copied().zip(sample.arrival) {
            queue.add(at, arrival);
        }
        let Some(((entered, finished), (sampled, before, after))) = sample.native.zip(sample.position) else {
            missing += 1;
            continue;
        };
        native.add(entered, finished);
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
        "wheel burst spans (samples/max_us): queue={queue:?} native={native:?} sent_to_motion={motion:?} total_dispatch={dispatch_time:?} queued_paint_wait={paint_wait:?} queued_paint={paint_time:?} native_sync_paints={} other_sync_paints={} queued_paints={} icon_replies_before_last_receipt={replies_during_receipts:?} icon_replies_tail={replies_after_receipts:?} icon_redraw_rows={}",
        trace.native_paints, trace.other_sync_paints, trace.queued_paints, trace.redraw_rows,
    ));
    Ok(complete && focus_kept && interior && down > 0 && up > 0 && wrong == 0)
}
