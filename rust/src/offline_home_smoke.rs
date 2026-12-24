//! Hosted-only smoke of native Home input to the offline image report.

use super::*;
use crate::{offline_image::ACTION_LABEL, slow_clipboard_fixture};
use windows_sys::Win32::System::DataExchange::RegisterClipboardFormatW;

impl App {
    pub(in crate::app) fn exercise_home_dropped_jpeg(
        &mut self,
        drop: impl Fn(&mut Self, &str) -> bool,
    ) -> bool {
        if !self.test
            || std::env::var_os("QINGDOCK_CI_CAPTURE").is_none()
            || std::env::var("GITHUB_ACTIONS").as_deref() != Ok("true")
            || std::env::var("RUNNER_ENVIRONMENT").as_deref() != Ok("github-hosted")
        {
            return true;
        }

        struct Temp(PathBuf);
        impl Drop for Temp {
            fn drop(&mut self) {
                let _ = std::fs::remove_file(self.0.join("owned.JPEG"));
                let _ = std::fs::remove_dir(&self.0);
            }
        }
        let Ok(id) = native::new_shortcut_history_id() else {
            return false;
        };
        let root = std::env::temp_dir().join(format!("QingDock-DropJpeg-{id}"));
        if std::fs::create_dir(&root).is_err() {
            return false;
        }
        let root = Temp(root);
        // TEMP can be an 8.3 alias. Resolve only the owned fixture directory.
        let Ok(canonical) = std::fs::canonicalize(&root.0) else {
            return false;
        };
        let Some(dos) = canonical
            .to_str()
            .and_then(|path| path.strip_prefix(r"\\?\"))
        else {
            return false;
        };
        let file = std::path::Path::new(dos).join("owned.JPEG");
        if std::fs::write(&file, anywhere_wic::JPEG_FIXTURE).is_err() {
            return false;
        }
        let Some(path) = file.to_str() else {
            return false;
        };
        let log = std::mem::take(&mut self.log);
        let seq = host_clipboard::launcher_clipboard_sequence();
        let jobs = self.next;
        let wake = MSG {
            hwnd: self.h,
            message: WM_NULL,
            ..unsafe { std::mem::zeroed() }
        };
        let exact_row = |app: &Self| {
            app.items.iter().position(|(label, action)| {
                label == ACTION_LABEL && matches!(action, Action::OfflineHomeImage)
            })
        };
        let mut stage = "drop";
        let result = (|| -> Option<bool> {
            if !drop(self, path) || self.home_vision.read.is_some() {
                return None;
            }
            stage = "select";
            set(self.search, "离线检查");
            self.dispatch_native_message(&wake);
            send(self.search, EM_SETSEL, 1, 3);
            self.select_row(exact_row(self)?);
            let list = self.results.hwnd();
            unsafe {
                SetFocus(list);
            }
            if unsafe { GetForegroundWindow() != self.h || GetFocus() != list } {
                return None;
            }
            stage = "stale-first-read";
            let key = |app: &mut Self, list, message, l_param| {
                app.dispatch_native_message(&MSG {
                    hwnd: list,
                    message,
                    wParam: usize::from(VK_RETURN),
                    lParam: l_param,
                    ..wake
                })
            };
            let up = (3u32 << 30) as i32 as LPARAM | 1;
            key(self, list, WM_KEYDOWN, 1);
            let down_only = self.home_vision.read.is_none();
            key(self, list, WM_KEYUP, up);
            let started = self.home_vision.read.is_some();
            // Mutate the native receipt before any worker reply can be
            // dispatched on the UI thread, even if decode has already exited.
            send(self.search, EM_SETSEL, 0, 0);
            let stale_discarded = self.pump_paste_test(1500, |app| app.home_vision.read.is_none())
                && self.view == View::Home
                && self.log.is_empty();
            stage = "fresh-first-read";
            if !(down_only && started && stale_discarded) {
                Self::record_smoke(format_args!("native JPEG activation: down_only={down_only} started={started} stale_discarded={stale_discarded} report=false"));
                return Some(false);
            }
            // Read the range owned by this exact activation; a platform edit is
            // allowed to adjust a zero caret when its native focus changes.
            let expected_range = self.search_selection();
            key(self, list, WM_KEYDOWN, 1);
            key(self, list, WM_KEYUP, up);
            let finished = self.pump_paste_test(1500, |app| app.home_vision.read.is_none());
            let report = finished
                && self.view == View::Log
                && self.log_process.is_none()
                && self
                    .log_text()
                    .starts_with("图片 3×2 · 统计 6 个像素 · 可见平均色 #")
                && get(self.text) == self.log_text();
            let quiet_first = self.next == jobs
                && self.busy.is_none()
                && self.home_vision.read.is_none()
                && host_clipboard::launcher_clipboard_sequence() == seq;
            Self::record_smoke(format_args!(
                "native JPEG activation: down_only={down_only} started={started} stale_discarded={stale_discarded} report={report} no_send_or_clipboard_change={quiet_first}"
            ));
            stage = "first-escape";
            let old_drop = self.launcher_draft.as_ref()?.native_drop?;
            if report {
                self.dispatch_native_message(&MSG {
                    hwnd: self.text,
                    message: WM_KEYDOWN,
                    wParam: usize::from(VK_ESCAPE),
                    lParam: 1,
                    ..wake
                });
            }
            let view_home = self.view == View::Home && self.home_image_inspection.is_none();
            let source_exact = self.launcher_draft.as_ref()?.native_drop == Some(old_drop)
                && self
                    .launcher_object
                    .as_files()
                    .is_some_and(|f| f == [file.clone()]);
            let query_exact =
                get(self.search) == "离线检查" && self.search_selection() == expected_range;
            let selected_exact = self
                .items
                .get(self.selected_row() as usize)
                .is_some_and(|(_, act)| matches!(act, Action::OfflineHomeImage));
            let focus_exact = unsafe {
                IsWindowVisible(self.h) != 0
                    && GetForegroundWindow() == self.h
                    && GetFocus() == self.results.hwnd()
            };
            let escaped = view_home && source_exact && query_exact && selected_exact && focus_exact;
            Self::record_smoke(format_args!(
                "home JPEG first escape: home={view_home} source={source_exact} query_range={query_exact} selected={selected_exact} focus={focus_exact}"
            ));
            stage = "reopen";
            if escaped {
                self.launcher_hotkey();
                self.launcher_hotkey();
            }
            let reopens_home = escaped
                && self.view == View::Home
                && self.home_image_inspection.is_none()
                && unsafe { IsWindowVisible(self.h) != 0 };
            Self::record_smoke(format_args!(
                "home JPEG launcher reopen: home_visible={reopens_home}"
            ));
            if !reopens_home {
                return Some(false);
            }
            // Reopening intentionally focuses Search. Explicitly choose the
            // current native row before beginning the separate negative test.
            stage = "fresh-second-read";
            self.dispatch_native_message(&wake);
            self.select_row(exact_row(self)?);
            let list = self.results.hwnd();
            unsafe {
                SetFocus(list);
            }
            if unsafe { GetForegroundWindow() != self.h || GetFocus() != list } {
                return None;
            }
            key(self, list, WM_KEYDOWN, 1);
            key(self, list, WM_KEYUP, up);
            let started_again = self.home_vision.read.is_some();
            let report_again = self.pump_paste_test(1500, |app| app.home_vision.read.is_none())
                && self.view == View::Log
                && self.home_image_inspection.is_some();
            Self::record_smoke(format_args!(
                "home JPEG second inspection: started={started_again} report={report_again}"
            ));
            if !(started_again && report_again) {
                return Some(false);
            }
            stage = "replacement";
            // Inject an object substitution behind the report to exercise
            // the return receipt's negative condition. A real WM_DROPFILES
            // cannot be accepted while this report (not Home) is visible.
            let input = HostInput::files(vec![file.clone()]).ok()?;
            self.apply_launcher_object_with_raster(
                input,
                None,
                None,
                LauncherObjectOrigin::ActiveNativeDrop,
                false,
            );
            let newer = self.launcher_draft.as_ref()?.native_drop?;
            set(self.search, "新对象筛选");
            send(self.search, EM_SETSEL, 2, 4);
            send(self.nav[0], BM_CLICK, 0, 0);
            self.dispatch_native_message(&wake);
            let replacement_preserved = newer != old_drop
                && self.view == View::Home
                && self.home_image_inspection.is_none()
                && self.launcher_draft.as_ref()?.native_drop == Some(newer)
                && get(self.search) == "新对象筛选";
            let quiet = self.next == jobs
                && self.busy.is_none()
                && self.home_vision.read.is_none()
                && host_clipboard::launcher_clipboard_sequence() == seq;
            Self::record_smoke(format_args!(
                "home image inspection JPEG return: escape_exact={escaped} hotkey_reopens_home={reopens_home} replacement_preserved={replacement_preserved} no_send_or_clipboard_change={quiet}"
            ));
            Some(report && escaped && reopens_home && replacement_preserved && quiet_first && quiet)
        })();
        if result != Some(true) {
            Self::record_smoke(format_args!("home JPEG return fixture stopped at {stage}"));
        }
        if self.view != View::Home {
            self.switch(View::Home);
        }
        self.restore_launcher_draft();
        self.dispatch_native_message(&wake);
        self.log = log;
        result == Some(true)
    }

    pub(in crate::app) fn exercise_home_dropped_image_copy(
        &mut self,
        drop: impl Fn(&mut Self, &[&str]) -> bool,
    ) -> bool {
        if !self.test
            || std::env::var_os("QINGDOCK_CI_CAPTURE").is_none()
            || std::env::var("GITHUB_ACTIONS").as_deref() != Ok("true")
            || std::env::var("RUNNER_ENVIRONMENT").as_deref() != Ok("github-hosted")
        {
            return true;
        }

        struct Temp(PathBuf);
        impl Drop for Temp {
            fn drop(&mut self) {
                for name in ["owned.png", "owned.jpeg", "invalid.png"] {
                    let _ = std::fs::remove_file(self.0.join(name));
                }
                let _ = std::fs::remove_dir(&self.0);
            }
        }
        let Ok(id) = native::new_shortcut_history_id() else {
            return false;
        };
        let root = std::env::temp_dir().join(format!("QingDock-DropCopy-{id}"));
        if std::fs::create_dir(&root).is_err() {
            return false;
        }
        let root = Temp(root);
        let Ok(canonical) = std::fs::canonicalize(&root.0) else {
            return false;
        };
        let Some(dos) = canonical
            .to_str()
            .and_then(|path| path.strip_prefix(r"\\?\"))
        else {
            return false;
        };
        let folder = PathBuf::from(dos);
        let png = folder.join("owned.png");
        let jpeg = folder.join("owned.jpeg");
        let invalid = folder.join("invalid.png");

        // A known benign text chunk keeps the fixture output strictly smaller
        // independently of Windows encoder settings; the source pixels are unchanged.
        let png_fixture = anywhere_wic::PNG_FIXTURE;
        let mut png_bytes = png_fixture[..33].to_vec();
        png_bytes.extend_from_slice(&1544u32.to_be_bytes());
        png_bytes.extend_from_slice(b"tEXtComment\0");
        png_bytes.extend_from_slice(&[b'X'; 1536]);
        png_bytes.extend_from_slice(&0x0522912eu32.to_be_bytes());
        png_bytes.extend_from_slice(&png_fixture[33..]);
        // Owned IFD0 description plus Orientation 6; the output must be 2×3.
        let mut exif = b"Exif\0\0II*\0\x08\0\0\0\x02\0".to_vec();
        exif.extend_from_slice(b"\x0e\x01\x02\0\0\x10\0\0\x26\0\0\0");
        exif.extend_from_slice(b"\x12\x01\x03\0\x01\0\0\0\x06\0\0\0\0\0\0\0");
        exif.extend_from_slice(&[b'Q'; 4095]);
        exif.push(0);
        let jpeg_fixture = anywhere_wic::JPEG_FIXTURE;
        let mut jpeg_bytes = jpeg_fixture[..20].to_vec();
        jpeg_bytes.extend_from_slice(&[0xff, 0xe1]);
        jpeg_bytes.extend_from_slice(&((exif.len() + 2) as u16).to_be_bytes());
        jpeg_bytes.extend_from_slice(&exif);
        jpeg_bytes.extend_from_slice(&jpeg_fixture[20..]);
        if std::fs::write(&png, &png_bytes).is_err()
            || std::fs::write(&jpeg, &jpeg_bytes).is_err()
            || std::fs::write(&invalid, b"not a PNG").is_err()
        {
            return false;
        }

        use anywhere_wic::LocalCopyFormat::{Jpeg, Png};
        const FILTER: &str = "压缩";
        const RANGE: (u32, u32) = (0, 1);
        let seq = host_clipboard::launcher_clipboard_sequence();
        let jobs = self.next;
        let wake = MSG {
            hwnd: self.h,
            message: WM_NULL,
            ..unsafe { std::mem::zeroed() }
        };
        let compression_row = |app: &Self, format| {
            app.items.iter().position(|(label, action)| {
                matches!(action, Action::PrepareDroppedImageCopy(found) if *found == format)
                    && label == &format.action_label()
            })
        };
        let ask = |app: &mut Self, format| -> Option<HWND> {
            set(app.search, FILTER);
            app.dispatch_native_message(&wake);
            send(app.search, EM_SETSEL, RANGE.0 as usize, RANGE.1 as isize);
            app.select_row(compression_row(app, format)?);
            let field = app.results.hwnd();
            unsafe {
                SetFocus(field);
            }
            (unsafe { GetForegroundWindow() == app.h && GetFocus() == field }).then_some(field)
        };
        let key = |app: &mut Self, field, message, l_param| {
            app.dispatch_native_message(&MSG {
                hwnd: field,
                message,
                wParam: usize::from(VK_RETURN),
                lParam: l_param,
                ..wake
            })
        };
        let up = (3u32 << 30) as i32 as LPARAM | 1;
        let settled =
            |app: &mut Self| app.pump_paste_test(2400, |app| app.home_vision.read.is_none());
        let result = (|| -> Option<bool> {
            let (p, j, i) = (png.to_str()?, jpeg.to_str()?, invalid.to_str()?);
            if !drop(self, &[j, p]) {
                return None;
            }
            let mixed = compression_row(self, Png).is_none()
                && compression_row(self, Jpeg).is_none()
                && self
                    .launcher_object
                    .as_files()
                    .is_some_and(|paths| paths == [jpeg.clone(), png.clone()])
                && self.home_vision.read.is_none();
            if !drop(self, &[p]) {
                return None;
            }
            let discovered =
                compression_row(self, Png).is_some() && self.home_vision.read.is_none();
            let field = ask(self, Png)?;
            key(self, field, WM_KEYDOWN, 1);
            let down_only = self.home_vision.read.is_none();
            key(self, field, WM_KEYUP, up);
            let started = self.home_vision.read.is_some();
            let prior_drop = self.launcher_draft.as_ref()?.native_drop?;
            // A fresh drop of the very same path invalidates in-flight work.
            if !drop(self, &[p]) {
                return None;
            }
            let stale = started
                && self.launcher_draft.as_ref()?.native_drop? != prior_drop
                && settled(self)
                && self.view == View::Home
                && self.image_copy_report.is_none();

            let mut both = true;
            for (path, format, input, dimensions) in [
                (p, Png, &png_bytes, "2 × 1"),
                (j, Jpeg, &jpeg_bytes, "2 × 3"),
            ] {
                if !drop(self, &[path]) {
                    return None;
                }
                let object = self.launcher_object.clone();
                let id = self.launcher_draft.as_ref()?.native_drop?;
                let field = ask(self, format)?;
                key(self, field, WM_KEYDOWN, 1);
                key(self, field, WM_KEYUP, up);
                let report = settled(self)
                    && self.view == View::Log
                    && self.image_copy_report.as_ref().is_some_and(|report| {
                        !report.is_conversion
                            && report.format == format
                            && report
                                .home
                                .as_ref()
                                .is_some_and(|home| home.source == HomeImageSource::Drop(id))
                            && report
                                .summary
                                .contains(&format!("{dimensions}，{} 字节", input.len()))
                            && report
                                .image
                                .as_ref()
                                .is_some_and(|bytes| bytes.len() < input.len())
                    })
                    && unsafe { IsWindowVisible(self.buttons[2]) != 0 };
                if !report {
                    return Some(false);
                }
                self.dispatch_native_message(&MSG {
                    hwnd: self.text,
                    message: WM_KEYDOWN,
                    wParam: usize::from(VK_ESCAPE),
                    lParam: 1,
                    ..wake
                });
                both &= self.view == View::Home
                    && self.image_copy_report.is_none()
                    && self.launcher_object == object
                    && get(self.search) == FILTER
                    && self.search_selection() == RANGE
                    && compression_row(self, format) == usize::try_from(self.selected_row()).ok()
                    && unsafe { GetFocus() == self.results.hwnd() }
                    && std::fs::read(path).is_ok_and(|bytes| &bytes == input);
            }

            if !drop(self, &[i]) {
                return None;
            }
            let field = ask(self, Png)?;
            key(self, field, WM_KEYDOWN, 1);
            key(self, field, WM_KEYUP, up);
            let invalid = self.home_vision.read.is_some()
                && settled(self)
                && self.view == View::Home
                && self.image_copy_report.is_none();
            let quiet = self.next == jobs
                && self.busy.is_none()
                && host_clipboard::launcher_clipboard_sequence() == seq;
            Self::record_smoke(format_args!(
                "native image copy: whole_group_refused={mixed} discovery_inert={discovered} keydown_inert={down_only} redrop_revoked={stale} png_jpeg_back_exact={both} invalid_refused={invalid} no_send_or_clipboard_change={quiet}"
            ));
            Some(mixed && discovered && down_only && stale && both && invalid && quiet)
        })();
        if self.view != View::Home {
            self.switch(View::Home);
        }
        self.restore_launcher_draft();
        self.dispatch_native_message(&wake);
        result == Some(true)
    }

    pub(in crate::app) fn exercise_home_offline_image(&mut self) -> bool {
        if !self.test
            || std::env::var_os("QINGDOCK_CI_CAPTURE").is_none()
            || std::env::var("GITHUB_ACTIONS").as_deref() != Ok("true")
            || std::env::var("RUNNER_ENVIRONMENT").as_deref() != Ok("github-hosted")
        {
            return true;
        }
        const ORIGINAL: &str = "离线图片前的搜索 🦊 ";
        const FILTER: &str = "离线检查";
        const EXACT_REPORT: &str =
            "图片 2×1 · 统计 2 个像素 · 可见平均色 #C08D9E（按不透明度加权） · 含透明像素 · 仅本地";
        let format = unsafe { RegisterClipboardFormatW(wide("PNG").as_ptr()) };
        if format == 0 {
            return false;
        }
        let Ok(Some(mut owner)) =
            slow_clipboard_fixture::start_data(format, anywhere_wic::PNG_FIXTURE.to_vec())
        else {
            return false;
        };
        let ready = self.wait_paste_owner(&mut owner) && owner.owns_clipboard();
        owner.release();
        let mut owner = Some(owner);
        let mut original_cleaned = false;
        let wake = MSG {
            hwnd: self.h,
            message: WM_NULL,
            ..unsafe { std::mem::zeroed() }
        };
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
                    && app.launcher_object.as_image().is_some_and(|meta| {
                        (meta.width(), meta.height(), meta.format())
                            == (2, 1, crate::host_input::ImageFormat::Png)
                    })
            };
            let live_raster =
                |app: &App| app.pasted_raster().is_some_and(|token| token.is_current());
            let producer = owner.as_mut()?;
            let pasted = ready
                && paste(self)
                && (live_raster(self)
                    || (producer.requested() && paste(self) && live_raster(self)));
            let exact_row = |app: &App| {
                app.items.iter().position(|(name, action)| {
                    name == ACTION_LABEL && matches!(action, Action::OfflineHomeImage)
                })
            };
            let immediate_row = pasted && exact_row(self).is_some();
            Self::record_smoke(format_args!("home offline image: clipboard_owned={ready} pasted={pasted} immediate_row={immediate_row}"));
            if !immediate_row || self.home_vision.read.is_some() {
                return None;
            }
            let before = self.launcher_object.clone();
            let seq = host_clipboard::launcher_clipboard_sequence();
            set(self.search, FILTER);
            send(self.search, EM_SETSEL, 1, 3);
            self.dispatch_native_message(&wake);
            self.select_row(exact_row(self)?);
            let list = self.results.hwnd();
            unsafe {
                SetFocus(list);
            }
            if unsafe { GetForegroundWindow() != self.h || GetFocus() != list }
                || self.search_selection() != (1, 3)
            {
                return None;
            }
            let key = |app: &mut App, message, l_param| {
                app.dispatch_native_message(&MSG {
                    hwnd: list,
                    message,
                    wParam: usize::from(VK_RETURN),
                    lParam: l_param,
                    ..wake
                })
            };
            let idle = |app: &App| {
                app.view == View::Home
                    && app.home_vision.read.is_none()
                    && app.log.is_empty()
                    && app.next == jobs
                    && app.busy.is_none()
            };
            key(self, WM_KEYDOWN, 1);
            let down_only = idle(self);
            send(self.search, EM_SETSEL, 0, 0);
            key(self, WM_KEYUP, (3u32 << 30) as i32 as isize | 1);
            let stale = idle(self) && self.search_selection() == (0, 0);
            send(self.search, EM_SETSEL, 1, 3);
            key(self, WM_KEYDOWN, 1);
            self.dispatch_native_message(&MSG {
                hwnd: list,
                message: WM_CANCELMODE,
                ..wake
            });
            key(self, WM_KEYUP, (3u32 << 30) as i32 as isize | 1);
            let cancelled = idle(self);
            if down_only && stale && cancelled && unsafe { GetFocus() == list } {
                key(self, WM_KEYDOWN, 1);
                key(self, WM_KEYUP, (3u32 << 30) as i32 as isize | 1);
            }
            let settled = self.pump_paste_test(1500, |app| app.home_vision.read.is_none());
            let report = settled
                && self.view == View::Log
                && self.log_process.is_none()
                && self.log_text() == EXACT_REPORT
                && get(self.text) == EXACT_REPORT;
            if report {
                send(self.nav[0], BM_CLICK, 0, 0);
                self.dispatch_native_message(&wake);
            }
            let returned = self.view == View::Home
                && self.home_image_inspection.is_none()
                && self.launcher_object == before
                && get(self.search) == FILTER
                && self.search_selection() == (1, 3)
                && live_raster(self)
                && self
                    .items
                    .get(self.selected_row() as usize)
                    .is_some_and(|(_, act)| matches!(act, Action::OfflineHomeImage))
                && unsafe { GetForegroundWindow() == self.h && GetFocus() == self.results.hwnd() };
            let clipboard_unchanged =
                producer.owns_clipboard() && host_clipboard::launcher_clipboard_sequence() == seq;
            let no_send = self.next == jobs
                && self.busy.is_none()
                && self
                    .anywhere_question
                    .as_ref()
                    .is_none_or(|window| window.document().is_none());
            Self::record_smoke(format_args!(
                "home offline image: down_only={down_only} stale={stale} cancelled={cancelled} exact_native_report={report} returned={returned} clipboard_unchanged={clipboard_unchanged} no_send={no_send}"
            ));
            let inspect = down_only
                && stale
                && cancelled
                && report
                && returned
                && clipboard_unchanged
                && no_send;
            if !inspect
                || self.exercise_home_png_preparation(&before, seq, jobs) != Some(true)
                || !producer.owns_clipboard()
            {
                return Some(false);
            }
            set(self.search, FILTER);
            self.dispatch_native_message(&wake);
            self.select_row(exact_row(self)?);
            let list = self.results.hwnd();
            unsafe {
                SetFocus(list);
            }
            let activate = |app: &mut App, message, l_param| {
                app.dispatch_native_message(&MSG {
                    hwnd: list,
                    message,
                    lParam: l_param,
                    wParam: usize::from(VK_RETURN),
                    ..wake
                })
            };
            activate(self, WM_KEYDOWN, 1);
            activate(self, WM_KEYUP, (3u32 << 30) as i32 as LPARAM | 1);
            let reopened = self.pump_paste_test(1500, |app| app.home_vision.read.is_none())
                && self.view == View::Log
                && self.home_image_inspection.is_some();
            if !reopened {
                return Some(false);
            }

            // Finish (and unregister) the first fixture's process-wide
            // owner class after the real PNG report opens. Two producers
            // cannot simultaneously register QingDockCiDelayedClipboardOwner.
            original_cleaned = owner.take()?.finish();
            if !original_cleaned || host_clipboard::launcher_clipboard_sequence() == seq {
                Self::record_smoke(format_args!("home PNG fixture turnover: original_cleaned={original_cleaned} sequence_changed={}",
                    host_clipboard::launcher_clipboard_sequence() != seq));
                return Some(false);
            }
            // A new owned delayed-render format witnesses any surprise read.
            let Ok(Some(mut replacement)) =
                slow_clipboard_fixture::start("QingDock inert replacement")
            else {
                return None;
            };
            let owned = self.wait_paste_owner(&mut replacement) && replacement.owns_clipboard();
            replacement.release();
            let new_seq = host_clipboard::launcher_clipboard_sequence();
            if owned {
                self.dispatch_native_message(&MSG {
                    hwnd: self.text,
                    message: WM_KEYDOWN,
                    wParam: usize::from(VK_ESCAPE),
                    lParam: 1,
                    ..wake
                });
            }
            let safe = owned
                && new_seq != seq
                && self.view == View::Home
                && self.home_image_inspection.is_none()
                && self.launcher_draft.is_none()
                && self.launcher_object.kind() == InputKind::None
                && get(self.search) == ORIGINAL
                && self.search_selection() == (1, 4)
                && exact_row(self).is_none();
            let no_access = !replacement.requested()
                && replacement.owns_clipboard()
                && host_clipboard::launcher_clipboard_sequence() == new_seq
                && self.next == jobs
                && self.busy.is_none()
                && self.home_vision.read.is_none();
            let cleaned = replacement.finish();
            Self::record_smoke(format_args!(
                "home image inspection PNG return: button_exact={returned} expired_paste_safe_home={safe} unchanged_replacement_no_job={no_access} replacement_cleaned={cleaned}"
            ));
            Some(safe && no_access && cleaned)
        })();
        if self.view != View::Home {
            self.switch(View::Home);
        }
        self.restore_launcher_draft();
        self.dispatch_native_message(&wake);
        let restored = self.launcher_object.kind() == InputKind::None
            && get(self.search) == ORIGINAL
            && self.search_selection() == (1, 4);
        let cleaned = owner.map_or(original_cleaned, |owner| owner.finish());
        self.log = old_log;
        self.settings.providers = providers;
        Self::record_smoke(format_args!(
            "home offline image: draft_restored={restored} clipboard_fixture_cleaned={cleaned}"
        ));
        check == Some(true) && restored && cleaned
    }

    fn exercise_home_png_preparation(
        &mut self,
        object: &HostInput,
        seq: u32,
        jobs: u64,
    ) -> Option<bool> {
        const FILTER: &str = "压缩 PNG";
        const RANGE: (u32, u32) = (1, 3);
        let mode = HomePngMode::CompressPng;
        let wake = MSG {
            hwnd: self.h,
            message: WM_NULL,
            ..unsafe { std::mem::zeroed() }
        };
        let quiet = |app: &App| {
            app.next == jobs
                && app.busy.is_none()
                && host_clipboard::launcher_clipboard_sequence() == seq
        };
        set(self.search, FILTER);
        self.dispatch_native_message(&wake);
        send(self.search, EM_SETSEL, RANGE.0 as usize, RANGE.1 as isize);
        let row = self.items.iter().position(|(label, item)| {
            label == mode.label() && matches!(item, Action::PrepareHomePng(found) if *found == mode)
        })?;
        self.select_row(row);
        let field = self.results.hwnd();
        let more = self.more;
        unsafe {
            SetFocus(field);
        }
        if unsafe {
            GetForegroundWindow() != self.h || GetFocus() != field || IsWindowVisible(more) == 0
        } {
            return None;
        }
        let key = |app: &mut App, message, l_param| {
            app.dispatch_native_message(&MSG {
                hwnd: field,
                message,
                wParam: usize::from(VK_RETURN),
                lParam: l_param,
                ..wake
            })
        };
        let no_prepare = |app: &App| {
            app.view == View::Home
                && app.home_vision.read.is_none()
                && app.image_copy_report.is_none()
                && quiet(app)
        };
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
                    && report.home.as_ref().is_some_and(|return_to|
                        matches!(return_to.source, HomeImageSource::Clipboard(raster) if raster.is_current()))
                    && report.summary.starts_with("原图：2 × 1，")
                    && report.image.as_ref().is_none_or(|png| png.len() < anywhere_wic::PNG_FIXTURE.len())
                    && unsafe { (IsWindowVisible(self.buttons[2]) != 0) == report.image.is_some() });
        if prepared_only {
            self.dispatch_native_message(&MSG {
                hwnd: self.text,
                message: WM_KEYDOWN,
                wParam: usize::from(VK_ESCAPE),
                lParam: 1,
                ..wake
            });
        }
        let back = self.view == View::Home
            && self.image_copy_report.is_none()
            && get(self.search) == FILTER
            && self.search_selection() == RANGE
            && &self.launcher_object == object
            && self.items.get(self.selected_row() as usize).is_some_and(
                |(_, item)| matches!(item, Action::PrepareHomePng(found) if *found == mode),
            )
            && unsafe { GetForegroundWindow() == self.h && GetFocus() == self.results.hwnd() };
        Self::record_smoke(format_args!(
            "home PNG preparation: down_only={down_only} stale_focus_refused={stale_focus} prepared_only={prepared_only} back_exact={back} clipboard_and_job_unchanged={}", quiet(self)
        ));
        Some(down_only && stale_focus && prepared_only && back && quiet(self))
    }
}
