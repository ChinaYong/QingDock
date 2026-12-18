//! Hosted Windows-only acceptance for a separately built public v1 package.
//! This module is absent from the regular executable. No global input,
//! clipboard reads, ordinary profile, credentials or network are involved.
use super::*;
use std::{
    fs,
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
const WINDOW_SCOPE: &str = "只使用插件清单中写好的参数，不会收到搜索词或选区。\n程序以当前 Windows 用户权限运行。";
const QUERY: &str = ">qdfixturewindow synthetic host text";
const WINDOW_EXE: &str = "fixture-window.exe";
const OPT_IN: &str = "window-attempts.enabled";
const ATTEMPTS: &str = "window-attempts.log";
const MARKER: &[u8] = b"attempt\n";
const TIMER: usize = 942;

struct Scratch(PathBuf);
impl Drop for Scratch {
    fn drop(&mut self) { let _ = fs::remove_dir_all(&self.0); }
}

struct Reply {
    title: &'static str,
    suffix: &'static str,
    answer: i32,
    deadline: Instant,
    clicked: bool,
    failed: bool,
}

thread_local! {
    static REPLY: RefCell<Option<Reply>> = const { RefCell::new(None) };
}

unsafe extern "system" fn click_owned_dialog(owner: HWND, _: u32, _: usize, _: u32) {
    REPLY.with(|slot| {
        let mut slot = slot.borrow_mut();
        let Some(reply) = slot.as_mut() else { return; };
        let Some(dialog) = external_home::unique_owned_fixture_dialog(owner, reply.title) else { return; };
        if Instant::now() >= reply.deadline {
            reply.failed = true;
            external_home::post_owned_fixture_cancel(dialog);
            return;
        }
        if reply.clicked || windows_sys::Win32::UI::Input::KeyboardAndMouse::IsWindowEnabled(owner) != 0
            || GetForegroundWindow() != dialog
            || !owned_dialog_scope_smoke(dialog, reply.suffix)
        { return; }
        let default = send(dialog, DM_GETDEFID, 0, 0) as u32;
        if default >> 16 != DC_HASDEFID || default & 0xffff != IDCANCEL as u32 { return; }
        let button = GetDlgItem(dialog, reply.answer);
        if !button.is_null() && GetParent(button) == dialog && IsWindowVisible(button) != 0
            && windows_sys::Win32::UI::Input::KeyboardAndMouse::IsWindowEnabled(button) != 0
        {
            // The real native button sends its own BN_CLICKED. Do not close
            // the dialog by returning a synthetic IDOK to the application.
            reply.clicked = PostMessageW(button, BM_CLICK, 0, 0) != 0;
        }
    });
}

struct DialogDriver(HWND);
impl DialogDriver {
    fn arm(app: &App, title: &'static str, suffix: &'static str, answer: i32) -> Option<Self> {
        assert!(REPLY.with(|slot| slot.borrow().is_none()), "fixture reply already armed");
        REPLY.with(|slot| *slot.borrow_mut() = Some(Reply {
            title, suffix, answer, deadline: Instant::now() + Duration::from_secs(2),
            clicked: false, failed: false,
        }));
        let driver = Self(app.h);
        (unsafe { SetTimer(app.h, TIMER, 20, Some(click_owned_dialog)) } != 0).then_some(driver)
    }

    fn clicked(&self) -> bool {
        REPLY.with(|slot| slot.borrow().as_ref().is_some_and(|reply| reply.clicked && !reply.failed))
    }
}

impl Drop for DialogDriver {
    fn drop(&mut self) {
        unsafe { KillTimer(self.0, TIMER); }
        REPLY.with(|slot| { slot.borrow_mut().take(); });
    }
}

fn wake(app: &mut App) {
    app.dispatch_native_message(&MSG {
        hwnd: app.h, message: WM_NULL, ..unsafe { std::mem::zeroed() }
    });
}

fn click_host_button(app: &mut App, button: HWND) -> bool {
    if unsafe { GetForegroundWindow() != app.h || IsWindowVisible(button) == 0
        || windows_sys::Win32::UI::Input::KeyboardAndMouse::IsWindowEnabled(button) == 0 }
    {
        return false;
    }
    send(button, BM_CLICK, 0, 0);
    wake(app);
    !app.quit
}

fn attested_window(expected: &[u16]) -> Option<(HWND, u32)> {
    unsafe {
        let hwnd = FindWindowW(null(), wide(WINDOW_TITLE).as_ptr());
        if hwnd.is_null() || IsWindowVisible(hwnd) == 0 || GetWindow(hwnd, GW_OWNER) != null_mut()
            || GetAncestor(hwnd, GA_ROOT) != hwnd
        {
            return None;
        }
        let mut pid = 0;
        (GetWindowThreadProcessId(hwnd, &mut pid) != 0 && pid != 0 && pid != std::process::id()
            && is_same_executable(pid, expected)).then_some((hwnd, pid))
    }
}

struct OwnedWindow {
    image: Vec<u16>,
    observed: Option<(HWND, u32)>,
}

impl OwnedWindow {
    fn close(&self) -> bool {
        let Some(expected) = self.observed else { return false; };
        attested_window(&self.image) == Some(expected)
            && unsafe { PostMessageW(expected.0, WM_CLOSE, 0, 0) != 0 }
    }
}

impl Drop for OwnedWindow {
    fn drop(&mut self) {
        // Close only the exact fixture image under this fresh scratch
        // profile and that image's own verified window. Never kill by name.
        if self.observed.is_none() { self.observed = attested_window(&self.image); }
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
    if get(app.search) != QUERY { return false; }
    let Some(row) = app.items.iter().position(|(_, action)| matches!(
        action, Action::Registered(hit) if hit.id == ACTION
            && hit.surface == Surface::Launcher && hit.input_kind == InputKind::Text
            && hit.input.is_empty()
            && matches!(hit.run, Run::ExternalWindow { .. })
    )) else { return false; };
    app.select_row(row);
    let results = app.results.hwnd();
    unsafe { SetFocus(results); }
    app.selected_row() == row as isize
        && unsafe { GetFocus() == results && GetForegroundWindow() == app.h }
}

fn trigger(app: &mut App, answer: i32, done: impl FnMut(&App) -> bool) -> bool {
    if !setup_home_result(app) { return false; }
    let Some(dialog) = DialogDriver::arm(app, ID, WINDOW_SCOPE, answer) else { return false; };
    app.dispatch_native_message(&MSG {
        hwnd: app.results.hwnd(), message: WM_KEYDOWN, wParam: usize::from(VK_RETURN), lParam: 1,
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
            lpfnWndProc: Some(wnd), hInstance: instance, hIcon: icon,
            hCursor: LoadCursorW(null_mut(), IDC_ARROW), hbrBackground: GetSysColorBrush(COLOR_WINDOW),
            lpszClassName: class.as_ptr(),
            ..std::mem::zeroed()
        };
        if RegisterClassW(&wc) == 0 { return None; }
        let h = CreateWindowExW(
            WS_EX_TOOLWINDOW, class.as_ptr(), wide("轻坞").as_ptr(),
            WS_OVERLAPPEDWINDOW | WS_CLIPCHILDREN, CW_USEDEFAULT, CW_USEDEFAULT, 680, 480,
            null_mut(), null_mut(), instance, null(),
        );
        if h.is_null() { return None; }
        let app = App::new(h, true, icon);
        if app.is_none() { DestroyWindow(h); }
        app
    }
}

#[test]
#[ignore = "requires the isolated github-hosted Windows desktop"]
fn opens_independent_v1_window() {
    assert_eq!(std::env::var("GITHUB_ACTIONS").as_deref(), Ok("true"));
    assert_eq!(std::env::var("RUNNER_ENVIRONMENT").as_deref(), Ok("github-hosted"));
    assert_eq!(std::env::var("QINGDOCK_CI_EXTERNAL_WINDOW").as_deref(), Ok("1"));
    let root = std::env::temp_dir().join(format!("qingdock-v1-window-ci-{}", std::process::id()));
    // Arm cleanup only after exclusive creation. A matching pre-existing
    // directory is not owned by this process.
    fs::create_dir(&root).expect("fresh scratch profile");
    let root = Scratch(root);
    let incoming = root.0.join("external-v1-authored");
    let installed = root.0.join("plugins/external-v1-authored");
    let attempts = installed.join(ATTEMPTS);
    let state = root.0.join("plugins-enabled.json");
    let builder = Path::new(env!("CARGO_MANIFEST_DIR")).join("../tools/fixtures/external-v1/Build-Fixture.ps1");
    let build = Command::new("powershell.exe")
        .args(["-NoLogo", "-NoProfile", "-NonInteractive", "-File"])
        .arg(builder).arg("-Destination").arg(&incoming)
        .status().expect("offline fixture builder started");
    assert!(build.success(), "offline fixture builder failed");

    let mut app = create_test_host().expect("isolated native test host");
    app.config = root.0.join("config.json");
    app.exe = root.0.clone();
    app.refresh_registry();
    app.switch(View::Plugins);
    app.reveal();
    assert!(app.pump_paste_test(900, |app| unsafe { GetForegroundWindow() == app.h }),
        "plugin management did not become foreground");
    assert!(!installed.exists() && !state.exists() && !app.registry.enabled(ID), "dirty profile");
    let original_jobs = app.next;

    app.plugin_import_fixture = Some(Some(incoming.clone())); // owned folder-picker return only
    let import = app.plugin_import_button;
    assert!(click_host_button(&mut app, import) && app.plugin_import_fixture.is_none()
        && app.wait_plugin_import_done(4000), "native Import did not settle");
    let matches_fixture = |hit: &plugins::Match| hit.id == ACTION;
    let input = HostInput::text("qdfixturewindow synthetic host text").expect("synthetic Home text");
    let pick_input = HostInput::text("qdfixturewindow selected").expect("synthetic Pick text");
    assert!(fs::read(installed.join("plugin.json")).is_ok_and(|v| fs::read(incoming.join("plugin.json")).ok() == Some(v))
        && installed.join(WINDOW_EXE).is_file()
        && !root.0.join(plugin_import::STAGING_DIR_NAME).exists()
        && !state.exists() && !attempts.exists()
        && app.registry.packages.iter().any(|p|
            p.id == ID && p.root.as_ref() == Some(&installed) && !p.enabled)
        && Registry::enabled_on_disk(&root.0, ID, false).ok() == Some(false)
        && !app.registry.query_input(Surface::Launcher, &input, false).iter().any(matches_fixture)
        && !app.registry.query_pick(&pick_input, &[]).iter().any(matches_fixture)
        && app.next == original_jobs && app.busy.is_none(), "import did not remain inert/default off");

    let path = fs::canonicalize(installed.join(WINDOW_EXE)).expect("installed fixture executable");
    let full: Vec<u16> = path.as_os_str().encode_wide().collect();
    let verbatim: Vec<u16> = r"\\?\".encode_utf16().collect();
    let mut child = OwnedWindow { image: full.strip_prefix(verbatim.as_slice()).unwrap_or(&full).to_vec(), observed: None };
    assert!(attested_window(&child.image).is_none(), "fixture window visible before activation");
    fs::write(installed.join(OPT_IN), b"qingdock-ci-v1\n").expect("opt in to constant launch counter");

    let row = app.items.iter().position(|(_, action)| matches!(action, Action::PluginToggle(id) if id == ID))
        .expect("imported plugin row");
    app.select_row(row);
    app.refresh_plugin_details();
    let enable = DialogDriver::arm(&app, ENABLE_TITLE, ENABLE_SCOPE, IDOK).expect("owned Enable modal driver");
    let button = app.buttons[0];
    assert!(click_host_button(&mut app, button) && enable.clicked()
        && Registry::enabled_on_disk(&root.0, ID, false).ok() == Some(true)
        && app.registry.enabled(ID) && app.registry.query_pick(&pick_input, &[]).iter().any(matches_fixture)
        && !attempts.exists() && app.next == original_jobs && app.busy.is_none(), "native Enable was not inert");
    drop(enable);

    assert!(trigger(&mut app, IDCANCEL, |app| app.home_feedback.borrow().contains("已取消，未启动插件"))
        && unsafe { IsWindowVisible(app.h) != 0 }, "default-Cancel modal did not return to Home");
    app.pump_paste_test(180, |_| false);
    assert!(!attempts.exists() && attested_window(&child.image).is_none()
        && app.next == original_jobs && app.busy.is_none(), "Cancel started a child");

    assert!(trigger(&mut app, IDOK, |app| unsafe { IsWindowVisible(app.h) == 0 })
        && app.pump_paste_test(2500, |_| {
            child.observed = attested_window(&child.image);
            child.observed.is_some()
        }), "confirmed action did not dismiss Home and open the attested native window");
    assert!(app.next == original_jobs && app.busy.is_none(), "Window action created a Process job");
    app.pump_paste_test(180, |_| false);
    assert!(fs::read(&attempts).is_ok_and(|v| v == MARKER), "expected exactly one fixture attempt");
    let (window, pid) = child.observed.expect("attested fixture identity");
    // SYNCHRONIZE only: retain this exact kernel object until graceful exit;
    // there is deliberately no terminate permission.
    let process = unsafe { OpenProcess(0x0010_0000, 0, pid) };
    assert!(!process.is_null(), "fixture process wait handle");
    let closed = attested_window(&child.image) == Some((window, pid)) && child.close()
        && unsafe { windows_sys::Win32::System::Threading::WaitForSingleObject(process, 2500) }
            == windows_sys::Win32::Foundation::WAIT_OBJECT_0;
    unsafe { CloseHandle(process); }
    assert!(closed && attested_window(&child.image).is_none(), "fixture-owned native window did not close");
    eprintln!("external v1 Window: import=true default_off=true enable_inert=true pick_match_only=true cancel_zero=true launcher_exact_one=true independent_hwnd=true dismissal=true closed=true");
}
