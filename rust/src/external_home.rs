//! Shared generic v1 invocation after H1 discovery, with native source-specific proofs.
//! Installs no rules and performs no I/O until a current native result is chosen.

use super::*;
use external_home_evidence::Evidence;
use std::time::{Duration, Instant};
use windows_sys::Win32::UI::Input::KeyboardAndMouse::{VK_LBUTTON, VK_SPACE};

const STALE: &str = "当前输入、动作或插件已改变。未启动。";
const CHECKING: &str = "正在核对插件，尚未启动。";
const VERIFYING: &str = "正在复核此操作，尚未启动。";
const CHECK_WINDOW: Duration = Duration::from_secs(8);
const RECEIPT_WINDOW: Duration = Duration::from_millis(650);

#[derive(Default)]
pub(super) struct State {
    serial: u64,
    // A revoked job cannot release the native disk worker's lease.
    worker: Option<u64>,
    pending: Option<Pending>,
    ready: Option<(u64, Instant, Res<Evidence>)>,
}

enum Source {
    Home { rows: u64, units: Vec<u16>, range: (u32, u32) },
    Pick { row: RowKey, origin: PickOrigin, captured_focus: Option<usize>, passive: bool },
}

struct Claim {
    stamp: ActionStamp,
    source: Source,
    row: usize,
    focus: HWND,
    hit: plugins::Match,
    input: HostInput,
    config: PathBuf,
}

enum Phase {
    Checking,
    Rechecking(Consent<Evidence>),
}

struct Pending {
    id: u64,
    until: Instant,
    claim: Claim,
    phase: Phase,
}

#[derive(Clone, Copy)]
struct ModalOwner {
    hwnd: usize,
    disabled: bool,
    enabled: bool,
    unexpected: bool,
}

thread_local! {
    static MODAL_OWNER: Cell<Option<ModalOwner>> = const { Cell::new(None) };
}

pub(super) fn note_modal_enable(hwnd: HWND, enabling: bool) {
    MODAL_OWNER.with(|slot| {
        let Some(mut owner) = slot.get().filter(|owner| owner.hwnd == hwnd as usize) else { return; };
        match (owner.disabled, owner.enabled, enabling) {
            (false, false, false) => owner.disabled = true,
            (true, false, true) => owner.enabled = true,
            _ => owner.unexpected = true,
        }
        slot.set(Some(owner));
    });
}

pub(super) fn is_pick_process_text(hit: &plugins::Match) -> bool {
    hit.surface == Surface::Selection && hit.id != plugins::URL_INSPECT
        && hit.input_kind == InputKind::Text && matches!(hit.run, Run::External { .. })
}

impl Claim {
    fn is_process(&self) -> bool { matches!(self.hit.run, Run::External { .. }) }

    fn source_current(&self, app: &App) -> bool {
        if !app.action_source_is_current(self.hit.surface)
            || self.stamp != app.action_stamp() || app.selected_row() != self.row as isize
            || !matches!(app.items.get(self.row), Some((_, Action::Registered(hit))) if hit.as_ref() == &self.hit)
            || app.config != self.config || (self.is_process() && app.user_job_active())
            || app.url_check.is_some() || app.url_consent.is_some()
            || !app.registry.enabled(&self.hit.plugin) || !app.registry.plugin_visible(&self.hit.plugin, self.hit.surface)
            || has_pending_session_event_since(0)
            || EVENTS.with(|queue| queue.borrow().iter().any(|event| matches!(event, Event::Tray(_))))
            || self.focus.is_null() || !unsafe { GetAncestor(self.focus, GA_ROOT) == app.h
                && IsWindowVisible(self.focus) != 0
                && windows_sys::Win32::UI::Input::KeyboardAndMouse::IsWindowEnabled(self.focus) != 0 }
        {
            return false;
        }
        match &self.source {
            Source::Home { rows, units, range } =>
                app.items_view == Some(View::Home)
                    && app.launcher_object.kind() == InputKind::None && app.launcher_draft.is_none()
                    && !app.home_vision_active() && !app.paste_busy && app.paste_target.is_none()
                    && !app.ime_blocks_focus(app.search)
                    && *rows == HOME_RESULT_ROWS.with(Cell::get)
                    && get_units(app.search) == *units && app.search_selection() == *range,
            Source::Pick { row, origin, captured_focus, passive } => {
                let foreground = unsafe { GetForegroundWindow() };
                app.items_view == Some(View::Pick) && app.items_pick_session == Some(row.session)
                    && app.pick_session == row.session && app.pick_generation == row.generation
                    && app.pick_origin == Some(*origin) && app.pick_source_focus == *captured_focus
                    && app.pick_retry_focus.is_none() && app.pick_is_passive() == *passive
                    && app.active_results() == self.focus
                    && !app.pick_click.is_pressed() && !app.pick_context_click.is_pressed()
                    && !has_pending_pick_change(&app.hotkeys)
                    && !EVENTS.with(|queue| queue.borrow().iter().any(|event|
                        matches!(event, Event::Layout | Event::Dpi(_) | Event::PickLayoutRefresh)))
                    && app.pick_grid.as_ref().is_none_or(|grid| grid.selected(row.index))
                    && app.selection_object.kind() == InputKind::None && app.selection_item_kinds.is_empty()
                    && app.selection_error.is_none() && self.input.as_text() == Some(app.selection_input.as_str())
                    && origin.target().is_some_and(|source| {
                        if *passive {
                            foreground == source && app.panel_fallback_source == source as usize
                                && captured_focus.is_some_and(|focus| capture_focus_matches(source, focus))
                        } else { foreground == app.h }
                    })
            }
        }
    }

