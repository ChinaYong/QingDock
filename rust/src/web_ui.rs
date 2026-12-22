use serde::{Deserialize, Serialize};
use crate::app::web_settings::{SettingsInput, SettingsSnapshot};
use crate::app::web_quick::{QuickInput, QuickSnapshot};
use std::sync::{mpsc, Mutex};
use std::sync::{Arc, atomic::{AtomicUsize, Ordering}};
use tauri::{Emitter, Manager, WebviewUrl, WebviewWindow, WebviewWindowBuilder};
use windows_sys::Win32::Graphics::Dwm::{DwmSetWindowAttribute, DWMWA_TRANSITIONS_FORCEDISABLED};
use windows_sys::Win32::{Foundation::{HWND, LPARAM, LRESULT, WPARAM}, UI::{
    Shell::{DefSubclassProc, SetWindowSubclass},
    WindowsAndMessaging::{GetWindowLongW, PostMessageW, GWL_EXSTYLE, MA_NOACTIVATE, WM_APP, WM_MOUSEACTIVATE, WS_EX_NOACTIVATE},
}};

pub(crate) const WAKE: u32 = WM_APP + 62;
pub(crate) const BLUR: u32 = WM_APP + 63;
pub(crate) const NATIVE_HOME_ACTIVATION: u32 = WM_APP + 64;
pub(crate) const HOME_WIDTH: u32 = 770;
pub(crate) const PICK_WIDTH: u32 = 387;
pub(crate) const PICK_SHOWN: u32 = WM_APP + 65;
pub(crate) const PICK_BLUR: u32 = WM_APP + 66;
pub(crate) const PICK_HIDDEN: u32 = WM_APP + 67;
pub(crate) const SETTINGS_CLOSE: u32 = WM_APP + 68;
pub(crate) const QUICK_CLOSE: u32 = WM_APP + 69;

#[derive(Clone, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct Snapshot {
    pub version: u64,
    pub revision: String,
    pub query: String,
    pub selected: Option<usize>,
    pub rows: Vec<Row>,
    pub feedback: String,
    pub preview: Option<Preview>,
    pub object: String,
    pub recent_count: usize,
    pub recents_expanded: bool,
    pub font_family: String,
    pub font_size: i32,
    pub theme: &'static str,
    pub grid: bool,
    pub visible: bool,
}

#[derive(Clone, PartialEq, Serialize)]
pub(crate) struct Row {
    pub title: String,
    pub owner: String,
    pub glyph: &'static str,
    pub icon: Option<String>,
    pub pinned: bool,
    pub menu: Vec<MenuItem>,
}

#[derive(Clone, PartialEq, Serialize)]
pub(crate) struct Preview {
    pub title: String,
    pub body: String,
}

#[derive(Clone, Copy, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub(crate) enum MenuCommand { Open, Elevate, Reveal, PinHome, PinPanel, RemoveRecent, EditShortcut }

#[derive(Clone, PartialEq, Serialize)]
pub(crate) struct MenuItem {
    pub command: MenuCommand,
    pub label: &'static str,
    pub separator: bool,
}

#[derive(Clone, Deserialize)]
#[serde(tag = "type", rename_all = "camelCase")]
pub(crate) enum Input {
    Snapshot,
    Query { value: String },
    Select { row: usize, revision: String },
    Activate { row: usize, revision: String },
    Menu { row: usize, revision: String, command: MenuCommand },
    ToggleRecents { revision: String },
    Measure { height: u32, revision: String },
    ClearObject { revision: String },
    Settings,
    Paste,
    Hide,
}

pub(crate) struct Request<I = Input, S = Snapshot> {
    pub input: I,
    pub answer: mpsc::SyncSender<Result<Option<S>, String>>,
}

pub(crate) struct Endpoint<I = Input, S = Snapshot> {
    pub host: usize,
    pub queue: mpsc::SyncSender<Request<I, S>>,
}

impl<I, S> Clone for Endpoint<I, S> {
    fn clone(&self) -> Self { Self { host: self.host, queue: self.queue.clone() } }
}

impl<I, S> Endpoint<I, S> {
    fn wake(&self) {
        // The message is just a wakeup. All requests stay in the in-process queue.
        unsafe { PostMessageW(self.host as _, WAKE, 0, 0); }
    }
}

#[derive(Clone, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct PickSnapshot {
    pub version: u64,
    pub revision: String,
    pub visible: bool,
    pub passive: bool,
    pub kind: &'static str,
    pub title: String,
    pub subtitle: String,
    pub message: String,
    pub feedback: String,
    pub rows: Vec<Row>,
    pub selected: Option<usize>,
    pub manual_translation: Option<usize>,
    pub translation: Option<Preview>,
    pub translation_receipt: u64,
    pub theme: &'static str,
    pub font_family: String,
    pub font_size: i32,
    pub grid: bool,
}

