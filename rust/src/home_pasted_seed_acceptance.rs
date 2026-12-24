//! Isolated native Edit / owned clipboard test of Home image question carry.
use super::*;
use std::{fs, io::ErrorKind, net::TcpListener};
use windows_sys::Win32::{
    Foundation::GlobalFree,
    System::{
        DataExchange::{
            CloseClipboard, EmptyClipboard, GetClipboardOwner, OpenClipboard,
            RegisterClipboardFormatW, SetClipboardData,
        },
        Memory::{GlobalAlloc, GlobalLock, GlobalUnlock, GMEM_MOVEABLE},
    },
};

const ORIGINAL: &str = "问：🦊 保留全部问题  ";
const ORIGINAL_RANGE: (u32, u32) = (2, 4);
const FILTER: &str = "提问";
const SEED: &str = "用粘贴前的文字和这张图提问…";
const BLANK: &str = "用这张图写问题…";

struct ClipboardOwner(HWND);
impl ClipboardOwner {
    fn new() -> Option<Self> {
        let hwnd = unsafe { App::smoke_dialog_window() };
        (!hwnd.is_null()).then_some(Self(hwnd))
    }

    fn publish(&self, png: &[u8]) -> bool {
        unsafe {
            let format = RegisterClipboardFormatW(wide("PNG").as_ptr());
            let data = GlobalAlloc(GMEM_MOVEABLE, png.len());
            if data.is_null() {
                return false;
            }
            let dst = GlobalLock(data).cast::<u8>();
            if dst.is_null() {
                GlobalFree(data);
                return false;
            }
            std::ptr::copy_nonoverlapping(png.as_ptr(), dst, png.len());
            GlobalUnlock(data);
            let open = format != 0 && OpenClipboard(self.0) != 0;
            let written =
                open && EmptyClipboard() != 0 && !SetClipboardData(format, data).is_null();
            if open {
                CloseClipboard();
            }
            if !written {
                GlobalFree(data);
            }
            written && GetClipboardOwner() == self.0
        }
    }
}

impl Drop for ClipboardOwner {
    fn drop(&mut self) {
        unsafe {
            if GetClipboardOwner() == self.0 && OpenClipboard(self.0) != 0 {
                if GetClipboardOwner() == self.0 {
                    EmptyClipboard();
                }
                CloseClipboard();
            }
            if !self.0.is_null() {
                DestroyWindow(self.0);
            }
        }
    }
}

fn wake(app: &mut App) {
    app.dispatch_native_message(&MSG {
        hwnd: app.h,
        message: WM_NULL,
        ..unsafe { std::mem::zeroed() }
    });
}

fn key(app: &mut App, field: HWND, code: u16) {
    for (message, lParam) in [(WM_KEYDOWN, 1), (WM_KEYUP, (3isize << 30) | 1)] {
        app.dispatch_native_message(&MSG {
            hwnd: field,
            message,
            wParam: usize::from(code),
            lParam,
            ..unsafe { std::mem::zeroed() }
        });
    }
}

fn count(app: &App, label: &str) -> usize {
    app.items
        .iter()
        .filter(|(name, action)| name == label && matches!(action, Action::PastedPrompt))
        .count()
}

fn select(app: &mut App, label: &str) -> Option<HWND> {
    if count(app, label) != 1 {
        return None;
    }
    let row = app
        .items
        .iter()
        .position(|(name, action)| name == label && matches!(action, Action::PastedPrompt))?;
    app.select_row(row);
    let field = app.results.hwnd();
    (app.selected_row() == row as isize).then_some(field)
}

fn paste(app: &mut App, owner: &ClipboardOwner) -> bool {
    let sequence = host_clipboard::launcher_clipboard_sequence();
    if sequence == 0
        || unsafe {
            GetClipboardOwner() != owner.0
                || GetForegroundWindow() != app.h
                || GetFocus() != app.search
        }
    {
        return false;
    }
    // Match the real keyboard dispatcher *after* its exact native focus and
    // fresh key checks; avoid injecting a global Ctrl key in the hosted desktop.
    app.launch_paste(sequence, true, true);
    app.pump_paste_test(1300, |app| !app.paste_busy)
        && app.launcher_object.kind() == InputKind::Image
        && app
            .pasted_raster()
            .is_some_and(|raster| raster.is_current())
}