    fn current(&self, app: &App) -> bool {
        self.source_current(app)
            && (matches!(&self.source, Source::Pick { passive: true, .. })
                || unsafe { GetFocus() == self.focus })
    }

    fn prepare_confirmation(&mut self, app: &mut App) -> bool {
        if !self.current(app) { return false; }
        if let Source::Pick { passive, .. } = &mut self.source {
            if *passive {
                // Only after both the chosen row and the initial worker proof
                // are current. A passive click never borrows Home's focus rule.
                if !app.focus_for_pick_action() { return false; }
                *passive = false;
                if !self.source_current(app) { return false; }
                // Bind the same native results child; do not follow a new row
                // or activate the original app's window on our own.
                unsafe { SetFocus(self.focus); }
            }
        }
        self.current(app)
    }

    fn focus_role(&self, app: &App) -> &'static str {
        let now = unsafe { GetFocus() };
        if now == self.focus { "exact" }
        else if now.is_null() { "none" }
        else if now == app.h { "owner" }
        else if now == app.search { "search" }
        else if unsafe { GetAncestor(now, GA_ROOT) } == app.h { "other_child" }
        else { "external" }
    }

    fn restore_after_modal(&self, app: &App, owned_roundtrip: bool, role: &str) -> bool {
        let soft = match &self.source {
            Source::Home { .. } => matches!(role, "none" | "owner" | "search"),
            Source::Pick { passive: false, .. } => matches!(role, "none" | "owner"),
            Source::Pick { passive: true, .. } => false,
        };
        if !owned_roundtrip || !soft || !self.source_current(app) { return false; }
        // Re-establish only the original owned child after this exact modal
        // round trip. Never focus a passive source or accept a different child.
        unsafe { SetFocus(self.focus); }
        self.current(app)
    }

    fn trace(&self, app: &App, stage: &str) {
        if !app.test || self.hit.plugin != FIXTURE { return; }
        let no_pending = !has_pending_session_event_since(0)
            && !EVENTS.with(|queue| queue.borrow().iter().any(|event| matches!(event, Event::Tray(_))));
        let (rows, exact_input, passive) = match &self.source {
            Source::Home { rows, units, range } => (*rows == HOME_RESULT_ROWS.with(Cell::get),
                get_units(app.search) == *units && app.search_selection() == *range, false),
            Source::Pick { row, passive, .. } => (app.pick_session == row.session && app.pick_generation == row.generation,
                self.input.as_text() == Some(app.selection_input.as_str()), *passive),
        };
        App::record_smoke(format_args!(
            "H2 fixture stage={stage} surface={:?} kind={:?} foreground={} passive={passive} focus={} pending={} epoch={} rows={rows} row={} exact_input={exact_input}",
            self.hit.surface, self.hit.input_kind, unsafe { GetForegroundWindow() } == app.h, self.focus_role(app),
            !no_pending, self.stamp == app.action_stamp(), app.selected_row() == self.row as isize,
        ));
    }
}

fn activation_keys_up() -> bool {
    [VK_RETURN, VK_SPACE, VK_LBUTTON].into_iter().all(|key| unsafe {
        GetAsyncKeyState(i32::from(key)) >= 0 && GetKeyState(i32::from(key)) >= 0
    })
}

/// No arbitrary HostInput serialization. This first v1 slice has legacy
/// Text (including empty Text for NoInput) and no structured Input field.
fn process_payload(hit: &plugins::Match) -> Res<Vec<u8>> {
    let Run::External { action, .. } = &hit.run else { return Err(STALE.into()); };
    let home = hit.surface == Surface::Launcher && matches!(hit.input_kind, InputKind::Text | InputKind::None)
        && (hit.input_kind != InputKind::None || hit.input.is_empty());
    if !home && !is_pick_process_text(hit) {
        return Err(STALE.into());
    }
    serde_json::to_vec(&plugins::Invocation {
        api_version: 1, action, surface: hit.surface, text: &hit.input,
    }).map_err(|e| e.to_string())
}

