use super::*;
use crate::web_ui::{self, Endpoint, Request};
use serde::{Deserialize, Serialize};
use std::{collections::VecDeque, sync::{atomic::AtomicUsize, mpsc}};
use tauri::WebviewWindow;

const STALE: &str = "指令、样本或窗口已改变，请重新选择。";
const WINDOW_CHANGED: &str = "快捷指令工作台已离开前台，未执行操作。";
const HISTORY_LIMIT: usize = 24;
const HISTORY_BYTES: usize = 2 * 1024 * 1024;
const DRAFT_LIMIT: usize = 25_000;

#[derive(Clone, Serialize, Deserialize)]
#[serde(rename_all = "PascalCase", deny_unknown_fields)]
pub(crate) struct QuickDraft {
    name: String,
    keyword: String,
    path: String,
    args: Vec<String>,
    use_input: bool,
    confirm: bool,
    #[serde(rename = "Match")]
    matchers: Vec<plugins::RuleDef>,
    file_extensions: Vec<String>,
}

impl From<&core::Shortcut> for QuickDraft {
    fn from(shortcut: &core::Shortcut) -> Self {
        Self {
            name: shortcut.name.clone(), keyword: shortcut.keyword.clone(), path: shortcut.path.clone(),
            args: shortcut.args.clone(), use_input: shortcut.use_input, confirm: shortcut.confirm,
            matchers: shortcut.matchers.clone(), file_extensions: shortcut.file_extensions.clone(),
        }
    }
}

impl QuickDraft {
    fn empty() -> Self {
        Self { name: String::new(), keyword: String::new(), path: String::new(), args: Vec::new(),
            use_input: false, confirm: true, matchers: Vec::new(), file_extensions: Vec::new() }
    }

    fn shortcut(self, previous: Option<&core::Shortcut>, require_path: bool) -> Res<core::Shortcut> {
        let name = self.name.trim();
        let keyword = self.keyword.trim();
        if name.is_empty() || keyword.is_empty() || name.chars().any(char::is_control)
            || keyword.chars().any(|ch| ch.is_whitespace() || ch.is_control() || ch == '>')
        { return Err("请填写名称和不含空格的关键字。".into()); }
        if name.encode_utf16().count() > 512 || keyword.encode_utf16().count() > 512 {
            return Err("指令名称或关键字过长。".into());
        }
        let path = if previous.is_some_and(|old| old.path == self.path) {
            self.path.as_str()
        } else { settings_ui::unquote_windows_path(self.path.trim()) };
        if path.contains(['\r', '\n', '\0']) || path.encode_utf16().count() > DRAFT_LIMIT
            || (require_path && !core::supported_shortcut(Path::new(path)))
        { return Err("请选择 .ps1、.exe、.cmd 或 .bat 文件。".into()); }
        if self.args.iter().any(|arg| arg.contains('\0'))
            || self.args.iter().map(|arg| arg.encode_utf16().count() + 1).sum::<usize>() > DRAFT_LIMIT
        { return Err("固定参数过长或含空字符。".into()); }
        let file_extensions = core::shortcut_file_extensions(self.file_extensions.iter().map(String::as_str))?;
        if !file_extensions.is_empty() && require_path && !core::supported_file_shortcut(Path::new(path)) {
            return Err("面板文件指令只支持 .ps1 和 .exe。".into());
        }
        if self.matchers.len() > 12 && previous.is_none_or(|old| old.matchers != self.matchers) {
            return Err("每条指令最多支持 12 个匹配规则。".into());
        }
        Ok(core::Shortcut {
            history_id: previous.and_then(|old| old.history_id.clone()), name: name.into(), keyword: keyword.into(),
            path: path.into(), args: self.args, use_input: self.use_input, confirm: self.confirm,
            matchers: self.matchers, file_extensions,
        })
    }
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum Screen {
    Library,
    Detail { row: usize, catalog: u64 },
    Edit,
    Output { id: u64, trial: bool },
}

struct Edit {
    id: u64,
    previous: Option<(usize, core::Shortcut)>,
    initial: QuickDraft,
    dirty: bool,
}

struct Check {
    id: u64,
    screen: Screen,
    catalog: u64,
    sample: String,
    result: plugins::CheckedShortcutSample,
}

#[derive(Clone)]
struct AuthorizedRun {
    id: u64,
    focus: usize,
    catalog: u64,
    input_epoch: u64,
    screen: Screen,
    command: core::Shortcut,
    program: PathBuf,
    identity: native::ExecutableIdentity,
    input: String,
    mode: RunMode,
    started: std::time::Instant,
}

#[derive(Clone)]
enum RunMode {
    Formal { raw: Vec<u16>, matched: plugins::QuickWorkbenchMatch },
    Trial { surface: Surface, check: u64 },
}

#[derive(Clone, Serialize)]
#[serde(rename_all = "camelCase")]
struct Confirmation {
    receipt: u64,
    title: String,
    program: String,
    args: Vec<String>,
    input: Option<String>,
    trial: bool,
}

impl AuthorizedRun {
    fn title(&self) -> String {
        let name = consent_identity(&self.command.name, CONSENT_ACTION_UNITS);
        match self.mode {
            RunMode::Formal { .. } => name,
            RunMode::Trial { surface: Surface::Launcher, .. } => format!("试运行 · 首页 · {name}"),
            RunMode::Trial { surface: Surface::Selection, .. } => format!("试运行 · 超级面板（样本） · {name}"),
        }
    }

