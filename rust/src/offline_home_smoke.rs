//! Hosted-only smoke of native Home input to the offline image report.

use super::*;
use crate::{offline_image::ACTION_LABEL, slow_clipboard_fixture};
use windows_sys::Win32::System::DataExchange::RegisterClipboardFormatW;

impl App {
    pub(in crate::app) fn exercise_home_dropped_jpeg(&mut self, drop: impl Fn(&mut Self, &str) -> bool) -> bool {
        if !self.test || std::env::var_os("QINGDOCK_CI_CAPTURE").is_none()
            || std::env::var("GITHUB_ACTIONS").as_deref() != Ok("true")
            || std::env::var("RUNNER_ENVIRONMENT").as_deref() != Ok("github-hosted")
        { return true; }

        struct Temp(PathBuf);
        impl Drop for Temp {
            fn drop(&mut self) {
                let _ = std::fs::remove_file(self.0.join("owned.JPEG"));
                let _ = std::fs::remove_dir(&self.0);
            }
        }
        let Ok(id) = native::new_shortcut_history_id() else { return false; };
        let root = std::env::temp_dir().join(format!("QingDock-DropJpeg-{id}"));
        if std::fs::create_dir(&root).is_err() { return false; }
        let root = Temp(root);
        // TEMP can be an 8.3 alias. Resolve only the owned fixture directory.
        let Ok(canonical) = std::fs::canonicalize(&root.0) else { return false; };
        let Some(dos) = canonical.to_str().and_then(|path| path.strip_prefix(r"\\?\")) else { return false; };
        let file = std::path::Path::new(dos).join("owned.JPEG");
        if std::fs::write(&file, anywhere_wic::JPEG_FIXTURE).is_err() { return false; }
        let Some(path) = file.to_str() else { return false; };
        let log = std::mem::take(&mut self.log);
        let seq = host_clipboard::launcher_clipboard_sequence();
        let jobs = self.next;
        let wake = MSG { hwnd: self.h, message: WM_NULL, ..unsafe { std::mem::zeroed() } };
        let result = (|| -> Option<bool> {
            if !drop(self, path) || self.home_vision.read.is_some() { return None; }
            set(self.search, "离线检查");
            self.dispatch_native_message(&wake);
            send(self.search, EM_SETSEL, 1, 3);
            let row = self.items.iter().position(|(label, action)|
                label == ACTION_LABEL && matches!(action, Action::OfflineHomeImage))?;
            self.select_row(row);
            let list = self.results.hwnd();
            unsafe { SetFocus(list); }
            if unsafe { GetForegroundWindow() != self.h || GetFocus() != list } { return None; }
            let key = |app: &mut Self, message, l_param| app.dispatch_native_message(&MSG {
                hwnd: list, message, wParam: usize::from(VK_RETURN), lParam: l_param, ..wake
            });
            let up = (3u32 << 30) as i32 as LPARAM | 1;
            key(self, WM_KEYDOWN, 1);
            let down_only = self.home_vision.read.is_none();
            key(self, WM_KEYUP, up);
            let started = self.home_vision.read.is_some();
            // Mutate the native receipt before any worker reply can be
            // dispatched on the UI thread, even if decode has already exited.
            send(self.search, EM_SETSEL, 0, 0);
            let stale_discarded = self.pump_paste_test(1500, |app| app.home_vision.read.is_none())
                && self.view == View::Home && self.log.is_empty();
            if !(down_only && started && stale_discarded) { return Some(false); }
            key(self, WM_KEYDOWN, 1);
            key(self, WM_KEYUP, up);
            let finished = self.pump_paste_test(1500, |app| app.home_vision.read.is_none());
            let report = finished && self.view == View::Log && self.log_process.is_none()
                && self.log_text().starts_with("图片 3×2 · 统计 6 个像素 · 可见平均色 #")
                && get(self.text) == self.log_text();
            let quiet = self.next == jobs && self.busy.is_none()
                && host_clipboard::launcher_clipboard_sequence() == seq;
            Self::record_smoke(format_args!(
                "native JPEG activation: down_only={down_only} started={started} stale_discarded={stale_discarded} report={report} no_send_or_clipboard_change={quiet}"
            ));
            Some(report && quiet)
        })();
        if self.view != View::Home { self.switch(View::Home); }
        self.restore_launcher_draft();
        self.dispatch_native_message(&wake);
        self.log = log;
        result == Some(true)
    }

    pub(in crate::app) fn exercise_home_offline_image(&mut self) -> bool {
        if !self.test || std::env::var_os("QINGDOCK_CI_CAPTURE").is_none()
            || std::env::var("GITHUB_ACTIONS").as_deref() != Ok("true")
            || std::env::var("RUNNER_ENVIRONMENT").as_deref() != Ok("github-hosted")
        { return true; }
        const ORIGINAL: &str = "离线图片前的搜索 🦊 ";
        const FILTER: &str = "离线检查";
        const EXACT_REPORT: &str =
            "图片 2×1 · 统计 2 个像素 · 可见平均色 #C08D9E（按不透明度加权） · 含透明像素 · 仅本地";
        let format = unsafe { RegisterClipboardFormatW(wide("PNG").as_ptr()) };
        if format == 0 { return false; }
        let Ok(Some(mut owner)) = slow_clipboard_fixture::start_data(format, anywhere_wic::PNG_FIXTURE.to_vec())
        else { return false; };
        let ready = self.wait_paste_owner(&mut owner) && owner.owns_clipboard();
        owner.release();
        let wake = MSG { hwnd: self.h, message: WM_NULL, ..unsafe { std::mem::zeroed() } };
        let providers = std::mem::take(&mut self.settings.providers);
        let old_log = std::mem::take(&mut self.log);
        let jobs = self.next;
        let check = (|| -> Option<bool> {
            self.focus();
            set(self.search, ORIGINAL);
            send(self.search, EM_SETSEL, 1, 4);
            self.dispatch_native_message(&wake);
            let paste = |app: &mut App| {
                // Same normal keyboard-origin Clipboard worker; no forged
                // PastedRaster, image metadata, worker result or decoded pixels.
                app.launch_paste(host_clipboard::launcher_clipboard_sequence(), true, true);
                app.pump_paste_test(1200, |s| !s.paste_busy)
                    && app.launcher_object.as_image().is_some_and(|meta|
                        (meta.width(), meta.height(), meta.format()) == (2, 1, crate::host_input::ImageFormat::Png))
            };
            let live_raster = |app: &App| app.pasted_raster().is_some_and(|token| token.is_current());
            let pasted = ready && paste(self)
                && (live_raster(self) || (owner.requested() && paste(self) && live_raster(self)));
            let exact_row = |app: &App| app.items.iter().position(|(name, action)|
                name == ACTION_LABEL && matches!(action, Action::OfflineHomeImage));
            let immediate_row = pasted && exact_row(self).is_some();
            Self::record_smoke(format_args!("home offline image: clipboard_owned={ready} pasted={pasted} immediate_row={immediate_row}"));
            if !immediate_row || self.home_vision.read.is_some() { return None; }
            let before = self.launcher_object.clone();
            let seq = host_clipboard::launcher_clipboard_sequence();
            set(self.search, FILTER);
            send(self.search, EM_SETSEL, 1, 3);
            self.dispatch_native_message(&wake);
            self.select_row(exact_row(self)?);
            let list = self.results.hwnd();
            unsafe { SetFocus(list); }
            if unsafe { GetForegroundWindow() != self.h || GetFocus() != list } || self.search_selection() != (1, 3) {
                return None;
            }
            let key = |app: &mut App, message, l_param| app.dispatch_native_message(&MSG {
                hwnd: list, message, wParam: usize::from(VK_RETURN), lParam: l_param, ..wake
            });
            let idle = |app: &App| app.view == View::Home && app.home_vision.read.is_none()
                && app.log.is_empty() && app.next == jobs && app.busy.is_none();
            key(self, WM_KEYDOWN, 1);
            let down_only = idle(self);
            send(self.search, EM_SETSEL, 0, 0);
            key(self, WM_KEYUP, (3u32 << 30) as i32 as isize | 1);
            let stale = idle(self) && self.search_selection() == (0, 0);
            send(self.search, EM_SETSEL, 1, 3);
            key(self, WM_KEYDOWN, 1);
            self.dispatch_native_message(&MSG { hwnd: list, message: WM_CANCELMODE, ..wake });
            key(self, WM_KEYUP, (3u32 << 30) as i32 as isize | 1);
            let cancelled = idle(self);
            if down_only && stale && cancelled && unsafe { GetFocus() == list } {
                key(self, WM_KEYDOWN, 1);
                key(self, WM_KEYUP, (3u32 << 30) as i32 as isize | 1);
            }
            let settled = self.pump_paste_test(1500, |app| app.home_vision.read.is_none());
            let report = settled && self.view == View::Log && self.log_process.is_none()
                && self.log_text() == EXACT_REPORT && get(self.text) == EXACT_REPORT;
            if report {
                send(self.nav[0], BM_CLICK, 0, 0);
                self.dispatch_native_message(&wake);
            }
            let returned = self.view == View::Home && self.launcher_object == before
                && get(self.search) == FILTER && self.search_selection() == (1, 3) && live_raster(self);
            let clipboard_unchanged = owner.owns_clipboard() && host_clipboard::launcher_clipboard_sequence() == seq;
            let no_send = self.next == jobs && self.busy.is_none()
                && self.anywhere_question.as_ref().is_none_or(|window| window.document().is_none());
            Self::record_smoke(format_args!(
                "home offline image: down_only={down_only} stale={stale} cancelled={cancelled} exact_native_report={report} returned={returned} clipboard_unchanged={clipboard_unchanged} no_send={no_send}"
            ));
            let inspect = down_only && stale && cancelled && report && returned && clipboard_unchanged && no_send;
            Some(inspect && self.exercise_home_png_preparation(&before, seq, jobs) == Some(true)
                && owner.owns_clipboard())
        })();
        if self.view != View::Home { self.switch(View::Home); }
        self.restore_launcher_draft();
        self.dispatch_native_message(&wake);
        let restored = self.launcher_object.kind() == InputKind::None && get(self.search) == ORIGINAL
            && self.search_selection() == (1, 4);
        let cleaned = owner.finish();
        self.log = old_log;
        self.settings.providers = providers;
        Self::record_smoke(format_args!("home offline image: draft_restored={restored} clipboard_fixture_cleaned={cleaned}"));
        check == Some(true) && restored && cleaned
    }

    fn exercise_home_png_preparation(&mut self, object: &HostInput, seq: u32, jobs: u64) -> Option<bool> {
        const FILTER: &str = "压缩 PNG";
        const RANGE: (u32, u32) = (1, 3);
        let mode = HomePngMode::CompressPng;
        let wake = MSG { hwnd: self.h, message: WM_NULL, ..unsafe { std::mem::zeroed() } };
        let quiet = |app: &App| app.next == jobs && app.busy.is_none()
            && host_clipboard::launcher_clipboard_sequence() == seq;
        set(self.search, FILTER);
        self.dispatch_native_message(&wake);
        send(self.search, EM_SETSEL, RANGE.0 as usize, RANGE.1 as isize);
        let row = self.items.iter().position(|(label, item)| label == mode.label()
            && matches!(item, Action::PrepareHomePng(found) if *found == mode))?;
        self.select_row(row);
        let field = self.results.hwnd();
        let more = self.more;
        unsafe { SetFocus(field); }
        if unsafe { GetForegroundWindow() != self.h || GetFocus() != field || IsWindowVisible(more) == 0 } { return None; }
        let key = |app: &mut App, message, l_param| app.dispatch_native_message(&MSG {
            hwnd: field, message, wParam: usize::from(VK_RETURN), lParam: l_param, ..wake
        });
        let no_prepare = |app: &App| app.view == View::Home && app.home_vision.read.is_none()
            && app.image_copy_report.is_none() && quiet(app);
        let up = (3u32 << 30) as i32 as LPARAM | 1;
        key(self, WM_KEYDOWN, 1);
        let down_only = no_prepare(self);
        // An actual round trip outside Search must retire the same-row authority.
        let moved = unsafe {
            SetFocus(more);
            let away = GetFocus() == more;
            SetFocus(field);
            away && GetFocus() == field
        };
        key(self, WM_KEYUP, up);
        let stale_focus = moved && no_prepare(self);
        if down_only && stale_focus {
            key(self, WM_KEYDOWN, 1);
            key(self, WM_KEYUP, up);
        }
        let settled = self.pump_paste_test(1500, |app| app.home_vision.read.is_none());
        let prepared_only = settled && self.view == View::Log && self.log_process.is_none()
            && quiet(self) && self.image_copy_report.as_ref().is_some_and(|report|
                !report.is_conversion && report.format == anywhere_wic::LocalCopyFormat::Png
                    && report.home.as_ref().is_some_and(|return_to| return_to.raster.is_current())
                    && report.summary.starts_with("原图：2 × 1，")
                    && report.image.as_ref().is_none_or(|png| png.len() < anywhere_wic::PNG_FIXTURE.len())
                    && unsafe { (IsWindowVisible(self.buttons[2]) != 0) == report.image.is_some() });
        if prepared_only {
            self.dispatch_native_message(&MSG { hwnd: self.text, message: WM_KEYDOWN,
                wParam: usize::from(VK_ESCAPE), lParam: 1, ..wake });
        }
        let back = self.view == View::Home && self.image_copy_report.is_none()
            && get(self.search) == FILTER && self.search_selection() == RANGE && &self.launcher_object == object
            && self.items.get(self.selected_row() as usize).is_some_and(|(_, item)|
                matches!(item, Action::PrepareHomePng(found) if *found == mode))
            && unsafe { GetForegroundWindow() == self.h && GetFocus() == self.results.hwnd() };
        Self::record_smoke(format_args!(
            "home PNG preparation: down_only={down_only} stale_focus_refused={stale_focus} prepared_only={prepared_only} back_exact={back} clipboard_and_job_unchanged={}", quiet(self)
        ));
        Some(down_only && stale_focus && prepared_only && back && quiet(self))
    }
}