impl App {
    pub(super) fn start_home_external(&mut self, hit: plugins::Match) -> Res<()> {
        self.require_external_action_slot()?;
        if hit.id == plugins::URL_INSPECT || hit.surface != Surface::Launcher
            || !matches!(hit.run, Run::External { .. } | Run::ExternalWindow { .. })
        {
            return Err(STALE.into());
        }
        let units = get_units(self.search);
        let raw = String::from_utf16(&units).map_err(|_| STALE)?;
        let query = SurfaceQuery::new(SurfaceInput::Home { raw: &raw, object: &self.launcher_object });
        let (input, command_only) = query.home_external_payload().ok_or(STALE)?;
        if input.kind() != hit.input_kind || !self.registry.query_launcher_input(input, command_only, &raw).contains(&hit) {
            return Err(STALE.into());
        }
        let focus = unsafe { GetFocus() };
        if focus.is_null() { return Err(STALE.into()); }
        let source = Source::Home { rows: HOME_RESULT_ROWS.with(Cell::get), units, range: self.search_selection() };
        let claim = Claim { stamp: self.action_stamp(), source,
            row: usize::try_from(self.selected_row()).map_err(|_| STALE)?,
            focus, hit, input: input.clone(), config: self.config.clone() };
        self.start_external_action(claim)
    }

    pub(super) fn activate_pick_external(&mut self, pointer: Option<RowKey>) -> Res<bool> {
        if self.view != View::Pick { return Ok(false); }
        let Ok(index) = usize::try_from(self.selected_row()) else { return Ok(false); };
        let Some((_, Action::Registered(hit))) = self.items.get(index) else { return Ok(false); };
        if !is_pick_process_text(hit) { return Ok(false); }
        let hit = hit.as_ref().clone();
        self.require_external_action_slot()?;
        let row = RowKey { session: self.pick_session, generation: self.pick_generation, index };
        let passive = self.pick_is_passive();
        if pointer.is_some_and(|actual| actual != row) || passive && pointer.is_none() {
            return Err(STALE.into());
        }
        let origin = self.pick_origin.ok_or(STALE)?;
        let query = SurfaceQuery::new(SurfaceInput::Pick { raw: &self.selection_input, object: &self.selection_object,
            kinds: &self.selection_item_kinds, unavailable: self.selection_error.is_some() });
        let input = query.pick_external_text().ok_or(STALE)?;
        if !self.registry.query_pick(input, &[]).contains(&hit) { return Err(STALE.into()); }
        let claim = Claim { stamp: self.action_stamp(),
            source: Source::Pick { row, origin, captured_focus: self.pick_source_focus, passive },
            row: index, focus: self.active_results(), hit, input: input.clone(), config: self.config.clone() };
        if !passive && pointer.is_some() && claim.source_current(self) {
            // Only the real owning mouse release can focus an active panel row
            // that did not previously have keyboard focus.
            unsafe { SetFocus(claim.focus); }
        }
        self.start_external_action(claim)?;
        Ok(true)
    }

    fn require_external_action_slot(&self) -> Res<()> {
        if self.external_action.worker.is_some() || self.external_action.pending.is_some() {
            Err("上一次插件操作尚未结束，请稍后再试。".into())
        } else { Ok(()) }
    }

    fn start_external_action(&mut self, claim: Claim) -> Res<()> {
        if !claim.current(self) { return Err(STALE.into()); }
        let surface = claim.hit.surface;
        self.queue_external_action(claim, Phase::Checking)?;
        self.external_action_feedback(surface, CHECKING);
        Ok(())
    }

    fn external_action_feedback(&self, surface: Surface, message: &str) {
        if surface == Surface::Launcher && self.view == View::Home {
            self.status(message);
        } else if surface == Surface::Selection && self.view == View::Pick {
            // Changing the status footer height would move/rebuild a row while
            // its verified gesture is in flight. Reuse the fixed title instead.
            set(self.title, message);
        }
    }

    fn clear_pick_external_feedback(&self, session: u64) {
        if self.view == View::Pick && self.pick_session == session
            && matches!(get(self.title).as_str(), CHECKING | VERIFYING)
        {
            set(self.title, &self.pick_summary());
        }
    }

    fn queue_external_action(&mut self, claim: Claim, phase: Phase) -> Res<()> {
        let id = self.external_action.serial.checked_add(1).ok_or("插件操作编号已用尽。")?;
        let user = claim.config.parent().ok_or(STALE)?.to_path_buf();
        let input = claim.input.clone();
        let hit = claim.hit.clone();
        let bridge = self.bridge.clone();
        thread::Builder::new().name("qingdock-external-check".into()).spawn(move || {
            let result = if hit.surface == Surface::Launcher {
                external_home_evidence::read(&hit, &input, &user)
            } else { external_home_evidence::read_pick_text(&hit, &input, &user) };
            bridge.send(Worker::ExternalActionEvidence(id, Instant::now(), result));
        }).map_err(|_| "无法校验插件，未启动。")?;
        self.external_action.serial = id;
        self.external_action.worker = Some(id);
        self.external_action.pending = Some(Pending { id, until: Instant::now() + CHECK_WINDOW, claim, phase });
        Ok(())
    }

