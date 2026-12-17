//! Generic v1 Home Text/NoInput invocation, after H1 discovery.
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

struct Claim {
    stamp: ActionStamp,
    rows: u64,
    row: usize,
    focus: HWND,
    units: Vec<u16>,
    range: (u32, u32),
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

impl Claim {
    fn is_process(&self) -> bool { matches!(self.hit.run, Run::External { .. }) }

    fn source_current(&self, app: &App) -> bool {
        app.action_source_is_current(Surface::Launcher)
            && app.items_view == Some(View::Home)
            && app.launcher_object.kind() == InputKind::None && app.launcher_draft.is_none()
            && !app.home_vision_active() && !app.paste_busy && app.paste_target.is_none()
            && !app.ime_blocks_focus(app.search)
            && self.stamp == app.action_stamp() && self.rows == HOME_RESULT_ROWS.with(Cell::get)
            && app.selected_row() == self.row as isize
            && matches!(app.items.get(self.row), Some((_, Action::Registered(hit))) if hit.as_ref() == &self.hit)
            && app.config == self.config && (!self.is_process() || !app.user_job_active())
            && app.url_check.is_none() && app.url_consent.is_none()
            && app.registry.enabled(&self.hit.plugin) && app.registry.plugin_visible(&self.hit.plugin, Surface::Launcher)
            && !has_pending_session_event_since(0)
            && !EVENTS.with(|queue| queue.borrow().iter().any(|event| matches!(event, Event::Tray(_))))
            && unsafe { GetAncestor(self.focus, GA_ROOT) == app.h && IsWindowVisible(self.focus) != 0
                && windows_sys::Win32::UI::Input::KeyboardAndMouse::IsWindowEnabled(self.focus) != 0 }
            && get_units(app.search) == self.units && app.search_selection() == self.range
    }

    fn current(&self, app: &App) -> bool {
        (unsafe { GetFocus() == self.focus }) && self.source_current(app)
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
        if !owned_roundtrip || !matches!(role, "none" | "owner" | "search") || !self.source_current(app) {
            return false;
        }
        // An owned dialog may return focus to the active root's default
        // control. Re-establish the original child; never use that default
        // control as authorization and never waive the live source gates.
        unsafe { SetFocus(self.focus); }
        self.current(app)
    }