pub(super) fn exercise(app: &mut App, profile: &Path) {
    assert_eq!(std::env::var("GITHUB_ACTIONS").as_deref(), Ok("true"));
    assert_eq!(
        std::env::var("RUNNER_ENVIRONMENT").as_deref(),
        Ok("github-hosted")
    );
    assert_eq!(
        std::env::var("QINGDOCK_CI_EXTERNAL_WINDOW").as_deref(),
        Ok("1")
    );
    let work = profile.join("owned-home-image-seed");
    fs::create_dir(&work).expect("new owned image seed profile");
    app.dismiss();
    app.config = work.join("config.json");
    app.exe = work.clone();
    // No API, credential or external network. The socket only detects
    // unexpected HTTP connection attempts; the test never sends a question.
    let listener = TcpListener::bind(("127.0.0.1", 0)).expect("owned no-send probe");
    listener
        .set_nonblocking(true)
        .expect("nonblocking no-send probe");
    let endpoint = format!(
        "http://{}/v1/chat/completions",
        listener.local_addr().unwrap()
    );
    let provider = core::Provider {
        id: "image-seed-fixture".into(),
        url: endpoint,
        model: "not-a-model".into(),
        token_env: None,
    };
    app.settings.providers = vec![provider.clone()];
    app.settings.vision_connections =
        vec![core::VisionConnection::for_provider(&provider).unwrap()];
    app.settings.presets = vec![core::Preset {
        name: "本地图片草稿夹具".into(),
        keyword: "image-seed-fixture".into(),
        system_prompt: "".into(),
        history_id: None,
        provider: Some(provider.id),
        web_url: None,
        quick_reply: false,
        text_dispatch: Some(core::TextDispatch {
            mode: core::TextDispatchMode::Compose,
            home: false,
            super_panel: false,
            question_image: true,
            super_panel_file_body: false,
            super_panel_file_direct: false,
            super_panel_png: false,
            super_panel_png_direct: false,
            super_panel_jpeg: false,
            super_panel_jpeg_direct: false,
            super_panel_jpeg_downsample: false,
        }),
    }];
    let config = serde_json::to_vec(&app.settings).unwrap();
    fs::write(&app.config, &config).expect("private fixture configuration");
    app.config_revision = ConfigRevision::read(&app.config).ok();
    app.refresh_registry();
    app.switch(View::Home);
    app.reveal();

    let owner = ClipboardOwner::new().expect("owned native clipboard HWND");
    let tagged_png = crate::anywhere_wic::PNG_FIXTURE;
    let initial = app.next;
    let quiet = |app: &App| {
        app.next == initial
            && app.busy.is_none()
            && app
                .anywhere_question
                .as_ref()
                .is_none_or(|window| window.document().is_none())
            && matches!(listener.accept(), Err(error) if error.kind() == ErrorKind::WouldBlock)
    };
    let search = app.search;
    set(search, ORIGINAL);
    send(
        search,
        EM_SETSEL,
        ORIGINAL_RANGE.0 as usize,
        ORIGINAL_RANGE.1 as isize,
    );
    wake(app);
    assert!(get(search) == ORIGINAL && app.search_selection() == ORIGINAL_RANGE && quiet(app));
    assert!(
        owner.publish(tagged_png)
            && paste(app, &owner)
            && count(app, SEED) == 1
            && count(app, BLANK) == 0
            && get(search).is_empty()
            && !app.home_vision_active()
            && quiet(app),
        "first guarded PNG paste over Unicode did not expose the explicit carry result"
    );
    let image = app.launcher_object.clone();

    set(search, FILTER);
    send(search, EM_SETSEL, 1, 2);
    wake(app);
    let result = select(app, SEED).expect("explicit carry result at current filter");
    key(app, search, VK_RETURN);
    assert!(
        !app.home_vision_active() && quiet(app),
        "Search Enter opened or sent the question"
    );
    unsafe {
        SetFocus(result);
    }
    assert_eq!(unsafe { GetFocus() }, result);
    key(app, result, VK_RETURN);
    assert!(
        app.pump_paste_test(1600, |app| app.home_vision_active())
            && app.home_vision_uses_pasted_object()
            && get(search) == ORIGINAL
            && app.search_selection() == ORIGINAL_RANGE
            && quiet(app),
        "explicit result did not open the exact pre-paste Unicode question and UTF-16 range"
    );
    key(app, search, VK_ESCAPE);
    assert!(
        !app.home_vision_active()
            && app.launcher_object == image
            && get(search) == FILTER
            && app.search_selection() == (1, 2)
            && quiet(app),
        "first Esc did not restore the image and post-paste filter"
    );

    let held = select(app, SEED).expect("restored carry result");
    unsafe {
        SetFocus(held);
    }
    assert_eq!(unsafe { GetFocus() }, held);
    // Identical PNG bytes in a new owned clipboard generation must not
    // authorize a formerly displayed row.
    let prior_seq = host_clipboard::launcher_clipboard_sequence();
    assert!(
        owner.publish(tagged_png) && host_clipboard::launcher_clipboard_sequence() != prior_seq
    );
    key(app, held, VK_RETURN);
    app.pump_paste_test(180, |_| false);
    assert!(
        !app.home_vision_active()
            && app.launcher_object == image
            && get(search) == FILTER
            && quiet(app),
        "stale clipboard generation opened or sent the original question"
    );
    unsafe {
        SetFocus(search);
    }
    assert!(
        paste(app, &owner) && count(app, BLANK) == 1 && count(app, SEED) == 0,
        "replacement paste must not re-arm the original text seed"
    );
    let blank = select(app, BLANK).expect("legacy blank result after replacement");
    unsafe {
        SetFocus(blank);
    }
    assert_eq!(unsafe { GetFocus() }, blank);
    key(app, blank, VK_RETURN);
    assert!(
        app.pump_paste_test(1600, |app| app.home_vision_active())
            && get(search).is_empty()
            && app.home_vision_uses_pasted_object()
            && quiet(app),
        "legacy image question was not blank"
    );
    key(app, search, VK_ESCAPE);
    key(app, search, VK_ESCAPE);
    assert!(
        !app.home_vision_active()
            && app.launcher_object.kind() == InputKind::None
            && get(search) == ORIGINAL
            && app.search_selection() == ORIGINAL_RANGE
            && quiet(app),
        "second Esc did not recover the original launcher text and UTF-16 range"
    );

    set(search, "");
    wake(app);
    assert!(
        owner.publish(tagged_png)
            && paste(app, &owner)
            && count(app, BLANK) == 1
            && count(app, SEED) == 0
            && quiet(app),
        "paste-first must retain only the legacy blank-questions entry"
    );
    assert_eq!(fs::read(&app.config).unwrap(), config);
    app.pump_paste_test(180, |_| false);
    assert!(
        quiet(app),
        "any automatic outbound request is a test failure"
    );
    eprintln!("home seeded image question: guarded_paste=true explicit_result=true original_unicode_range=true filter_restore=true stale_refused=true replacement_blank=true original_restore=true paste_first_blank=true zero_requests=true");
}
