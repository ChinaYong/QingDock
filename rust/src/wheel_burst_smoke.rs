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

const SHORT: [i16; 6] = [-120, -120, -120, 120, 120, 120];
const HALF: usize = 20;
const FRACTION: i16 = 24;
const SUSTAINED: [i16; HALF * 2] = {
    let mut deltas = [FRACTION; HALF * 2];
    let mut i = 0;
    while i < HALF {
        deltas[i] = -FRACTION;
        i += 1;
    }
    deltas
};
const PAINT_LIMIT: usize = 128;

#[derive(Clone, Copy)]
pub(super) enum Schedule {
    Short,
    Sustained { step_px: i32 },
}

pub(super) struct Burst {
    pub(super) valid: bool,
    pub(super) largest_step: Option<i32>,
}

struct Paint {
    began: Instant,
    finished: Instant,
    ordinal: Option<i32>,
    current: Option<usize>,
    previous: Option<usize>,
    kind: char,
}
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
    packet: Vec<Packet>,
    active: Option<usize>,
    last_motion: Option<usize>,
    paints: Option<Vec<Paint>>,
    excess_paints: usize,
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
                    trace.last_motion = Some(i);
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
        let (moved, probe) = TRACE.with(|slot| {
            let mut trace = slot.borrow_mut();
            let Some(trace) = trace.as_mut() else { return (None, None); };
            let queued = std::mem::take(&mut trace.queued_paint);
            let probe = trace.paints.as_ref().map(|_| {
                let kind = if queued { 'Q' } else if trace.in_wheel { 'W' } else { 'S' };
                let current = if trace.in_wheel { trace.active } else { None };
                (current, trace.last_motion, kind)
            });
            let moved = if queued {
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
            };
            (moved, probe)
        });
        // One native geometry read at paint entry, only in the cadence probe.
        let ordinal = probe.and_then(|_| anchor(h));
        let started = Instant::now();
        let result = DefSubclassProc(h, msg, w, l);
        if probe.is_some() || moved.is_some() {
            let finished = Instant::now();
            TRACE.with(|slot| {
                let mut slot = slot.borrow_mut();
                let Some(trace) = slot.as_mut() else { return; };
                if let Some(i) = moved {
                    trace.packet[i].queued_paint = Some((started, finished));
                }
                if let Some((current, previous, kind)) = probe {
                    let paints = trace.paints.as_mut().unwrap();
                    if paints.len() < PAINT_LIMIT {
                        paints.push(Paint { began: started, finished, ordinal, current, previous, kind });
                    } else {
                        trace.excess_paints += 1;
                    }
                }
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

fn report_cadence(trace: &Trace, sent: &[Instant]) {
    let (Some(&start), Some(paints)) = (sent.first(), trace.paints.as_ref()) else { return; };
    let stamp = |time: Instant| time.saturating_duration_since(start).as_micros();
    let motions: Vec<_> = trace.packet.iter().enumerate().filter_map(|(i, packet)| {
        let (at, before, after) = packet.position?;
        (before != after).then_some((i, at, after))
    }).collect();
    let mut observed = [false; SUSTAINED.len()];
    let mut paint_progress = Vec::new();
    let paint_timeline: Vec<_> = paints.iter().map(|paint| {
        let hit = [paint.current, paint.previous].into_iter().flatten().find(|&i| {
            trace.packet[i].position.is_some_and(|(_, before, after)| {
                before != after && paint.ordinal == Some(after)
            })
        });
        let at = stamp(paint.finished);
        if let Some(i) = hit {
            if !std::mem::replace(&mut observed[i], true) { paint_progress.push((i, at)); }
        }
        (stamp(paint.began), at, paint.kind, paint.ordinal, hit)
    }).collect();
    let newest_painted = observed.iter().rposition(|&painted| painted);
    let mut covered_by_later = 0;
    let mut no_paint_evidence = 0;
    for &(i, _, _) in &motions {
        if !observed[i] {
            if newest_painted.is_some_and(|later| i < later) {
                covered_by_later += 1;
            } else {
                no_paint_evidence += 1;
            }
        }
    }
    let queues: Vec<_> = trace.packet.iter().zip(sent).map(|(packet, &sent)| {
        packet.arrival.map(|at| at.saturating_duration_since(sent).as_micros())
    }).collect();
    let geometry: Vec<_> = motions.iter().map(|&(i, at, row)| (i, stamp(at), row)).collect();
    let reverse = sent.get(HALF).copied();
    let forward_after_reverse = reverse.map(|at| {
        motions.iter().filter(|&&(i, sampled, _)| i < HALF && sampled >= at).count()
    });
    let reverse_receipt = trace.packet[HALF].arrival.map(stamp);
    let reverse_motion = geometry.iter().find(|&&(i, _, _)| i >= HALF);
    let paint_gaps_us: Vec<_> = paint_progress.windows(2).map(|p| p[1].1.saturating_sub(p[0].1)).collect();
    let skips_in_same_direction = paint_progress.windows(2).filter(|pair| {
        let (before, after) = (pair[0].0, pair[1].0);
        before / HALF == after / HALF && motions.iter().any(|&(i, _, _)| before < i && i < after)
    }).count();
    super::App::record_smoke(format_args!(
        "wheel cadence: last_sent_us={:?} first_motion={:?} last_motion={:?} reverse_sent_us={:?} reverse_receipt_us={reverse_receipt:?} first_reverse_motion={reverse_motion:?} forward_moves_after_reverse_send={forward_after_reverse:?}",
        sent.last().copied().map(stamp), geometry.first(), geometry.last(), reverse.map(stamp),
    ));
    super::App::record_smoke(format_args!(
        "wheel cadence paint progression: paint_gaps_us={paint_gaps_us:?} skips_in_same_direction={skips_in_same_direction} covered_by_later={covered_by_later} no_paint_evidence={no_paint_evidence} paint_overflow={}",
        trace.excess_paints,
    ));
    super::App::record_smoke(format_args!(
        "wheel cadence timeline: input_to_dequeue_us={queues:?} geometry=(slot,us,top){geometry:?} paint=(begin_us,end_us,kind,top,slot){paint_timeline:?}"
    ));
}

pub(super) fn run(
    owner: HWND, edit: HWND, results: HWND, last: usize, tag: usize,
    schedule: Schedule, mut dispatch: impl FnMut(&MSG),
) -> Result<Burst, &'static str> {
    let (deltas, interval_ms) = match schedule {
        Schedule::Short => (&SHORT[..], 4),
        Schedule::Sustained { .. } => (&SUSTAINED[..], 8),
    };
    let mut client = RECT::default();
    let mut saved = POINT::default();
    if unsafe {
        GetForegroundWindow() != owner || GetFocus() != edit || GetCursorPos(&mut saved) == 0
            || IsChild(owner, edit) == 0 || IsChild(owner, results) == 0
            || GetClientRect(results, &mut client) == 0
    } {
        return Err("ownership, edit focus or client geometry");
    }
    let top = anchor(results).ok_or("no first row rect")?;
    let remaining = row(results, last).ok_or("no last row rect")?.bottom - client.bottom;
    if top >= 0 || remaining <= 0 {
        return Err("start has no headroom in both directions");
    }
    if let Schedule::Sustained { step_px } = schedule {
        let detents = i32::from(FRACTION) * HALF as i32 / 120;
        let required = step_px.saturating_mul(detents + 1);
        super::App::record_smoke(format_args!(
            "wheel cadence headroom: start={top} remaining={remaining} required={required} calibration_px={step_px}"
        ));
        if top.saturating_neg() < step_px || remaining < required {
            return Err("insufficient headroom for sustained wheel");
        }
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
        last, bottom: client.bottom, packet: vec![Packet::default(); deltas.len()],
        last_motion: None, excess_paints: 0,
        paints: matches!(schedule, Schedule::Sustained { .. }).then(|| Vec::with_capacity(PAINT_LIMIT)),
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
        let mut sent = Vec::with_capacity(deltas.len());
        for (i, &delta) in deltas.iter().enumerate() {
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
            if i + 1 != deltas.len() { thread::sleep(Duration::from_millis(interval_ms)); }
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
    let mut seen = [false; SUSTAINED.len()];
    let mut last_id = None;
    let mut reordered = 0;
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
            .and_then(|extra| extra.checked_sub(tag)).filter(|&i| i < deltas.len());
        if id.is_none() && msg.message == WM_MOUSEWHEEL && msg.hwnd == results {
            other_wheel += 1;
        }
        let paired = id.filter(|&i| {
            let valid = !seen[i] && msg.hwnd == results && msg.pt.x == x && msg.pt.y == y
                && (msg.wParam >> 16) as i16 == deltas[i];
            received += 1;
            invalid += usize::from(!valid);
            if valid {
                seen[i] = true;
                reordered += usize::from(last_id.is_some_and(|previous| i < previous));
                last_id = Some(i);
            }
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
            if received < deltas.len() {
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
    let mut displacement = vec![None; deltas.len()];
    for (i, (&delta, sample)) in deltas.iter().zip(&trace.packet).enumerate() {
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
    let queue_age_ms: Vec<_> = trace.packet.iter().map(|packet| packet.queue_age_ms).collect();
    let complete = pump_healthy && sent.len() == deltas.len() && received == sent.len()
        && invalid == 0 && reordered == 0 && queue.samples == sent.len() && missing == 0
        && other_wheel == 0;
    super::App::record_smoke(format_args!(
        "wheel burst: sent={} received={received} unmatched={} invalid={invalid} reordered={reordered} other_wheel={other_wheel} interval_us={intervals:?} queue_age_ms={queue_age_ms:?} delta_px={displacement:?} complete={complete} pump_healthy={pump_healthy} interior={interior} focus_kept={focus_kept} down={down} up={up} wrong={wrong} stationary={stationary} missing_geometry={missing} superseded={superseded} no_observed_paint={unpainted}",
        sent.len(), sent.len().saturating_sub(queue.samples),
    ));
    super::App::record_smoke(format_args!(
        "wheel burst spans (samples/max_us): queue={queue:?} native={native:?} sent_to_motion={motion:?} total_dispatch={dispatch_time:?} queued_paint_wait={paint_wait:?} queued_paint={paint_time:?} native_sync_paints={} other_sync_paints={} queued_paints={} icon_replies_before_last_receipt={replies_during_receipts:?} icon_replies_tail={replies_after_receipts:?} icon_redraw_rows={}",
        trace.native_paints, trace.other_sync_paints, trace.queued_paints, trace.redraw_rows,
    ));
    if trace.paints.is_some() {
        report_cadence(&trace, &sent);
    }
    let largest_step = displacement.iter().flatten().map(|d| d.abs()).max();
    Ok(Burst {
        valid: complete && focus_kept && interior && down > 0 && up > 0 && wrong == 0
            && trace.excess_paints == 0,
        largest_step,
    })
}