    fn trace(&self, app: &App, stage: &str) {
        if !app.test || self.hit.plugin != FIXTURE { return; }
        let no_pending = !has_pending_session_event_since(0)
            && !EVENTS.with(|queue| queue.borrow().iter().any(|event| matches!(event, Event::Tray(_))));
        App::record_smoke(format_args!(
            "H2 fixture stage={stage} kind={:?} foreground={} focus={} pending={} epoch={} rows={} row={} exact_input={}",
            self.hit.input_kind, unsafe { GetForegroundWindow() } == app.h, self.focus_role(app),
            !no_pending, self.stamp == app.action_stamp(), self.rows == HOME_RESULT_ROWS.with(Cell::get),
            app.selected_row() == self.row as isize, get_units(app.search) == self.units
                && app.search_selection() == self.range,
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
    if hit.surface != Surface::Launcher || !matches!(hit.input_kind, InputKind::Text | InputKind::None)
        || (hit.input_kind == InputKind::None && !hit.input.is_empty())
    {
        return Err(STALE.into());
    }
    serde_json::to_vec(&plugins::Invocation {
        api_version: 1, action, surface: hit.surface, text: &hit.input,
    }).map_err(|e| e.to_string())
}

impl App {
    pub(super) fn start_home_external(&mut self, hit: plugins::Match) -> Res<()> {
        if self.home_external.worker.is_some() || self.home_external.pending.is_some() {
            return Err("上一次插件操作尚未结束，请稍后再试。".into());
        }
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
        let claim = Claim { stamp: self.action_stamp(), rows: HOME_RESULT_ROWS.with(Cell::get),
            row: usize::try_from(self.selected_row()).map_err(|_| STALE)?, focus,
            units, range: self.search_selection(), hit, input: input.clone(), config: self.config.clone() };
        if !claim.current(self) { return Err(STALE.into()); }
        self.queue_home_external(claim, Phase::Checking)?;
        self.status(CHECKING);
        Ok(())
    }

    fn queue_home_external(&mut self, claim: Claim, phase: Phase) -> Res<()> {
        let id = self.home_external.serial.checked_add(1).ok_or("插件操作编号已用尽。")?;
        let user = claim.config.parent().ok_or(STALE)?.to_path_buf();
        let input = claim.input.clone();
        let hit = claim.hit.clone();
        let bridge = self.bridge.clone();
        thread::Builder::new().name("qingdock-external-home-check".into()).spawn(move || {
            let result = external_home_evidence::read(&hit, &input, &user);
            bridge.send(Worker::HomeExternalEvidence(id, Instant::now(), result));
        }).map_err(|_| "无法校验插件，未启动。")?;
        self.home_external.serial = id;
        self.home_external.worker = Some(id);
        self.home_external.pending = Some(Pending { id, until: Instant::now() + CHECK_WINDOW, claim, phase });
        Ok(())
    }

    pub(super) fn cancel_home_external(&mut self) {
        self.home_external.pending = None;
        self.home_external.ready = None;
    }

    pub(super) fn receive_home_external(&mut self, id: u64, read_at: Instant, result: Res<Evidence>) {
        if self.home_external.worker != Some(id) { return; }
        self.home_external.worker = None;
        if self.home_external.pending.as_ref().is_some_and(|pending| pending.id == id) {
            self.home_external.ready = Some((id, read_at, result));
        }
    }

    pub(super) fn advance_home_external(&mut self) -> Res<()> {
        let Some(pending) = self.home_external.pending.as_ref() else { return Ok(()); };
        if !pending.claim.current(self) || Instant::now() >= pending.until {
            pending.claim.trace(self, "pending_revoked");
            self.cancel_home_external();
            if matches!(self.home_feedback.borrow().as_str(), CHECKING | VERIFYING) { self.status(STALE); }
            return Ok(());
        }
        let Some((_, _, result)) = self.home_external.ready.as_ref() else { return Ok(()); };
        if result.is_ok() && matches!(pending.phase, Phase::Checking) && !activation_keys_up() {
            // A fast worker must not turn the Enter/Space or mouse press that
            // activated the row into consent. A later native release wakes us.
            return Ok(());
        }
        let Some((id, read_at, result)) = self.home_external.ready.take() else { return Ok(()); };
        let Some(Pending { id: expected, claim, phase, .. }) = self.home_external.pending.take() else { return Ok(()); };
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
                    format!("接收本次规则匹配的文本（{} 个字符）。", claim.hit.input.chars().count())
                } else {
                    "此次没有输入，不会收到搜索词或选区。".into()
                };
                let notice = format!("{}「{}」？\n程序：{}\n\n{scope}\n程序以当前 Windows 用户权限运行。",
                    if claim.is_process() { "执行插件动作" } else { "打开插件窗口" },
                    consent_identity(&claim.hit.title, CONSENT_ACTION_UNITS),
                    consent_identity(&evidence.program().to_string_lossy(), CONSENT_PROGRAM_UNITS));
                if !claim.current(self) { claim.trace(self, "pre_dialog_rejected"); return Err(STALE.into()); }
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
                if !claim.current(self) { claim.trace(self, "post_dialog_rejected"); return Err(STALE.into()); }
                claim.trace(self, "post_dialog_current");
                let mut consent = Consent::new(claim.stamp, evidence);
                consent.decide(true);
                self.queue_home_external(claim, Phase::Rechecking(consent))?;
                self.status(VERIFYING);
                Ok(())
            }
            Phase::Rechecking(mut consent) => {
                if consent.take(self.action_stamp()).as_ref() != Some(&evidence) {
                    claim.trace(self, "evidence_changed");
                    return Err("插件清单、启用状态或程序已改变。未启动。".into());
                }
                claim.trace(self, "evidence_equal");
                self.commit_home_external(claim, evidence, read_at)
            }
        }
    }

    fn commit_home_external(&mut self, claim: Claim, evidence: Evidence, read_at: Instant) -> Res<()> {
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
                    app.pump_paste_test(2400, |s| s.home_external.worker.is_none() && s.home_external.pending.is_none()
                        && s.busy.is_none())
                } else { false };
                unsafe { KillTimer(app.h, SMOKE_TIMER); }
                let observed = FIXTURE_DIALOG.with(|slot| slot.borrow_mut().take().is_some_and(|state| state.observed));
                if !settled { app.cancel_home_external(); }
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
            ];
            Self::record_smoke(format_args!(
                "H2 generic Home v1: cancel_no_spawn={cancel} raw_edit_same_match_no_spawn={raw_changed} manifest_change_no_spawn={changed} text={text} no_input={no_input} exact_two_legacy_packets={exact}"
            ));
            Some(cancel && raw_changed && changed && text && no_input && exact)
        })();
        self.cancel_home_external();
        self.config = config;
        self.exe = exe;
        self.registry = registry;
        self.app_history = history;
        self.process_output = output;
        self.switch(View::Home);
        self.reveal();
        approved.unwrap_or(false)
    }
}