#[derive(Clone, Copy, PartialEq, Deserialize)]
#[serde(rename_all = "camelCase")]
pub(crate) enum TranslationCommand { Copy, Open, Close }

#[derive(Clone, Deserialize)]
#[serde(tag = "type", rename_all = "camelCase")]
pub(crate) enum PickInput {
    Snapshot,
    Select { revision: String, row: usize },
    Activate { revision: String, row: usize, keyboard: bool },
    Menu { revision: String, row: usize, command: MenuCommand },
    Layout { revision: String, grid: bool },
    Translation { revision: String, receipt: u64, command: TranslationCommand },
    Measure { revision: String, height: u32 },
    Dismiss { revision: String },
}

#[derive(Default)]
struct PickBridge(Mutex<Option<Endpoint<PickInput, PickSnapshot>>>);

pub(crate) fn connect_pick(window: &WebviewWindow, endpoint: Endpoint<PickInput, PickSnapshot>) {
    *window.state::<PickBridge>().0.lock().expect("pick bridge") = Some(endpoint);
}

pub(crate) fn publish_pick(window: &WebviewWindow, state: &PickSnapshot) {
    let _ = window.emit_to("pick", "pick-state", state);
}

#[tauri::command]
async fn pick_request(window: WebviewWindow, input: PickInput) -> Result<Option<PickSnapshot>, String> {
    if window.label() != "pick" { return Err("此窗口不能调用超级面板。".into()); }
    let endpoint = window.state::<PickBridge>().0.lock().map_err(|_| "超级面板暂不可用。")?.clone();
    let Some(endpoint) = endpoint else { return Ok(None) };
    receive(endpoint, input).await
}

unsafe extern "system" fn pick_window_proc(hwnd: HWND, message: u32, w: WPARAM, l: LPARAM, _: usize, _: usize) -> LRESULT {
    if message == WM_MOUSEACTIVATE && GetWindowLongW(hwnd, GWL_EXSTYLE) as u32 & WS_EX_NOACTIVATE != 0 {
        return MA_NOACTIVATE as LRESULT;
    }
    DefSubclassProc(hwnd, message, w, l)
}

#[derive(Default)]
struct Bridge(Mutex<Option<Endpoint>>);

pub(crate) fn connect(window: &WebviewWindow, endpoint: Endpoint) {
    *window.state::<Bridge>().0.lock().expect("home bridge") = Some(endpoint);
}

pub(crate) fn publish(window: &WebviewWindow, state: &Snapshot) {
    let _ = window.emit_to("home", "home-state", state);
}

#[tauri::command]
async fn home_request(window: WebviewWindow, input: Input) -> Result<Option<Snapshot>, String> {
    if window.label() != "home" {
        return Err("此窗口不能调用首页。".into());
    }
    let endpoint = window.state::<Bridge>().0.lock().map_err(|_| "首页暂不可用。")?.clone();
    let Some(endpoint) = endpoint else { return Ok(None) };
    receive(endpoint, input).await
}

pub(crate) async fn receive<I: Send + 'static, S: Send + 'static>(endpoint: Endpoint<I, S>, input: I) -> Result<Option<S>, String> {
    let (answer, result) = mpsc::sync_channel(1);
    endpoint.queue.try_send(Request { input, answer }).map_err(|_| "轻坞正忙，请稍后再试。")?;
    endpoint.wake();
    tauri::async_runtime::spawn_blocking(move || result.recv())
        .await.map_err(|_| "轻坞暂不可用。")?
        .map_err(|_| "窗口已关闭。")?
}

#[derive(Default)]
struct SettingsBridge(Mutex<Option<Endpoint<SettingsInput, SettingsSnapshot>>>);

pub(crate) fn connect_settings(window: &WebviewWindow, endpoint: Endpoint<SettingsInput, SettingsSnapshot>) {
    *window.state::<SettingsBridge>().0.lock().expect("settings bridge") = Some(endpoint);
}

pub(crate) fn publish_settings(window: &WebviewWindow, state: &SettingsSnapshot) {
    let _ = window.emit_to("settings", "settings-state", state);
}

pub(crate) fn publish_settings_hotkey(window: &WebviewWindow, chord: &str) {
    let _ = window.emit_to("settings", "settings-hotkey", chord);
}

#[tauri::command]
async fn settings_request(window: WebviewWindow, input: SettingsInput) -> Result<Option<SettingsSnapshot>, String> {
    if window.label() != "settings" { return Err("此窗口不能编辑设置。".into()); }
    let endpoint = window.state::<SettingsBridge>().0.lock().map_err(|_| "设置暂不可用。")?.clone();
    let Some(endpoint) = endpoint else { return Ok(None) };
    receive(endpoint, input).await
}

