//! An isolated GitHub-hosted CI owner for a genuinely delayed CF_UNICODETEXT.
use crate::native;
use std::{
    cell::RefCell,
    ptr::{null, null_mut},
    sync::{
        atomic::{AtomicBool, Ordering},
        mpsc::{self, Receiver, Sender, TryRecvError},
        Arc,
    },
    thread,
    time::{Duration, Instant},
};
use windows_sys::Win32::{
    Foundation::{GlobalFree, HWND, LPARAM, LRESULT, WPARAM},
    System::{
        DataExchange::{
            CloseClipboard, EmptyClipboard, GetClipboardOwner, IsClipboardFormatAvailable,
            OpenClipboard, SetClipboardData,
        },
        LibraryLoader::GetModuleHandleW,
        Memory::{GlobalAlloc, GlobalLock, GlobalUnlock, GMEM_MOVEABLE},
    },
    UI::WindowsAndMessaging::*,
};

const CF_UNICODETEXT: u32 = 13;
const RENDER_LIMIT: Duration = Duration::from_secs(5);

struct Renderer {
    text: Vec<u16>,
    asked: Option<Sender<()>>,
    release: Option<Receiver<()>>,
    rendered: bool,
}
thread_local! {
    static RENDERER: RefCell<Option<Renderer>> = const { RefCell::new(None) };
}

pub struct Fixture {
    owner: Option<usize>,
    startup: Receiver<Result<usize, &'static str>>,
    stop: Arc<AtomicBool>,
    asked: Receiver<()>,
    release: Option<Sender<()>>,
    done: Receiver<bool>,
    saw_request: bool,
}

impl Fixture {
    /// Poll while dispatching UI messages: EmptyClipboard can notify the
    /// previous owner synchronously, and that owner may be the launcher.
    pub fn ready(&mut self) -> Result<bool, &'static str> {
        if self.owner.is_some() { return Ok(true); }
        match self.startup.try_recv() {
            Ok(Ok(owner)) => { self.owner = Some(owner); Ok(true) }
            Ok(Err(error)) => Err(error),
            Err(TryRecvError::Empty) => Ok(false),
            Err(TryRecvError::Disconnected) => Err("delayed clipboard owner thread exited"),
        }
    }

    /// True once Windows actually asked this owner to render the Unicode format.
    pub fn requested(&mut self) -> bool {
        self.saw_request |= self.asked.try_recv().is_ok();
        self.saw_request
    }

    /// Allow the waiting WM_RENDERFORMAT to publish the synthetic string.
    pub fn release(&mut self) {
        if let Some(tx) = self.release.take() {
            let _ = tx.send(());
        }
    }

    /// Unblock rendering and confirm the owner thread performed cleanup.
    /// Only use after the responsiveness test; this bounded wait can block.
    pub fn finish(mut self) -> bool {
        self.close();
        self.done.recv_timeout(Duration::from_millis(600)).unwrap_or(false)
    }

    fn close(&mut self) {
        self.stop.store(true, Ordering::Release);
        self.release();
        let _ = self.ready();
        if let Some(owner) = self.owner.take() {
            unsafe { PostMessageW(owner as HWND, WM_CLOSE, 0, 0); }
        }
    }
}

impl Drop for Fixture {
    fn drop(&mut self) {
        self.close();
    }
}

/// Never changes the clipboard on a normal user or self-hosted runner session.
pub fn start(text: &str) -> Result<Option<Fixture>, &'static str> {
    if std::env::var_os("QINGDOCK_CI_CAPTURE").is_none()
        || std::env::var("GITHUB_ACTIONS").as_deref() != Ok("true")
        || std::env::var("RUNNER_ENVIRONMENT").as_deref() != Ok("github-hosted")
    {
        return Ok(None);
    }
    if text.is_empty() || text.len() > 8192 || text.contains('\0') {
        return Err("invalid synthetic clipboard fixture text");
    }
    let (ready, startup) = mpsc::sync_channel(1);
    let (asked_tx, asked) = mpsc::channel();
    let (release_tx, release_rx) = mpsc::channel();
    let (done_tx, done) = mpsc::sync_channel(1);
    let renderer = Renderer {
        text: native::wide(text),
        asked: Some(asked_tx),
        release: Some(release_rx),
        rendered: false,
    };
    let stop = Arc::new(AtomicBool::new(false));
    let thread_stop = stop.clone();
    thread::Builder::new()
        .name("qingdock-ci-clipboard-owner".into())
        .spawn(move || run(renderer, ready, done_tx, thread_stop))
        .map_err(|_| "could not start delayed clipboard owner thread")?;
    Ok(Some(Fixture {
        owner: None,
        startup,
        stop,
        asked,
        release: Some(release_tx),
        done,
        saw_request: false,
    }))
}