    pub(super) fn cancel_external_action(&mut self) {
        if let Some(Pending { claim: Claim { source: Source::Pick { row, .. }, .. }, .. }) =
            self.external_action.pending.take()
        {
            self.clear_pick_external_feedback(row.session);
        }
        self.external_action.ready = None;
    }

    pub(super) fn receive_external_action(&mut self, id: u64, read_at: Instant, result: Res<Evidence>) {
        if self.external_action.worker != Some(id) { return; }
        self.external_action.worker = None;
        if self.external_action.pending.as_ref().is_some_and(|pending| pending.id == id) {
            self.external_action.ready = Some((id, read_at, result));
        }
    }

    pub(super) fn advance_external_action(&mut self) -> Res<()> {
        let Some(pending) = self.external_action.pending.as_ref() else { return Ok(()); };
        if !pending.claim.current(self) || Instant::now() >= pending.until {
            pending.claim.trace(self, "pending_revoked");
            let owns_feedback = match &pending.claim.source {
                Source::Home { .. } => self.view == View::Home
                    && matches!(self.home_feedback.borrow().as_str(), CHECKING | VERIFYING),
                Source::Pick { row, .. } => self.view == View::Pick && self.pick_session == row.session
                    && matches!(get(self.title).as_str(), CHECKING | VERIFYING),
            };
            let show_stale = owns_feedback && self.action_window_is_current(pending.claim.hit.surface);
            self.cancel_external_action();
            if show_stale { self.status(STALE); }
            return Ok(());
        }
        let Some((_, _, result)) = self.external_action.ready.as_ref() else { return Ok(()); };
        if result.is_ok() && matches!(pending.phase, Phase::Checking) && !activation_keys_up() {
            // A fast worker must not turn the Enter/Space or mouse press that
            // activated the row into consent. A later native release wakes us.
            return Ok(());
        }
        let Some((id, read_at, result)) = self.external_action.ready.take() else { return Ok(()); };
        let Some(Pending { id: expected, mut claim, phase, .. }) = self.external_action.pending.take() else { return Ok(()); };
        if let Source::Pick { row, .. } = &claim.source { self.clear_pick_external_feedback(row.session); }
        if id != expected || !claim.current(self) || read_at.elapsed() >= RECEIPT_WINDOW {
            claim.trace(self, "receipt_stale");
            return Err(STALE.into());
        }
        let evidence = match result {
            Ok(value) => value,
            Err(error) => {
                claim.trace(self, if matches!(phase, Phase::Checking) { "first_disk_rejected" } else { "second_disk_rejected" });
                return Err(error);
            }
        };
        match phase {
            Phase::Checking => {
                let scope = if !claim.is_process() {
                    "只使用插件清单中写好的参数，不会收到搜索词或选区。".into()
                } else if claim.hit.input_kind == InputKind::Text {
                    let source = if claim.hit.surface == Surface::Selection { "选区" } else { "搜索" };
                    format!("接收本次{source}中规则匹配的文本（{} 个字符）。", claim.hit.input.chars().count())
                } else {
                    "此次没有输入，不会收到搜索词或选区。".into()
                };
                let notice = format!("{}「{}」？\n程序：{}\n\n{scope}\n程序以当前 Windows 用户权限运行。",
                    if claim.is_process() { "执行插件动作" } else { "打开插件窗口" },
                    consent_identity(&claim.hit.title, CONSENT_ACTION_UNITS),
                    consent_identity(&evidence.program().to_string_lossy(), CONSENT_PROGRAM_UNITS));
                if !claim.prepare_confirmation(self) || read_at.elapsed() >= RECEIPT_WINDOW {
                    claim.trace(self, "pre_dialog_rejected");
                    return Err(STALE.into());
                }
                if MODAL_OWNER.with(|slot| slot.get().is_some()) { return Err(STALE.into()); }
                MODAL_OWNER.with(|slot| slot.set(Some(ModalOwner {
                    hwnd: self.h as usize, disabled: false, enabled: false, unexpected: false,
                })));
                let yes = dialog(self.h, &notice, &claim.hit.plugin, MB_OKCANCEL | MB_ICONWARNING | MB_DEFBUTTON2) == IDOK;
                let roundtrip = MODAL_OWNER.with(|slot| slot.take().is_some_and(|owner|
                    owner.hwnd == self.h as usize && owner.disabled && owner.enabled && !owner.unexpected));
                let role = claim.focus_role(self);
                let restored = yes && !claim.current(self) && claim.restore_after_modal(self, roundtrip, role);
                if self.test && claim.hit.plugin == FIXTURE {
                    Self::record_smoke(format_args!(
                        "H2 fixture modal kind={:?} approved={yes} owner_roundtrip={roundtrip} returned_focus={role} child_restored={restored}",
                        claim.hit.input_kind));
                }
                if !yes {
                    self.status("已取消，未启动插件。");
                    return Ok(());
                }
                if !claim.current(self) || (claim.hit.surface == Surface::Selection && !roundtrip) {
                    claim.trace(self, "post_dialog_rejected");
                    return Err(STALE.into());
                }
                claim.trace(self, "post_dialog_current");
                let mut consent = Consent::new(claim.stamp, evidence);
                consent.decide(true);
                let surface = claim.hit.surface;
                self.queue_external_action(claim, Phase::Rechecking(consent))?;
                self.external_action_feedback(surface, VERIFYING);
                Ok(())
            }
            Phase::Rechecking(mut consent) => {
                if consent.take(self.action_stamp()).as_ref() != Some(&evidence) {
                    claim.trace(self, "evidence_changed");
                    return Err("插件清单、启用状态或程序已改变。未启动。".into());
                }
                claim.trace(self, "evidence_equal");
                self.commit_external_action(claim, evidence, read_at)
            }
        }
    }