    fn confirmation(&self) -> Confirmation {
        Confirmation {
            receipt: self.id, title: self.title(),
            program: consent_display(&self.program.to_string_lossy(), usize::MAX).0,
            args: self.command.args.iter().map(|arg| settings_ui::shortcut_payload_json(arg)).collect(),
            input: self.command.use_input.then(|| settings_ui::shortcut_payload_json(&self.input)),
            trial: matches!(self.mode, RunMode::Trial { .. }),
        }
    }
}

#[derive(Clone, Serialize)]
#[serde(rename_all = "camelCase")]
struct SampleView {
    receipt: u64,
    home: Option<String>,
    pick: Option<String>,
    single_line: bool,
}

#[derive(Clone, Serialize)]
#[serde(rename_all = "camelCase")]
struct OutputView {
    id: u64,
    title: String,
    text: String,
    status: String,
    running: bool,
    cancelling: bool,
    trial: bool,
}

#[derive(Clone, Serialize)]
#[serde(rename_all = "camelCase")]
struct HistoryRow {
    id: u64,
    title: String,
    timestamp: u64,
    succeeded: bool,
}

struct HistoryEntry {
    row: HistoryRow,
    text: String,
    status: String,
}

#[derive(Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct QuickSnapshot {
    version: u64,
    catalog: u64,
    visible: bool,
    enabled: bool,
    screen: &'static str,
    selected: Option<usize>,
    edit_id: Option<u64>,
    draft: Option<QuickDraft>,
    commands: Vec<QuickDraft>,
    checked: Option<SampleView>,
    confirmation: Option<Confirmation>,
    output: Option<OutputView>,
    latest: Option<u64>,
    latest_trial: Option<u64>,
    running: bool,
    history: Vec<HistoryRow>,
    theme: launcher_theme::ThemeChoice,
    font_family: String,
    font_size: i32,
    status: String,
    picked_path: Option<String>,
}

#[derive(Deserialize)]
#[serde(tag = "type", rename_all = "camelCase", rename_all_fields = "camelCase")]
pub(crate) enum QuickInput {
    Snapshot,
    Library,
    Home,
    Hide,
    Detail { catalog: u64, row: usize },
    Edit { catalog: u64, row: Option<usize>, duplicate: bool },
    Resume,
    Dirty { edit: u64, value: bool },
    CancelEdit { edit: u64 },
    Save { edit: u64, draft: QuickDraft },
    Delete { catalog: u64, row: usize },
    Browse { edit: u64 },
    Check { view: u64, row: Option<usize>, draft: Option<QuickDraft>, sample: String },
    Prepare { view: u64, row: Option<usize>, draft: Option<QuickDraft>, sample: String, trial: Option<Surface>, check: Option<u64> },
    Confirm { receipt: u64 },
    Decline { receipt: u64 },
    Output { id: u64, trial: bool },
    Copy { id: u64, trial: bool },
    SaveOutput { id: u64, trial: bool },
    Stop { id: u64, trial: bool },
}

pub(super) struct WebQuick {
    window: WebviewWindow,
    pub(super) hwnd: usize,
    focus: Arc<AtomicUsize>,
    requests: mpsc::Receiver<Request<QuickInput, QuickSnapshot>>,
    visible: bool,
    screen: Screen,
    edit: Option<Edit>,
    check: Option<Check>,
    run: Option<AuthorizedRun>,
    output_return: Screen,
    serial: u64,
    history: VecDeque<HistoryEntry>,
    published: Option<QuickSnapshot>,
    status: String,
    picked_path: Option<String>,
}

