//! Hosted Windows-only acceptance for a separately built public v1 package.
//! This module is absent from the regular executable. No global input,
//! clipboard reads, ordinary profile, credentials or network are involved.
use super::*;
use std::{
    fs,
    io::Write,
    os::windows::ffi::OsStrExt,
    process::Command,
    time::{Duration, Instant},
};

const ID: &str = "example.external-v1-ci";
const ACTION: &str = "example.external-v1-ci/open-window";
const WINDOW_TITLE: &str = "QingDock External v1 Fixture Window";
const ENABLE_TITLE: &str = "启用外部插件";
const ENABLE_SCOPE: &str = concat!("启用「External v1 acceptance fixture」？\n\n",
    "启用后会显示它的动作；只有你执行并确认时才会启动程序。外部插件没有系统沙箱，只启用信任的来源。");
const WINDOW_SCOPE: &str =
    "只使用插件清单中写好的参数，不会收到搜索词或选区。\n程序以当前 Windows 用户权限运行。";
const QUERY: &str = ">qdfixturewindow synthetic host text";
const WINDOW_EXE: &str = "fixture-window.exe";
const OPT_IN: &str = "window-attempts.enabled";
const ATTEMPTS: &str = "window-attempts.log";
const MARKER: &[u8] = b"attempt\n";
const TIMER: usize = 942;

struct Scratch(PathBuf);
impl Drop for Scratch {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.0);
    }
}

#[derive(Clone, Copy, Debug)]
enum DialogBlocker {
    OwnerEnabled,
    NotForeground,
    WrongScope,
    NotDefaultCancel,
    InvalidButton,
    FixtureEditFailed,
    PostFailed,
}

struct Reply {
    title: &'static str,
    suffix: &'static str,
    answer: i32,
    deadline: Instant,
    clicked: bool,
    failed: bool,
    seen: bool,
    last_dialog: HWND,
    last_blocker: Option<DialogBlocker>,
    deadline_hit: bool,
    fixture_manifest: Option<PathBuf>,
}

thread_local! {
    static REPLY: RefCell<Option<Reply>> = const { RefCell::new(None) };
}

unsafe extern "system" fn click_owned_dialog(owner: HWND, _: u32, _: usize, _: u32) {
    REPLY.with(|slot| {
        let mut slot = slot.borrow_mut();
        let Some(reply) = slot.as_mut() else {
            return;
        };
        let Some(dialog) = external_home::unique_owned_fixture_dialog(owner, reply.title) else {
            return;
        };
        reply.seen = true;
        if !reply.clicked {
            reply.last_dialog = dialog;
        }
        if reply.failed || Instant::now() >= reply.deadline {
            if !reply.failed {
                reply.deadline_hit = true;
            }
            reply.failed = true;
            external_home::post_owned_fixture_cancel(dialog);
            return;
        }
        if reply.clicked {
            return;
        }
        if windows_sys::Win32::UI::Input::KeyboardAndMouse::IsWindowEnabled(owner) != 0 {
            reply.last_blocker = Some(DialogBlocker::OwnerEnabled);
            return;
        }
        if GetForegroundWindow() != dialog {
            reply.last_blocker = Some(DialogBlocker::NotForeground);
            return;
        }
        if !owned_dialog_scope_smoke(dialog, reply.suffix) {
            reply.last_blocker = Some(DialogBlocker::WrongScope);
            return;
        }
        let default = send(dialog, DM_GETDEFID, 0, 0) as u32;
        if default >> 16 != DC_HASDEFID || default & 0xffff != IDCANCEL as u32 {
            reply.last_blocker = Some(DialogBlocker::NotDefaultCancel);
            return;
        }
        let button = GetDlgItem(dialog, reply.answer);
        if !button.is_null()
            && GetParent(button) == dialog
            && IsWindowVisible(button) != 0
            && windows_sys::Win32::UI::Input::KeyboardAndMouse::IsWindowEnabled(button) != 0
        {
            // A harmless trailing newline preserves the projected Match
            // but must invalidate the previous on-disk evidence.
            if let Some(path) = reply.fixture_manifest.take() {
                if fs::OpenOptions::new()
                    .append(true)
                    .open(path)
                    .and_then(|mut file| file.write_all(b"\n"))
                    .is_err()
                {
                    reply.last_blocker = Some(DialogBlocker::FixtureEditFailed);
                    reply.failed = true;
                    external_home::post_owned_fixture_cancel(dialog);
                    return;
                }
            }
            // The real native button sends its own BN_CLICKED. Do not close
            // the dialog by returning a synthetic IDOK to the application.
            reply.clicked = PostMessageW(button, BM_CLICK, 0, 0) != 0;
            if !reply.clicked {
                reply.last_blocker = Some(DialogBlocker::PostFailed);
            }
        } else {
            reply.last_blocker = Some(DialogBlocker::InvalidButton);
        }
    });
}

struct DialogDriver(HWND);
impl DialogDriver {
    fn arm(app: &App, title: &'static str, suffix: &'static str, answer: i32) -> Option<Self> {
        assert!(
            REPLY.with(|slot| slot.borrow().is_none()),
            "fixture reply already armed"
        );
        REPLY.with(|slot| {
            *slot.borrow_mut() = Some(Reply {
                title,
                suffix,
                answer,
                deadline: Instant::now() + Duration::from_secs(2),
                clicked: false,
                failed: false,
                seen: false,
                last_dialog: null_mut(),
                last_blocker: None,
                deadline_hit: false,
                fixture_manifest: None,
            })
        });
        let driver = Self(app.h);
        (unsafe { SetTimer(app.h, TIMER, 20, Some(click_owned_dialog)) } != 0).then_some(driver)
    }

    fn arm_manifest_edit(app: &App, manifest: PathBuf) -> Option<Self> {
        let driver = Self::arm(app, ID, WINDOW_SCOPE, IDOK)?;
        REPLY.with(|slot| {
            slot.borrow_mut().as_mut().unwrap().fixture_manifest = Some(manifest);
        });
        Some(driver)
    }

    fn seen(&self) -> bool {
        REPLY.with(|slot| slot.borrow().as_ref().is_some_and(|reply| reply.seen))
    }

    fn clicked(&self) -> bool {
        REPLY.with(|slot| {
            slot.borrow()
                .as_ref()
                .is_some_and(|reply| reply.clicked && !reply.failed)
        })
    }

