// Hosted-only call site: both source windows belong to our panel-source examples.
// Inject only the selector's timing/payload. Real HWND/PID/focus, request ownership,
// native message dispatch and the positive Pick presentation all remain observable.
use super::*;

struct Source(std::process::Child, Vec<u16>);

impl Source {
    fn start(exe: &Path, label: char) -> std::io::Result<Self> {
        let title = format!("QingDock delayed Pick {label} {}", std::process::id());
        let child = std::process::Command::new(exe).arg(&title).spawn()?;
        Ok(Self(child, wide(&title)))
    }

    fn origin(&self, class: &[u16]) -> Option<PickOrigin> {
        PickOrigin::read(unsafe { FindWindowW(class.as_ptr(), self.1.as_ptr()) })
            .filter(|origin| origin.process == self.0.id() && origin.target().is_some())
    }
}

impl Drop for Source {
    fn drop(&mut self) {
        let _ = self.0.kill();
        let _ = self.0.wait();
    }
}

fn request(window: HWND, message: u32, value: usize) -> Option<usize> {
    let mut receipt = 0;
    (unsafe { SendMessageTimeoutW(window, message, value, 0,
        SMTO_ABORTIFHUNG | SMTO_BLOCK, 200, &mut receipt) != 0 }).then_some(receipt)
}

impl App {
    pub(super) fn exercise_late_pick_focus(&mut self) -> bool {
        if std::env::var_os("QINGDOCK_CI_CAPTURE").is_none()
            || std::env::var("GITHUB_ACTIONS").as_deref() != Ok("true")
            || std::env::var("RUNNER_ENVIRONMENT").as_deref() != Ok("github-hosted")
        { return true; }
        let verdict = self.run_late_pick_focus();
        if let Err(reason) = verdict { Self::record_smoke(format_args!("late Pick: {reason}")); }
        verdict.is_ok()
    }

    fn run_late_pick_focus(&mut self) -> Result<(), &'static str> {
        const TEXT: &str = "QingDock fixture selection 42";
        let host = std::process::id();
        if !self.test || self.selection_read.is_some() || self.busy.is_some()
            || !self.action_window_is_current(Surface::Launcher)
        { return Err("fixture requires idle foreground Home"); }