    fn commit_external_action(&mut self, claim: Claim, evidence: Evidence, read_at: Instant) -> Res<()> {
        let secrets = self.settings.providers.iter().filter_map(|provider| provider.token_env.clone()).collect::<Vec<_>>();
        match &claim.hit.run {
            Run::ExternalWindow { args, .. } => {
                if !claim.current(self) || read_at.elapsed() >= RECEIPT_WINDOW { return Err(STALE.into()); }
                native::launch_plugin_window(evidence.program(), args, &secrets)?;
                self.dismiss();
            }
            Run::External { args, .. } => {
                let payload = process_payload(&claim.hit)?;
                let credit = self.registered_launcher_use(&claim.hit);
                if self.next.checked_add(1).is_none() || !claim.current(self) || read_at.elapsed() >= RECEIPT_WINDOW {
                    return Err(STALE.into());
                }
                // The outer pump linearizes the receipt and native start in
                // one turn, before switching to Log. The worker only collects.
                let mut child = match native::spawn_process(evidence.program(), args, None, true, &secrets) {
                    Ok(child) => { claim.trace(self, "spawned"); child }
                    Err(error) => { claim.trace(self, "native_spawn_failed"); return Err(error); }
                };
                let (id, stop) = match self.begin_registered_process(ProcessLane::Host, String::new(), credit) {
                    Ok(lane) => lane,
                    Err(error) => {
                        let _ = child.kill();
                        let _ = child.wait();
                        return Err(error);
                    }
                };
                self.open_running_process(id, format!("正在运行「{}」……", claim.hit.title));
                let bridge = self.bridge.clone();
                thread::spawn(move || {
                    bridge.send(Worker::Done(id, native::collect_process(child, Some(payload), &stop), false));
                });
            }
            _ => return Err(STALE.into()),
        }
        Ok(())
    }
}