    fn record_noinput_process(
        &self,
        app: &App,
        jobs: u64,
        queued: bool,
        settled: bool,
        expected_output: bool,
    ) {
        let (
            modal_seen,
            last_blocker,
            deadline_hit,
            button_posted,
            dialog_dismissed,
            driver_failed,
        ) = REPLY.with(|slot| {
            slot.borrow()
                .as_ref()
                .map_or((false, None, false, false, false, false), |reply| {
                    (
                        reply.seen,
                        reply.last_blocker,
                        reply.deadline_hit,
                        reply.clicked,
                        // Only report on the observed dialog (the posted-to one if a post succeeded).
                        !reply.last_dialog.is_null()
                            && unsafe { IsWindowVisible(reply.last_dialog) == 0 },
                        reply.failed,
                    )
                })
        });
        let external_idle = app.external_action_idle_fixture();
        let app_busy = app.busy.is_some();
        let host_process_busy = app
            .busy
            .as_ref()
            .is_some_and(|job| job.kind == Job::Script(ProcessLane::Host));
        let job_delta = app.next.saturating_sub(jobs);
        let view = app.view;
        eprintln!(
            "external v1 Pick NoInput Process receipt: queued={queued} pump_attempted={queued} settled={settled} \
             modal_seen={modal_seen} last_blocker={last_blocker:?} deadline_hit={deadline_hit} \
             button_posted={button_posted} seen_dialog_dismissed={dialog_dismissed} driver_failed={driver_failed} \
             external_idle={external_idle} app_busy={app_busy} host_process_busy={host_process_busy} \
             job_delta={job_delta} view={view:?} expected_output={expected_output}"
        );
    }
}

impl Drop for DialogDriver {
    fn drop(&mut self) {
        unsafe {
            KillTimer(self.0, TIMER);
        }
        REPLY.with(|slot| {
            slot.borrow_mut().take();
        });
    }
}

fn wake(app: &mut App) {
    app.dispatch_native_message(&MSG {
        hwnd: app.h,
        message: WM_NULL,
        ..unsafe { std::mem::zeroed() }
    });
}

fn click_host_button(app: &mut App, button: HWND) -> bool {
    if unsafe {
        GetForegroundWindow() != app.h
            || IsWindowVisible(button) == 0
            || windows_sys::Win32::UI::Input::KeyboardAndMouse::IsWindowEnabled(button) == 0
    } {
        return false;
    }
    send(button, BM_CLICK, 0, 0);
    wake(app);
    !app.quit
}

fn attested_window(expected: &[u16]) -> Option<(HWND, u32)> {
    unsafe {
        let hwnd = FindWindowW(null(), wide(WINDOW_TITLE).as_ptr());
        if hwnd.is_null()
            || IsWindowVisible(hwnd) == 0
            || GetWindow(hwnd, GW_OWNER) != null_mut()
            || GetAncestor(hwnd, GA_ROOT) != hwnd
        {
            return None;
        }
        let mut pid = 0;
        (GetWindowThreadProcessId(hwnd, &mut pid) != 0
            && pid != 0
            && pid != std::process::id()
            && is_same_executable(pid, expected))
        .then_some((hwnd, pid))
    }
}

struct OwnedWindow {
    image: Vec<u16>,
    observed: Option<(HWND, u32)>,
}

impl OwnedWindow {
    fn close(&self) -> bool {
        let Some(expected) = self.observed else {
            return false;
        };
        attested_window(&self.image) == Some(expected)
            && unsafe { PostMessageW(expected.0, WM_CLOSE, 0, 0) != 0 }
    }
}

impl Drop for OwnedWindow {
    fn drop(&mut self) {
        // Close only the exact fixture image under this fresh scratch
        // profile and that image's own verified window. Never kill by name.
        if self.observed.is_none() {
            self.observed = attested_window(&self.image);
        }
        let _ = self.close();
    }
}

fn setup_home_result(app: &mut App) -> bool {
    app.switch(View::Home);
    app.reveal();
    set(app.search, QUERY);
    wake(app);
    // Window matches use text to qualify the row but intentionally project
    // an empty payload. Prove the native search still held the synthetic text.
    if get(app.search) != QUERY {
        return false;
    }
    let Some(row) = app.items.iter().position(|(_, action)| {
        matches!(
            action, Action::Registered(hit) if hit.id == ACTION
                && hit.surface == Surface::Launcher && hit.input_kind == InputKind::Text
                && hit.input.is_empty()
                && matches!(hit.run, Run::ExternalWindow { .. })
        )
    }) else {
        return false;
    };
    app.select_row(row);
    let results = app.results.hwnd();
    unsafe {
        SetFocus(results);
    }
    app.selected_row() == row as isize
        && unsafe { GetFocus() == results && GetForegroundWindow() == app.h }
}

fn trigger(app: &mut App, answer: i32, done: impl FnMut(&App) -> bool) -> bool {
    if !setup_home_result(app) {
        return false;
    }
    let Some(dialog) = DialogDriver::arm(app, ID, WINDOW_SCOPE, answer) else {
        return false;
    };
    app.dispatch_native_message(&MSG {
        hwnd: app.results.hwnd(),
        message: WM_KEYDOWN,
        wParam: usize::from(VK_RETURN),
        lParam: 1,
        ..unsafe { std::mem::zeroed() }
    });
    app.pump_paste_test(3500, done) && dialog.clicked()
}

fn create_test_host() -> Option<App> {
    unsafe {
        SetProcessDpiAwarenessContext(DPI_AWARENESS_CONTEXT_PER_MONITOR_AWARE_V2);
        let instance = GetModuleHandleW(null());
        let icon = LoadIconW(null_mut(), IDI_APPLICATION);
        let class = wide("QingDockExternalV1AcceptanceHost");
        let wc = WNDCLASSW {
            lpfnWndProc: Some(wnd),
            hInstance: instance,
            hIcon: icon,
            hCursor: LoadCursorW(null_mut(), IDC_ARROW),
            hbrBackground: GetSysColorBrush(COLOR_WINDOW),
            lpszClassName: class.as_ptr(),
            ..std::mem::zeroed()
        };
        if RegisterClassW(&wc) == 0 {
            return None;
        }
        let h = CreateWindowExW(
            WS_EX_TOOLWINDOW,
            class.as_ptr(),
            wide("轻坞").as_ptr(),
            WS_OVERLAPPEDWINDOW | WS_CLIPCHILDREN,
            CW_USEDEFAULT,
            CW_USEDEFAULT,
            680,
            480,
            null_mut(),
            null_mut(),
            instance,
            null(),
        );
        if h.is_null() {
            return None;
        }
        let app = App::new(h, true, icon);
        if app.is_none() {
            DestroyWindow(h);
        }
        app
    }
}

// The Edit controls and their focus are native and owned by this fixture.
// Only delivery of the known selection is synthetic; this is not a UIA,
// physical mouse, Tabbit or Explorer selection-capture test.
struct PickSource {
    root: HWND,
    selected: HWND,
    other: HWND,
}