impl WebQuick {
    fn next(&mut self) -> u64 {
        self.serial = self.serial.wrapping_add(1);
        self.serial
    }

    fn change(&mut self, screen: Screen) {
        self.screen = screen;
        self.check = None;
        self.run = None;
        self.status.clear();
        self.picked_path = None;
    }
}

impl App {
    pub(super) fn attach_web_quick(&mut self, window: WebviewWindow, hwnd: usize, focus: Arc<AtomicUsize>) {
        let (queue, requests) = mpsc::sync_channel(16);
        web_ui::connect_quick(&window, Endpoint { host: self.h as usize, queue });
        self.web_quick = Some(WebQuick {
            window, hwnd, focus, requests, visible: false, screen: Screen::Library, edit: None,
            check: None, run: None, output_return: Screen::Library, serial: 0, history: VecDeque::new(),
            published: None, status: String::new(), picked_path: None,
        });
    }

    pub(super) fn web_quick_has_draft(&self) -> bool {
        self.web_quick.as_ref().and_then(|web| web.edit.as_ref()).is_some_and(|edit| edit.dirty)
    }

    fn web_quick_foreground(&self) -> bool {
        !self.quit && self.web_quick.as_ref().is_some_and(|web| web.visible
            && unsafe { GetForegroundWindow() } as usize == web.hwnd)
    }

    fn show_web_quick(&mut self) -> Res<()> {
        let Some(web) = &mut self.web_quick else { return Err("快捷指令工作台暂不可用。".into()); };
        if !web.visible { web.window.show().map_err(|_| "无法打开快捷指令工作台。")?; }
        web.visible = true;
        let _ = web.window.set_focus();
        if matches!(self.view, View::Home | View::Pick) { self.dismiss(); }
        self.publish_web_quick();
        Ok(())
    }

    fn hide_web_quick(&mut self) {
        if let Some(web) = self.web_quick.as_mut().filter(|web| web.visible) {
            web.visible = false;
            web.run = None;
            let _ = web.window.hide();
        }
    }

    pub(super) fn open_web_quick(&mut self, resume_edit: bool) -> Res<()> {
        let web = self.web_quick.as_mut().ok_or("快捷指令工作台暂不可用。")?;
        web.change(if resume_edit && web.edit.is_some() { Screen::Edit } else { Screen::Library });
        self.show_web_quick()
    }

    pub(super) fn open_web_quick_editor(&mut self, row: usize, shortcut: &core::Shortcut) -> Res<()> {
        let web = self.web_quick.as_mut().ok_or("快捷指令工作台暂不可用。")?;
        if web.edit.as_ref().is_some_and(|edit| edit.dirty) {
            return Err("快捷指令工作台还有未保存的草稿，请先处理。".into());
        }
        let id = web.next();
        web.edit = Some(Edit { id, previous: Some((row, shortcut.clone())), initial: shortcut.into(), dirty: false });
        web.change(Screen::Edit);
        self.show_web_quick()
    }

    pub(super) fn reveal_web_quick_output(&mut self, trial: bool) -> bool {
        let lane = if trial { ProcessLane::ShortcutTrial } else { ProcessLane::Quick };
        let output = self.process_receipt(lane).map(|output| output.id);
        let Some(web) = &mut self.web_quick else { return false; };
        if let Some(id) = output {
            if !matches!(web.screen, Screen::Output { .. }) { web.output_return = web.screen; }
            web.change(Screen::Output { id, trial });
        } else { web.change(Screen::Library); }
        self.show_web_quick().is_ok()
    }

    fn web_output(&self, id: u64, trial: bool) -> Option<OutputView> {
        let lane = if trial { ProcessLane::ShortcutTrial } else { ProcessLane::Quick };
        if let Some(output) = self.process_receipt(lane).filter(|output| output.id == id) {
            let running = self.busy.as_ref().filter(|job| job.kind == Job::Script(lane) && job.id == id);
            return Some(OutputView {
                id, title: output.title.clone().unwrap_or_else(|| "指令输出".into()), text: output.text.clone(),
                status: output.status.clone(), running: running.is_some(),
                cancelling: running.is_some_and(|job| job.cancel.load(Ordering::Relaxed)), trial,
            });
        }
        if trial { return None; }
        let entry = self.web_quick.as_ref()?.history.iter().find(|entry| entry.row.id == id)?;
        Some(OutputView { id, title: entry.row.title.clone(), text: entry.text.clone(), status: entry.status.clone(),
            running: false, cancelling: false, trial: false })
    }

