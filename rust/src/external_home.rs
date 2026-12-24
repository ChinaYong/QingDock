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
    Home {
        rows: u64,
        units: Vec<u16>,
        range: (u32, u32),
    },
    Pick {
        row: RowKey,
        origin: PickOrigin,
        captured_focus: Option<usize>,
        passive: bool,
        kinds: Vec<ShellItemKind>,
    },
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
        let Some(mut owner) = slot.get().filter(|owner| owner.hwnd == hwnd as usize) else {
            return;
        };
        match (owner.disabled, owner.enabled, enabling) {
            (false, false, false) => owner.disabled = true,
            (true, false, true) => owner.enabled = true,
            _ => owner.unexpected = true,
        }
        slot.set(Some(owner));
    });
}

fn is_typed_object(kind: InputKind) -> bool {
    matches!(kind, InputKind::FileList | InputKind::Image)
}

pub(super) fn is_home_external(hit: &plugins::Match) -> bool {
    hit.surface == Surface::Launcher
        && hit.id != plugins::URL_INSPECT
        && match hit.input_kind {
            InputKind::Text | InputKind::None | InputKind::FileList | InputKind::Image => {
                matches!(hit.run, Run::External { .. } | Run::ExternalWindow { .. })
            }
        }
}

// Use the exact original Windows spelling, not Path equality (which can
// normalize lexical components). Neither source variant has readable bytes.
fn same_object_snapshot(captured: &HostInput, current: &HostInput) -> bool {
    match (captured.as_files(), current.as_files()) {
        (Some(ordered), Some(now)) => {
            ordered.len() == now.len()
                && ordered
                    .iter()
                    .zip(now)
                    .all(|(a, b)| a.as_os_str() == b.as_os_str())
        }
        _ => captured
            .as_image()
            .zip(current.as_image())
            .is_some_and(|(a, b)| a == b),
    }
}

pub(super) fn is_pick_process(hit: &plugins::Match) -> bool {
    hit.surface == Surface::Selection
        && hit.id != plugins::URL_INSPECT
        && matches!(
            hit.input_kind,
            InputKind::None | InputKind::Text | InputKind::FileList
        )
        && matches!(hit.run, Run::External { .. })
}

fn is_pick_window(hit: &plugins::Match) -> bool {
    hit.surface == Surface::Selection
        && hit.id != plugins::URL_INSPECT
        && matches!(
            hit.input_kind,
            InputKind::None | InputKind::Text | InputKind::FileList
        )
        && matches!(hit.run, Run::ExternalWindow { .. })
}

pub(super) fn is_pick_external(hit: &plugins::Match) -> bool {
    is_pick_process(hit) || is_pick_window(hit)
}

fn is_pick_process_text(hit: &plugins::Match) -> bool {
    hit.input_kind == InputKind::Text && is_pick_process(hit)
}

impl Claim {
    fn is_process(&self) -> bool {
        matches!(self.hit.run, Run::External { .. })
    }

    fn pick_input_current(&self, app: &App, kinds: &[ShellItemKind]) -> bool {
        if app.pick_selection_error().is_some() || kinds != app.pick_selection_item_kinds() {
            return false;
        }
        match self.hit.input_kind {
            InputKind::None => {
                matches!(&self.input, HostInput::None)
                    && self.hit.input.is_empty()
                    && app.has_confirmed_empty_pick_input()
            }
            InputKind::Text => {
                kinds.is_empty()
                    && app.pick_selection_object().kind() == InputKind::None
                    && self.input.as_text() == Some(app.pick_selection_text())
            }
            InputKind::FileList => {
                app.pick_selection_text().is_empty()
                    && self
                        .input
                        .as_files()
                        .is_some_and(|ordered| ordered.len() == kinds.len())
                    && same_object_snapshot(&self.input, app.pick_selection_object())
            }
            _ => false,
        }
    }