impl PickSource {
    fn open() -> Option<Self> {
        let root = unsafe {
            CreateWindowExW(
                WS_EX_TOOLWINDOW,
                wide("Static").as_ptr(),
                wide("QingDock external Window selection fixture").as_ptr(),
                WS_OVERLAPPEDWINDOW,
                42,
                44,
                240,
                130,
                null_mut(),
                null_mut(),
                GetModuleHandleW(null()),
                null(),
            )
        };
        if root.is_null() {
            return None;
        }
        let source = Self {
            root,
            selected: unsafe { ctl(root, "Edit", "", ES_AUTOHSCROLL as u32 | WS_VISIBLE, 0, 101) },
            other: unsafe { ctl(root, "Edit", "", ES_AUTOHSCROLL as u32 | WS_VISIBLE, 0, 102) },
        };
        if source.selected.is_null() || source.other.is_null() {
            return None;
        }
        unsafe {
            MoveWindow(source.selected, 6, 8, 185, 26, 1);
            MoveWindow(source.other, 6, 38, 185, 26, 1);
            ShowWindow(root, SW_SHOW);
        }
        set(source.selected, PICK_TEXT);
        Some(source)
    }

    fn focus(&self, child: HWND) -> bool {
        unsafe {
            SetForegroundWindow(self.root);
            SetFocus(child);
        }
        (unsafe { GetForegroundWindow() == self.root })
            && capture_focus_matches(self.root, child as usize)
    }
}

impl Drop for PickSource {
    fn drop(&mut self) {
        unsafe {
            DestroyWindow(self.root);
        }
    }
}

const PICK_TEXT: &str = "qdfixturewindow selected";

fn summon_pick(app: &mut App, source: &PickSource, passive: bool) -> Option<(usize, (i32, i32))> {
    app.dismiss();
    if !source.focus(source.selected) || get(source.selected) != PICK_TEXT {
        return None;
    }
    send(source.selected, EM_SETSEL, 0, -1);
    let origin = PickOrigin::read(source.root)?;
    app.finish_capture_with_focus(
        Ok(Some(PICK_TEXT.into())),
        HostInput::None,
        Some((520, 180)),
        Vec::new(),
        Some((origin, passive)),
        Some(source.selected as usize),
    );
    wake(app);
    let index = app.items.iter().position(|(_, item)| {
        matches!(item,
        Action::Registered(hit) if hit.id == ACTION && hit.surface == Surface::Selection
            && hit.input_kind == InputKind::Text && hit.input.is_empty()
            && matches!(hit.run, Run::ExternalWindow { .. }))
    })?;
    if app.view != View::Pick
        || app.pick_is_passive() != passive
        || app.pick_origin != Some(origin)
        || app.pick_source_focus != Some(source.selected as usize)
        || app.pick_selection_text() != PICK_TEXT
        || !app.pick_action_is_current()
        || unsafe { GetForegroundWindow() != if passive { source.root } else { app.h } }
    {
        return None;
    }
    if !passive {
        app.select_row(index);
        let results = app.active_results();
        unsafe {
            SetFocus(results);
        }
        if unsafe { GetFocus() != results } || app.selected_row() != index as isize {
            return None;
        }
    }
    let rect = app.row_bounds(index)?;
    Some((index, (rect.left + 12, (rect.top + rect.bottom) / 2)))
}

fn pick_enter(app: &mut App) {
    app.dispatch_native_message(&MSG {
        hwnd: app.active_results(),
        message: WM_KEYDOWN,
        wParam: usize::from(VK_RETURN),
        lParam: 1,
        ..unsafe { std::mem::zeroed() }
    });
}

fn pick_click(app: &mut App, source: &PickSource, point: (i32, i32), tick: u32) -> bool {
    app.send_pick_mouse_fixture(WM_LBUTTONDOWN, point, tick);
    let down = app.pick_click.is_pressed()
        && app.external_action_idle_fixture()
        && unsafe { GetForegroundWindow() == source.root };
    app.send_pick_mouse_fixture(WM_LBUTTONUP, point, tick.wrapping_add(9));
    down && app.external_pick_window_pending_fixture()
        && unsafe { GetForegroundWindow() == source.root }
}

fn wait_pick_idle(app: &mut App) -> bool {
    app.pump_paste_test(3500, |app| {
        app.external_action_idle_fixture() && app.busy.is_none()
    })
}

fn assert_attempts(path: &Path, count: usize) {
    assert!(
        fs::read(path).is_ok_and(|actual| actual == MARKER.repeat(count)),
        "unexpected independent Window attempt count"
    );
}

fn verify_fixture_child(app: &mut App, child: &mut OwnedWindow, attempts: &Path, count: usize) {
    assert!(
        app.pump_paste_test(2500, |_| {
            child.observed = attested_window(&child.image);
            child.observed.is_some()
        }),
        "action did not open the fixture-owned independent Window"
    );
    assert!(
        unsafe { IsWindowVisible(app.h) == 0 },
        "host did not dismiss after opening Window"
    );
    app.pump_paste_test(180, |_| false);
    assert_attempts(attempts, count);
    let (hwnd, pid) = child.observed.expect("fixture Window owned identity");
    let process = unsafe { OpenProcess(0x0010_0000, 0, pid) }; // SYNCHRONIZE only
    assert!(!process.is_null(), "fixture Window process wait handle");
    let closed = attested_window(&child.image) == Some((hwnd, pid))
        && child.close()
        && unsafe { windows_sys::Win32::System::Threading::WaitForSingleObject(process, 2500) }
            == windows_sys::Win32::Foundation::WAIT_OBJECT_0;
    unsafe {
        CloseHandle(process);
    }
    assert!(
        closed && attested_window(&child.image).is_none(),
        "fixture Window did not close"
    );
    child.observed = None;
}

fn exercise_pick_window(
    app: &mut App,
    child: &mut OwnedWindow,
    attempts: &Path,
    original_jobs: u64,
) {
    child.observed = None; // Home's window already exited; keep only its append-only proof.
    let source = PickSource::open().expect("owned native Pick source");
    let no_launch = |app: &App| {
        assert_attempts(attempts, 1);
        assert!(
            attested_window(&child.image).is_none()
                && app.next == original_jobs
                && app.busy.is_none(),
            "unapproved Pick Window started a child or a Process job"
        );
    };
    let mut tick = 60000u32;
    let next_tick = || unsafe { GetDoubleClickTime() }.saturating_add(20);

    // After one complete passive gesture, change the original child before
    // any worker reply is drained. A watchdog can close only our modal if
    // it unexpectedly appears; that must make this assertion fail.
    let (_, point) = summon_pick(app, &source, true).expect("passive Pick stale setup");
    let stale = DialogDriver::arm(app, ID, WINDOW_SCOPE, IDCANCEL).expect("stale watchdog");
    assert!(
        pick_click(app, &source, point, tick) && source.focus(source.other),
        "stale Pick was not queued before the source child changed"
    );
    assert!(
        wait_pick_idle(app) && !stale.seen(),
        "stale Pick reached consent"
    );
    no_launch(app);
    drop(stale);
    tick = tick.wrapping_add(next_tick());

    summon_pick(app, &source, false).expect("active Pick cancel setup");
    let cancel = DialogDriver::arm(app, ID, WINDOW_SCOPE, IDCANCEL).expect("Pick Cancel responder");
    pick_enter(app);
    assert!(
        app.external_pick_window_pending_fixture()
            && wait_pick_idle(app)
            && cancel.clicked()
            && app.view == View::Pick
            && unsafe { IsWindowVisible(app.h) != 0 },
        "active Pick did not reach the owned default-Cancel dialog"
    );
    no_launch(app);
    drop(cancel);

    summon_pick(app, &source, false).expect("active Pick confirm setup");
    let confirm = DialogDriver::arm(app, ID, WINDOW_SCOPE, IDOK).expect("Pick OK responder");
    pick_enter(app);
    assert!(
        app.external_pick_window_pending_fixture() && wait_pick_idle(app) && confirm.clicked(),
        "active Pick Enter did not confirm through the owned dialog"
    );
    drop(confirm);
    verify_fixture_child(app, child, attempts, 2);
    assert_eq!(
        app.next, original_jobs,
        "active Pick Window allocated a Process job"
    );

    let (_, point) = summon_pick(app, &source, true).expect("passive Pick confirm setup");
    let confirm =
        DialogDriver::arm(app, ID, WINDOW_SCOPE, IDOK).expect("passive Pick OK responder");
    assert!(
        pick_click(app, &source, point, tick) && wait_pick_idle(app) && confirm.clicked(),
        "first passive Pick click did not confirm through the owned dialog"
    );
    drop(confirm);
    verify_fixture_child(app, child, attempts, 3);
    assert!(
        app.next == original_jobs && app.busy.is_none(),
        "passive Pick Window allocated a Process job"
    );
    eprintln!("external v1 Pick Text Window: frozen_text=true same_root_stale_zero=true active_default_cancel_zero=true active_enter_one=true passive_first_click_one=true fixed_argv=true independent_hwnd=true dismissal=true closed=true");
}