        let exe = std::env::current_exe().map_err(|_| "fixture executable path unavailable")?
            .with_file_name("examples/panel-source.exe");
        // Do not borrow the old outside-click companion: its 15s self-cleanup
        // timer would include all earlier outside-click and recall exercises.
        let source_a = Source::start(&exe, 'A').map_err(|_| "first source did not start")?;
        let source_b = Source::start(&exe, 'B').map_err(|_| "second source did not start")?;
        let class = wide("QingDockOutsideClickFixture");
        let (mut a, mut b) = (None, None);
        let ready = self.pump_paste_test(2000, |_| {
            a = source_a.origin(&class);
            b = source_b.origin(&class);
            a.is_some() && b.is_some()
        });
        let (Some(origin_a), Some(origin_b)) = (a, b) else {
            Self::record_smoke(format_args!("late Pick source setup: first_visible={} second_visible={}", a.is_some(), b.is_some()));
            return Err("owned source windows unavailable");
        };
        if !ready || origin_a.process == host || origin_b.process == host || origin_a.process == origin_b.process {
            return Err("source windows do not belong to two independent children");
        }
        let (win_a, win_b) = (origin_a.window as HWND, origin_b.window as HWND);
        let activate = |app: &mut Self, label, window, next_pid: u32| {
            let posted = unsafe { PostMessageW(window, WM_APP + 4, 0, 0) != 0 };
            let foreground = posted && app.pump_paste_test(750, |_| unsafe { GetForegroundWindow() == window });
            let receipt = if foreground { request(window, WM_APP + 5, next_pid as usize) } else { None };
            let edit = unsafe { GetDlgItem(window, 1) };
            let selected = receipt.is_some_and(|flags| flags & 3 == 3)
                && !edit.is_null() && native::focused_window(window) == edit;
            let granted = receipt.is_some_and(|flags| flags & 4 != 0);
            Self::record_smoke(format_args!(
                "late Pick {label} readiness: posted={posted} foreground={foreground} receipt={receipt:?} selected_edit={selected} successor_granted={granted}"
            ));
            foreground && selected && granted && unsafe { GetForegroundWindow() == window }
        };
        let saved_opens = self.result_reflow_opens.replace(Vec::new());
        let jobs = self.next;
        let urls = self.url_smoke_launches;
        let clipboard = host_clipboard::launcher_clipboard_sequence();
        let auto_translate = std::mem::replace(&mut self.settings.auto_translate, false);
        let mut fixture_lease = None;
        let result = (|| {
            let home_foreground = self.action_window_is_current(Surface::Launcher);
            let host_granted = home_foreground && unsafe { AllowSetForegroundWindow(origin_a.process) != 0 };
            Self::record_smoke(format_args!(
                "late Pick initial handoff: home_foreground={home_foreground} host_granted_first={host_granted}"
            ));
            if !host_granted { return Err("Home did not grant first source foreground permission"); }
            if !activate(self, 'A', win_a, origin_b.process) { return Err("first source not ready"); }
            // Home's real external deactivation must finish before holding a
            // lease; only then is the independent A -> B transition measured.
            let home_hidden = self.pump_paste_test(700, |app| unsafe {
                GetForegroundWindow() == win_a && IsWindowVisible(app.h) == 0
            });
            Self::record_smoke(format_args!("late Pick initial handoff: home_hidden={home_hidden}"));
            if !home_hidden { return Err("Home stayed visible after first source gained foreground"); }
            let mut hold = |app: &mut Self, origin: PickOrigin| {
                let window = origin.target()?;
                let edit = unsafe { GetDlgItem(window, 1) };
                if app.selection_read.is_some() || edit.is_null() || unsafe { GetForegroundWindow() != window }
                    || native::focused_window(window) != edit { return None; }
                let request = INPUT_EPOCH.with(|epoch| { epoch.invalidate(); epoch.current() });
                let cancel = Arc::new(AtomicBool::new(false));
                app.selection_read = Some(SelectionRead {
                    request, origin, focused: edit as usize, passive: true, cancel: Arc::clone(&cancel),
                });
                fixture_lease = Some(Arc::clone(&cancel));
                Some((request, cancel))
            };
            let (old, cancel) = hold(self, origin_a).ok_or("first source did not own the lease")?;
            let session = self.pick_session;
            let switched = activate(self, 'B', win_b, host);
            // Do not release a successful synthetic result at the old source
            // if fixture setup failed to demonstrably move the foreground.
            if !switched { return Err("second source not ready"); }
            let activity_b = || {
                (origin_b.target() == Some(win_b)).then(|| request(win_b, WM_APP + 2, 0)).flatten()
            };
            // The child's packed clicks/deactivations expose transient focus theft
            // even if B happens to be the foreground window again at the final check.
            let before_b = activity_b();
            let old_origin_alive = origin_a.target() == Some(win_a);
            let same_lease = self.selection_read.as_ref().is_some_and(|r|
                r.request == old && r.origin == origin_a && r.passive
                    && r.focused == unsafe { GetDlgItem(win_a, 1) } as usize
                    && Arc::ptr_eq(&r.cancel, &cancel));
            let live = same_lease && !cancel.load(Ordering::Acquire);
            let same_epoch = INPUT_EPOCH.with(InputEpoch::current) == old;
            // Deliver through the normal worker wake even if Windows already
            // cancelled; report that path separately, do not resurrect the lease.
            self.bridge.send(Worker::Selected(old, None, Ok(Some(TEXT.into())), false));
            let drained = self.pump_paste_test(700, |app| app.selection_read.is_none());
            let ignored = drained && before_b.is_some() && activity_b() == before_b
                && self.view == View::Home && self.pick_session == session
                && self.pick_confirmed_empty.is_none() && !self.pick_action_is_current()
                && unsafe { IsWindowVisible(self.h) == 0 && GetForegroundWindow() == win_b }
                && native::focused_window(win_b) == unsafe { GetDlgItem(win_b, 1) };
            Self::record_smoke(format_args!(
                "late Pick after foreground switch: switched={switched} old_origin_alive={old_origin_alive} same_lease={same_lease} live={live} same_epoch={same_epoch} drained={drained} old_reply_ignored={ignored}"
            ));
            if !(old_origin_alive && live && same_epoch && ignored) { return Err("late Pick guard not isolated"); }

            // Same representative result, fresh lease for the current B. Check
            // the exact actionable row, not merely an on-screen rectangle.
            let (new, _) = hold(self, origin_b).ok_or("fresh source did not own the lease")?;
            self.bridge.send(Worker::Selected(new, None, Ok(Some(TEXT.into())), false));
            let shown = self.pump_paste_test(700, |app| app.selection_read.is_none()
                && app.pick_action_is_current() && app.pick_is_passive());
            let exact = shown && new != old && self.pick_session != session && self.pick_origin == Some(origin_b)
                && self.pick_confirmed_empty.is_none() && self.selection_error.is_none() && self.selection_input == TEXT
                && self.pick_source_focus == Some(unsafe { GetDlgItem(win_b, 1) } as usize)
                && self.items.iter().filter(|(_, action)| matches!(action, Action::Registered(hit)
                    if hit.id == plugins::COPY_SELECTION_TEXT && hit.surface == Surface::Selection
                        && hit.input_kind == InputKind::Text && matches!(hit.run, Run::CopyObject(plugins::ObjectCopy::SelectedText)))).count() == 1;
            let stayed = activity_b() == before_b && unsafe { GetForegroundWindow() == win_b }
                && native::focused_window(win_b) == unsafe { GetDlgItem(win_b, 1) };
            let quiet = self.next == jobs && self.url_smoke_launches == urls && self.busy.is_none()
                && !self.object_copy_busy && !self.local_reveal_busy && self.result_reflow_opens.as_ref().is_some_and(Vec::is_empty)
                && host_clipboard::launcher_clipboard_sequence() == clipboard;
            Self::record_smoke(format_args!(
                "late Pick positive control: fresh_passive={shown} exact_action={exact} source_kept_focus={stayed} no_execution={quiet}"
            ));
            if exact && stayed && quiet { Ok(()) } else { Err("fresh passive Pick control failed") }
        })();
        self.dismiss();
        if self.selection_read.as_ref().is_some_and(|r| fixture_lease.as_ref()
            .is_some_and(|ours| Arc::ptr_eq(&r.cancel, ours)))
        { self.selection_read = None; }
        self.settings.auto_translate = auto_translate;
        self.result_reflow_opens = saved_opens;
        self.switch(View::Home);
        self.reveal();
        result
    }
}