    pub(super) fn record_web_quick_history(&mut self, id: u64, succeeded: bool) {
        let Some(web) = &mut self.web_quick else { return; };
        let Some(output) = self.quick_process_output.as_ref().filter(|output| output.id == id) else { return; };
        if web.history.iter().any(|entry| entry.row.id == id) { return; }
        let timestamp = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH)
            .map_or(0, |time| time.as_secs());
        web.history.push_front(HistoryEntry {
            row: HistoryRow { id, title: output.title.clone().unwrap_or_else(|| "快捷指令".into()), timestamp, succeeded },
            text: output.text.clone(), status: output.status.clone(),
        });
        while web.history.len() > HISTORY_LIMIT || (web.history.len() > 1
            && web.history.iter().map(|entry| entry.text.len()).sum::<usize>() > HISTORY_BYTES)
        { web.history.pop_back(); }
    }

    fn snapshot_web_quick(&self, web: &WebQuick) -> QuickSnapshot {
        let (screen, selected, output) = match web.screen {
            Screen::Library => ("library", None, None),
            Screen::Detail { row, .. } => ("detail", Some(row), None),
            Screen::Edit => ("edit", None, None),
            Screen::Output { id, trial } => ("output", None, self.web_output(id, trial)),
        };
        let checked = web.check.as_ref().map(|check| SampleView {
            receipt: check.id, single_line: !check.sample.contains(['\r', '\n']),
            home: check.result.matched_input(Surface::Launcher).map(settings_ui::shortcut_payload_json),
            pick: check.result.matched_input(Surface::Selection).map(settings_ui::shortcut_payload_json),
        });
        let commands = web.published.as_ref().filter(|state| state.catalog == self.catalog_revision)
            .map(|state| state.commands.clone())
            .unwrap_or_else(|| self.settings.shortcuts.iter().map(QuickDraft::from).collect());
        QuickSnapshot {
            version: web.published.as_ref().map_or(1, |state| state.version.wrapping_add(1)),
            catalog: self.catalog_revision, visible: web.visible, enabled: self.registry.quick_workbench_enabled(),
            screen, selected, edit_id: web.edit.as_ref().map(|edit| edit.id),
            draft: web.edit.as_ref().map(|edit| edit.initial.clone()), commands, checked,
            confirmation: web.run.as_ref().map(AuthorizedRun::confirmation), output,
            latest: self.quick_process_output.as_ref().map(|output| output.id),
            latest_trial: self.shortcut_trial_output.as_ref().map(|output| output.id),
            running: self.user_job_active(), history: web.history.iter().map(|entry| entry.row.clone()).collect(),
            theme: self.settings.ui_theme, font_family: self.settings.interface_font.family().into(),
            font_size: self.settings.interface_font.size(), status: web.status.clone(), picked_path: web.picked_path.clone(),
        }
    }

    pub(super) fn publish_web_quick(&mut self) {
        let Some(web) = &self.web_quick else { return; };
        if !web.visible && web.published.as_ref().is_none_or(|state| !state.visible) { return; }
        let state = self.snapshot_web_quick(web);
        if let Some(web) = &mut self.web_quick {
            web_ui::publish_quick(&web.window, &state);
            web.published = Some(state);
        }
    }

    fn quick_catalog(&self, catalog: u64) -> Res<()> {
        if catalog != self.catalog_revision { return Err("指令清单已改变，请重新选择。".into()); }
        Ok(())
    }

    fn quick_edit(&self, id: u64) -> Res<&Edit> {
        self.web_quick.as_ref().filter(|web| web.screen == Screen::Edit)
            .and_then(|web| web.edit.as_ref()).filter(|edit| edit.id == id)
            .ok_or_else(|| STALE.into())
    }

    fn quick_previous(&self, edit: &Edit) -> Res<Option<&core::Shortcut>> {
        edit.previous.as_ref().map(|(row, old)| self.settings.shortcuts.get(*row).filter(|current| *current == old)
            .ok_or_else(|| "原指令已改变，草稿已保留。".to_owned())).transpose()
    }

    fn quick_command_for_screen(&self, view: u64, selected: Option<usize>,
        draft: Option<QuickDraft>, require_path: bool) -> Res<core::Shortcut> {
        let web = self.web_quick.as_ref().ok_or(STALE)?;
        match (web.screen, draft) {
            (Screen::Detail { row, catalog }, None)
                if selected == Some(row) && view == catalog && catalog == self.catalog_revision =>
                self.settings.shortcuts.get(row).cloned().ok_or_else(|| STALE.into()),
            (Screen::Edit, Some(draft)) if selected.is_none() => {
                let edit = self.quick_edit(view)?;
                draft.shortcut(self.quick_previous(edit)?, require_path)
            }
            _ => Err(STALE.into()),
        }
    }

    fn save_quick_commands(&mut self, shortcuts: Vec<core::Shortcut>, focus: usize) -> Res<()> {
        let mut settings = self.settings.clone();
        settings.shortcuts = shortcuts;
        self.publish_settings_with_guard(SettingsArea::Shortcuts, settings_ui::SettingsDraft {
            settings, credentials: Default::default(),
        }, true, |app| {
            if !app.web_quick_foreground() || app.web_quick.as_ref().is_none_or(|web|
                web.focus.load(Ordering::Acquire) != focus)
            { return Err(WINDOW_CHANGED.into()); }
            Ok(())
        })
    }

    fn verify_web_quick_run(&self) -> Res<()> {
        if !self.web_quick_foreground() || has_pending_session_event_since(0) { return Err(WINDOW_CHANGED.into()); }
        if self.user_job_active() { return Err("已有操作在运行，请先查看输出或取消。".into()); }
        self.ensure_config_revision()?;
        let user = self.config.parent().ok_or("配置目录不存在。")?;
        if !self.registry.quick_workbench_enabled() || !Registry::enabled_on_disk(user, plugins::SHORTCUTS, true)? {
            return Err("快捷指令已停用，请先启用。".into());
        }
        Ok(())
    }

    fn prepare_web_quick_run(&mut self, view: u64, row: Option<usize>, draft: Option<QuickDraft>, sample: String,
            trial: Option<Surface>, checked: Option<u64>) -> Res<()> {
        self.verify_web_quick_run()?;
        let command = self.quick_command_for_screen(view, row, draft, true)?;
        let web = self.web_quick.as_ref().ok_or(STALE)?;
        let screen = web.screen;
        let focus = web.focus.load(Ordering::Acquire);
        let input_epoch = INPUT_EPOCH.with(InputEpoch::current);
        let (mode, input) = if let Some(surface) = trial {
            let check = web.check.as_ref().filter(|check| Some(check.id) == checked && check.screen == screen
                && check.catalog == self.catalog_revision).ok_or("请先用当前样本试匹配。")?;
            let input = check.result.input(&command, &sample, surface).ok_or("该入口未匹配，或样本已改变。")?.to_owned();
            (RunMode::Trial { surface, check: check.id }, input)
        } else {
            if !matches!(screen, Screen::Detail { .. }) { return Err("请先保存，再执行正式指令。".into()); }
            if sample.contains(['\r', '\n', '\0']) { return Err("正式运行的文字输入为单行。多行样本可从超级面板样本试运行。".into()); }
            let query = if sample.trim().is_empty() { &command.keyword } else { &sample };
            let raw: Vec<_> = query.encode_utf16().collect();
            if raw.len() > quick_workbench::QUERY_LIMIT { return Err("工作台查询超过 2048 个 UTF-16 码元。".into()); }
            let matched = self.quick_workbench_matches(&raw)?.into_iter().find(|hit| hit.command == command)
                .ok_or("当前输入未匹配所选指令。")?;
            let input = matched.input.clone();
            (RunMode::Formal { raw, matched }, input)
        };
        let scope = self.config.parent().ok_or("配置目录不存在。")?;
        let program = native::script_path(&command, &self.exe, scope)?;
        let identity = native::shortcut_program_identity(&program)?;
        let needs_confirmation = trial.is_some() || command.confirm;
        let web = self.web_quick.as_mut().ok_or(STALE)?;
        let run = AuthorizedRun { id: web.next(), focus, catalog: self.catalog_revision, input_epoch,
            screen, command, program, identity, input, mode, started: std::time::Instant::now() };
        if needs_confirmation { web.run = Some(run); Ok(()) } else { self.commit_web_quick_run(run) }
    }

    fn commit_web_quick_run(&mut self, run: AuthorizedRun) -> Res<()> {
        let current = |app: &Self| app.web_quick_foreground()
            && run.catalog == app.catalog_revision && run.input_epoch == INPUT_EPOCH.with(InputEpoch::current)
            && app.web_quick.as_ref().is_some_and(|web| web.screen == run.screen
                && web.focus.load(Ordering::Acquire) == run.focus)
            && run.started.elapsed() < std::time::Duration::from_secs(120);
        if !current(self) { return Err(STALE.into()); }
        self.verify_web_quick_run()?;
        match &run.mode {
            RunMode::Formal { raw, matched } if !self.quick_workbench_matches(raw)?.contains(matched) => return Err(STALE.into()),
            RunMode::Trial { check, .. } if self.web_quick.as_ref().and_then(|web| web.check.as_ref())
                .is_none_or(|state| state.id != *check || state.screen != run.screen) => return Err(STALE.into()),
            _ => {}
        }
        let scope = self.config.parent().ok_or("配置目录不存在。")?;
        if native::script_path(&run.command, &self.exe, scope)? != run.program
            || native::shortcut_program_identity(&run.program)? != run.identity
        { return Err("指令程序已变化，请重新确认。".into()); }
        if !current(self) { return Err(STALE.into()); }
        if matches!(run.mode, RunMode::Formal { .. }) {
            return self.start_quick_text_target(run.command, run.program, run.input, None, Some(run.identity));
        }
        let title = run.title();
        let (id, stop) = self.begin(Job::Script(ProcessLane::ShortcutTrial), run.input.clone(), None)?;
        if let Some(output) = &mut self.shortcut_trial_output {
            output.title = Some(title);
            output.text = "正在试运行……".into();
            output.status = "指令执行中。".into();
        }
        self.reveal_web_quick_output(true);
        let bridge = self.bridge.clone();
        thread::spawn(move || {
            let result = if !stop.load(Ordering::Acquire) && native::shortcut_program_identity(&run.program) == Ok(run.identity) {
                native::script(&run.command, &run.program, &run.input, &stop)
            } else { Err("试运行已取消或指令程序已变化。".into()) };
            bridge.send(Worker::Done(id, result, false));
        });
        Ok(())
    }

    fn web_quick_output_action(&mut self, id: u64, trial: bool, copy: bool) -> Res<()> {
        let web = self.web_quick.as_ref().ok_or(STALE)?;
        let lane = if trial { ProcessLane::ShortcutTrial } else { ProcessLane::Quick };
        let text = if let Some(output) = self.process_receipt(lane).filter(|entry| entry.id == id
            && self.terminal_process_output_id(lane) == Some(id))
        { &output.text } else if !trial {
            &web.history.iter().find(|entry| entry.row.id == id).ok_or("这条输出记录已过期。")?.text
        } else { return Err("还没有可用的试运行输出。".into()); };
        let hwnd = web.hwnd as HWND;
        let owns_output = || self.web_quick_foreground() && !has_pending_session_event_since(0)
            && self.web_quick.as_ref().is_some_and(|web| web.screen == Screen::Output { id, trial });
        if !owns_output() { return Err(STALE.into()); }
        let status = if copy {
            let sequence = host_clipboard::launcher_clipboard_sequence();
            native::copy_if_unchanged(hwnd, &quick_output::windows_text(text), sequence, owns_output)?;
            "已复制输出。"
        } else {
            if !self.choose_output_file(hwnd, text, true, owns_output)? { return Ok(()); }
            "已保存输出。"
        };
        if let Some(web) = &mut self.web_quick { web.status = status.into(); }
        Ok(())
    }

    fn handle_web_quick(&mut self, input: QuickInput) -> Res<()> {
        match &input {
            QuickInput::Snapshot => return Ok(()),
            QuickInput::Dirty { edit, value } => {
                if let Some(editor) = self.web_quick.as_mut().and_then(|web| web.edit.as_mut()).filter(|editor| editor.id == *edit) {
                    editor.dirty = *value;
                }
                return Ok(());
            }
            QuickInput::Decline { receipt } => {
                if let Some(web) = &mut self.web_quick {
                    if web.run.as_ref().is_some_and(|run| run.id == *receipt) { web.run = None; }
                }
                return Ok(());
            }
            _ => {}
        }
        if !self.web_quick_foreground() { return Err(WINDOW_CHANGED.into()); }
        if !matches!(input, QuickInput::Confirm { .. }) {
            if let Some(web) = &mut self.web_quick { web.run = None; }
        }
        match input {
            QuickInput::Hide => self.hide_web_quick(),
            QuickInput::Home => {
                self.hide_web_quick();
                if self.view != View::Home { self.switch(View::Home); }
                self.reveal_launcher();
            }
            QuickInput::Library => {
                let web = self.web_quick.as_mut().ok_or(STALE)?;
                let back = if matches!(web.screen, Screen::Output { .. }) { web.output_return } else { Screen::Library };
                web.change(back);
            }
            QuickInput::Detail { catalog, row } => {
                self.quick_catalog(catalog)?;
                self.settings.shortcuts.get(row).ok_or(STALE)?;
                self.web_quick.as_mut().ok_or(STALE)?.change(Screen::Detail { row, catalog });
            }
            QuickInput::Edit { catalog, row, duplicate } => {
                self.quick_catalog(catalog)?;
                if self.web_quick_has_draft() { return Err("还有未保存的草稿，请先保存或取消。".into()); }
                let source = row.map(|row| self.settings.shortcuts.get(row).map(|command| (row, command.clone()))
                    .ok_or(STALE)).transpose()?;
                let mut initial = source.as_ref().map_or_else(QuickDraft::empty, |(_, command)| QuickDraft::from(command));
                if duplicate { initial.name.push_str(" · 副本"); initial.keyword.clear(); }
                let web = self.web_quick.as_mut().ok_or(STALE)?;
                let id = web.next();
                web.edit = Some(Edit { id, previous: if duplicate { None } else { source }, initial, dirty: false });
                web.change(Screen::Edit);
            }
            QuickInput::Resume => {
                let web = self.web_quick.as_mut().ok_or(STALE)?;
                if web.edit.is_some() { web.change(Screen::Edit); }
            }
            QuickInput::CancelEdit { edit } => {
                let back = self.quick_edit(edit)?.previous.as_ref().and_then(|(row, old)|
                    (self.settings.shortcuts.get(*row) == Some(old)).then_some(Screen::Detail { row: *row, catalog: self.catalog_revision }));
                let web = self.web_quick.as_mut().ok_or(STALE)?;
                web.edit = None;
                web.change(back.unwrap_or(Screen::Library));
            }
            QuickInput::Save { edit, draft } => {
                let owner = self.quick_edit(edit)?;
                let previous = self.quick_previous(owner)?;
                let command = draft.shortcut(previous, true)?;
                if previous.is_none_or(|old| old.matchers != command.matchers || old.file_extensions != command.file_extensions) {
                    Registry::preview_shortcut(&command, "轻坞")?;
                }
                let mut shortcuts = self.settings.shortcuts.clone();
                let row = owner.previous.as_ref().map_or(shortcuts.len(), |(row, _)| *row);
                if row == shortcuts.len() { shortcuts.push(command); } else { shortcuts[row] = command; }
                let focus = self.web_quick.as_ref().ok_or(STALE)?.focus.load(Ordering::Acquire);
                self.save_quick_commands(shortcuts, focus)?;
                let web = self.web_quick.as_mut().ok_or(STALE)?;
                web.edit = None;
                web.change(Screen::Detail { row, catalog: self.catalog_revision });
                web.status = "指令已保存。".into();
            }
            QuickInput::Delete { catalog, row } => {
                self.quick_catalog(catalog)?;
                if self.web_quick_has_draft() { return Err("请先处理未保存的草稿。".into()); }
                let web = self.web_quick.as_ref().ok_or(STALE)?;
                let focus = web.focus.load(Ordering::Acquire);
                let mut shortcuts = self.settings.shortcuts.clone();
                if row >= shortcuts.len() { return Err(STALE.into()); }
                shortcuts.remove(row);
                self.save_quick_commands(shortcuts, focus)?;
                if let Some(web) = &mut self.web_quick { web.edit = None; web.change(Screen::Library); }
            }
            QuickInput::Browse { edit } => {
                self.quick_edit(edit)?;
                let hwnd = self.web_quick.as_ref().ok_or(STALE)?.hwnd as HWND;
                if let Some(path) = settings_ui::pick_local_launch_path(hwnd, false)? {
                    if !self.web_quick_foreground() { return Err(WINDOW_CHANGED.into()); }
                    self.quick_edit(edit)?;
                    if !core::supported_shortcut(&path) { return Err("请选择 .ps1、.exe、.cmd 或 .bat 文件。".into()); }
                    let web = self.web_quick.as_mut().ok_or(STALE)?;
                    web.picked_path = Some(path.to_str().ok_or("无法读取程序路径。")?.into());
                }
            }
            QuickInput::Check { view, row, draft, sample } => {
                if sample.encode_utf16().count() > 512 { return Err("样本最多 512 个 UTF-16 码元。".into()); }
                let command = self.quick_command_for_screen(view, row, draft, false)?;
                let web = self.web_quick.as_mut().ok_or(STALE)?;
                web.check = None;
                let result = plugins::CheckedShortcutSample::check(&command, &sample)?;
                let id = web.next();
                web.check = Some(Check { id, screen: web.screen, catalog: self.catalog_revision, sample, result });
            }
            QuickInput::Prepare { view, row, draft, sample, trial, check } => {
                self.prepare_web_quick_run(view, row, draft, sample, trial, check)?;
            }
            QuickInput::Confirm { receipt } => {
                let run = self.web_quick.as_mut().and_then(|web| web.run.take()).filter(|run| run.id == receipt)
                    .ok_or("执行确认已失效，请重新检查。")?;
                self.commit_web_quick_run(run)?;
            }
            QuickInput::Output { id, trial } => {
                self.web_output(id, trial).ok_or("该输出已过期。")?;
                let web = self.web_quick.as_mut().ok_or(STALE)?;
                if !matches!(web.screen, Screen::Output { .. }) { web.output_return = web.screen; }
                web.change(Screen::Output { id, trial });
            }
            QuickInput::Copy { id, trial } => self.web_quick_output_action(id, trial, true)?,
            QuickInput::SaveOutput { id, trial } => self.web_quick_output_action(id, trial, false)?,
            QuickInput::Stop { id, trial } => {
                let lane = if trial { ProcessLane::ShortcutTrial } else { ProcessLane::Quick };
                if self.web_quick.as_ref().is_some_and(|web| web.screen == Screen::Output { id, trial }) {
                    if let Some(job) = self.busy.as_ref().filter(|job| job.id == id && job.kind == Job::Script(lane)) {
                        job.cancel.store(true, Ordering::Release);
                        if let Some(output) = self.process_receipt_mut(lane).as_mut().filter(|entry| entry.id == id) {
                            output.status = "正在取消，等待指令退出。".into();
                        }
                    }
                }
            }
            QuickInput::Snapshot | QuickInput::Dirty { .. } | QuickInput::Decline { .. } => {}
        }
        Ok(())
    }

    pub(super) fn update_web_quick(&mut self, message: u32) {
        if self.web_quick.is_none() { return; }
        let mut changed = false;
        if message == web_ui::QUICK_CLOSE {
            self.hide_web_quick();
            changed = true;
        }
        if let Some(web) = &mut self.web_quick {
            if web.run.as_ref().is_some_and(|run| run.focus != web.focus.load(Ordering::Acquire)
                || run.catalog != self.catalog_revision)
            { web.run = None; changed = true; }
            if matches!(web.screen, Screen::Detail { catalog, .. } if catalog != self.catalog_revision) {
                web.change(Screen::Library);
                changed = true;
            }
        }
        for _ in 0..16 {
            let Some(request) = self.web_quick.as_ref().and_then(|web| web.requests.try_recv().ok()) else { break; };
            let dirty_only = matches!(request.input, QuickInput::Dirty { .. });
            if let Some(web) = &mut self.web_quick { web.picked_path = None; }
            let result = self.handle_web_quick(request.input);
            if dirty_only {
                let _ = request.answer.try_send(result.map(|()| None));
                continue;
            }
            self.publish_web_quick();
            let _ = request.answer.try_send(result.map(|()| self.web_quick.as_ref().and_then(|web| web.published.clone())));
        }
        if changed || self.web_quick.as_ref().is_some_and(|web| web.visible
            && web.published.as_ref().is_none_or(|snapshot| snapshot.catalog != self.catalog_revision
                || snapshot.running != self.user_job_active() || snapshot.theme != self.settings.ui_theme))
        { self.publish_web_quick(); }
    }
}

#[cfg(test)]
#[test]
fn editing_web_quick_name_preserves_saved_identity_arguments_and_rules() {
    let mut command = Settings::default().shortcuts.remove(0);
    command.history_id = Some("a".repeat(32));
    command.path = "@app/tools/example.exe".into();
    command.args = vec!["a\nb".into(), "".into()];
    command.matchers = serde_json::from_str(
        r#"[{"Kind":"Regex","Value":"^item:(.*)$","Capture":1,"Surfaces":["Selection"]}]"#,
    ).unwrap();
    let mut draft = QuickDraft::from(&command);
    draft.name = "改名".into();
    let edited = draft.shortcut(Some(&command), true).unwrap();
    assert_eq!(edited.name, "改名");
    assert_eq!(edited.path, command.path);
    assert_eq!(edited.args, command.args);
    assert_eq!(edited.matchers, command.matchers);
    assert_eq!(edited.history_id, command.history_id);
}