// V1 Window advertises a Files match, not a capability to read file
// contents. The fixture supplies the complete synthetic Shell batch to
// the host matcher; the Window still receives only its fixed argv.
fn summon_pick_files(
    app: &mut App,
    source: &PickSource,
    files: &HostInput,
    kinds: &[ShellItemKind],
) -> Option<(i32, i32)> {
    app.dismiss();
    if !source.focus(source.selected) {
        return None;
    }
    let origin = PickOrigin::read(source.root)?;
    app.finish_capture_with_focus(
        Ok(None),
        files.clone(),
        Some((520, 180)),
        kinds.to_vec(),
        Some((origin, true)),
        Some(source.selected as usize),
    );
    wake(app);
    let index = app.items.iter().position(|(_, item)| {
        matches!(item,
        Action::Registered(hit) if hit.id == ACTION && hit.surface == Surface::Selection
            && hit.input_kind == InputKind::FileList && hit.input.is_empty()
            && matches!(hit.run, Run::ExternalWindow { .. }))
    })?;
    let expected = files.as_files()?;
    let shown = app.pick_selection_object().as_files()?;
    if app.view != View::Pick
        || !app.pick_is_passive()
        || app.pick_origin != Some(origin)
        || app.pick_source_focus != Some(source.selected as usize)
        || !app.pick_selection_text().is_empty()
        || app.pick_selection_item_kinds() != kinds
        || shown.len() != expected.len()
        || !shown
            .iter()
            .zip(expected)
            .all(|(a, b)| a.as_os_str() == b.as_os_str())
        || !app.pick_action_is_current()
        || unsafe { GetForegroundWindow() != source.root }
    {
        return None;
    }
    let bounds = app.row_bounds(index)?;
    Some((bounds.left + 12, (bounds.top + bounds.bottom) / 2))
}

fn exercise_pick_file_window(
    app: &mut App,
    child: &mut OwnedWindow,
    attempts: &Path,
    profile: &Path,
    original_jobs: u64,
) {
    let folder = profile.join("owned picked.folder");
    let file = profile.join("owned picked Ω.txt");
    const ORIGINAL: &[u8] = b"fixture-owned private bytes; not a Window input";
    fs::create_dir(&folder).expect("new fixture file-selection folder");
    fs::write(&file, ORIGINAL).expect("new fixture file-selection file");
    let files = HostInput::files(vec![folder.clone(), file.clone()]).expect("ordered mixed batch");
    let reversed = HostInput::files(vec![file.clone(), folder.clone()]).expect("reordered batch");
    let kinds = [ShellItemKind::Folder, ShellItemKind::File];
    let source = PickSource::open().expect("owned native mixed-batch source");
    let refute_child = |app: &App| {
        assert_attempts(attempts, 3);
        assert!(
            attested_window(&child.image).is_none()
                && app.next == original_jobs
                && app.busy.is_none(),
            "unapproved mixed-batch Window started a child or a Process job"
        );
    };
    let next_tick = unsafe { GetDoubleClickTime() }.saturating_add(20);
    let mut tick = 75000u32;

    let point = summon_pick_files(app, &source, &files, &kinds).expect("mixed-batch cancel setup");
    let cancel =
        DialogDriver::arm(app, ID, WINDOW_SCOPE, IDCANCEL).expect("mixed-batch Cancel responder");
    assert!(
        pick_click(app, &source, point, tick)
            && wait_pick_idle(app)
            && cancel.clicked()
            && app.view == View::Pick
            && unsafe { IsWindowVisible(app.h) != 0 },
        "mixed-batch Window did not present its owned default-Cancel dialog"
    );
    refute_child(app);
    drop(cancel);
    tick = tick.wrapping_add(next_tick);

    let point = summon_pick_files(app, &source, &files, &kinds).expect("mixed-batch stale setup");
    let stale =
        DialogDriver::arm(app, ID, WINDOW_SCOPE, IDCANCEL).expect("mixed-batch stale watchdog");
    assert!(
        pick_click(app, &source, point, tick),
        "mixed-batch receipt did not queue"
    );
    // Deliberate fixture corruption: change only order, not session, row,
    // Shell kinds, source focus, or button. Never allow a stale proof to launch.
    let mut selection = app.pick_selection_model().clone();
    selection.object = reversed;
    app.replace_pick_selection_model(selection);
    assert!(
        wait_pick_idle(app) && !stale.seen(),
        "reordered mixed batch reached consent"
    );
    refute_child(app);
    drop(stale);
    tick = tick.wrapping_add(next_tick);

    let point =
        summon_pick_files(app, &source, &files, &kinds).expect("mixed-batch confirmation setup");
    let confirm = DialogDriver::arm(app, ID, WINDOW_SCOPE, IDOK).expect("mixed-batch OK responder");
    assert!(
        pick_click(app, &source, point, tick) && wait_pick_idle(app) && confirm.clicked(),
        "mixed-batch first click did not confirm through the owned native dialog"
    );
    drop(confirm);
    verify_fixture_child(app, child, attempts, 4);
    assert!(
        app.next == original_jobs
            && app.busy.is_none()
            && fs::read(&file).is_ok_and(|bytes| bytes == ORIGINAL)
            && folder.is_dir(),
        "mixed-batch Window entered Process or changed the fixture selection"
    );
    eprintln!("external v1 Pick Files Window: mixed_batch=true order_and_kinds_frozen=true default_cancel_zero=true reordered_zero=true passive_first_click_one=true fixed_argv=true independent_hwnd=true dismissal=true closed=true");
}