#[derive(Default)]
struct QuickBridge(Mutex<Option<Endpoint<QuickInput, QuickSnapshot>>>);

pub(crate) fn connect_quick(window: &WebviewWindow, endpoint: Endpoint<QuickInput, QuickSnapshot>) {
    *window.state::<QuickBridge>().0.lock().expect("quick bridge") = Some(endpoint);
}

pub(crate) fn publish_quick(window: &WebviewWindow, state: &QuickSnapshot) {
    let _ = window.emit_to("quick", "quick-state", state);
}

#[tauri::command]
async fn quick_request(window: WebviewWindow, input: QuickInput) -> Result<Option<QuickSnapshot>, String> {
    if window.label() != "quick" { return Err("此窗口不能操作快捷指令工作台。".into()); }
    let endpoint = window.state::<QuickBridge>().0.lock().map_err(|_| "快捷指令暂不可用。")?.clone();
    let Some(endpoint) = endpoint else { return Ok(None); };
    receive(endpoint, input).await
}

pub(crate) fn run(tray: bool) -> bool {
    let app = tauri::Builder::default()
        .manage(Bridge::default())
        .manage(PickBridge::default())
        .manage(SettingsBridge::default())
        .manage(QuickBridge::default())
        .invoke_handler(tauri::generate_handler![home_request, pick_request, settings_request, quick_request])
        .setup(move |app| {
            let mut home = WebviewWindowBuilder::new(app, "home", WebviewUrl::App("index.html".into()))
                .inner_size(f64::from(HOME_WIDTH), 460.0)
                .title("轻坞")
                .decorations(false)
                .shadow(true)
                .skip_taskbar(true)
                .resizable(false)
                .drag_and_drop(false)
                .devtools(false)
                .visible(false)
                .focused(false)
                .on_navigation(|url| matches!((url.scheme(), url.host_str()),
                    ("tauri", Some("localhost")) | ("http", Some("tauri.localhost")))
                    && url.port().is_none()
                    && matches!(url.path(), "/" | "/index.html"))
                .on_new_window(|_, _| tauri::webview::NewWindowResponse::Deny);
            let exe = std::env::current_exe()?;
            if let Some(dir) = exe.parent().filter(|dir| dir.join("portable.flag").is_file()) {
                home = home.data_directory(dir.join("webview2"));
            }
            let window = home.build()?;
            let hwnd = window.hwnd()?.0 as usize;
            let mut pick = WebviewWindowBuilder::new(app, "pick", WebviewUrl::App("index.html#pick".into()))
                .inner_size(f64::from(PICK_WIDTH), 340.0)
                .title("轻坞 · 超级面板")
                .decorations(false).shadow(true).skip_taskbar(true).resizable(false)
                .drag_and_drop(false).devtools(false).visible(false).focused(false)
                .on_navigation(|url| matches!((url.scheme(), url.host_str()),
                    ("tauri", Some("localhost")) | ("http", Some("tauri.localhost")))
                    && url.port().is_none() && matches!(url.path(), "/" | "/index.html"))
                .on_new_window(|_, _| tauri::webview::NewWindowResponse::Deny);
            if let Some(dir) = exe.parent().filter(|dir| dir.join("portable.flag").is_file()) {
                pick = pick.data_directory(dir.join("webview2"));
            }
            let pick = pick.build()?;
            let pick_hwnd = pick.hwnd()?.0 as usize;
            // The transient panel closes immediately on an outside press.
            let disable_transitions = 1i32;
            unsafe {
                DwmSetWindowAttribute(pick_hwnd as HWND, DWMWA_TRANSITIONS_FORCEDISABLED as u32,
                    (&disable_transitions as *const i32).cast(), std::mem::size_of::<i32>() as u32);
            }
            if unsafe { SetWindowSubclass(pick_hwnd as HWND, Some(pick_window_proc), 1, 0) } == 0 {
                return Err("无法初始化超级面板的鼠标激活策略。".into());
            }
            let pick_events = pick.clone();
            pick.on_window_event(move |event| {
                let state = pick_events.state::<PickBridge>();
                let endpoint = state.0.lock().ok().and_then(|state| state.clone());
                match event {
                    tauri::WindowEvent::CloseRequested { api, .. } => {
                        api.prevent_close();
                        if let Some(endpoint) = endpoint {
                            unsafe { PostMessageW(endpoint.host as HWND, PICK_BLUR, 1, 0); }
                        }
                    }
                    tauri::WindowEvent::Focused(false) => {
                        if let Some(endpoint) = endpoint {
                            unsafe { PostMessageW(endpoint.host as HWND, PICK_BLUR, 0, 0); }
                        }
                    }
                    _ => {}
                }
            });
            let events_window = window.clone();
            window.on_window_event(move |event| {
                let state = events_window.state::<Bridge>();
                let endpoint = state.0.lock().ok().and_then(|state| state.clone());
                match event {
                    tauri::WindowEvent::CloseRequested { api, .. } => {
                        api.prevent_close();
                        if let Some(endpoint) = endpoint {
                            let (answer, _) = mpsc::sync_channel(1);
                            let _ = endpoint.queue.try_send(Request { input: Input::Hide, answer });
                            endpoint.wake();
                        }
                    }
                    tauri::WindowEvent::Focused(false) => {
                        if let Some(endpoint) = endpoint {
                            unsafe { PostMessageW(endpoint.host as _, BLUR, 0, 0); }
                        }
                    }
                    _ => {}
                }
            });
            let mut settings = WebviewWindowBuilder::new(app, "settings", WebviewUrl::App("index.html#settings".into()))
                .title("轻坞设置")
                .inner_size(870.0, 640.0).min_inner_size(460.0, 420.0).center()
                .decorations(false).shadow(true).visible(false).focused(false).devtools(false)
                .on_navigation(|url| matches!((url.scheme(), url.host_str()),
                    ("tauri", Some("localhost")) | ("http", Some("tauri.localhost")))
                    && url.port().is_none() && matches!(url.path(), "/" | "/index.html"))
                .on_new_window(|_, _| tauri::webview::NewWindowResponse::Deny);
            if let Some(dir) = exe.parent().filter(|dir| dir.join("portable.flag").is_file()) {
                settings = settings.data_directory(dir.join("webview2"));
            }
            let settings = settings.build()?;
            let settings_hwnd = settings.hwnd()?.0 as usize;
            let settings_events = settings.clone();
            settings.on_window_event(move |event| {
                if let tauri::WindowEvent::CloseRequested { api, .. } = event {
                    api.prevent_close();
                    if let Some(endpoint) = settings_events.state::<SettingsBridge>().0.lock().ok().and_then(|state| state.clone()) {
                        unsafe { PostMessageW(endpoint.host as HWND, SETTINGS_CLOSE, 0, 0); }
                    }
                }
            });
            let mut quick = WebviewWindowBuilder::new(app, "quick", WebviewUrl::App("index.html#quick".into()))
                .title("快捷指令")
                .inner_size(1060.0, 712.0).min_inner_size(500.0, 420.0).center()
                .decorations(false).shadow(true).visible(false).focused(false).devtools(false).drag_and_drop(false)
                .on_navigation(|url| matches!((url.scheme(), url.host_str()),
                    ("tauri", Some("localhost")) | ("http", Some("tauri.localhost")))
                    && url.port().is_none() && matches!(url.path(), "/" | "/index.html"))
                .on_new_window(|_, _| tauri::webview::NewWindowResponse::Deny);
            if let Some(dir) = exe.parent().filter(|dir| dir.join("portable.flag").is_file()) {
                quick = quick.data_directory(dir.join("webview2"));
            }
            let quick = quick.build()?;
            let quick_hwnd = quick.hwnd()?.0 as usize;
            let quick_focus = Arc::new(AtomicUsize::new(0));
            let notify_focus = quick_focus.clone();
            let quick_events = quick.clone();
            quick.on_window_event(move |event| {
                let message = match event {
                    tauri::WindowEvent::CloseRequested { api, .. } => {
                        api.prevent_close();
                        QUICK_CLOSE
                    }
                    tauri::WindowEvent::Focused(false) => WAKE,
                    _ => return,
                };
                notify_focus.fetch_add(1, Ordering::AcqRel);
                if let Some(endpoint) = quick_events.state::<QuickBridge>().0.lock().ok().and_then(|state| state.clone()) {
                    unsafe { PostMessageW(endpoint.host as HWND, message, 0, 0); }
                }
            });
            let handle = app.handle().clone();
            std::thread::Builder::new().name("qingdock-windows-host".into()).spawn(move || {
                let ok = crate::app::run_web(tray, window, hwnd, pick, pick_hwnd, settings, settings_hwnd,
                    quick, quick_hwnd, quick_focus);
                handle.exit(if ok { 0 } else { 1 });
            })?;
            Ok(())
        })
        .build(tauri::generate_context!());
    match app {
        Ok(app) => app.run_return(|_, _| {}) == 0,
        Err(error) => {
            crate::app::web_startup_error(&error.to_string());
            false
        }
    }
}
