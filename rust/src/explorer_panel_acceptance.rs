//! Hosted-only bridge from the real Explorer fixture into the native panel.
use super::*;
use windows_sys::Win32::System::{
    DataExchange::{CloseClipboard, CountClipboardFormats, EmptyClipboard, EnumClipboardFormats,
        GetClipboardData, GetClipboardOwner, GetClipboardSequenceNumber, OpenClipboard},
    Memory::{GlobalLock, GlobalSize, GlobalUnlock},
};

thread_local! {
    // App::new lays out Home without focusing it while Explorer owns the input.
    pub(super) static HIDDEN_INIT_WINDOW: Cell<Option<HWND>> = const { Cell::new(None) };
    // The shipping worker still checks this observed sequence under its own lock.
    pub(super) static COPY_SEQUENCE: Cell<Option<u32>> = const { Cell::new(None) };
}

struct Clipboard;

impl Clipboard {
    fn open(window: HWND) -> Self {
        assert_ne!(unsafe { OpenClipboard(window) }, 0, "panel copy clipboard lock");
        Self
    }
}

impl Drop for Clipboard {
    fn drop(&mut self) {
        unsafe { CloseClipboard(); }
    }
}

// Only inspect this test window's completed Unicode write, then clear that write.
unsafe fn verify_clipboard(window: HWND, before: u32, expected: &[u16]) {
    let _clipboard = Clipboard::open(window);
    assert!(GetClipboardOwner() == window && GetClipboardSequenceNumber() != before,
        "panel copy clipboard ownership");
    let handle = GetClipboardData(13); // CF_UNICODETEXT
    let exact = if handle.is_null() || GlobalSize(handle) < expected.len() * 2 {
        false
    } else {
        let bytes = GlobalLock(handle).cast::<u16>();
        if bytes.is_null() {
            false
        } else {
            let exact = std::slice::from_raw_parts(bytes, expected.len()) == expected;
            GlobalUnlock(handle);
            exact
        }
    };
    let cleared = EmptyClipboard() != 0 && CountClipboardFormats() == 0;
    assert!(exact && cleared, "panel copy exact path or cleanup");
}