// Substitute only the captured object; exercise the real native result
// control, owned confirmation, asynchronous proof and independent child.
fn select_home_object_window(app: &mut App, object: &HostInput) -> Option<HWND> {
    app.switch(View::Home);
    app.restore_launcher_draft();
    app.reveal();
    app.set_launcher_object(object.clone());
    wake(app);
    let row = app.items.iter().position(|(_, action)| {
        matches!(action,
        Action::Registered(hit) if hit.id == ACTION && hit.surface == Surface::Launcher
            && hit.input_kind == object.kind() && hit.input.is_empty()
            && matches!(hit.run, Run::ExternalWindow { .. }))
    })?;
    app.select_row(row);
    let results = app.results.hwnd();
    unsafe {
        SetFocus(results);
    }
    (app.selected_row() == row as isize
        && app.launcher_object == *object
        && unsafe { GetForegroundWindow() == app.h && GetFocus() == results })
    .then_some(results)
}

fn start_home_object_window(app: &mut App, results: HWND) {
    app.dispatch_native_message(&MSG {
        hwnd: results,
        message: WM_KEYDOWN,
        wParam: usize::from(VK_RETURN),
        lParam: 1,
        ..unsafe { std::mem::zeroed() }
    });
    assert!(
        !app.external_action_idle_fixture(),
        "Home object Window did not queue the common receipt"
    );
}

fn exercise_home_object_window(
    app: &mut App,
    child: &mut OwnedWindow,
    attempts: &Path,
    installed: &Path,
    original_jobs: u64,
) {
    use crate::host_input::{ImageFormat, ImageMetadata};
    let a = installed.join("synthetic Ω.folder");
    let b = installed.join("synthetic 翻译.txt");
    let files = HostInput::files(vec![a.clone(), b.clone()]).expect("ordered synthetic paths");
    let reversed = HostInput::files(vec![b, a]).expect("reordered synthetic paths");
    let image = HostInput::image(ImageMetadata::new(19, 23, ImageFormat::Png).unwrap());
    let manifest = installed.join("plugin.json");
    let original = fs::read(&manifest).expect("fixture manifest");
    let history = app.app_history.json().expect("baseline history");
    let seq = host_clipboard::launcher_clipboard_sequence();
    let quiet = |app: &App| {
        assert_attempts(attempts, 4);
        assert!(
            app.next == original_jobs
                && app.busy.is_none()
                && attested_window(&child.image).is_none()
        );
    };

    let results = select_home_object_window(app, &files).expect("Home mixed file row");
    let cancel = DialogDriver::arm(app, ID, WINDOW_SCOPE, IDCANCEL).expect("owned object Cancel");
    start_home_object_window(app, results);
    assert!(
        wait_pick_idle(app)
            && cancel.clicked()
            && app.view == View::Home
            && unsafe { IsWindowVisible(app.h) != 0 },
        "Home object Cancel did not retain the launcher"
    );
    quiet(app);
    drop(cancel);

    let results = select_home_object_window(app, &files).expect("Home ordered file row");
    let stale =
        DialogDriver::arm(app, ID, WINDOW_SCOPE, IDCANCEL).expect("no-modal safety responder");
    start_home_object_window(app, results);
    // Invalidate only the snapshot; leave the existing row and epoch intact.
    app.launcher_object = reversed;
    assert!(
        wait_pick_idle(app) && !stale.seen(),
        "reordered Home object reached confirmation"
    );
    quiet(app);
    drop(stale);

    let results = select_home_object_window(app, &files).expect("Home file receipt recheck row");
    let revised = DialogDriver::arm_manifest_edit(app, manifest.clone())
        .expect("owned fixture manifest update");
    start_home_object_window(app, results);
    assert!(
        wait_pick_idle(app)
            && revised.clicked()
            && app.view == View::Home
            && unsafe { IsWindowVisible(app.h) != 0 },
        "changed manifest did not leave the Home window open"
    );
    assert!(get(app.status).contains("插件清单、启用状态或程序已改变。未启动。"));
    assert!(fs::read(&manifest).is_ok_and(|mut raw| raw.pop() == Some(b'\n') && raw == original));
    quiet(app);
    drop(revised);
    fs::write(&manifest, original).expect("restore fixture manifest");

    for (object, count) in [(&files, 5), (&image, 6)] {
        let results = select_home_object_window(app, object).expect("typed Home Window row");
        let confirm = DialogDriver::arm(app, ID, WINDOW_SCOPE, IDOK).expect("owned object OK");
        start_home_object_window(app, results);
        assert!(
            wait_pick_idle(app) && confirm.clicked(),
            "typed Home action did not confirm"
        );
        drop(confirm);
        verify_fixture_child(app, child, attempts, count);
    }
    app.restore_launcher_draft();
    assert!(
        app.next == original_jobs
            && app.busy.is_none()
            && app.app_history.json().ok().as_deref() == Some(history.as_str())
            && host_clipboard::launcher_clipboard_sequence() == seq,
        "typed Window action created a job or changed history/clipboard"
    );
    assert!(files.as_files().unwrap().iter().all(|path| !path.exists()));
    eprintln!("external v1 Home Object Window: static_args_only=true files_one=true image_one=true cancel_zero=true reordered_zero=true matching_manifest_change_zero=true no_job_history_clipboard=true");
}