// Reuse the hosted, owned v1 stdin probe by explicitly selecting its text
// contract. Never launch it from ordinary/local --smoke.
const FIXTURE: &str = "fixture.host-contract";
const SMOKE_TIMER: usize = 934;
enum FixtureChange {
    None,
    Manifest(PathBuf, String),
    Query(HWND, &'static str),
    PickFocusLoss(HWND),
}

struct FixtureDialog {
    choice: i32,
    until: Instant,
    change: FixtureChange,
    observed: bool,
}

thread_local! {
    static FIXTURE_DIALOG: RefCell<Option<FixtureDialog>> = const { RefCell::new(None) };
}

unsafe extern "system" fn observe_fixture_dialog(owner: HWND, _: u32, _: usize, _: u32) {
    FIXTURE_DIALOG.with(|slot| {
        let mut slot = slot.borrow_mut();
        let Some(state) = slot.as_mut().filter(|state| !state.observed) else { return; };
        let child = GetWindow(owner, GW_ENABLEDPOPUP);
        if child == owner || child.is_null() || GetWindow(child, GW_OWNER) != owner
            || GetWindowThreadProcessId(child, null_mut()) != GetCurrentThreadId()
        {
            return;
        }
        let default = send(child, DM_GETDEFID, 0, 0) as u32;
        let exact = get(child) == FIXTURE && GetForegroundWindow() == child
            && default >> 16 == DC_HASDEFID && default & 0xffff == IDCANCEL as u32;
        let expired = Instant::now() >= state.until;
        if !exact && !expired { return; }
        let changed = match &state.change {
            FixtureChange::None => true,
            FixtureChange::Manifest(path, text) => std::fs::write(path, text).is_ok(),
            FixtureChange::Query(edit, raw) => IsChild(owner, *edit) != 0 && SetWindowTextW(*edit, wide(raw).as_ptr()) != 0,
            FixtureChange::PickFocusLoss(third) => {
                SetForegroundWindow(*third);
                let moved = GetForegroundWindow() == *third;
                // Both fixture roots live on this UI thread, so Win32 will
                // not issue the cross-application callback for this switch.
                if moved { SendMessageW(owner, WM_ACTIVATEAPP, 0, 0); }
                moved
            }
        };
        let observed = exact && !expired && changed;
        let choice = if observed { state.choice } else { IDCANCEL };
        let button = GetDlgItem(child, choice);
        if !button.is_null() && PostMessageW(child, WM_COMMAND, choice as usize, button as isize) != 0 {
            state.observed = observed;
            KillTimer(owner, SMOKE_TIMER);
        } else if expired {
            PostMessageW(child, WM_CLOSE, 0, 0);
            KillTimer(owner, SMOKE_TIMER);
        }
    });
}

impl App {
    pub(super) fn exercise_home_external(&mut self) -> bool {
        if !self.test || std::env::var_os("QINGDOCK_CI_CAPTURE").is_none()
            || std::env::var("GITHUB_ACTIONS").as_deref() != Ok("true")
            || std::env::var("RUNNER_ENVIRONMENT").as_deref() != Ok("github-hosted")
        {
            return true;
        }
        struct Profile(PathBuf);
        impl Drop for Profile {
            fn drop(&mut self) { let _ = std::fs::remove_dir_all(&self.0); }
        }
        let root = std::env::temp_dir().join(format!("qingdock-h2-host-{}", std::process::id()));
        if std::fs::create_dir(&root).is_err() { return false; }
        let folder = root.join("plugins").join(FIXTURE);
        let _cleanup = Profile(root.clone());
        let config = std::mem::replace(&mut self.config, root.join("config.json"));
        let exe = std::mem::replace(&mut self.exe, root.clone());
        let registry = std::mem::take(&mut self.registry);
        let history = std::mem::take(&mut self.app_history);
        let output = self.process_output.take();
        let approved = (|| -> Option<bool> {
            std::fs::create_dir_all(&folder).ok()?;
            std::fs::copy(exe.join("examples/panel-input-probe.exe"), folder.join("probe.exe")).ok()?;
            const MANIFEST: &str = r#"{"ApiVersion":1,"Id":"fixture.host-contract","Name":"Scope fixture","Version":"1",
                "Actions":[{"Id":"echo-scope","Title":"Echo scope","Surfaces":["Launcher","Selection"],
                "Match":[{"Kind":"Keyword","Value":"scope"},{"Kind":"NoInput"}],
                "Run":{"Kind":"Process","Path":"probe.exe","Args":["--v1-text"]}}]}"#;
            let manifest = folder.join("plugin.json");
            std::fs::write(&manifest, MANIFEST).ok()?;
            native::save_plugin_state(&root, r#"{"fixture.host-contract":true}"#).ok()?;
            self.refresh_registry();
            let report = folder.join("received.json");
            let trigger = |app: &mut App, query: &str, choice, change| -> Option<bool> {
                app.switch(View::Home);
                app.reveal();
                set(app.search, query);
                let wake = MSG { hwnd: app.h, message: WM_NULL, ..unsafe { std::mem::zeroed() } };
                app.dispatch_native_message(&wake);
                let row = app.items.iter().position(|(_, item)| matches!(item,
                    Action::Registered(hit) if hit.id == "fixture.host-contract/echo-scope"))?;
                app.select_row(row);
                let owner = app.results.hwnd();
                unsafe { SetFocus(owner); }
                if unsafe { GetFocus() } != owner { return None; }
                FIXTURE_DIALOG.with(|slot| *slot.borrow_mut() = Some(FixtureDialog {
                    choice, until: Instant::now() + Duration::from_secs(2), change, observed: false,
                }));
                let timer = unsafe { SetTimer(app.h, SMOKE_TIMER, 20, Some(observe_fixture_dialog)) };
                let settled = if timer != 0 {
                    app.dispatch_native_message(&MSG { hwnd: owner, message: WM_KEYDOWN,
                        wParam: usize::from(VK_RETURN), lParam: 1, ..wake });
                    app.pump_paste_test(2400, |s| s.external_action.worker.is_none() && s.external_action.pending.is_none()
                        && s.busy.is_none())
                } else { false };
                unsafe { KillTimer(app.h, SMOKE_TIMER); }
                let observed = FIXTURE_DIALOG.with(|slot| slot.borrow_mut().take().is_some_and(|state| state.observed));
                if !settled { app.cancel_external_action(); }
                Some(settled && observed)
            };
            const QUERY: &str = ">scope  只用于测试 🦊  ";
            let jobs = self.next;
            let cancel = trigger(self, QUERY, IDCANCEL, FixtureChange::None)? && self.next == jobs && !report.exists();
            let original_edit = self.search;
            let raw_changed = trigger(self, QUERY, IDOK, FixtureChange::Query(original_edit, ">scope     只用于测试 🦊"))?
                && self.next == jobs && !report.exists();
            let changed = trigger(self, QUERY, IDOK, FixtureChange::Manifest(manifest.clone(),
                MANIFEST.replace(r#""Version":"1""#, r#""Version":"2""#)))?
                && self.next == jobs && !report.exists();
            std::fs::write(&manifest, MANIFEST).ok()?;
            let text_dialog = trigger(self, QUERY, IDOK, FixtureChange::None)?;
            let text_jobs = self.next.saturating_sub(jobs);
            let text = text_dialog && text_jobs == 1;
            let no_input_dialog = trigger(self, ">", IDOK, FixtureChange::None)?;
            let total_jobs = self.next.saturating_sub(jobs);
            let no_input = no_input_dialog && total_jobs == 2;
            let pick = self.exercise_pick_external_same_action(jobs.saturating_add(2))?;
            let report_exists = report.is_file();
            let log = std::fs::read_to_string(&report).ok().unwrap_or_default();
            Self::record_smoke(format_args!(
                "H2 fixture receipts: text_dialog={text_dialog} none_dialog={no_input_dialog} text_jobs={text_jobs} total_jobs={total_jobs} report={report_exists} packets={}",
                log.lines().count()));
            let received = log.lines().map(serde_json::from_str::<serde_json::Value>)
                .collect::<Result<Vec<_>, _>>().ok()?;
            let exact = received == [
                serde_json::json!({"ApiVersion":1,"Action":"echo-scope","Surface":"Launcher","Text":"只用于测试 🦊"}),
                serde_json::json!({"ApiVersion":1,"Action":"echo-scope","Surface":"Launcher","Text":""}),
                serde_json::json!({"ApiVersion":1,"Action":"echo-scope","Surface":"Selection","Text":"只用于测试 🦊"}),
            ];
            Self::record_smoke(format_args!(
                "H2 generic v1: home_cancel_no_spawn={cancel} raw_edit_same_match_no_spawn={raw_changed} manifest_change_no_spawn={changed} home_text={text} home_no_input={no_input} pick={pick} exact_three_legacy_packets={exact}"
            ));
            Some(cancel && raw_changed && changed && text && no_input && pick && exact)
        })();
        self.cancel_external_action();
        self.config = config;
        self.exe = exe;
        self.registry = registry;
        self.app_history = history;
        self.process_output = output;
        self.switch(View::Home);
        self.reveal();
        approved.unwrap_or(false)
    }

    // Exact same installed generic action as Home. The frozen data is
    // synthetic, but the source focus, row hit, dialog and child stdin are real.
    fn exercise_pick_external_same_action(&mut self, before: u64) -> Option<bool> {
        struct FixtureWindow(HWND);
        impl Drop for FixtureWindow {
            fn drop(&mut self) { if !self.0.is_null() { unsafe { DestroyWindow(self.0); } } }
        }
        let wake = |app: &mut App| app.dispatch_native_message(&MSG {
            hwnd: app.h, message: WM_NULL, ..unsafe { std::mem::zeroed() }
        });
        let make = |title: &str, x| FixtureWindow(unsafe {
            CreateWindowExW(WS_EX_TOOLWINDOW, wide("Static").as_ptr(), wide(title).as_ptr(),
                WS_OVERLAPPEDWINDOW, x, 40, 240, 130, null_mut(), null_mut(), GetModuleHandleW(null()), null())
        });
        let source = make("Generic Pick v1 source", 40);
        let third = make("Generic Pick v1 unrelated window", 300);
        if source.0.is_null() || third.0.is_null() { return None; }
        let edit = unsafe { ctl(source.0, "Edit", "", ES_AUTOHSCROLL as u32 | WS_VISIBLE, 0, 101) };
        let second = unsafe { ctl(source.0, "Edit", "", ES_AUTOHSCROLL as u32 | WS_VISIBLE, 0, 102) };
        if edit.is_null() || second.is_null() { return None; }
        unsafe {
            MoveWindow(edit, 6, 8, 140, 26, 1);
            MoveWindow(second, 6, 38, 140, 26, 1);
            ShowWindow(source.0, SW_SHOW);
            ShowWindow(third.0, SW_SHOW);
        }
        let origin = PickOrigin::read(source.0)?;
        let summon = |app: &mut App| -> Option<(i32, i32)> {
            app.dismiss();
            unsafe { SetForegroundWindow(source.0); SetFocus(edit); }
            if unsafe { GetForegroundWindow() } != source.0 || !capture_focus_matches(source.0, edit as usize) {
                return None;
            }
            app.finish_capture_with_focus(Ok(Some("scope  只用于测试 🦊  ".into())),
                HostInput::None, Some((520, 180)), Vec::new(), Some((origin, true)), Some(edit as usize));
            wake(app);
            let row = app.items.iter().position(|(_, item)| matches!(item, Action::Registered(hit)
                if hit.id == "fixture.host-contract/echo-scope" && is_pick_process_text(hit)))?;
            if app.pick_origin != Some(origin) || !app.pick_is_passive() || !app.pick_action_is_current()
                || unsafe { GetForegroundWindow() } != source.0
            {
                return None;
            }
            let bounds = app.row_bounds(row)?;
            Some((bounds.left + 12, (bounds.top + bounds.bottom) / 2))
        };
        let settled = |app: &mut App| app.pump_paste_test(2400, |s|
            s.external_action.worker.is_none() && s.external_action.pending.is_none() && s.busy.is_none());
        let mut tick = 60000u32;
        let press = |app: &mut App, point, t| {
            app.send_pick_mouse_fixture(WM_LBUTTONDOWN, point, t);
            app.external_action.worker.is_none() && app.external_action.pending.is_none()
                && app.pick_click.is_pressed() && unsafe { GetForegroundWindow() } == source.0
        };
        let release = |app: &mut App, point, t: u32| {
            app.send_pick_mouse_fixture(WM_LBUTTONUP, point, t.wrapping_add(9));
            matches!(app.external_action.pending.as_ref(), Some(Pending {
                claim: Claim { source: Source::Pick { passive: true, .. }, .. }, ..
            })) && unsafe { GetForegroundWindow() } == source.0
        };
        let point = summon(self)?;
        let press_only = press(self, point, tick);
        let scheduled = release(self, point, tick);
        // Same root but not the child that owned the frozen snapshot. Revoke
        // before the worker reply can enter the confirmation handler.
        unsafe { SetFocus(second); }
        let source_changed = unsafe { GetForegroundWindow() } == source.0
            && capture_focus_matches(source.0, second as usize) && settled(self) && self.next == before;
        tick = tick.wrapping_add(unsafe { GetDoubleClickTime() }.saturating_add(20));
        let trigger = |app: &mut App, point, tick, choice, change| {
            FIXTURE_DIALOG.with(|slot| *slot.borrow_mut() = Some(FixtureDialog {
                choice, until: Instant::now() + Duration::from_secs(2), change, observed: false,
            }));
            let timer = unsafe { SetTimer(app.h, SMOKE_TIMER, 20, Some(observe_fixture_dialog)) };
            let (down, queued, completed) = if timer != 0 {
                let down = press(app, point, tick);
                let queued = release(app, point, tick);
                let completed = settled(app);
                (down, queued, completed)
            } else { (false, false, false) };
            unsafe { KillTimer(app.h, SMOKE_TIMER); }
            let observed = FIXTURE_DIALOG.with(|slot| slot.borrow_mut().take().is_some_and(|state| state.observed));
            if !completed { app.cancel_external_action(); }
            Self::record_smoke(format_args!("H2 Pick native: down={down} queued={queued} settled={completed} owned_reply={observed}"));
            down && queued && completed && observed
        };
        let point = summon(self)?;
        let cancelled = trigger(self, point, tick, IDCANCEL, FixtureChange::None)
            && self.next == before && self.view == View::Pick && !self.pick_is_passive();
        self.dismiss_and_return();
        // Existing active Pick escape behavior returns to the exact origin.
        let returned = unsafe { GetForegroundWindow() == source.0 && IsWindowVisible(self.h) == 0 };
        tick = tick.wrapping_add(unsafe { GetDoubleClickTime() }.saturating_add(20));
        let point = summon(self)?;
        let lost = trigger(self, point, tick, IDOK, FixtureChange::PickFocusLoss(third.0))
            && self.next == before;
        tick = tick.wrapping_add(unsafe { GetDoubleClickTime() }.saturating_add(20));
        let point = summon(self)?;
        let launched = trigger(self, point, tick, IDOK, FixtureChange::None)
            && self.next == before.saturating_add(1) && self.view == View::Log
            && self.log_process == Some(self.next)
            && self.process_output.as_ref().is_some_and(|output| output.id == self.next);
        Self::record_smoke(format_args!(
            "H2 Pick text: press_only={press_only} scheduled_passive={scheduled} same_root_child_changed_no_spawn={source_changed} cancel_no_spawn={cancelled} escape_return={returned} modal_focus_loss_no_spawn={lost} launched={launched}"
        ));
        Some(press_only && scheduled && source_changed && cancelled && returned && lost && launched)
    }
}