pub(crate) fn exercise_panel(source: HWND, focused: HWND, expected_file: Option<&PathBuf>) {
    // Also called only after the ignored test has verified its exact Shell view.
    assert!(
        cfg!(target_arch = "aarch64")
            && std::env::var("GITHUB_ACTIONS").as_deref() == Ok("true")
            && std::env::var("RUNNER_ENVIRONMENT").as_deref() == Ok("github-hosted")
            && std::env::var("GITHUB_REPOSITORY").as_deref() == Ok("ChinaYong/QingDock")
            && std::env::var("GITHUB_EVENT_NAME").as_deref() == Ok("push")
            && std::env::var("GITHUB_REF").as_deref() == Ok("refs/heads/test/v03-explorer-product-capture-arm")
            && std::env::var("QINGDOCK_HOSTED_EXPLORER_CAPTURE").as_deref() == Ok("1"),
        "panel copy requires the isolated hosted fixture",
    );
    let source_current = || unsafe {
        GetForegroundWindow() == source && native::focused_window(source) == focused
    };
    assert!(source_current() && std::env::temp_dir().join("QingDock-CI-Empty")
        .try_exists().is_ok_and(|exists| !exists), "panel copy source or test registry");

    unsafe {
        let instance = GetModuleHandleW(null());
        let class = wide("QingDockExplorerCopyAcceptance");
        let wc = WNDCLASSW { lpfnWndProc: Some(wnd), hInstance: instance,
            lpszClassName: class.as_ptr(), ..std::mem::zeroed() };
        assert_ne!(RegisterClassW(&wc), 0, "panel copy class");
        let h = CreateWindowExW(WS_EX_TOOLWINDOW, class.as_ptr(), class.as_ptr(),
            WS_OVERLAPPEDWINDOW | WS_CLIPCHILDREN, CW_USEDEFAULT, CW_USEDEFAULT, 680, 480,
            null_mut(), null_mut(), instance, null());
        assert!(!h.is_null(), "panel copy window");
        HIDDEN_INIT_WINDOW.set(Some(h));
        let initialized = App::new(h, true, null_mut());
        HIDDEN_INIT_WINDOW.set(None);
        let Some(mut app) = initialized else {
            DestroyWindow(h);
            panic!("panel copy app");
        };
        let source_foreground = GetForegroundWindow() == source;
        let source_focus = native::focused_window(source) == focused;
        let app_visible = IsWindowVisible(h) != 0;
        println!("panel_copy_init source_foreground={source_foreground} source_focus={source_focus} app_visible={app_visible}");
        assert!(source_foreground && source_focus, "panel copy source changed during init");
        if app_visible {
            assert_ne!(SetWindowPos(h, null_mut(), 0, 0, 0, 0,
                SWP_HIDEWINDOW | SWP_NOACTIVATE | SWP_NOMOVE | SWP_NOSIZE | SWP_NOZORDER),
                0, "panel copy hide test window");
        }
        app.settings.clipboard_fallback = false;
        // The empty-pane phase runs before any copy in its own hosted process.
        // Only observe sequence metadata. A zero baseline cannot verify contents.
        let before = if expected_file.is_none() {
            GetClipboardSequenceNumber()
        } else {
            let _clipboard = Clipboard::open(h);
            let formats = CountClipboardFormats();
            let sequence = GetClipboardSequenceNumber();
            let owner = GetClipboardOwner();
            println!("panel_copy_clipboard formats={formats} sequence_nonzero={} owner_present={}",
                sequence != 0, !owner.is_null());
            assert_eq!(formats, 0, "panel copy clipboard not empty");
            // CountClipboardFormats also returns zero on error. Enumeration
            // distinguishes a confirmed empty clipboard from a failed read.
            let no_formats = || EnumClipboardFormats(0) == 0 && GetLastError() == 0;
            assert!(no_formats(), "panel copy clipboard emptiness unverified");
            if sequence != 0 {
                sequence
            } else {
                assert!(owner.is_null() || owner == h, "panel copy clipboard owner prevents initialization");
                // The clipboard is locked and proven empty. Publish no data.
                let initialized = EmptyClipboard() != 0;
                let sequence = GetClipboardSequenceNumber();
                let empty = CountClipboardFormats() == 0 && no_formats();
                let owned = GetClipboardOwner() == h;
                println!("panel_copy_clipboard initialized={initialized} sequence_nonzero={} still_empty={empty} owned={owned}",
                    sequence != 0);
                assert!(initialized && sequence != 0 && empty && owned, "panel copy clipboard sequence initialization failed");
                sequence
            }
        };

        let mut bounds = RECT::default();
        let source_rect = GetWindowRect(source, &mut bounds) != 0;
        let app_hidden = IsWindowVisible(h) == 0;
        let source_foreground = GetForegroundWindow() == source;
        let source_focus = native::focused_window(source) == focused;
        println!("panel_copy_trigger source_foreground={source_foreground} source_focus={source_focus} app_hidden={app_hidden} source_rect={source_rect}");
        assert!(source_foreground && source_focus && app_hidden && source_rect,
            "panel copy trigger precondition");
        let anchor = (((bounds.top as u32 as u64) << 32) | bounds.left as u32 as u64) as LPARAM;
        assert_ne!(PostMessageW(h, mouse::CAPTURE, source as usize, anchor), 0, "panel copy trigger");
        let mut trigger_received = false;
        let mut read_started = false;
        let presented = app.pump_mouse_fixture_until(2500, |app, msg| {
            if msg.hwnd == h && msg.message == mouse::CAPTURE && msg.wParam == source as usize
                && msg.lParam == anchor
            {
                trigger_received = true;
                read_started = app.selection_read.as_ref().is_some_and(|read| {
                    read.origin.window == source as usize && read.focused == focused as usize && read.passive
                });
            }
            true
        });
        let passive = app.pick_is_passive();
        let source_foreground = GetForegroundWindow() == source;
        let source_focus = native::focused_window(source) == focused;
        let origin = app.pick_origin.and_then(PickOrigin::target) == Some(source);
        let current = app.pick_action_is_current();
        let error_present = app.selection_error.is_some();
        let explorer_unavailable = app.selection_error.as_deref() == Some(EXPLORER_SELECTION_UNAVAILABLE);
        let input_none = app.selection_object.kind() == InputKind::None;
        let text_empty = app.selection_input.is_empty();
        let kinds_empty = app.selection_item_kinds.is_empty();
        let empty_menu = get(app.title) == "快捷菜单";
        println!("panel_capture trigger_received={trigger_received} read_started={read_started} presented={presented} passive={passive} source_foreground={source_foreground} source_focus={source_focus} origin={origin} current={current} error_present={error_present} explorer_unavailable={explorer_unavailable} input_none={input_none} text_empty={text_empty} kinds_empty={kinds_empty} empty_menu={empty_menu}");
        assert!(presented && passive && source_foreground && source_focus && origin && current
            && !error_present, "panel capture origin or readable input");
        let Some(expected) = expected_file else {
            assert!(app.selection_object.kind() == InputKind::None && app.selection_input.is_empty()
                && app.selection_item_kinds.is_empty() && get(app.title) == "快捷菜单",
                "panel empty input state");
            let generic = app.items.iter().enumerate().any(|(row, (_, action))| {
                matches!(action, Action::Registered(hit) if hit.id == "core/panel/settings"
                    && hit.surface == Surface::Selection && matches!(hit.run, Run::OpenSettings))
                    && app.row_bounds(row).is_some()
            });
            let copy_paths = app.items.iter().any(|(_, action)| matches!(action,
                Action::Registered(hit) if hit.id == "core/object/copy-paths"));
            assert!(generic && !copy_paths && IsWindowVisible(app.active_results()) != 0
                && !app.object_copy_busy && app.busy.is_none(), "panel empty candidates");
            app.dismiss();
            assert!(source_current() && app.pick_exit_is_clean(), "panel empty dismissal");
            let sequence_unchanged = GetClipboardSequenceNumber() == before;
            println!("panel_empty generic={generic} copy_paths={copy_paths} clipboard_sequence_nonzero={} clipboard_sequence_unchanged={sequence_unchanged}",
                before != 0);
            assert!(sequence_unchanged, "panel empty clipboard sequence changed");
            return;
        };
        assert!(app.selection_object.as_files() == Some(std::slice::from_ref(expected))
            && app.selection_item_kinds.as_slice() == [ShellItemKind::File],
            "panel copy captured file or origin");
        println!("panel_copy captured=true");
        let expected_text = native::wide_os(expected.as_os_str()).expect("panel copy fixture path");

        let mut rows = app.items.iter().enumerate().filter_map(|(row, (_, action))| {
            matches!(action, Action::Registered(hit) if hit.id == "core/object/copy-paths"
                && hit.surface == Surface::Selection
                && matches!(hit.run, Run::CopyObject(plugins::ObjectCopy::FilePaths))).then_some(row)
        });
        let row = rows.next().expect("panel copy action absent");
        assert!(rows.next().is_none(), "panel copy action ambiguous");
        let rect = app.row_bounds(row).expect("panel copy action not visible");
        let point = ((rect.left + rect.right) / 2, (rect.top + rect.bottom) / 2);
        let target = app.active_results();
        let hit = MSG { hwnd: target, lParam: (((point.1 as u16 as u32) << 16)
            | point.0 as u16 as u32) as i32 as LPARAM, ..std::mem::zeroed() };
        let key = app.pick_hit(&hit).filter(|key| key.index == row).expect("panel copy native hit");
        assert!(IsChild(h, target) != 0 && IsWindowVisible(target) != 0, "panel copy owned list");

        COPY_SEQUENCE.set(Some(before));
        app.send_pick_mouse_fixture(WM_LBUTTONDOWN, point, 1000);
        if app.pick_hit(&hit) != Some(key) || !app.pick_click.is_pressed()
            || !app.pick_action_is_current() || !source_current() {
            send(target, WM_CANCELMODE, 0, 0);
            panic!("panel copy target changed while pressed");
        }
        app.send_pick_mouse_fixture(WM_LBUTTONUP, point, 1010);
        COPY_SEQUENCE.set(None);
        assert!(app.selected_row() == row as isize && app.object_copy_busy, "panel copy dispatch");
        assert!(app.pump_paste_test(2500, |app| !app.object_copy_busy), "panel copy receipt timeout");
        verify_clipboard(h, before, &expected_text);
        assert!(get(app.status) == "已复制到剪贴板。", "panel copy receipt failed");
        assert!(source_current() && app.view == View::Pick, "panel copy source changed");
        app.dismiss();
        assert!(source_current() && app.pick_exit_is_clean(), "panel copy dismissal");
    }
}