// Scope the native test to an owned source. The fixture supplies the capture
// outcome; it does not assert that UIA classified an actual app as empty.
fn exercise_empty_pick_quick(app: &mut App, profile: &Path, original_jobs: u64) {
    let source = PickSource::open().expect("owned native empty Pick source");
    let config = ConfigRevision::read(&app.config).ok();
    let no_job = |app: &App| {
        app.next == original_jobs
            && app.busy.is_none()
            && app.quick_process_output.is_none()
            && ConfigRevision::read(&app.config).ok() == config
    };
    let is_quick_entry = |item: &Item| {
        matches!(&item.1, Action::Registered(hit)
        if hit.id == plugins::PICK_QUICK_WORKBENCH)
    };
    let summon = |app: &mut App,
                  result: Res<Option<String>>,
                  object: HostInput,
                  kinds: Vec<ShellItemKind>,
                  passive: bool| {
        app.dismiss();
        assert!(
            source.focus(source.selected),
            "empty Pick fixture must own source focus"
        );
        let origin = PickOrigin::read(source.root).expect("owned empty Pick origin");
        app.finish_capture_with_focus(
            result,
            object,
            Some((520, 180)),
            kinds,
            Some((origin, passive)),
            Some(source.selected as usize),
        );
        wake(app);
        assert!(
            app.view == View::Pick
                && app.pick_origin == Some(origin)
                && app.pick_is_passive() == passive,
            "empty Pick fixture did not present"
        );
    };

    app.switch(View::Home);
    app.reveal();
    set(app.search, "");
    wake(app);
    assert!(
        !app.items.iter().any(is_quick_entry) && app.quick_settings.is_none(),
        "empty-Pick Quick entry leaked into Home"
    );
    summon(
        app,
        Err("fixture capture unavailable".into()),
        HostInput::None,
        vec![],
        true,
    );
    assert!(
        app.pick_selection_error().is_some() && !app.items.iter().any(is_quick_entry),
        "unconfirmed empty capture offered Quick Commands"
    );
    summon(
        app,
        Ok(Some(PICK_TEXT.into())),
        HostInput::None,
        vec![],
        true,
    );
    assert!(
        !app.pick_selection_text().is_empty() && !app.items.iter().any(is_quick_entry),
        "text capture offered the empty-Pick Quick entry"
    );
    let fake = HostInput::files(vec![profile.join("empty-pick-not-a-source.txt")])
        .expect("owned synthetic file descriptor");
    summon(app, Ok(None), fake, vec![ShellItemKind::File], true);
    assert!(
        app.pick_selection_object().as_files().is_some()
            && !app.items.iter().any(is_quick_entry)
            && app.quick_settings.is_none()
            && no_job(app),
        "file capture offered the empty-Pick Quick entry"
    );

    let row = |app: &App| -> usize {
        let rows = app
            .items
            .iter()
            .enumerate()
            .filter(|(_, item)| is_quick_entry(item))
            .collect::<Vec<_>>();
        assert_eq!(
            rows.len(),
            1,
            "confirmed-empty Pick must expose exactly one Quick entry"
        );
        let (index, (_, Action::Registered(hit))) = rows[0] else {
            unreachable!()
        };
        assert!(
            hit.surface == Surface::Selection
                && hit.plugin == plugins::SHORTCUTS
                && hit.input_kind == InputKind::None
                && hit.input.is_empty()
                && matches!(hit.run, Run::OpenQuickWorkbench),
            "wrong empty-Pick registration"
        );
        index
    };
    let workbench = |app: &App| -> Option<(HWND, HWND, HWND)> {
        let window = app.quick_settings.as_ref()?;
        let frame = window.frame.hwnd();
        if window.page != QuickPage::Run
            || !window.frame.is_visible()
            || !window.frame.is_foreground()
            || unsafe {
                GetAncestor(frame, GA_ROOT) != frame || !GetWindow(frame, GW_OWNER).is_null()
            }
        {
            return None;
        }
        let (query, _, run) = window.run.as_ref()?.controls.fixture_controls();
        (unsafe { GetFocus() == query && IsWindowVisible(app.h) == 0 })
            .then_some((frame, query, run))
    };

    summon(app, Ok(None), HostInput::None, vec![], true);
    let bounds = app.row_bounds(row(app)).expect("native Quick action row");
    let point = (bounds.left + 12, (bounds.top + bounds.bottom) / 2);
    let tick = 90000u32;
    app.send_pick_mouse_fixture(WM_LBUTTONDOWN, point, tick);
    assert!(
        app.pick_click.is_pressed()
            && unsafe { GetForegroundWindow() == source.root }
            && app.quick_settings.is_none()
            && no_job(app),
        "press alone opened a Quick window"
    );
    app.send_pick_mouse_fixture(WM_LBUTTONUP, point, tick.wrapping_add(9));
    assert!(
        app.pump_paste_test(1200, |app| workbench(app).is_some()),
        "first native click did not open the independent Quick Workbench"
    );
    let (frame, query, run) = workbench(app).expect("usable independent Workbench controls");
    assert!(
        get(query).is_empty()
            && unsafe {
                windows_sys::Win32::UI::Input::KeyboardAndMouse::IsWindowEnabled(run) == 0
            }
            && no_job(app),
        "opening Quick Workbench unexpectedly started or selected work"
    );

    let draft = "保留查询草稿 Ω";
    set(query, draft);
    wake(app);
    send(query, EM_SETSEL, 1, 4);
    assert!(
        get(query) == draft && edit_selection(query) == (1, 4),
        "could not create Workbench draft"
    );
    assert!(
        app.fixture_close_quick_settings().is_some(),
        "owned Workbench did not park"
    );

    summon(app, Ok(None), HostInput::None, vec![], false);
    let selected = row(app);
    app.select_row(selected);
    let results = app.active_results();
    unsafe {
        SetFocus(results);
    }
    assert!(
        unsafe { GetFocus() == results && GetForegroundWindow() == app.h }
            && app.selected_row() == selected as isize,
        "active Pick must own selected native row"
    );
    pick_enter(app);
    assert!(
        app.pump_paste_test(1200, |app| workbench(app) == Some((frame, query, run)))
            && get(query) == draft
            && edit_selection(query) == (1, 4)
            && no_job(app),
        "Pick Enter did not reuse the Workbench with its exact query draft"
    );
    assert!(
        app.fixture_close_quick_settings().is_some(),
        "owned Workbench cleanup failed"
    );
    eprintln!("empty Pick Quick Workbench: only_confirmed_empty=true no_home_duplicate=true first_click=true active_enter=true independent_run=true exact_query_draft=true no_job_or_config_change=true");
}