fn run(renderer: Renderer, ready: mpsc::SyncSender<Result<usize, &'static str>>, done: mpsc::SyncSender<bool>, stop: Arc<AtomicBool>) {
    unsafe {
        let instance = GetModuleHandleW(null());
        let class = native::wide("QingDockCiDelayedClipboardOwner");
        let wc = WNDCLASSW {
            lpfnWndProc: Some(wnd),
            hInstance: instance,
            lpszClassName: class.as_ptr(),
            ..std::mem::zeroed()
        };
        if RegisterClassW(&wc) == 0 {
            let _ = ready.send(Err("could not register delayed clipboard owner window"));
            return;
        }
        RENDERER.with(|state| *state.borrow_mut() = Some(renderer));
        let owner = CreateWindowExW(
            0, class.as_ptr(), null(), 0, 0, 0, 0, 0,
            null_mut(), null_mut(), instance, null(),
        );
        if owner.is_null() {
            let _ = ready.send(Err("could not create delayed clipboard owner window"));
            UnregisterClassW(class.as_ptr(), instance);
            return;
        }
        if install_delayed(owner) {
            if ready.send(Ok(owner as usize)).is_ok() && !stop.load(Ordering::Acquire) {
                let mut msg: MSG = std::mem::zeroed();
                while GetMessageW(&mut msg, null_mut(), 0, 0) > 0 {
                    DispatchMessageW(&msg);
                }
            }
        } else {
            let _ = ready.send(Err("could not install delayed Unicode clipboard format"));
        }
        let clean = clear_only_if_owned(owner);
        if clean {
            RENDERER.with(|state| { state.borrow_mut().take(); });
        }
        DestroyWindow(owner);
        UnregisterClassW(class.as_ptr(), instance);
        let _ = done.send(clean);
    }
}

unsafe fn install_delayed(owner: HWND) -> bool {
    let until = Instant::now() + Duration::from_millis(350);
    loop {
        if OpenClipboard(owner) != 0 {
            let installed = if EmptyClipboard() != 0 {
                // A NULL data handle registers a delayed format. Do not call
                // GetClipboardData here: we would ask our own blocked thread to render.
                SetClipboardData(CF_UNICODETEXT, null_mut());
                // The returned handle is NULL even when delayed registration
                // succeeds. The format and owner are the positive checks.
                GetClipboardOwner() == owner && IsClipboardFormatAvailable(CF_UNICODETEXT) != 0
            } else {
                false
            };
            CloseClipboard();
            return installed;
        }
        if Instant::now() >= until { return false; }
        thread::sleep(Duration::from_millis(10));
    }
}

unsafe fn clear_only_if_owned(owner: HWND) -> bool {
    let until = Instant::now() + Duration::from_millis(400);
    loop {
        if GetClipboardOwner() != owner { return true; }
        if OpenClipboard(owner) != 0 {
            let clean = GetClipboardOwner() != owner || EmptyClipboard() != 0;
            CloseClipboard();
            return clean;
        }
        if Instant::now() >= until { return false; }
        thread::sleep(Duration::from_millis(10));
    }
}

unsafe fn publish(text: &[u16]) -> bool {
    let data = GlobalAlloc(GMEM_MOVEABLE, std::mem::size_of_val(text));
    if data.is_null() { return false; }
    let target = GlobalLock(data);
    if target.is_null() {
        GlobalFree(data);
        return false;
    }
    std::ptr::copy_nonoverlapping(text.as_ptr(), target.cast::<u16>(), text.len());
    GlobalUnlock(data);
    if SetClipboardData(CF_UNICODETEXT, data).is_null() {
        GlobalFree(data);
        false
    } else {
        true
    }
}

fn render(wait: bool) {
    // Take the state out before Win32 calls that can invoke another WndProc.
    let Some(mut state) = RENDERER.with(|cell| cell.borrow_mut().take()) else { return; };
    if !state.rendered {
        if wait {
            if let Some(asked) = state.asked.take() { let _ = asked.send(()); }
            if let Some(release) = state.release.take() { let _ = release.recv_timeout(RENDER_LIMIT); }
        }
        state.rendered = unsafe { publish(&state.text) };
    }
    RENDERER.with(|cell| *cell.borrow_mut() = Some(state));
}

unsafe extern "system" fn wnd(owner: HWND, msg: u32, w: WPARAM, l: LPARAM) -> LRESULT {
    match msg {
        WM_RENDERFORMAT if w == CF_UNICODETEXT as usize => {
            // The requesting process already has the clipboard open.
            render(true);
            0
        }
        WM_RENDERALLFORMATS => {
            // This is a different protocol: open it and recheck ownership.
            if OpenClipboard(owner) != 0 {
                if GetClipboardOwner() == owner { render(false); }
                CloseClipboard();
            }
            0
        }
        WM_CLOSE => {
            PostQuitMessage(0);
            0
        }
        _ => DefWindowProcW(owner, msg, w, l),
    }
}