    fn source_current(&self, app: &App) -> bool {
        if !app.action_source_is_current(self.hit.surface)
            || self.stamp != app.action_stamp()
            || app.selected_row() != self.row as isize
            || !matches!(app.items.get(self.row), Some((_, Action::Registered(hit))) if hit.as_ref() == &self.hit)
            || app.config != self.config
            || (self.is_process() && app.user_job_active())
            || app.url_check.is_some()
            || app.url_consent.is_some()
            || !app.registry.enabled(&self.hit.plugin)
            || !app
                .registry
                .action_visible(&self.hit.plugin, &self.hit.id, self.hit.surface)
            || has_pending_session_event_since(0)
            || EVENTS.with(|queue| {
                queue
                    .borrow()
                    .iter()
                    .any(|event| matches!(event, Event::Tray(_)))
            })
            || self.focus.is_null()
            || !unsafe {
                GetAncestor(self.focus, GA_ROOT) == app.h
                    && IsWindowVisible(self.focus) != 0
                    && windows_sys::Win32::UI::Input::KeyboardAndMouse::IsWindowEnabled(self.focus)
                        != 0
            }
        {
            return false;
        }
        match &self.source {
            Source::Home { rows, units, range } => {
                let current_input = if is_typed_object(self.hit.input_kind) {
                    app.launcher_draft.is_some()
                        && same_object_snapshot(&self.input, &app.launcher_object)
                        && [app.search, app.results.hwnd(), app.preview_open].contains(&self.focus)
                } else {
                    app.launcher_object.kind() == InputKind::None && app.launcher_draft.is_none()
                };
                app.items_view == Some(View::Home)
                    && current_input
                    && !app.home_vision_active()
                    && !app.paste_busy
                    && app.paste_target.is_none()
                    && !app.ime_blocks_focus(app.search)
                    && *rows == HOME_RESULT_ROWS.with(Cell::get)
                    && get_units(app.search) == *units
                    && app.search_selection() == *range
            }
            Source::Pick {
                row,
                origin,
                captured_focus,
                passive,
                kinds,
            } => {
                let foreground = unsafe { GetForegroundWindow() };
                app.items_view == Some(View::Pick)
                    && app.items_pick_session == Some(row.session)
                    && app.pick_session() == row.session
                    && app.pick_generation == row.generation
                    && app.pick_origin == Some(*origin)
                    && app.pick_source_focus == *captured_focus
                    && app.pick_retry_focus.is_none()
                    && app.pick_is_passive() == *passive
                    && app.active_results() == self.focus
                    && !app.pick_click.is_pressed()
                    && !app.pick_context_click.is_pressed()
                    && !has_pending_pick_change(&app.hotkeys)
                    && !EVENTS.with(|queue| {
                        queue.borrow().iter().any(|event| {
                            matches!(
                                event,
                                Event::Layout | Event::Dpi(_) | Event::PickLayoutRefresh
                            )
                        })
                    })
                    && app
                        .pick_grid
                        .as_ref()
                        .is_none_or(|grid| grid.selected(row.index))
                    && self.pick_input_current(app, kinds)
                    && origin.target().is_some_and(|source| {
                        if *passive {
                            foreground == source
                                && app.panel_fallback_source == source as usize
                                && captured_focus
                                    .is_some_and(|focus| capture_focus_matches(source, focus))
                        } else {
                            foreground == app.h
                        }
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
        if !self.current(app) {
            return false;
        }
        if let Source::Pick { passive, .. } = &mut self.source {
            if *passive {
                // Only after both the chosen row and the initial worker proof
                // are current. A passive click never borrows Home's focus rule.
                if !app.focus_for_pick_action() {
                    return false;
                }
                *passive = false;
                if !self.source_current(app) {
                    return false;
                }
                // Bind the same native results child; do not follow a new row
                // or activate the original app's window on our own.
                unsafe {
                    SetFocus(self.focus);
                }
            }
        }
        self.current(app)
    }

    fn focus_role(&self, app: &App) -> &'static str {
        let now = unsafe { GetFocus() };
        if now == self.focus {
            "exact"
        } else if now.is_null() {
            "none"
        } else if now == app.h {
            "owner"
        } else if now == app.search {
            "search"
        } else if unsafe { GetAncestor(now, GA_ROOT) } == app.h {
            "other_child"
        } else {
            "external"
        }
    }

    fn restore_after_modal(&self, app: &App, owned_roundtrip: bool, role: &str) -> bool {
        let soft = match &self.source {
            Source::Home { .. } => matches!(role, "none" | "owner" | "search"),
            Source::Pick { passive: false, .. } => matches!(role, "none" | "owner"),
            Source::Pick { passive: true, .. } => false,
        };
        if !owned_roundtrip || !soft || !self.source_current(app) {
            return false;
        }
        // Re-establish only the original owned child after this exact modal
        // round trip. Never focus a passive source or accept a different child.
        unsafe {
            SetFocus(self.focus);
        }
        self.current(app)
    }

    fn trace(&self, app: &App, stage: &str) {
        if !app.test || self.hit.plugin != FIXTURE {
            return;
        }
        let no_pending = !has_pending_session_event_since(0)
            && !EVENTS.with(|queue| {
                queue
                    .borrow()
                    .iter()
                    .any(|event| matches!(event, Event::Tray(_)))
            });
        let (rows, exact_input, passive) = match &self.source {
            Source::Home { rows, units, range } => (
                *rows == HOME_RESULT_ROWS.with(Cell::get),
                get_units(app.search) == *units
                    && app.search_selection() == *range
                    && (!is_typed_object(self.hit.input_kind)
                        || same_object_snapshot(&self.input, &app.launcher_object)),
                false,
            ),
            Source::Pick {
                row,
                passive,
                kinds,
                ..
            } => (
                app.pick_session() == row.session && app.pick_generation == row.generation,
                self.pick_input_current(app, kinds),
                *passive,
            ),
        };
        App::record_smoke(format_args!(
            "H2 fixture stage={stage} surface={:?} kind={:?} foreground={} passive={passive} focus={} pending={} epoch={} rows={rows} row={} exact_input={exact_input}",
            self.hit.surface, self.hit.input_kind, unsafe { GetForegroundWindow() } == app.h, self.focus_role(app),
            !no_pending, self.stamp == app.action_stamp(), app.selected_row() == self.row as isize,
        ));
    }
}

fn activation_keys_up() -> bool {
    [VK_RETURN, VK_SPACE, VK_LBUTTON]
        .into_iter()
        .all(|key| unsafe {
            GetAsyncKeyState(i32::from(key)) >= 0 && GetKeyState(i32::from(key)) >= 0
        })
}

enum ObjectProjection<'a> {
    Files(Vec<&'a str>),
    Image(&'a crate::host_input::ImageMetadata),
}

impl<'a> ObjectProjection<'a> {
    fn from_input(input: &'a HostInput) -> Res<Self> {
        match input.kind() {
            InputKind::FileList => Ok(Self::Files(external_file_paths(input)?)),
            InputKind::Image => input
                .as_image()
                .map(Self::Image)
                .ok_or_else(|| STALE.into()),
            _ => Err(STALE.into()),
        }
    }

    fn scope(&self) -> String {
        match self {
            Self::Files(ordered) => format!(
                "{}\n轻坞不会读取或传入文件内容；插件可自行访问当前用户有权访问的文件。",
                external_file_scope(ordered)
            ),
            Self::Image(image) => format!(
                "只传入图片尺寸 {} × {} 和格式 {:?}；不传入像素、文件或路径。",
                image.width(),
                image.height(),
                image.format()
            ),
        }
    }

    fn wire(&self) -> serde_json::Value {
        match self {
            Self::Files(ordered) => serde_json::json!({ "Kind":"FileList", "Paths": ordered }),
            Self::Image(image) => serde_json::json!({ "Kind":"Image", "Width": image.width(),
                "Height": image.height(), "Format": format!("{:?}", image.format()) }),
        }
    }
}

// Legacy text/empty and these two explicitly projected object types only.
// Never serialize HostInput, clipboard formats, a rendered thumbnail or a native handle.
fn process_payload(hit: &plugins::Match, input: &HostInput) -> Res<Vec<u8>> {
    let Run::External { action, .. } = &hit.run else {
        return Err(STALE.into());
    };
    if (!is_home_external(hit) && !is_pick_process(hit))
        || input.kind() != hit.input_kind
        || ((input.kind() == InputKind::None || is_typed_object(hit.input_kind))
            && !hit.input.is_empty())
    {
        return Err(STALE.into());
    }
    let invocation = plugins::Invocation {
        api_version: 1,
        action,
        surface: hit.surface,
        text: &hit.input,
    };
    if is_typed_object(hit.input_kind) {
        let mut value = serde_json::to_value(&invocation).map_err(|e| e.to_string())?;
        value["Input"] = ObjectProjection::from_input(input)?.wire();
        serde_json::to_vec(&value).map_err(|e| e.to_string())
    } else {
        serde_json::to_vec(&invocation).map_err(|e| e.to_string())
    }
}

impl App {
    pub(super) fn start_home_external(&mut self, hit: plugins::Match) -> Res<()> {
        self.require_external_action_slot()?;
        if !is_home_external(&hit) {
            return Err(STALE.into());
        }
        let units = get_units(self.search);
        let raw = String::from_utf16(&units).map_err(|_| STALE)?;
        let query = SurfaceQuery::new(SurfaceInput::Home {
            raw: &raw,
            object: &self.launcher_object,
        });
        let input = if is_typed_object(hit.input_kind) {
            if !hit.input.is_empty() {
                return Err(STALE.into());
            }
            let input = query
                .home_external_object()
                .filter(|input| input.kind() == hit.input_kind)
                .ok_or(STALE)?;
            if !self
                .registry
                .query_input(Surface::Launcher, input, false)
                .contains(&hit)
            {
                return Err(STALE.into());
            }
            // Only Process projects paths to the UTF-8 wire. Window uses
            // exact object identity for matching but supplies static args only.
            if matches!(hit.run, Run::External { .. }) {
                ObjectProjection::from_input(input)?;
            }
            input
        } else {
            let (input, command_only) = query.home_external_payload().ok_or(STALE)?;
            if input.kind() != hit.input_kind
                || !self
                    .registry
                    .query_launcher_input(input, command_only, &raw)
                    .contains(&hit)
            {
                return Err(STALE.into());
            }
            input
        };
        let focus = unsafe { GetFocus() };
        if focus.is_null() {
            return Err(STALE.into());
        }
        let source = Source::Home {
            rows: HOME_RESULT_ROWS.with(Cell::get),
            units,
            range: self.search_selection(),
        };
        let claim = Claim {
            stamp: self.action_stamp(),
            source,
            row: usize::try_from(self.selected_row()).map_err(|_| STALE)?,
            focus,
            hit,
            input: input.clone(),
            config: self.config.clone(),
        };
        self.start_external_action(claim)
    }

    pub(super) fn has_confirmed_empty_pick_input(&self) -> bool {
        self.pick_selection_confirmed_empty()
            && self.selection_read.is_none()
            && self.pick_selection_error().is_none()
            && self.pick_selection_text().is_empty()
            && matches!(self.pick_selection_object(), HostInput::None)
            && self.pick_selection_item_kinds().is_empty()
    }

    pub(super) fn activate_pick_external(&mut self, pointer: Option<RowKey>) -> Res<bool> {
        if self.view != View::Pick {
            return Ok(false);
        }
        let Ok(index) = usize::try_from(self.selected_row()) else {
            return Ok(false);
        };
        let Some((_, Action::Registered(hit))) = self.items.get(index) else {
            return Ok(false);
        };
        if !is_pick_external(hit) {
            return Ok(false);
        }
        let hit = hit.as_ref().clone();
        self.require_external_action_slot()?;
        let row = RowKey {
            session: self.pick_session(),
            generation: self.pick_generation,
            index,
        };
        let passive = self.pick_is_passive();
        if pointer.is_some_and(|actual| actual != row) || passive && pointer.is_none() {
            return Err(STALE.into());
        }
        let origin = self.pick_origin.ok_or(STALE)?;
        let query = SurfaceQuery::new(SurfaceInput::Pick {
            raw: self.pick_selection_text(),
            object: self.pick_selection_object(),
            kinds: self.pick_selection_item_kinds(),
            unavailable: self.pick_selection_error().is_some(),
        });
        let input = if hit.input_kind == InputKind::FileList {
            if !hit.input.is_empty() {
                return Err(STALE.into());
            }
            let input = query.pick_files().ok_or(STALE)?;
            let Some(paths) = input.as_files() else {
                return Err(STALE.into());
            };
            if paths.len() != self.pick_selection_item_kinds().len() {
                return Err(STALE.into());
            }
            // Only Process projects paths to the v1 UTF-8 wire. Window
            // binds the exact OS paths and kinds for matching and consent
            // freshness but passes no selection to the child.
            if is_pick_process(&hit) {
                ObjectProjection::from_input(input)?;
            }
            input
        } else if hit.input_kind == InputKind::None {
            if !hit.input.is_empty() || !self.has_confirmed_empty_pick_input() {
                return Err(STALE.into());
            }
            &HostInput::None
        } else {
            query.pick_external_text().ok_or(STALE)?
        };
        let kinds = self.pick_selection_item_kinds();
        if !self.registry.query_pick(input, kinds).contains(&hit) {
            return Err(STALE.into());
        }
        let claim = Claim {
            stamp: self.action_stamp(),
            source: Source::Pick {
                row,
                origin,
                captured_focus: self.pick_source_focus,
                passive,
                kinds: kinds.to_vec(),
            },
            row: index,
            focus: self.active_results(),
            hit,
            input: input.clone(),
            config: self.config.clone(),
        };
        if !passive && pointer.is_some() && claim.source_current(self) {
            // Only the real owning mouse release can focus an active panel row
            // that did not previously have keyboard focus.
            unsafe {
                SetFocus(claim.focus);
            }
        }
        self.start_external_action(claim)?;
        Ok(true)
    }

    fn require_external_action_slot(&self) -> Res<()> {
        if self.external_action.worker.is_some() || self.external_action.pending.is_some() {
            Err("上一次插件操作尚未结束，请稍后再试。".into())
        } else {
            Ok(())
        }
    }

    fn start_external_action(&mut self, claim: Claim) -> Res<()> {
        if !claim.current(self) {
            return Err(STALE.into());
        }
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
        if self.view == View::Pick
            && self.pick_session() == session
            && matches!(get(self.title).as_str(), CHECKING | VERIFYING)
        {
            set(self.title, &self.pick_summary());
        }
    }

    fn queue_external_action(&mut self, claim: Claim, phase: Phase) -> Res<()> {
        let id = self
            .external_action
            .serial
            .checked_add(1)
            .ok_or("插件操作编号已用尽。")?;
        let user = claim.config.parent().ok_or(STALE)?.to_path_buf();
        let input = claim.input.clone();
        let hit = claim.hit.clone();
        let kinds = match &claim.source {
            Source::Pick { kinds, .. } => kinds.clone(),
            Source::Home { .. } => Vec::new(),
        };
        let bridge = self.bridge.clone();
        thread::Builder::new()
            .name("qingdock-external-check".into())
            .spawn(move || {
                let result = match (hit.surface, hit.input_kind) {
                    (Surface::Launcher, InputKind::FileList | InputKind::Image) => {
                        external_home_evidence::read_home_object(&hit, &input, &user)
                    }
                    (Surface::Launcher, _) => external_home_evidence::read(&hit, &input, &user),
                    (Surface::Selection, InputKind::FileList) => {
                        external_home_evidence::read_pick_files(&hit, &input, &kinds, &user)
                    }
                    (Surface::Selection, InputKind::None) => {
                        external_home_evidence::read_pick_empty(&hit, &input, &kinds, &user)
                    }
                    (Surface::Selection, _) => {
                        external_home_evidence::read_pick_text(&hit, &input, &user)
                    }
                };
                bridge.send(Worker::ExternalActionEvidence(id, Instant::now(), result));
            })
            .map_err(|_| "无法校验插件，未启动。")?;
        self.external_action.serial = id;
        self.external_action.worker = Some(id);
        self.external_action.pending = Some(Pending {
            id,
            until: Instant::now() + CHECK_WINDOW,
            claim,
            phase,
        });
        Ok(())
    }

    pub(super) fn cancel_external_action(&mut self) {
        if let Some(Pending {
            claim:
                Claim {
                    source: Source::Pick { row, .. },
                    ..
                },
            ..
        }) = self.external_action.pending.take()
        {
            self.clear_pick_external_feedback(row.session);
        }
        self.external_action.ready = None;
    }

    pub(super) fn receive_external_action(
        &mut self,
        id: u64,
        read_at: Instant,
        result: Res<Evidence>,
    ) {
        if self.external_action.worker != Some(id) {
            return;
        }
        self.external_action.worker = None;
        if self
            .external_action
            .pending
            .as_ref()
            .is_some_and(|pending| pending.id == id)
        {
            self.external_action.ready = Some((id, read_at, result));
        }
    }

    pub(super) fn advance_external_action(&mut self) -> Res<()> {
        let Some(pending) = self.external_action.pending.as_ref() else {
            return Ok(());
        };
        if !pending.claim.current(self) || Instant::now() >= pending.until {
            pending.claim.trace(self, "pending_revoked");
            let owns_feedback = match &pending.claim.source {
                Source::Home { .. } => {
                    self.view == View::Home
                        && matches!(self.home_feedback.borrow().as_str(), CHECKING | VERIFYING)
                }
                Source::Pick { row, .. } => {
                    self.view == View::Pick
                        && self.pick_session() == row.session
                        && matches!(get(self.title).as_str(), CHECKING | VERIFYING)
                }
            };
            let show_stale =
                owns_feedback && self.action_window_is_current(pending.claim.hit.surface);
            self.cancel_external_action();
            if show_stale {
                self.status(STALE);
            }
            return Ok(());
        }
        let Some((_, _, result)) = self.external_action.ready.as_ref() else {
            return Ok(());
        };
        if result.is_ok() && matches!(pending.phase, Phase::Checking) && !activation_keys_up() {
            // A fast worker must not turn the Enter/Space or mouse press that
            // activated the row into consent. A later native release wakes us.
            return Ok(());
        }
        let Some((id, read_at, result)) = self.external_action.ready.take() else {
            return Ok(());
        };
        let Some(Pending {
            id: expected,
            mut claim,
            phase,
            ..
        }) = self.external_action.pending.take()
        else {
            return Ok(());
        };
        if let Source::Pick { row, .. } = &claim.source {
            self.clear_pick_external_feedback(row.session);
        }
        if id != expected || !claim.current(self) || read_at.elapsed() >= RECEIPT_WINDOW {
            claim.trace(self, "receipt_stale");
            return Err(STALE.into());
        }
        let evidence = match result {
            Ok(value) => value,
            Err(error) => {
                claim.trace(
                    self,
                    if matches!(phase, Phase::Checking) {
                        "first_disk_rejected"
                    } else {
                        "second_disk_rejected"
                    },
                );
                return Err(error);
            }
        };
        match phase {
            Phase::Checking => {
                let scope = if !claim.is_process() {
                    "只使用插件清单中写好的参数，不会收到搜索词或选区。".into()
                } else if is_typed_object(claim.hit.input_kind) {
                    ObjectProjection::from_input(&claim.input)?.scope()
                } else if claim.hit.input_kind == InputKind::Text {
                    let source = if claim.hit.surface == Surface::Selection {
                        "选区"
                    } else {
                        "搜索"
                    };
                    format!(
                        "接收本次{source}中规则匹配的文本（{} 个字符）。",
                        claim.hit.input.chars().count()
                    )
                } else {
                    "此次没有输入，不会收到搜索词或选区。".into()
                };
                let notice = format!(
                    "{}「{}」？\n程序：{}\n\n{scope}\n程序以当前 Windows 用户权限运行。",
                    if claim.is_process() {
                        "执行插件动作"
                    } else {
                        "打开插件窗口"
                    },
                    consent_identity(&claim.hit.title, CONSENT_ACTION_UNITS),
                    consent_identity(&evidence.program().to_string_lossy(), CONSENT_PROGRAM_UNITS)
                );
                if !claim.prepare_confirmation(self) || read_at.elapsed() >= RECEIPT_WINDOW {
                    claim.trace(self, "pre_dialog_rejected");
                    return Err(STALE.into());
                }
                if MODAL_OWNER.with(|slot| slot.get().is_some()) {
                    return Err(STALE.into());
                }
                MODAL_OWNER.with(|slot| {
                    slot.set(Some(ModalOwner {
                        hwnd: self.h as usize,
                        disabled: false,
                        enabled: false,
                        unexpected: false,
                    }))
                });
                let yes = dialog(
                    self.h,
                    &notice,
                    &claim.hit.plugin,
                    MB_OKCANCEL | MB_ICONWARNING | MB_DEFBUTTON2,
                ) == IDOK;
                let roundtrip = MODAL_OWNER.with(|slot| {
                    slot.take().is_some_and(|owner| {
                        owner.hwnd == self.h as usize
                            && owner.disabled
                            && owner.enabled
                            && !owner.unexpected
                    })
                });
                let role = claim.focus_role(self);
                let restored =
                    yes && !claim.current(self) && claim.restore_after_modal(self, roundtrip, role);
                if self.test && claim.hit.plugin == FIXTURE {
                    Self::record_smoke(format_args!(
                        "H2 fixture modal kind={:?} approved={yes} owner_roundtrip={roundtrip} returned_focus={role} child_restored={restored}",
                        claim.hit.input_kind));
                }
                if !yes {
                    self.status("已取消，未启动插件。");
                    return Ok(());
                }
                if !claim.current(self)
                    || ((claim.hit.surface == Surface::Selection
                        || is_typed_object(claim.hit.input_kind))
                        && !roundtrip)
                {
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

    fn commit_external_action(
        &mut self,
        claim: Claim,
        evidence: Evidence,
        read_at: Instant,
    ) -> Res<()> {
        let secrets = self
            .settings
            .providers
            .iter()
            .filter_map(|provider| provider.token_env.clone())
            .collect::<Vec<_>>();
        match &claim.hit.run {
            Run::ExternalWindow { args, .. } => {
                if !claim.current(self) || read_at.elapsed() >= RECEIPT_WINDOW {
                    return Err(STALE.into());
                }
                native::launch_plugin_window(evidence.program(), args, &secrets)?;
                self.dismiss();
            }
            Run::External { args, .. } => {
                let payload = process_payload(&claim.hit, &claim.input)?;
                let file_credit =
                    launcher_history::file_process_key(&claim.hit).map(|key| FileProcessUse {
                        key,
                        plugin: claim.hit.plugin.clone(),
                        surface: claim.hit.surface,
                        catalog: claim.stamp.catalog,
                        root_key: evidence.root_key(),
                        manifest: evidence.manifest_revision(),
                    });
                let credit = self.registered_launcher_use(&claim.hit);
                if self.next.checked_add(1).is_none()
                    || !claim.current(self)
                    || read_at.elapsed() >= RECEIPT_WINDOW
                {
                    return Err(STALE.into());
                }
                // The outer pump linearizes the receipt and native start in
                // one turn, before switching to Log. The worker only collects.
                let mut child =
                    match native::spawn_process(evidence.program(), args, None, true, &secrets) {
                        Ok(child) => {
                            claim.trace(self, "spawned");
                            child
                        }
                        Err(error) => {
                            claim.trace(self, "native_spawn_failed");
                            return Err(error);
                        }
                    };
                let (id, stop) =
                    match self.begin_registered_process(ProcessLane::Host, String::new(), credit) {
                        Ok(lane) => lane,
                        Err(error) => {
                            let _ = child.kill();
                            let _ = child.wait();
                            return Err(error);
                        }
                    };
                if let Some(active) = &mut self.busy {
                    active.file_process_use = file_credit;
                }
                self.open_running_process(id, format!("正在运行「{}」……", claim.hit.title));
                let bridge = self.bridge.clone();
                thread::spawn(move || {
                    bridge.send(Worker::Done(
                        id,
                        native::collect_process(child, Some(payload), &stop),
                        false,
                    ));
                });
            }
            _ => return Err(STALE.into()),
        }
        Ok(())
    }
}

// Reuse the hosted, owned v1 stdin probe for exact legacy and structured
// receipts. Never launch it from ordinary/local --smoke.
const FIXTURE: &str = "fixture.host-contract";
const SMOKE_TIMER: usize = 934;
const PICK_FILE_SMOKE_WATCHDOG: usize = 935;
const ENABLED_CONFLICT_SMOKE_TIMER: usize = 936;
const ENABLED_CONFLICT_TITLE: &str = "启用外部插件";
const ENABLED_CONFLICT_SCOPE: &str = concat!("启用「网址拆解（示例）」？\n\n",
    "启用后会显示它的动作；只有你执行并确认时才会启动程序。外部插件没有系统沙箱，只启用信任的来源。");
const HOME_FIXTURE_PATHS: [&str; 2] = [
    r"C:\QingDock-H2-fixture\第二个🦊.txt",
    r"C:\QingDock-H2-fixture\第一&个.txt",
];
enum FixtureChange {
    None,
    Manifest(PathBuf, String),
    Query(HWND, &'static str),
    PickFocusLoss(HWND),
    PickInvalidate,
    ReplaceHomeObject {
        input: HostInput,
        queued_epoch: Cell<Option<u64>>,
    },
}

struct FixtureDialog {
    title: &'static str,
    choice: i32,
    until: Instant,
    scope: Option<&'static str>,
    change: FixtureChange,
    observed: bool,
}

thread_local! {
    static FIXTURE_DIALOG: RefCell<Option<FixtureDialog>> = const { RefCell::new(None) };
    static PICK_FILE_SMOKE_WATCHDOG_FIRED: Cell<bool> = const { Cell::new(false) };
    static ENABLED_CONFLICT_WATCHDOG_FIRED: Cell<bool> = const { Cell::new(false) };
}

unsafe extern "system" fn observe_fixture_dialog(owner: HWND, _: u32, timer: usize, _: u32) {
    FIXTURE_DIALOG.with(|slot| {
        let mut slot = slot.borrow_mut();
        let Some(state) = slot.as_mut().filter(|state| !state.observed) else {
            return;
        };
        let child = GetWindow(owner, GW_ENABLEDPOPUP);
        if child == owner
            || child.is_null()
            || GetWindow(child, GW_OWNER) != owner
            || GetWindowThreadProcessId(child, null_mut()) != GetCurrentThreadId()
        {
            return;
        }
        let default = send(child, DM_GETDEFID, 0, 0) as u32;
        let exact = get(child) == state.title
            && GetForegroundWindow() == child
            && default >> 16 == DC_HASDEFID
            && default & 0xffff == IDCANCEL as u32
            && state
                .scope
                .is_none_or(|scope| owned_dialog_scope_smoke(child, scope));
        let expired = Instant::now() >= state.until;
        if !exact && !expired {
            return;
        }
        let changed = !expired
            && exact
            && match &state.change {
                FixtureChange::None => true,
                FixtureChange::Manifest(path, text) => std::fs::write(path, text).is_ok(),
                FixtureChange::Query(edit, raw) => {
                    IsChild(owner, *edit) != 0 && SetWindowTextW(*edit, wide(raw).as_ptr()) != 0
                }
                FixtureChange::PickFocusLoss(third) => {
                    SetForegroundWindow(*third);
                    let moved = GetForegroundWindow() == *third;
                    // Both fixture roots live on this UI thread, so Win32 will
                    // not issue the cross-application callback for this switch.
                    if moved {
                        SendMessageW(owner, WM_ACTIVATEAPP, 0, 0);
                    }
                    moved
                }
                FixtureChange::PickInvalidate => {
                    SendMessageW(owner, WM_ACTIVATEAPP, 0, 0);
                    has_pending_session_event_since(0)
                }
                FixtureChange::ReplaceHomeObject {
                    input,
                    queued_epoch,
                } => {
                    let before = INPUT_EPOCH.with(InputEpoch::current);
                    enqueue(Event::Dropped(Some(input.clone())));
                    let after = INPUT_EPOCH.with(InputEpoch::current);
                    queued_epoch.set(Some(after));
                    after != before
                }
            };
        let observed = changed;
        let choice = if observed { state.choice } else { IDCANCEL };
        let button = GetDlgItem(child, choice);
        if !button.is_null()
            && PostMessageW(child, WM_COMMAND, choice as usize, button as isize) != 0
        {
            state.observed = observed;
            if timer != ENABLED_CONFLICT_SMOKE_TIMER {
                KillTimer(owner, timer);
            }
        } else if expired {
            PostMessageW(child, WM_CLOSE, 0, 0);
            if timer != ENABLED_CONFLICT_SMOKE_TIMER {
                KillTimer(owner, timer);
            }
        }
    });
}

// Only the hosted Pick-file fixture arms this independent Cancel watchdog.
unsafe extern "system" fn cancel_overdue_pick_file_dialog(owner: HWND, _: u32, _: usize, _: u32) {
    if !FIXTURE_DIALOG.with(|slot| {
        slot.borrow()
            .as_ref()
            .is_some_and(|state| Instant::now() >= state.until)
    }) || !MODAL_OWNER.with(|slot| {
        slot.get().is_some_and(|receipt| {
            receipt.hwnd == owner as usize
                && receipt.disabled
                && !receipt.enabled
                && !receipt.unexpected
        })
    }) || windows_sys::Win32::UI::Input::KeyboardAndMouse::IsWindowEnabled(owner) != 0
    {
        return;
    }
    let Some(child) = unique_owned_fixture_dialog(owner, "example.panel-paste") else {
        return;
    };
    FIXTURE_DIALOG.with(|slot| {
        if let Some(state) = slot.borrow_mut().as_mut() {
            state.observed = false;
        }
    });
    let posted = post_owned_fixture_cancel(child);
    if !PICK_FILE_SMOKE_WATCHDOG_FIRED.with(|fired| fired.replace(true)) {
        App::record_smoke(format_args!(
            "selection file Process native: stage=modal_watchdog_cancel posted={posted}"
        ));
    }
    // Stay armed until the caller actually returns from the modal. Never
    // approve, repeat an approval, or let this cleanup count as a receipt.
}

pub(super) unsafe fn unique_owned_fixture_dialog(owner: HWND, title: &str) -> Option<HWND> {
    // Do not depend on GW_ENABLEDPOPUP finding this modal. Inspect only this
    // GUI thread's windows and allow cancellation of one exact owned dialog.
    struct OwnedDialog<'a> {
        owner: HWND,
        title: &'a str,
        child: HWND,
        multiple: bool,
    }
    unsafe extern "system" fn find(hwnd: HWND, data: LPARAM) -> i32 {
        let found = &mut *(data as *mut OwnedDialog<'_>);
        if GetWindow(hwnd, GW_OWNER) == found.owner && IsWindowVisible(hwnd) != 0 {
            let mut class = [0u16; 8];
            let len = GetClassNameW(hwnd, class.as_mut_ptr(), class.len() as i32);
            if len == 6
                && class[..6].iter().copied().eq("#32770".encode_utf16())
                && get(hwnd) == found.title
            {
                if !found.child.is_null() {
                    found.multiple = true;
                    return 0;
                }
                found.child = hwnd;
            }
        }
        1
    }
    let mut found = OwnedDialog {
        owner,
        title,
        child: null_mut(),
        multiple: false,
    };
    if EnumThreadWindows(
        GetCurrentThreadId(),
        Some(find),
        (&mut found as *mut OwnedDialog<'_>) as LPARAM,
    ) == 0
        || found.child.is_null()
        || found.multiple
    {
        return None;
    }
    Some(found.child)
}

pub(super) unsafe fn post_owned_fixture_cancel(child: HWND) -> bool {
    let cancel = GetDlgItem(child, IDCANCEL);
    (!cancel.is_null()
        && GetParent(cancel) == child
        && PostMessageW(child, WM_COMMAND, IDCANCEL as usize, cancel as isize) != 0)
        || PostMessageW(child, WM_CLOSE, 0, 0) != 0
}

unsafe extern "system" fn observe_enabled_conflict(owner: HWND, msg: u32, timer: usize, now: u32) {
    if windows_sys::Win32::UI::Input::KeyboardAndMouse::IsWindowEnabled(owner) != 0 {
        return;
    }
    let Some(child) = unique_owned_fixture_dialog(owner, ENABLED_CONFLICT_TITLE) else {
        return;
    };
    let expired = FIXTURE_DIALOG.with(|slot| {
        slot.borrow().as_ref().is_some_and(|state| {
            state.title == ENABLED_CONFLICT_TITLE && Instant::now() >= state.until
        })
    });
    if !expired {
        // Reuse the existing exact body, foreground/default-Cancel and change
        // receipt. The timer remains armed even after IDOK was queued.
        observe_fixture_dialog(owner, msg, timer, now);
        return;
    }
    let posted = post_owned_fixture_cancel(child);
    if !ENABLED_CONFLICT_WATCHDOG_FIRED.with(|fired| fired.replace(true)) {
        App::record_smoke(format_args!(
            "plugin enabled conflict: stage=modal_watchdog_cancel posted={posted}"
        ));
    }
}

impl App {
    pub(super) fn exercise_enabled_state_conflict(&mut self, root: &Path) -> Option<bool> {
        if !self.test
            || std::env::var_os("QINGDOCK_CI_CAPTURE").is_none()
            || std::env::var("GITHUB_ACTIONS").as_deref() != Ok("true")
            || std::env::var("RUNNER_ENVIRONMENT").as_deref() != Ok("github-hosted")
        {
            return Some(true);
        }
        const ID: &str = "example.url-inspect";
        const BASE: &str = r#"{"qingdock.shortcuts":false}"#;
        const LATE: &str = r#"{"qingdock.shortcuts": true}"#;
        if self.config.parent() != Some(root)
            || self.registry.enabled(ID)
            || !self.registry.packages.iter().any(|package| {
                package.id == ID && package.root.as_ref() == Some(&root.join("plugins/url-inspect"))
            })
        {
            return None;
        }
        let state = root.join("plugins-enabled.json");
        std::fs::write(&state, BASE).ok()?;
        self.refresh_registry();
        if self.registry.enabled(plugins::SHORTCUTS) || BASE.len() != LATE.len() {
            return None;
        }
        self.switch(View::Home);
        self.reveal();
        self.graphical_settings().ok()?;
        let wake = MSG {
            hwnd: self.h,
            message: WM_NULL,
            ..unsafe { std::mem::zeroed() }
        };
        if !self
            .settings_panel
            .as_ref()?
            .select_appearance_category_fixture()
        {
            return None;
        }
        self.dispatch_native_message(&wake);
        let saved = self.settings.result_layout;
        let draft = if saved == ResultLayout::List {
            ResultLayout::Grouped
        } else {
            ResultLayout::List
        };
        let panel = self.settings_panel.as_ref()?;
        let parked = panel.hwnd();
        panel.stage_plugin_navigation_fixture(draft)?;
        if !panel.open_plugins_fixture() {
            return None;
        }
        self.dispatch_native_message(&wake);
        let row = self
            .items
            .iter()
            .position(|(_, action)| matches!(action, Action::PluginToggle(id) if id == ID))?;
        self.select_row(row);
        self.refresh_plugin_details();

        let click = |app: &mut App, choice, change| -> Option<bool> {
            let button = app.buttons[0];
            if app.view != View::Plugins
                || app.selected_row() != row as isize
                || unsafe { GetForegroundWindow() } != app.h
                || unsafe { IsWindowVisible(button) } == 0
                || FIXTURE_DIALOG.with(|slot| slot.borrow().is_some())
            {
                return None;
            }
            FIXTURE_DIALOG.with(|slot| {
                *slot.borrow_mut() = Some(FixtureDialog {
                    title: ENABLED_CONFLICT_TITLE,
                    choice,
                    until: Instant::now() + Duration::from_secs(2),
                    scope: Some(ENABLED_CONFLICT_SCOPE),
                    change,
                    observed: false,
                })
            });
            ENABLED_CONFLICT_WATCHDOG_FIRED.with(|fired| fired.set(false));
            let armed = unsafe {
                SetTimer(
                    app.h,
                    ENABLED_CONFLICT_SMOKE_TIMER,
                    20,
                    Some(observe_enabled_conflict),
                )
            } != 0;
            if armed {
                send(button, BM_CLICK, 0, 0);
                app.dispatch_native_message(&wake);
            }
            unsafe {
                KillTimer(app.h, ENABLED_CONFLICT_SMOKE_TIMER);
            }
            let forced = ENABLED_CONFLICT_WATCHDOG_FIRED.with(|fired| fired.replace(false));
            let observed = FIXTURE_DIALOG
                .with(|slot| slot.borrow_mut().take().is_some_and(|state| state.observed));
            (armed && !forced).then_some(observed)
        };
        let jobs = self.next;
        let untouched = |app: &App| {
            app.view == View::Plugins
                && app.selected_row() == row as isize
                && !app.registry.enabled(ID)
                && !app.registry.enabled(plugins::SHORTCUTS)
                && app.settings.result_layout == saved
                && app.next == jobs
                && app.busy.is_none()
        };
        let observed = click(
            self,
            IDOK,
            FixtureChange::Manifest(state.clone(), LATE.into()),
        )?;
        let same_size = observed
            && get(self.status).contains("插件启停配置已在外部修改")
            && std::fs::read(&state).is_ok_and(|raw| raw == LATE.as_bytes())
            && Registry::enabled_on_disk(root, plugins::SHORTCUTS, false).ok() == Some(true)
            && untouched(self);

        std::fs::write(&state, [0xff]).ok()?;
        let unexpected_modal = click(self, IDCANCEL, FixtureChange::None)?;
        let invalid_kept = !unexpected_modal
            && get(self.status).contains("插件启停配置必须是 UTF-8")
            && std::fs::read(&state).is_ok_and(|raw| raw == [0xff])
            && untouched(self);
        let no_temp = std::fs::read_dir(root).is_ok_and(|entries| {
            entries.into_iter().all(|entry| {
                entry.is_ok_and(|entry| {
                    !entry
                        .file_name()
                        .to_string_lossy()
                        .starts_with("plugins-enabled.json.")
                })
            })
        });
        send(self.nav[0], BM_CLICK, 0, 0);
        self.dispatch_native_message(&wake);
        let draft_kept = self.view == View::Settings
            && self.settings.result_layout == saved
            && self.settings_panel.as_ref().is_some_and(|panel| {
                panel.hwnd() == parked && panel.plugin_navigation_draft(draft)
            });
        Self::record_smoke(format_args!(
            "plugin enabled conflict: exact_modal={observed} same_size_unrelated_edit_kept={same_size} invalid_preflight_kept={invalid_kept} no_stage_left={no_temp} parked_native_draft_kept={draft_kept}"
        ));
        Some(same_size && invalid_kept && no_temp && draft_kept)
    }

    fn lifecycle_catalog_row(&mut self) -> Option<()> {
        if self.view != View::Plugins || unsafe { GetForegroundWindow() } != self.h {
            return None;
        }
        let row = self
            .items
            .iter()
            .position(|(_, action)| matches!(action, Action::PluginToggle(id) if id == FIXTURE))?;
        self.select_row(row);
        self.refresh_plugin_details();
        (self.selected_row() == row as isize).then_some(())
    }

    fn lifecycle_catalog_click(&mut self, button: HWND) -> bool {
        if self.view != View::Plugins
            || unsafe { GetForegroundWindow() } != self.h
            || unsafe {
                IsWindowVisible(button) == 0
                    || windows_sys::Win32::UI::Input::KeyboardAndMouse::IsWindowEnabled(button) == 0
            }
        {
            return false;
        }
        send(button, BM_CLICK, 0, 0);
        self.dispatch_native_message(&MSG {
            hwnd: self.h,
            message: WM_NULL,
            ..unsafe { std::mem::zeroed() }
        });
        !self.quit && self.view == View::Plugins
    }

    fn lifecycle_catalog_enable(&mut self) -> Option<bool> {
        const SCOPE: &str = concat!("启用「Scope fixture」？\n\n",
            "启用后会显示它的动作；只有你执行并确认时才会启动程序。外部插件没有系统沙箱，只启用信任的来源。");
        self.lifecycle_catalog_row()?;
        if self.registry.enabled(FIXTURE) || FIXTURE_DIALOG.with(|slot| slot.borrow().is_some()) {
            return None;
        }
        FIXTURE_DIALOG.with(|slot| {
            *slot.borrow_mut() = Some(FixtureDialog {
                title: ENABLED_CONFLICT_TITLE,
                choice: IDOK,
                until: Instant::now() + Duration::from_secs(2),
                scope: Some(SCOPE),
                change: FixtureChange::None,
                observed: false,
            })
        });
        ENABLED_CONFLICT_WATCHDOG_FIRED.with(|fired| fired.set(false));
        let armed = unsafe {
            SetTimer(
                self.h,
                ENABLED_CONFLICT_SMOKE_TIMER,
                20,
                Some(observe_enabled_conflict),
            )
        } != 0;
        let clicked = armed && self.lifecycle_catalog_click(self.buttons[0]);
        unsafe {
            KillTimer(self.h, ENABLED_CONFLICT_SMOKE_TIMER);
        }
        let forced = ENABLED_CONFLICT_WATCHDOG_FIRED.with(|fired| fired.replace(false));
        let observed = FIXTURE_DIALOG
            .with(|slot| slot.borrow_mut().take().is_some_and(|state| state.observed));
        Some(clicked && observed && !forced && self.registry.enabled(FIXTURE))
    }

    fn lifecycle_receivable(&self, input: &HostInput) -> (bool, bool) {
        let has = |hits: Vec<plugins::Match>| {
            hits.iter()
                .any(|hit| hit.plugin == FIXTURE && hit.id == "fixture.host-contract/echo-scope")
        };
        (
            has(self.registry.query_input(Surface::Launcher, input, false)),
            has(self.registry.query_pick(input, &[])),
        )
    }

    pub(super) fn exercise_home_external(&mut self) -> bool {
        if !self.test
            || std::env::var_os("QINGDOCK_CI_CAPTURE").is_none()
            || std::env::var("GITHUB_ACTIONS").as_deref() != Ok("true")
            || std::env::var("RUNNER_ENVIRONMENT").as_deref() != Ok("github-hosted")
        {
            return true;
        }
        struct Profile(Option<PathBuf>);
        impl Drop for Profile {
            fn drop(&mut self) {
                if let Some(path) = self.0.take() {
                    let _ = std::fs::remove_dir_all(path);
                }
            }
        }
        let root = std::env::temp_dir().join(format!("qingdock-h3-host-{}", std::process::id()));
        if self.plugin_import_job.is_some()
            || self.plugin_import_open
            || self.plugin_import_fixture.is_some()
            || self.plugin_import_pending.is_some()
            || self.plugin_import_test_gate.is_some()
            || std::fs::create_dir(&root).is_err()
        {
            return false;
        }
        let folder = root.join("plugins").join(FIXTURE);
        let incoming = root.join("incoming").join(FIXTURE);
        let mut cleanup = Profile(Some(root.clone()));
        let config = std::mem::replace(&mut self.config, root.join("config.json"));
        let exe = std::mem::replace(&mut self.exe, root.clone());
        let registry = std::mem::take(&mut self.registry);
        let history = std::mem::take(&mut self.app_history);
        let output = self.process_output.take();
        let return_to_settings = std::mem::replace(&mut self.plugins_return_to_settings, false);
        let import_bench = self.plugin_import_last_bench.take();
        let approved = (|| -> Option<bool> {
            std::fs::create_dir_all(&incoming).ok()?;
            std::fs::copy(
                exe.join("examples/panel-input-probe.exe"),
                incoming.join("probe.exe"),
            )
            .ok()?;
            const MANIFEST: &str = r#"{"ApiVersion":1,"Id":"fixture.host-contract","Name":"Scope fixture","Version":"1",
                "Actions":[{"Id":"echo-scope","Title":"Echo scope","Surfaces":["Launcher","Selection"],
                "Match":[{"Kind":"Keyword","Value":"scope"},{"Kind":"NoInput"}],
                "Run":{"Kind":"Process","Path":"probe.exe","Args":["--v1-text"]}},
                {"Id":"files","Title":"File scope fixture","Surfaces":["Launcher"],
                "Match":[{"Kind":"Files"}],"Run":{"Kind":"Process","Path":"probe.exe"}},
                {"Id":"image","Title":"Image scope fixture","Surfaces":["Launcher"],
                "Match":[{"Kind":"Image"}],"Run":{"Kind":"Process","Path":"probe.exe"}}]}"#;
            let manifest = folder.join("plugin.json");
            std::fs::write(incoming.join("plugin.json"), MANIFEST).ok()?;
            let state = root.join("plugins-enabled.json");
            let report = folder.join("received.json");
            let input = HostInput::text("scope  只用于测试 🦊  ").ok()?;
            let jobs = self.next;
            self.refresh_registry();
            self.switch(View::Plugins);
            self.reveal();
            let absent = !folder.exists()
                && !state.exists()
                && !report.exists()
                && !self.registry.packages.iter().any(|p| p.id == FIXTURE)
                && self.lifecycle_receivable(&input) == (false, false);
            if !absent {
                return None;
            }

            self.plugin_import_fixture = Some(Some(incoming.clone()));
            let clicked = self.lifecycle_catalog_click(self.plugin_import_button);
            let imported = clicked
                && self.plugin_import_fixture.is_none()
                && self.wait_plugin_import_done(4000);
            let default_off = imported
                && self.view == View::Plugins
                && get(self.status).contains("已导入插件「Scope fixture」")
                && std::fs::read(&manifest).is_ok_and(|bytes| bytes == MANIFEST.as_bytes())
                && folder.join("probe.exe").is_file()
                && !root.join(plugin_import::STAGING_DIR_NAME).exists()
                && self.registry.packages.iter().any(|package| {
                    package.id == FIXTURE
                        && package.root.as_ref() == Some(&folder)
                        && !package.enabled
                })
                && Registry::enabled_on_disk(&root, FIXTURE, false).ok() == Some(false)
                && !state.exists()
                && !report.exists()
                && !incoming.join("received.json").exists()
                && self.lifecycle_receivable(&input) == (false, false)
                && self.next == jobs
                && self.busy.is_none();
            Self::record_smoke(format_args!(
                "H3 generic lifecycle: absent_before_import={absent} import_callback={clicked} import_settled={imported} exact_installed_default_off={default_off}"
            ));
            if !default_off {
                return None;
            }

            let enabled = self.lifecycle_catalog_enable()?
                && self.lifecycle_receivable(&input) == (true, true)
                && Registry::enabled_on_disk(&root, FIXTURE, false).ok() == Some(true)
                && self.next == jobs
                && self.busy.is_none()
                && !report.exists();
            Self::record_smoke(format_args!(
                "H3 generic lifecycle: native_enable_scope_and_no_child={enabled}"
            ));
            if !enabled {
                return None;
            }
            let trigger = |app: &mut App, query: &str, choice, change| -> Option<bool> {
                app.switch(View::Home);
                app.reveal();
                set(app.search, query);
                let wake = MSG {
                    hwnd: app.h,
                    message: WM_NULL,
                    ..unsafe { std::mem::zeroed() }
                };
                app.dispatch_native_message(&wake);
                let row = app.items.iter().position(|(_, item)| {
                    matches!(item,
                    Action::Registered(hit) if hit.id == "fixture.host-contract/echo-scope")
                })?;
                app.select_row(row);
                let owner = app.results.hwnd();
                unsafe {
                    SetFocus(owner);
                }
                if unsafe { GetFocus() } != owner {
                    return None;
                }
                FIXTURE_DIALOG.with(|slot| {
                    *slot.borrow_mut() = Some(FixtureDialog {
                        title: FIXTURE,
                        choice,
                        until: Instant::now() + Duration::from_secs(2),
                        scope: None,
                        change,
                        observed: false,
                    })
                });
                let timer =
                    unsafe { SetTimer(app.h, SMOKE_TIMER, 20, Some(observe_fixture_dialog)) };
                let settled = if timer != 0 {
                    app.dispatch_native_message(&MSG {
                        hwnd: owner,
                        message: WM_KEYDOWN,
                        wParam: usize::from(VK_RETURN),
                        lParam: 1,
                        ..wake
                    });
                    app.pump_paste_test(2400, |s| {
                        s.external_action.worker.is_none()
                            && s.external_action.pending.is_none()
                            && s.busy.is_none()
                    })
                } else {
                    false
                };
                unsafe {
                    KillTimer(app.h, SMOKE_TIMER);
                }
                let observed = FIXTURE_DIALOG
                    .with(|slot| slot.borrow_mut().take().is_some_and(|state| state.observed));
                if !settled {
                    app.cancel_external_action();
                }
                Some(settled && observed)
            };
            const QUERY: &str = ">scope  只用于测试 🦊  ";
            let cancel = trigger(self, QUERY, IDCANCEL, FixtureChange::None)?
                && self.next == jobs
                && !report.exists();
            let original_edit = self.search;
            let raw_changed = trigger(
                self,
                QUERY,
                IDOK,
                FixtureChange::Query(original_edit, ">scope     只用于测试 🦊"),
            )? && self.next == jobs
                && !report.exists();
            let changed = trigger(
                self,
                QUERY,
                IDOK,
                FixtureChange::Manifest(
                    manifest.clone(),
                    MANIFEST.replace(r#""Version":"1""#, r#""Version":"2""#),
                ),
            )? && self.next == jobs
                && !report.exists();
            std::fs::write(&manifest, MANIFEST).ok()?;
            let text_dialog = trigger(self, QUERY, IDOK, FixtureChange::None)?;
            let text_jobs = self.next.saturating_sub(jobs);
            let text = text_dialog && text_jobs == 1;
            let no_input_dialog = trigger(self, ">", IDOK, FixtureChange::None)?;
            let total_jobs = self.next.saturating_sub(jobs);
            let no_input = no_input_dialog && total_jobs == 2;
            let pick = self.exercise_pick_external_same_action(jobs.saturating_add(2))?;
            let objects = self.exercise_home_external_objects(jobs.saturating_add(3))?;
            let report_exists = report.is_file();
            let log = std::fs::read_to_string(&report).ok().unwrap_or_default();
            Self::record_smoke(format_args!(
                "H2 fixture receipts: text_dialog={text_dialog} none_dialog={no_input_dialog} text_jobs={text_jobs} total_jobs={total_jobs} report={report_exists} packets={}",
                log.lines().count()));
            let received = log
                .lines()
                .map(serde_json::from_str::<serde_json::Value>)
                .collect::<Result<Vec<_>, _>>()
                .ok()?;
            let exact = received
                == [
                    serde_json::json!({"ApiVersion":1,"Action":"echo-scope","Surface":"Launcher","Text":"只用于测试 🦊"}),
                    serde_json::json!({"ApiVersion":1,"Action":"echo-scope","Surface":"Launcher","Text":""}),
                    serde_json::json!({"ApiVersion":1,"Action":"echo-scope","Surface":"Selection","Text":"只用于测试 🦊"}),
                    serde_json::json!({"ApiVersion":1,"Action":"files","Surface":"Launcher","Text":"",
                    "Input":{"Kind":"FileList","Paths":HOME_FIXTURE_PATHS}}),
                    serde_json::json!({"ApiVersion":1,"Action":"image","Surface":"Launcher","Text":"",
                    "Input":{"Kind":"Image","Width":37,"Height":23,"Format":"Png"}}),
                ];
            Self::record_smoke(format_args!(
                "H2 generic v1: home_cancel_no_spawn={cancel} raw_edit_same_match_no_spawn={raw_changed} manifest_change_no_spawn={changed} home_text={text} home_no_input={no_input} pick={pick} home_objects={objects} exact_five_packets={exact}"
            ));
            if !(cancel && raw_changed && changed && text && no_input && pick && objects && exact) {
                return Some(false);
            }

            let old_hit = self
                .registry
                .query_pick(&input, &[])
                .into_iter()
                .find(|hit| {
                    hit.plugin == FIXTURE && hit.id == "fixture.host-contract/echo-scope"
                })?;
            if !Registry::external_match_is_current(&old_hit, &input, &[], &root).ok()? {
                return None;
            }
            let completed_jobs = self.next;
            self.switch(View::Plugins);
            self.reveal();
            self.lifecycle_catalog_row()?;
            let visibility = self.plugin_visibility_buttons[0];
            let home_hidden = self.lifecycle_catalog_click(visibility)
                && self.lifecycle_receivable(&input) == (false, true)
                && Registry::visibility_on_disk(&root, FIXTURE, Surface::Launcher).ok()
                    == Some(false)
                && Registry::enabled_on_disk(&root, FIXTURE, false).ok() == Some(true);
            let restored = self.lifecycle_catalog_click(visibility)
                && self.lifecycle_receivable(&input) == (true, true)
                && Registry::visibility_on_disk(&root, FIXTURE, Surface::Launcher).ok()
                    == Some(true);
            self.lifecycle_catalog_row()?;
            let before_disable = self.catalog_revision;
            let disabled = self.lifecycle_catalog_click(self.buttons[0])
                && !self.registry.enabled(FIXTURE)
                && Registry::enabled_on_disk(&root, FIXTURE, false).ok() == Some(false)
                && self.lifecycle_receivable(&input) == (false, false)
                && self.catalog_revision != before_disable
                && Registry::external_match_is_current(&old_hit, &input, &[], &root).ok()
                    == Some(false);
            let no_extra = self.next == completed_jobs
                && self.busy.is_none()
                && self.external_action_idle_fixture()
                && std::fs::read(&report).is_ok_and(|bytes| bytes == log.as_bytes())
                && !incoming.join("received.json").exists();
            Self::record_smoke(format_args!(
                "H3 generic lifecycle: native_home_hidden={home_hidden} both_restored={restored} native_disable_rejects_old_hit={disabled} no_extra_child_or_packet={no_extra}"
            ));
            Some(home_hidden && restored && disabled && no_extra)
        })();
        let import_retired = if let Some(job) = self.plugin_import_job.as_ref() {
            job.cancel.store(true, Ordering::Release);
            self.wait_plugin_import_done(1200)
        } else {
            true
        };
        if !import_retired {
            // A detached worker may still hold or create sandbox paths. Leave
            // this owned runner temp alone rather than racing its file I/O.
            cleanup.0 = None;
            Self::record_smoke(format_args!(
                "H3 generic lifecycle: import_cancel_not_settled sandbox_kept=true"
            ));
        }
        // Isolated fixture owns any leftover import; stale worker receipts
        // must not target a later real/synthetic profile's UI.
        self.plugin_import_job = None;
        self.plugin_import_pending = None;
        self.plugin_import_fixture = None;
        self.plugin_import_open = false;
        self.plugin_import_last_bench = import_bench;
        self.cancel_external_action();
        self.plugins_return_to_settings = return_to_settings;
        self.config = config;
        self.exe = exe;
        self.registry = registry;
        self.app_history = history;
        self.process_output = output;
        self.switch(View::Home);
        self.restore_launcher_draft();
        self.reveal();
        import_retired && approved.unwrap_or(false)
    }

    fn exercise_home_external_objects(&mut self, before: u64) -> Option<bool> {
        use crate::host_input::{ImageFormat, ImageMetadata};
        let paths = HostInput::files(HOME_FIXTURE_PATHS.map(PathBuf::from).into()).ok()?;
        let image = HostInput::image(ImageMetadata::new(37, 23, ImageFormat::Png).ok()?);
        // Assert literal text from two actual owned consent dialogs, independent
        // of the production projection. No backing files or pixels are created.
        const FILE_SCOPE: &str = concat!(
            "将把选中的全部 2 项路径传给插件（文件或文件夹）：\n",
            r"1. C:\QingDock-H2-fixture\第二个🦊.txt",
            "\n",
            r"2. C:\QingDock-H2-fixture\第一⟦U+0026⟧个.txt",
            "\n",
            "轻坞不会读取或传入文件内容；插件可自行访问当前用户有权访问的文件。\n",
            "程序以当前 Windows 用户权限运行。",
        );
        const IMAGE_SCOPE: &str = concat!(
            "只传入图片尺寸 37 × 23 和格式 Png；不传入像素、文件或路径。\n",
            "程序以当前 Windows 用户权限运行。",
        );
        let trigger = |app: &mut App,
                       object: &HostInput,
                       id: &str,
                       scope: &'static str,
                       choice,
                       change|
         -> bool {
            app.switch(View::Home);
            app.restore_launcher_draft();
            app.reveal();
            app.apply_launcher_object(object.clone(), None);
            let wake = MSG {
                hwnd: app.h,
                message: WM_NULL,
                ..unsafe { std::mem::zeroed() }
            };
            app.dispatch_native_message(&wake);
            let Some(row) = app.items.iter().position(|(_, item)| {
                matches!(item, Action::Registered(hit)
                if hit.id == id && is_home_external(hit))
            }) else {
                Self::record_smoke(format_args!(
                    "H2 Home object setup: kind={:?} stage=candidate_missing shown_kind={:?}",
                    object.kind(),
                    app.launcher_object.kind()
                ));
                return false;
            };
            app.select_row(row);
            let owner = app.results.hwnd();
            unsafe {
                SetFocus(owner);
            }
            if unsafe { GetFocus() } != owner {
                Self::record_smoke(format_args!(
                    "H2 Home object setup: kind={:?} stage=result_focus_missing owner_foreground={}",
                    object.kind(), unsafe { GetForegroundWindow() == app.h }
                ));
                return false;
            }
            FIXTURE_DIALOG.with(|slot| {
                *slot.borrow_mut() = Some(FixtureDialog {
                    title: FIXTURE,
                    choice,
                    until: Instant::now() + Duration::from_secs(2),
                    scope: Some(scope),
                    change,
                    observed: false,
                })
            });
            let timer = unsafe { SetTimer(app.h, SMOKE_TIMER, 20, Some(observe_fixture_dialog)) };
            let settled = if timer != 0 {
                app.dispatch_native_message(&MSG {
                    hwnd: owner,
                    message: WM_KEYDOWN,
                    wParam: usize::from(VK_RETURN),
                    lParam: 1,
                    ..wake
                });
                app.pump_paste_test(2400, |s| {
                    s.external_action.worker.is_none()
                        && s.external_action.pending.is_none()
                        && s.busy.is_none()
                })
            } else {
                false
            };
            unsafe {
                KillTimer(app.h, SMOKE_TIMER);
            }
            let reply = FIXTURE_DIALOG.with(|slot| slot.borrow_mut().take());
            if !settled {
                app.cancel_external_action();
            }
            let observed = reply.as_ref().is_some_and(|state| state.observed);
            let mut publication_proved = false;
            if let Some(FixtureChange::ReplaceHomeObject {
                input,
                queued_epoch,
            }) = reply.as_ref().map(|state| &state.change)
            {
                // Unlike native drop delivery, the timer directly enqueues into
                // App's private queue after this turn's drain. The job can
                // already be idle before that new input has been published.
                let queued = || {
                    EVENTS.with(|events| {
                        events
                            .borrow()
                            .iter()
                            .any(|ev| matches!(ev, Event::Dropped(_)))
                    })
                };
                let needed_wake = queued();
                if let Some(epoch) = queued_epoch.get() {
                    app.dispatch_native_message(&wake);
                    publication_proved = !queued()
                        && INPUT_EPOCH.with(InputEpoch::current) != epoch
                        && app.view == View::Home
                        && same_object_snapshot(input, &app.launcher_object);
                }
                Self::record_smoke(format_args!(
                    "H2 Home object replacement: queued_after_modal={needed_wake} publication_proved={publication_proved}"
                ));
            } else if reply.as_ref().is_some_and(|state| {
                !matches!(&state.change, FixtureChange::ReplaceHomeObject { .. })
            }) {
                publication_proved = true;
            }
            Self::record_smoke(format_args!(
                "H2 Home object native: kind={:?} settled={settled} exact_owned_scope={observed} publication_proved={publication_proved}",
                object.kind()
            ));
            settled && observed && publication_proved
        };
        let saved = self.app_history.json().ok()?;
        let cancelled = trigger(
            self,
            &paths,
            "fixture.host-contract/files",
            FILE_SCOPE,
            IDCANCEL,
            FixtureChange::None,
        ) && self.next == before
            && self.view == View::Home
            && same_object_snapshot(&paths, &self.launcher_object);
        let replaced = trigger(
            self,
            &image,
            "fixture.host-contract/image",
            IMAGE_SCOPE,
            IDOK,
            FixtureChange::ReplaceHomeObject {
                input: image.clone(),
                queued_epoch: Cell::new(None),
            },
        ) && self.next == before
            && self.view == View::Home
            && same_object_snapshot(&image, &self.launcher_object);
        let no_rejected_credit = self.app_history.json().ok()? == saved;
        let file_process = trigger(
            self,
            &paths,
            "fixture.host-contract/files",
            FILE_SCOPE,
            IDOK,
            FixtureChange::None,
        ) && self.next == before.saturating_add(1)
            && self.view == View::Log
            && self.log_process == Some(self.next);
        let file_hit = self
            .registry
            .query_input(Surface::Launcher, &paths, false)
            .into_iter()
            .find(|hit| hit.id == "fixture.host-contract/files")?;
        let (group, id) = launcher_history::file_process_key(&file_hit)?;
        let typed_credit = self.app_history.order().action((&group, &id)) == Some(0)
            && self.app_history.order().action((FIXTURE, &id)).is_none();
        let files_history = self.app_history.json().ok()?;
        let image_process = trigger(
            self,
            &image,
            "fixture.host-contract/image",
            IMAGE_SCOPE,
            IDOK,
            FixtureChange::None,
        ) && self.next == before.saturating_add(2)
            && self.view == View::Log
            && self.log_process == Some(self.next);
        Self::record_smoke(format_args!(
            "H2 Home object: cancel_no_spawn={cancelled} identical_replacement_new_epoch_no_spawn={replaced} file_process={file_process} image_process={image_process}"
        ));
        let image_unchanged = self.app_history.json().ok()? == files_history;
        Self::record_smoke(format_args!("H2 Home file Process history: rejected_unchanged={no_rejected_credit} typed_success={typed_credit} image_unchanged={image_unchanged}"));
        Some(
            cancelled
                && replaced
                && file_process
                && image_process
                && no_rejected_credit
                && typed_credit
                && image_unchanged,
        )
    }

    pub(super) fn external_action_idle_fixture(&self) -> bool {
        self.external_action.worker.is_none()
            && self.external_action.pending.is_none()
            && self.external_action.ready.is_none()
    }

    #[cfg(test)]
    pub(super) fn external_pick_window_pending_fixture(&self) -> bool {
        self.view == View::Pick
            && self
                .external_action
                .pending
                .as_ref()
                .is_some_and(|pending| {
                    matches!(pending.phase, Phase::Checking) && is_pick_window(&pending.claim.hit)
                })
    }

    // Fixture only: mutate owned disk evidence from inside the visible
    // default-Cancel modal, never from the product dispatch path.
    pub(super) fn exercise_owned_pick_file_click(
        &mut self,
        case: &str,
        source: HWND,
        point: (i32, i32),
        tick: u32,
        choice: i32,
        invalidate: bool,
        mutation: Option<(PathBuf, String)>,
    ) -> bool {
        if !self.test || !self.external_action_idle_fixture() || self.busy.is_some() {
            return false;
        }
        let change = if invalidate {
            FixtureChange::PickInvalidate
        } else if let Some((path, raw)) = mutation {
            FixtureChange::Manifest(path, raw)
        } else {
            FixtureChange::None
        };
        FIXTURE_DIALOG.with(|slot| {
            *slot.borrow_mut() = Some(FixtureDialog {
                title: "example.panel-paste",
                choice,
                until: Instant::now() + Duration::from_secs(2),
                scope: Some(FILE_SCOPE_SMOKE_TEXT),
                change,
                observed: false,
            })
        });
        PICK_FILE_SMOKE_WATCHDOG_FIRED.with(|fired| fired.set(false));
        let timer = unsafe { SetTimer(self.h, SMOKE_TIMER, 20, Some(observe_fixture_dialog)) };
        let watchdog = unsafe {
            SetTimer(
                self.h,
                PICK_FILE_SMOKE_WATCHDOG,
                20,
                Some(cancel_overdue_pick_file_dialog),
            )
        };
        let armed = timer != 0 && watchdog != 0;
        Self::record_smoke(format_args!(
            "selection file Process native: case={case} stage=armed both_timers={armed}"
        ));
        let (down, queued, settled) = if armed {
            self.send_pick_mouse_fixture(WM_LBUTTONDOWN, point, tick);
            let down = self.pick_click.is_pressed()
                && self.external_action_idle_fixture()
                && unsafe { GetForegroundWindow() } == source;
            self.send_pick_mouse_fixture(WM_LBUTTONUP, point, tick.wrapping_add(10));
            let queued = matches!(self.external_action.pending.as_ref(), Some(Pending { claim, .. })
                if claim.hit.input_kind == InputKind::FileList
                    && matches!(&claim.source, Source::Pick { passive: true, .. }))
                && unsafe { GetForegroundWindow() } == source;
            Self::record_smoke(format_args!(
                "selection file Process native: case={case} stage=pump down={down} queued={queued}"
            ));
            let settled = self.pump_paste_test(2400, |app| {
                app.external_action_idle_fixture() && app.busy.is_none()
            });
            (down, queued, settled)
        } else {
            (false, false, false)
        };
        if !settled {
            self.cancel_external_action();
        }
        unsafe {
            KillTimer(self.h, SMOKE_TIMER);
            KillTimer(self.h, PICK_FILE_SMOKE_WATCHDOG);
        }
        let observed = FIXTURE_DIALOG
            .with(|slot| slot.borrow_mut().take().is_some_and(|state| state.observed))
            && !PICK_FILE_SMOKE_WATCHDOG_FIRED.with(|fired| fired.replace(false));
        Self::record_smoke(format_args!(
            "selection file Process native: case={case} down={down} queued={queued} settled={settled} exact_owned_scope_and_default_cancel={observed}"
        ));
        down && queued && settled && observed
    }

    // Exact same installed generic action as Home. The frozen data is
    // synthetic, but the source focus, row hit, dialog and child stdin are real.
    fn exercise_pick_external_same_action(&mut self, before: u64) -> Option<bool> {
        struct FixtureWindow(HWND);
        impl Drop for FixtureWindow {
            fn drop(&mut self) {
                if !self.0.is_null() {
                    unsafe {
                        DestroyWindow(self.0);
                    }
                }
            }
        }
        let wake = |app: &mut App| {
            app.dispatch_native_message(&MSG {
                hwnd: app.h,
                message: WM_NULL,
                ..unsafe { std::mem::zeroed() }
            })
        };
        let make = |title: &str, x| {
            FixtureWindow(unsafe {
                CreateWindowExW(
                    WS_EX_TOOLWINDOW,
                    wide("Static").as_ptr(),
                    wide(title).as_ptr(),
                    WS_OVERLAPPEDWINDOW,
                    x,
                    40,
                    240,
                    130,
                    null_mut(),
                    null_mut(),
                    GetModuleHandleW(null()),
                    null(),
                )
            })
        };
        let source = make("Generic Pick v1 source", 40);
        let third = make("Generic Pick v1 unrelated window", 300);
        if source.0.is_null() || third.0.is_null() {
            return None;
        }
        let edit = unsafe {
            ctl(
                source.0,
                "Edit",
                "",
                ES_AUTOHSCROLL as u32 | WS_VISIBLE,
                0,
                101,
            )
        };
        let second = unsafe {
            ctl(
                source.0,
                "Edit",
                "",
                ES_AUTOHSCROLL as u32 | WS_VISIBLE,
                0,
                102,
            )
        };
        if edit.is_null() || second.is_null() {
            return None;
        }
        unsafe {
            MoveWindow(edit, 6, 8, 140, 26, 1);
            MoveWindow(second, 6, 38, 140, 26, 1);
            ShowWindow(source.0, SW_SHOW);
            ShowWindow(third.0, SW_SHOW);
        }
        let origin = PickOrigin::read(source.0)?;
        let summon = |app: &mut App| -> Option<(i32, i32)> {
            app.dismiss();
            unsafe {
                SetForegroundWindow(source.0);
                SetFocus(edit);
            }
            if unsafe { GetForegroundWindow() } != source.0
                || !capture_focus_matches(source.0, edit as usize)
            {
                return None;
            }
            app.finish_capture_with_focus(
                Ok(Some("scope  只用于测试 🦊  ".into())),
                HostInput::None,
                Some((520, 180)),
                Vec::new(),
                Some((origin, true)),
                Some(edit as usize),
            );
            wake(app);
            let row = app.items.iter().position(|(_, item)| {
                matches!(item, Action::Registered(hit)
                if hit.id == "fixture.host-contract/echo-scope" && is_pick_process_text(hit))
            })?;
            if app.pick_origin != Some(origin)
                || !app.pick_is_passive()
                || !app.pick_action_is_current()
                || unsafe { GetForegroundWindow() } != source.0
            {
                return None;
            }
            let bounds = app.row_bounds(row)?;
            Some((bounds.left + 12, (bounds.top + bounds.bottom) / 2))
        };
        let settled = |app: &mut App| {
            app.pump_paste_test(2400, |s| {
                s.external_action.worker.is_none()
                    && s.external_action.pending.is_none()
                    && s.busy.is_none()
            })
        };
        let mut tick = 60000u32;
        let press = |app: &mut App, point, t| {
            app.send_pick_mouse_fixture(WM_LBUTTONDOWN, point, t);
            app.external_action.worker.is_none()
                && app.external_action.pending.is_none()
                && app.pick_click.is_pressed()
                && unsafe { GetForegroundWindow() } == source.0
        };
        let release = |app: &mut App, point, t: u32| {
            app.send_pick_mouse_fixture(WM_LBUTTONUP, point, t.wrapping_add(9));
            matches!(
                app.external_action.pending.as_ref(),
                Some(Pending {
                    claim: Claim {
                        source: Source::Pick { passive: true, .. },
                        ..
                    },
                    ..
                })
            ) && unsafe { GetForegroundWindow() } == source.0
        };
        let point = summon(self)?;
        let press_only = press(self, point, tick);
        let scheduled = release(self, point, tick);
        // Same root but not the child that owned the frozen snapshot. Revoke
        // before the worker reply can enter the confirmation handler.
        unsafe {
            SetFocus(second);
        }
        let source_changed = unsafe { GetForegroundWindow() } == source.0
            && capture_focus_matches(source.0, second as usize)
            && settled(self)
            && self.next == before;
        tick = tick.wrapping_add(unsafe { GetDoubleClickTime() }.saturating_add(20));
        let trigger = |app: &mut App, point, tick, choice, change| {
            FIXTURE_DIALOG.with(|slot| {
                *slot.borrow_mut() = Some(FixtureDialog {
                    title: FIXTURE,
                    choice,
                    until: Instant::now() + Duration::from_secs(2),
                    scope: None,
                    change,
                    observed: false,
                })
            });
            let timer = unsafe { SetTimer(app.h, SMOKE_TIMER, 20, Some(observe_fixture_dialog)) };
            let (down, queued, completed) = if timer != 0 {
                let down = press(app, point, tick);
                let queued = release(app, point, tick);
                let completed = settled(app);
                (down, queued, completed)
            } else {
                (false, false, false)
            };
            unsafe {
                KillTimer(app.h, SMOKE_TIMER);
            }
            let observed = FIXTURE_DIALOG
                .with(|slot| slot.borrow_mut().take().is_some_and(|state| state.observed));
            if !completed {
                app.cancel_external_action();
            }
            Self::record_smoke(format_args!("H2 Pick native: down={down} queued={queued} settled={completed} owned_reply={observed}"));
            down && queued && completed && observed
        };
        let point = summon(self)?;
        let cancelled = trigger(self, point, tick, IDCANCEL, FixtureChange::None)
            && self.next == before
            && self.view == View::Pick
            && !self.pick_is_passive();
        self.dismiss_and_return();
        // Existing active Pick escape behavior returns to the exact origin.
        let returned = unsafe { GetForegroundWindow() == source.0 && IsWindowVisible(self.h) == 0 };
        tick = tick.wrapping_add(unsafe { GetDoubleClickTime() }.saturating_add(20));
        let point = summon(self)?;
        let lost = trigger(
            self,
            point,
            tick,
            IDOK,
            FixtureChange::PickFocusLoss(third.0),
        ) && self.next == before;
        tick = tick.wrapping_add(unsafe { GetDoubleClickTime() }.saturating_add(20));
        let point = summon(self)?;
        let launched = trigger(self, point, tick, IDOK, FixtureChange::None)
            && self.next == before.saturating_add(1)
            && self.view == View::Log
            && self.log_process == Some(self.next)
            && self
                .process_output
                .as_ref()
                .is_some_and(|output| output.id == self.next);
        Self::record_smoke(format_args!(
            "H2 Pick text: press_only={press_only} scheduled_passive={scheduled} same_root_child_changed_no_spawn={source_changed} cancel_no_spawn={cancelled} escape_return={returned} modal_focus_loss_no_spawn={lost} launched={launched}"
        ));
        Some(press_only && scheduled && source_changed && cancelled && returned && lost && launched)
    }
}