fn exercise_pick_no_input(
    app: &mut App,
    child: &mut OwnedWindow,
    attempts: &Path,
    installed: &Path,
) {
    const EMPTY_PROCESS: &str = "example.external-v1-ci/read-empty-process";
    const EMPTY_WINDOW: &str = "example.external-v1-ci/open-empty-window";
    const EMPTY_SCOPE: &str =
        "此次没有输入，不会收到搜索词或选区。\n程序以当前 Windows 用户权限运行。";
    let source = PickSource::open().expect("owned NoInput Pick source");
    let jobs = app.next;
    let history = app.app_history.json().expect("NoInput initial history");
    let clipboard = host_clipboard::launcher_clipboard_sequence();
    let baseline_attempts = fs::read(attempts).expect("NoInput initial Window attempts");
    let baseline_count = baseline_attempts.len() / MARKER.len();
    assert_attempts(attempts, baseline_count);
    let summon = |app: &mut App, outcome: Res<Option<String>>, proof, object, kinds| {
        app.dismiss();
        assert!(source.focus(source.selected), "owned NoInput source focus");
        send(source.selected, EM_SETSEL, 0, 0);
        let origin = PickOrigin::read(source.root).expect("owned NoInput origin");
        app.finish_capture_with_exact_source(
            outcome,
            object,
            Some((520, 180)),
            kinds,
            Some((origin, false)),
            None,
            None,
            proof,
        );
        wake(app);
    };
    let empty = |app: &mut App, proof| summon(app, Ok(None), proof, HostInput::None, Vec::new());
    let is = |item: &Item, id: &str| {
        matches!(&item.1, Action::Registered(hit)
        if hit.id == id && hit.surface == Surface::Selection && hit.input_kind == InputKind::None
            && hit.input.is_empty())
    };
    let select = |app: &mut App, id| {
        let index = app
            .items
            .iter()
            .position(|item| is(item, id))
            .expect("eligible NoInput row");
        app.select_row(index);
        let results = app.active_results();
        unsafe {
            SetFocus(results);
        }
        assert!(
            app.selected_row() == index as isize
                && unsafe { GetForegroundWindow() == app.h && GetFocus() == results }
        );
    };
    let assert_silent = |app: &App| {
        assert_attempts(attempts, baseline_count);
        assert!(
            attested_window(&child.image).is_none() && app.next == jobs && app.busy.is_none(),
            "unapproved NoInput started a Window or Process"
        );
    };

    summon(
        app,
        Err("owned synthetic unavailable selection".into()),
        false,
        HostInput::None,
        Vec::new(),
    );
    assert!(
        app.pick_selection_error().is_some()
            && app
                .items
                .iter()
                .all(|item| !is(item, EMPTY_PROCESS) && !is(item, EMPTY_WINDOW))
    );
    let partial =
        HostInput::files(vec![installed.join("synthetic incomplete member.txt")]).unwrap();
    summon(app, Ok(None), false, partial, Vec::new());
    assert!(app
        .items
        .iter()
        .all(|item| !is(item, EMPTY_PROCESS) && !is(item, EMPTY_WINDOW)));
    assert_silent(app);
    eprintln!("external v1 Pick NoInput: unavailable_and_incomplete_not_candidates=true");

    // A legacy empty view without proof keeps its built-in quick menu, not
    // an external row that would only refuse to open.
    empty(app, false);
    assert!(
        app.items
            .iter()
            .all(|item| !is(item, EMPTY_PROCESS) && !is(item, EMPTY_WINDOW))
            && app
                .items
                .iter()
                .any(|item| is(item, plugins::PICK_QUICK_WORKBENCH))
    );
    assert_silent(app);

    // Independently test launch defense-in-depth: lose proof without repaint,
    // so the already rendered row really is still selectable by native Enter.
    for (action, scope) in [(EMPTY_PROCESS, EMPTY_SCOPE), (EMPTY_WINDOW, WINDOW_SCOPE)] {
        empty(app, true);
        select(app, action);
        let mut selection = app.pick_selection_model().clone();
        selection.confirmed_empty = false;
        app.replace_pick_selection_model(selection);
        let watchdog =
            DialogDriver::arm(app, ID, scope, IDCANCEL).expect("ambiguous NoInput watchdog");
        pick_enter(app);
        assert!(
            app.external_action_idle_fixture()
                && !watchdog.seen()
                && get(app.status) == "当前输入、动作或插件已改变。未启动。",
            "unproven NoInput reached the owner gate"
        );
        assert_silent(app);
        drop(watchdog);
    }

    for (action, scope) in [(EMPTY_PROCESS, EMPTY_SCOPE), (EMPTY_WINDOW, WINDOW_SCOPE)] {
        empty(app, true);
        select(app, action);
        let cancel = DialogDriver::arm(app, ID, scope, IDCANCEL).expect("owned NoInput Cancel");
        pick_enter(app);
        assert!(
            !app.external_action_idle_fixture()
                && wait_pick_idle(app)
                && cancel.clicked()
                && app.view == View::Pick,
            "NoInput did not use owned Cancel"
        );
        assert_silent(app);
        drop(cancel);

        empty(app, true);
        select(app, action);
        let stale = DialogDriver::arm(app, ID, scope, IDCANCEL).expect("stale NoInput watchdog");
        pick_enter(app);
        assert!(
            !app.external_action_idle_fixture(),
            "NoInput did not queue the first proof"
        );
        // An identical fresh empty capture still invalidates the old session.
        let old_session = app.pick_session();
        empty(app, true);
        assert!(
            app.pick_session() != old_session && wait_pick_idle(app) && !stale.seen(),
            "old confirmed-empty session reached the modal"
        );
        assert_silent(app);
        drop(stale);

        empty(app, true);
        select(app, action);
        let manifest = installed.join("plugin.json");
        let original = fs::read(&manifest).expect("owned NoInput fixture manifest");
        let edited =
            DialogDriver::arm(app, ID, scope, IDOK).expect("NoInput second proof responder");
        REPLY.with(|slot| {
            slot.borrow_mut().as_mut().unwrap().fixture_manifest = Some(manifest.clone());
        });
        pick_enter(app);
        assert!(
            wait_pick_idle(app)
                && edited.clicked()
                && get(app.status).contains("插件清单、启用状态或程序已改变。未启动。"),
            "NoInput second proof accepted changed manifest"
        );
        assert_silent(app);
        drop(edited);
        fs::write(manifest, original).expect("restore owned NoInput manifest");
    }

    empty(app, true);
    select(app, EMPTY_WINDOW);
    let window = DialogDriver::arm(app, ID, WINDOW_SCOPE, IDOK).expect("owned empty Window OK");
    pick_enter(app);
    assert!(
        app.external_pick_window_pending_fixture() && wait_pick_idle(app) && window.clicked(),
        "confirmed empty Window did not go through the shared owner"
    );
    drop(window);
    verify_fixture_child(app, child, attempts, baseline_count + 1);
    assert_eq!(app.next, jobs);

    empty(app, true);
    select(app, EMPTY_PROCESS);
    let process = DialogDriver::arm(app, ID, EMPTY_SCOPE, IDOK).expect("owned empty Process OK");
    pick_enter(app);
    let queued = !app.external_action_idle_fixture();
    let settled = queued && wait_pick_idle(app);
    let owner_gate_passed = settled && process.clicked();
    let expected_output = app.current_process_output().is_some_and(|out| {
        out.text.contains("external-v1|Selection|confirmed-empty") && out.status == "完成。"
    });
    process.record_noinput_process(app, jobs, queued, settled, expected_output);
    assert!(
        owner_gate_passed,
        "confirmed empty Process did not go through the shared owner"
    );
    assert!(
        app.next == jobs + 1 && app.view == View::Log && app.busy.is_none() && expected_output,
        "NoInput Process did not receive exact empty v1 JSON once"
    );
    assert_attempts(attempts, baseline_count + 1);
    assert!(
        app.app_history.json().ok().as_deref() == Some(history.as_str())
            && host_clipboard::launcher_clipboard_sequence() == clipboard
    );
    eprintln!("external v1 Pick NoInput: unproven_hidden=true stale_row_zero=true both_cancel_zero=true both_stale_session_zero=true both_second_proof_change_zero=true process_empty_no_input_one=true window_fixed_argv_one=true no_history_clipboard_change=true");
}

#[test]
#[ignore = "requires the isolated github-hosted Windows desktop"]
fn opens_independent_v1_window() {
    assert_eq!(std::env::var("GITHUB_ACTIONS").as_deref(), Ok("true"));
    assert_eq!(
        std::env::var("RUNNER_ENVIRONMENT").as_deref(),
        Ok("github-hosted")
    );
    assert_eq!(
        std::env::var("QINGDOCK_CI_EXTERNAL_WINDOW").as_deref(),
        Ok("1")
    );
    let root = std::env::temp_dir().join(format!("qingdock-v1-window-ci-{}", std::process::id()));
    // Arm cleanup only after exclusive creation. A matching pre-existing
    // directory is not owned by this process.
    fs::create_dir(&root).expect("fresh scratch profile");
    let root = Scratch(root);
    let incoming = root.0.join("external-v1-authored");
    let installed = root.0.join("plugins/external-v1-authored");
    let attempts = installed.join(ATTEMPTS);
    let state = root.0.join("plugins-enabled.json");
    let builder = Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("../tools/fixtures/external-v1/Build-Fixture.ps1");
    let build = Command::new("powershell.exe")
        .args(["-NoLogo", "-NoProfile", "-NonInteractive", "-File"])
        .arg(builder)
        .arg("-Destination")
        .arg(&incoming)
        .status()
        .expect("offline fixture builder started");
    assert!(build.success(), "offline fixture builder failed");

    let mut app = create_test_host().expect("isolated native test host");
    app.config = root.0.join("config.json");
    app.exe = root.0.clone();
    app.refresh_registry();
    app.switch(View::Plugins);
    app.reveal();
    assert!(
        app.pump_paste_test(900, |app| unsafe { GetForegroundWindow() == app.h }),
        "plugin management did not become foreground"
    );
    assert!(
        !installed.exists() && !state.exists() && !app.registry.enabled(ID),
        "dirty profile"
    );
    let original_jobs = app.next;

    app.plugin_import_fixture = Some(Some(incoming.clone())); // owned folder-picker return only
    let import = app.plugin_import_button;
    assert!(
        click_host_button(&mut app, import)
            && app.plugin_import_fixture.is_none()
            && app.wait_plugin_import_done(4000),
        "native Import did not settle"
    );
    let matches_fixture = |hit: &plugins::Match| hit.id == ACTION;
    let input =
        HostInput::text("qdfixturewindow synthetic host text").expect("synthetic Home text");
    let pick_input = HostInput::text("qdfixturewindow selected").expect("synthetic Pick text");
    assert!(
        fs::read(installed.join("plugin.json")).is_ok_and(|v| fs::read(
            incoming.join("plugin.json")
        )
        .ok()
            == Some(v))
            && installed.join(WINDOW_EXE).is_file()
            && !root.0.join(plugin_import::STAGING_DIR_NAME).exists()
            && !state.exists()
            && !attempts.exists()
            && app
                .registry
                .packages
                .iter()
                .any(|p| p.id == ID && p.root.as_ref() == Some(&installed) && !p.enabled)
            && Registry::enabled_on_disk(&root.0, ID, false).ok() == Some(false)
            && !app
                .registry
                .query_input(Surface::Launcher, &input, false)
                .iter()
                .any(matches_fixture)
            && !app
                .registry
                .query_pick(&pick_input, &[])
                .iter()
                .any(matches_fixture)
            && app.next == original_jobs
            && app.busy.is_none(),
        "import did not remain inert/default off"
    );

    let path = fs::canonicalize(installed.join(WINDOW_EXE)).expect("installed fixture executable");
    let full: Vec<u16> = path.as_os_str().encode_wide().collect();
    let verbatim: Vec<u16> = r"\\?\".encode_utf16().collect();
    let mut child = OwnedWindow {
        image: full
            .strip_prefix(verbatim.as_slice())
            .unwrap_or(&full)
            .to_vec(),
        observed: None,
    };
    assert!(
        attested_window(&child.image).is_none(),
        "fixture window visible before activation"
    );
    fs::write(installed.join(OPT_IN), b"qingdock-ci-v1\n")
        .expect("opt in to constant launch counter");

    let row = app
        .items
        .iter()
        .position(|(_, action)| matches!(action, Action::PluginToggle(id) if id == ID))
        .expect("imported plugin row");
    app.select_row(row);
    app.refresh_plugin_details();
    let enable = DialogDriver::arm(&app, ENABLE_TITLE, ENABLE_SCOPE, IDOK)
        .expect("owned Enable modal driver");
    let button = app.buttons[0];
    assert!(
        click_host_button(&mut app, button)
            && enable.clicked()
            && Registry::enabled_on_disk(&root.0, ID, false).ok() == Some(true)
            && app.registry.enabled(ID)
            && app
                .registry
                .query_pick(&pick_input, &[])
                .iter()
                .any(matches_fixture)
            && !attempts.exists()
            && app.next == original_jobs
            && app.busy.is_none(),
        "native Enable was not inert"
    );
    drop(enable);

    assert!(
        trigger(&mut app, IDCANCEL, |app| app
            .home_feedback
            .borrow()
            .contains("已取消，未启动插件"))
            && unsafe { IsWindowVisible(app.h) != 0 },
        "default-Cancel modal did not return to Home"
    );
    app.pump_paste_test(180, |_| false);
    assert!(
        !attempts.exists()
            && attested_window(&child.image).is_none()
            && app.next == original_jobs
            && app.busy.is_none(),
        "Cancel started a child"
    );

    assert!(
        trigger(&mut app, IDOK, |app| unsafe { IsWindowVisible(app.h) == 0 })
            && app.pump_paste_test(2500, |_| {
                child.observed = attested_window(&child.image);
                child.observed.is_some()
            }),
        "confirmed action did not dismiss Home and open the attested native window"
    );
    assert!(
        app.next == original_jobs && app.busy.is_none(),
        "Window action created a Process job"
    );
    app.pump_paste_test(180, |_| false);
    assert!(
        fs::read(&attempts).is_ok_and(|v| v == MARKER),
        "expected exactly one fixture attempt"
    );
    let (window, pid) = child.observed.expect("attested fixture identity");
    // SYNCHRONIZE only: retain this exact kernel object until graceful exit;
    // there is deliberately no terminate permission.
    let process = unsafe { OpenProcess(0x0010_0000, 0, pid) };
    assert!(!process.is_null(), "fixture process wait handle");
    let closed = attested_window(&child.image) == Some((window, pid))
        && child.close()
        && unsafe { windows_sys::Win32::System::Threading::WaitForSingleObject(process, 2500) }
            == windows_sys::Win32::Foundation::WAIT_OBJECT_0;
    unsafe {
        CloseHandle(process);
    }
    assert!(
        closed && attested_window(&child.image).is_none(),
        "fixture-owned native window did not close"
    );
    eprintln!("external v1 Window: import=true default_off=true enable_inert=true pick_match_only=true cancel_zero=true launcher_exact_one=true independent_hwnd=true dismissal=true closed=true");
    exercise_pick_window(&mut app, &mut child, &attempts, original_jobs);
    exercise_pick_file_window(&mut app, &mut child, &attempts, &root.0, original_jobs);
    exercise_home_object_window(&mut app, &mut child, &attempts, &installed, original_jobs);
    exercise_empty_pick_quick(&mut app, &root.0, original_jobs);
    exercise_pick_no_input(&mut app, &mut child, &attempts, &installed);
    home_pasted_seed_acceptance::exercise(&mut app, &root.0);
}
