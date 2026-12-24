//! Import only explicitly selected Quick Commands into the live Settings draft.
//! Never import a profile, expose raw JSON, inspect programs, or save/run here.
use super::*;
use crate::explorer_selection::{
    read_shortcut_import_config, shortcut_import_program_drive_is_local, SHORTCUT_CONFIG_MAX_BYTES,
};
use serde::{
    de::{self, SeqAccess, Visitor},
    Deserialize, Deserializer,
};
use std::time::{Duration, Instant};
use windows_sys::Win32::UI::Controls::Dialogs::{OFN_DONTADDTORECENT, OFN_NODEREFERENCELINKS};

const MAX_BATCH: usize = 8;
const IMPORT_TIMER: usize = 47;
const READ_WINDOW: Duration = Duration::from_secs(2);
const READING: &str = "正在读取本地配置…";
const STALE: &str = "快捷指令设置或选择已改变，未加入草稿。";

#[derive(Deserialize)]
struct SourceConfig {
    #[serde(rename = "Shortcuts")]
    shortcuts: Capped<SourceCommand, MAX_BATCH>,
}

#[derive(Deserialize)]
#[serde(rename_all = "PascalCase")]
struct SourceCommand {
    name: String,
    keyword: String,
    path: String,
    args: Option<Capped<String, 64>>,
    #[serde(default, rename = "Match")]
    matchers: Vec<serde::de::IgnoredAny>,
}

// Bound allocations during parsing, not merely the accepted result length.
struct Capped<T, const N: usize>(Vec<T>);

impl<'de, T: Deserialize<'de>, const N: usize> Deserialize<'de> for Capped<T, N> {
    fn deserialize<D: Deserializer<'de>>(decoder: D) -> Result<Self, D::Error> {
        struct List<T, const N: usize>(std::marker::PhantomData<T>);
        impl<'de, T: Deserialize<'de>, const N: usize> Visitor<'de> for List<T, N> {
            type Value = Capped<T, N>;
            fn expecting(&self, format: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
                write!(format, "a sequence with at most {N} entries")
            }
            fn visit_seq<A: SeqAccess<'de>>(self, mut entries: A) -> Result<Self::Value, A::Error> {
                let mut values = Vec::new();
                while values.len() < N {
                    match entries.next_element()? {
                        Some(item) => values.push(item),
                        None => return Ok(Capped(values)),
                    }
                }
                if entries.next_element::<de::IgnoredAny>()?.is_some() {
                    return Err(de::Error::invalid_length(N + 1, &self));
                }
                Ok(Capped(values))
            }
        }
        decoder.deserialize_seq(List::<T, N>(std::marker::PhantomData))
    }
}

struct Batch(Vec<Shortcut>);

fn printable(s: &str) -> bool {
    s.chars().all(|ch| {
        !ch.is_control()
            && (!ch.is_whitespace() || ch == ' ')
            && !matches!(ch, '\u{00ad}' | '\u{034f}' | '\u{061c}' | '\u{180e}'
            | '\u{200b}'..='\u{200f}' | '\u{202a}'..='\u{202e}'
            | '\u{2060}'..='\u{206f}' | '\u{feff}' | '\u{fff9}'..='\u{fffb}')
    })
}

fn command_target(raw: &str) -> Option<PathBuf> {
    // Do not let the native review interpret any part as a mnemonic.
    if raw.encode_utf16().count() > 140 || !printable(raw) || raw.contains('&') {
        return None;
    }
    let path = LocalLaunchEntry::new("导入指令", Path::new(raw)).ok()?;
    let exact = path.path().to_str()?;
    // Do not silently repair spelling, separators, quoting, ADS or relative
    // paths. The drive letter alone is case-insensitive.
    if exact.get(1..)? != raw.get(1..)? {
        return None;
    }
    let extension = path.path().extension()?.to_str()?;
    (extension.eq_ignore_ascii_case("ps1") || extension.eq_ignore_ascii_case("exe"))
        .then(|| PathBuf::from(raw))
}

impl Batch {
    fn parse(data: &[u8]) -> Res<Self> {
        const BAD: &str =
            "无法读取轻坞快捷指令配置。需要有效 UTF-8 JSON，每份最多 8 条指令、每条 64 个参数。";
        if data.len() > SHORTCUT_CONFIG_MAX_BYTES {
            return Err("配置文件超过 2 MiB，未导入。".into());
        }
        let raw = std::str::from_utf8(data).map_err(|_| BAD)?;
        let source: SourceConfig =
            serde_json::from_str(raw.strip_prefix('\u{feff}').unwrap_or(raw)).map_err(|_| BAD)?;
        if source.shortcuts.0.is_empty() {
            return Err("每次只导入含 1–8 条快捷指令的配置，未加入任何指令。".into());
        }
        let mut commands = Vec::new();
        let mut keys = BTreeSet::new();
        let mut visible_units = 0usize;
        for command in source.shortcuts.0 {
            let SourceCommand {
                name,
                keyword,
                path,
                args,
                matchers,
            } = command;
            if !matchers.is_empty() {
                return Err("来源含自定义匹配规则，未导入。可先在配置副本移除这些规则。".into());
            }
            if name.trim() != name
                || name.encode_utf16().count() > 80
                || keyword.encode_utf16().count() > 48
                || !printable(&name)
                || !printable(&keyword)
            {
                return Err("来源的名称或关键字含不可显示字符，或长度超限。".into());
            }
            valid_keyword(&name, &keyword)?;
            if !keys.insert(keyword.to_lowercase()) || keyword.eq_ignore_ascii_case("sys") {
                return Err("来源有重复或保留关键字；请改名后重试。".into());
            }
            if command_target(&path).is_none() {
                return Err(
                    "只导入使用明确的本地绝对 .ps1/.exe 路径的指令；请先修改来源副本。".into(),
                );
            }
            let args = args.map(|args| args.0).unwrap_or_default();
            if args.last().is_some_and(String::is_empty)
                || args
                    .iter()
                    .any(|arg| arg.chars().any(|ch| ch.is_control() && ch != '\t'))
                || args
                    .iter()
                    .map(|arg| arg.encode_utf16().count() + 2)
                    .sum::<usize>()
                    > EDIT_READ_LIMIT
            {
                return Err(
                    "来源的静态参数过长、带换行/控制字符或末尾空参数，无法原样导入。".into(),
                );
            }
            visible_units += path.encode_utf16().count();
            if visible_units > 520 {
                return Err("程序路径太长，无法在确认框内完整核对。请拆成更小的配置。".into());
            }
            commands.push(Shortcut {
                history_id: None,
                name,
                keyword,
                path,
                args,
                use_input: false,
                confirm: true,
                matchers: Vec::new(),
                file_extensions: Vec::new(),
            });
        }
        Ok(Self(commands))
    }

    fn check_conflicts(&self, current: &Settings, live_key: Option<&str>) -> Res<()> {
        let live_key = live_key.map(|key| key.trim().to_lowercase());
        let existing = current.shortcuts.len();
        // Reuse the exact primary/visible-alias conflict policy of Quick
        // Commands, without touching the active Settings or its credentials.
        let mut proposed = Settings {
            shortcuts: current.shortcuts.clone(),
            presets: current.presets.clone(),
            ..Settings::default()
        };
        proposed.shortcuts.extend(self.0.iter().cloned());
        if (existing..proposed.shortcuts.len()).any(|row| {
            live_key.as_deref() == Some(proposed.shortcuts[row].keyword.to_lowercase().as_str())
                || crate::plugins::shortcut_template_keyword_conflicts(&proposed, row)
        }) {
            return Err("存在与现有指令、预设或当前编辑冲突的关键字；未加入任何指令。".into());
        }
        Ok(())
    }

    fn review(&self) -> String {
        let paths = self
            .0
            .iter()
            .enumerate()
            .map(|(i, item)| format!("{}. {}", i + 1, item.path))
            .collect::<Vec<_>>()
            .join("\n");
        format!("将以下 {} 条指令加入当前草稿？\n\n{paths}\n\n静态参数会原样带入，可能含私人数据；此处不显示参数。\n每次运行仍需确认；不传入选区内容，不复制文件权限或历史标识。\n不会检查、复制或运行上述程序。只在你点「保存」后写入当前配置。", self.0.len())
    }
}

#[derive(Clone, Copy, PartialEq, Eq)]
pub(super) struct Seed {
    generation: u64,
    count: usize,
    row: Option<usize>,
}

#[derive(Clone, Copy, PartialEq, Eq)]
pub(super) struct Activation {
    seed: Seed,
    focus_generation: u64,
}

pub(super) fn activation(owner: HWND, button: HWND) -> Option<Activation> {
    let seed = seed(owner, button, true)?;
    let focus_generation = DETACHED_EDITOR_FOCUS.with(|editors| {
        editors
            .borrow()
            .get(&(owner as usize))?
            .import_focus_generation
    })?;
    Some(Activation {
        seed,
        focus_generation,
    })
}

fn seed(owner: HWND, button: HWND, require_button: bool) -> Option<Seed> {
    let frame = crate::plugin_frame::identity(unsafe { GetAncestor(owner, GA_ROOT) })?;
    let focus = unsafe { GetFocus() };
    if !frame.is_kind(crate::plugin_frame::Kind::Shortcuts)
        || !frame.accepts_ui()
        || button.is_null()
        || unsafe { IsWindowVisible(button) == 0 || IsWindowEnabled(button) == 0 }
        || (require_button && focus != button)
        || focus.is_null()
        || (focus != frame.hwnd && focus != owner && unsafe { GetParent(focus) } != owner)
    {
        return None;
    }
    let generation = restore_generation(owner)?;
    let list = unsafe { GetDlgItem(owner, i32::from(LIST)) };
    if list.is_null() {
        return None;
    }
    let count = usize::try_from(msg(list, LB_GETCOUNT, 0, 0)).ok()?;
    let row = usize::try_from(msg(list, LB_GETCURSEL, 0, 0)).ok();
    if row.is_some_and(|row| row >= count) || (row.is_none() && count != 0) {
        return None;
    }
    Some(Seed {
        generation,
        count,
        row,
    })
}

struct Witness {
    seed: Seed,
    commands: Vec<Shortcut>,
    presets: Vec<String>,
    fields: Vec<PluginFieldValue>,
    find: Vec<u16>,
    sample: Vec<u16>,
    match_open: bool,
}

pub(super) struct Read {
    stop: Arc<AtomicBool>,
    until: Instant,
    witness: Witness,
    focus: usize,
    reply: mpsc::Receiver<Res<Batch>>,
    ready: Option<Res<Batch>>,
}

impl Drop for Read {
    fn drop(&mut self) {
        self.stop.store(true, Ordering::Release);
    }
}

static READER_BUSY: AtomicBool = AtomicBool::new(false);
struct Slot;
impl Drop for Slot {
    fn drop(&mut self) {
        READER_BUSY.store(false, Ordering::Release);
    }
}

fn queue_changed(owner: HWND) -> bool {
    EVENTS.with(|events| {
        events
            .borrow()
            .get(&(owner as usize))
            .is_some_and(|events| {
                events.iter().any(|event| {
                    matches!(
                        event,
                        Event::Close
                            | Event::RestoreShortcut(_)
                            | Event::ImportShortcuts(_)
                            | Event::Command(LIST, ON_SEL)
                            | Event::Command(
                                SAVE | CANCEL
                                    | ADD
                                    | REMOVE
                                    | TEMPLATE_SHORTCUT
                                    | FIND_SHORTCUT
                                    | BROWSE
                                    | SCRIPT_EDITOR
                                    | MATCH_TOGGLE
                                    | MATCH_CHECK,
                                0
                            )
                    )
                })
            })
    })
}

pub(super) fn record_enter(owner: HWND, pressed: Option<Activation>) {
    DETACHED_EDITOR_FOCUS.with(|editors| {
        if let Some(state) = editors.borrow_mut().get_mut(&(owner as usize)) {
            state.import_enter = pressed;
        }
    });
}

pub(super) fn take_enter(owner: HWND) -> Option<Activation> {
    DETACHED_EDITOR_FOCUS.with(|editors| {
        editors
            .borrow_mut()
            .get_mut(&(owner as usize))?
            .import_enter
            .take()
    })
}

pub(super) fn stop_pending(owner: HWND) {
    let stopped = DETACHED_EDITOR_FOCUS.with(|editors| {
        let mut editors = editors.borrow_mut();
        let Some(state) = editors.get_mut(&(owner as usize)) else {
            return false;
        };
        state.import_enter = None;
        // Retire authorizations still queued when the actual button loses
        // focus, even if it regains focus before the settings pump drains.
        state.import_focus_generation = state
            .import_focus_generation
            .and_then(|generation| generation.checked_add(1));
        if let Some(stop) = &state.import_stop {
            stop.store(true, Ordering::Release);
            return true;
        }
        false
    });
    if stopped {
        unsafe {
            KillTimer(owner, IMPORT_TIMER);
        }
    }
}

impl Editor {
    fn shortcut_import_seed(&self, require_button: bool) -> Option<Seed> {
        if self.area != SettingsArea::Shortcuts
            || self.mode != Mode::Commands
            || self.done
            || !self
                .detached
                .is_some_and(crate::plugin_frame::Identity::accepts_ui)
            || queue_changed(self.h)
        {
            return None;
        }
        let snapshot = seed(self.h, self.import_shortcut, require_button)?;
        (self.index == snapshot.row && self.general.shortcuts.len() == snapshot.count)
            .then_some(snapshot)
    }

    fn import_witness(&self) -> Option<Witness> {
        Some(Witness {
            seed: self.shortcut_import_seed(true)?,
            commands: self.general.shortcuts.clone(),
            presets: self
                .general
                .presets
                .iter()
                .map(|preset| preset.keyword.clone())
                .collect(),
            fields: self.plugin_field_values()?,
            find: plugin_edit_units(self.shortcut_find_edit)?,
            sample: plugin_edit_units(self.match_sample)?,
            match_open: self.match_open,
        })
    }

    fn import_still_current(&self, witness: &Witness) -> bool {
        self.shortcut_import_seed(false) == Some(witness.seed)
            && self.general.shortcuts == witness.commands
            && self
                .general
                .presets
                .iter()
                .map(|preset| &preset.keyword)
                .eq(&witness.presets)
            && self.match_open == witness.match_open
            && self.plugin_field_values().as_ref() == Some(&witness.fields)
            && plugin_edit_units(self.shortcut_find_edit).as_ref() == Some(&witness.find)
            && plugin_edit_units(self.match_sample).as_ref() == Some(&witness.sample)
    }

    fn pick_shortcut_config(&self) -> Option<PathBuf> {
        let mut name = vec![0u16; 4096];
        let filter = wide("轻坞 JSON 配置 (*.json)\0*.json\0");
        let title = wide("选择另一份轻坞配置");
        let mut request: OPENFILENAMEW = unsafe { std::mem::zeroed() };
        request.lStructSize = std::mem::size_of::<OPENFILENAMEW>() as u32;
        request.hwndOwner = self.modal_owner();
        request.lpstrFilter = filter.as_ptr();
        request.lpstrTitle = title.as_ptr();
        request.lpstrFile = name.as_mut_ptr();
        request.nMaxFile = name.len() as u32;
        request.Flags = OFN_FILEMUSTEXIST
            | OFN_PATHMUSTEXIST
            | OFN_NOCHANGEDIR
            | OFN_NODEREFERENCELINKS
            | OFN_DONTADDTORECENT;
        if unsafe { GetOpenFileNameW(&mut request) } == 0 {
            return None;
        }
        let count = name.iter().position(|&unit| unit == 0)?;
        let path = String::from_utf16(&name[..count]).ok()?;
        Some(PathBuf::from(path))
    }

    pub(super) fn start_shortcut_import(&mut self, pressed: Activation) -> Res<()> {
        self.start_shortcut_import_with(pressed, Self::pick_shortcut_config)
    }

    pub(super) fn start_shortcut_import_with(
        &mut self,
        pressed: Activation,
        pick: impl FnOnce(&Self) -> Option<PathBuf>,
    ) -> Res<()> {
        if self.shortcut_import.is_some()
            || activation(self.h, self.import_shortcut) != Some(pressed)
        {
            return Ok(());
        }
        let Some(witness) = self
            .import_witness()
            .filter(|witness| witness.seed == pressed.seed)
        else {
            return Ok(());
        };
        if activation(self.h, self.import_shortcut) != Some(pressed) {
            return Ok(());
        }
        // The Button activation is consumed here. Its focus generation is
        // deliberately not part of the independent post-picker draft witness.
        let Some(path) = pick(self) else {
            return Ok(());
        };
        if !self.import_still_current(&witness) {
            return Err(STALE.into());
        }
        if self
            .config_dir
            .join("config.json")
            .to_str()
            .zip(path.to_str())
            .is_some_and(|(here, picked)| here.eq_ignore_ascii_case(picked))
        {
            return Err("这是当前配置。请选择另一份轻坞配置。".into());
        }
        let frame = self.detached.ok_or(STALE)?.hwnd as usize;
        let focus = unsafe { GetFocus() } as usize;
        let owner = self.h as usize;
        if focus == 0
            || (focus != frame && focus != owner && unsafe { GetParent(focus as HWND) } != self.h)
        {
            return Err(STALE.into());
        }
        let (send_reply, reply) = mpsc::channel();
        let stop = Arc::new(AtomicBool::new(false));
        let canceled = stop.clone();
        let until = Instant::now() + READ_WINDOW;
        if READER_BUSY.swap(true, Ordering::AcqRel) {
            return Err("上次配置读取尚未结束，请稍后再试。".into());
        }
        let slot = Slot;
        if unsafe { SetTimer(self.h, IMPORT_TIMER, 120, None) } == 0 {
            return Err("无法开始读取配置。".into());
        }
        if std::thread::Builder::new()
            .name("qingdock-shortcut-config-import".into())
            .spawn(move || {
                let current = || {
                    !canceled.load(Ordering::Acquire)
                        && Instant::now() < until
                        && unsafe {
                            GetForegroundWindow() == frame as HWND
                                && GetAncestor(owner as HWND, GA_ROOT) == frame as HWND
                                && IsWindowVisible(owner as HWND) != 0
                        }
                        && crate::native::focused_window(frame as HWND) == focus as HWND
                };
                let result = (|| {
                    let data = read_shortcut_import_config(&path, &current)?;
                    let batch = Batch::parse(&data)?;
                    for item in &batch.0 {
                        if !current() {
                            return Err(STALE.into());
                        }
                        if !shortcut_import_program_drive_is_local(Path::new(&item.path)) {
                            return Err("来源指令指向非直接本地磁盘；未加入任何指令。".into());
                        }
                    }
                    if !current() {
                        return Err(STALE.into());
                    }
                    Ok(batch)
                })();
                drop(slot);
                if send_reply.send(result).is_ok() {
                    unsafe {
                        PostMessageW(owner as HWND, WM_NULL, 0, 0);
                    }
                }
            })
            .is_err()
        {
            unsafe {
                KillTimer(self.h, IMPORT_TIMER);
            }
            return Err("无法开始读取配置。".into());
        }
        DETACHED_EDITOR_FOCUS.with(|editors| {
            if let Some(state) = editors.borrow_mut().get_mut(&(self.h as usize)) {
                state.import_stop = Some(stop.clone());
            }
        });
        self.shortcut_import = Some(Read {
            stop,
            until,
            witness,
            focus,
            reply,
            ready: None,
        });
        put(self.err, READING);
        Ok(())
    }

    pub(super) fn cancel_shortcut_import(&mut self) {
        if self.shortcut_import.take().is_some() {
            unsafe {
                KillTimer(self.h, IMPORT_TIMER);
            }
            self.detach_shortcut_import_witness();
            if get(self.err) == READING {
                put(self.err, "已取消本次导入，草稿未改。");
            }
        }
    }

    fn detach_shortcut_import_witness(&self) {
        DETACHED_EDITOR_FOCUS.with(|editors| {
            if let Some(state) = editors.borrow_mut().get_mut(&(self.h as usize)) {
                state.import_stop = None;
            }
        });
    }

    pub(super) fn poll_shortcut_import(&mut self) -> Res<()> {
        let Some(read) = self.shortcut_import.as_ref() else {
            return Ok(());
        };
        if read.stop.load(Ordering::Acquire)
            || unsafe { GetFocus() } as usize != read.focus
            || !self.import_still_current(&read.witness)
        {
            self.cancel_shortcut_import();
            return Ok(());
        }
        if Instant::now() >= read.until {
            self.cancel_shortcut_import();
            return Err("读取配置已超时，草稿未改。".into());
        }
        let Some(read) = self.shortcut_import.as_mut() else {
            return Ok(());
        };
        if read.ready.is_none() {
            match read.reply.try_recv() {
                Ok(result) => read.ready = Some(result),
                Err(mpsc::TryRecvError::Empty) => return Ok(()),
                Err(mpsc::TryRecvError::Disconnected) => {
                    read.ready = Some(Err("无法读取这份配置。".into()))
                }
            }
        }
        // An Enter that closed the file picker cannot also confirm this review.
        if unsafe {
            GetAsyncKeyState(VK_RETURN as i32) < 0 || GetAsyncKeyState(VK_SPACE as i32) < 0
        } {
            return Ok(());
        }
        let Some(mut read) = self.shortcut_import.take() else {
            return Ok(());
        };
        unsafe {
            KillTimer(self.h, IMPORT_TIMER);
        }
        self.detach_shortcut_import_witness();
        let batch = read.ready.take().ok_or(STALE)??;
        let key = self.index.map(|_| self.one(1));
        batch.check_conflicts(&self.general, key.as_deref())?;
        if !self.import_still_current(&read.witness) {
            return Err(STALE.into());
        }
        if !confirm(self.modal_owner(), &batch.review()) {
            if get(self.err) == READING {
                put(self.err, "未导入，草稿未改。");
            }
            return Ok(());
        }
        if !self.import_still_current(&read.witness) {
            return Err(STALE.into());
        }
        batch.check_conflicts(&self.general, key.as_deref())?;
        self.append_shortcut_import(batch)
    }

    fn append_shortcut_import(&mut self, batch: Batch) -> Res<()> {
        let count = batch.0.len();
        let before = self.general.shortcuts.len();
        let mut appended = 0;
        for shortcut in &batch.0 {
            let label = format!("{}   [{}]", shortcut.name, shortcut.keyword);
            let row = msg(self.list, LB_ADDSTRING, 0, wide(&label).as_ptr() as isize);
            if row != (before + appended) as isize {
                if row >= before as isize {
                    msg(self.list, LB_DELETESTRING, row as usize, 0);
                }
                while appended != 0 {
                    appended -= 1;
                    msg(self.list, LB_DELETESTRING, before + appended, 0);
                }
                return Err("未能完整追加指令，草稿未改。".into());
            }
            appended += 1;
        }
        self.general.shortcuts.extend(batch.0);
        invalidate_restore(self.h);
        // Nonempty editors keep the exact active native fields (including
        // uncommitted text/checkboxes), selection, Find and test sample.
        if before == 0 {
            self.fill();
        }
        put(
            self.err,
            &format!("已加入 {count} 条指令草稿，点击「保存」才生效。"),
        );
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_typed_shortcuts_are_imported_and_private_arg_stays_out_of_review() {
        let config = br#"{
          "Providers": {"Key":"provider-secret"},
          "Shortcuts":[{"Name":"Run","Keyword":"owned-import","Path":"C:\\Fixture\\tool.exe",
            "Args":["private-argument","","last"],"UseInput":true,"Confirm":false,"FileExtensions":["png"],
            "HistoryId":"aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa","Unrelated":{"Key":"another-secret"}}]
        }"#;
        let batch = Batch::parse(config).unwrap();
        let row = &batch.0[0];
        assert!(
            row.confirm
                && !row.use_input
                && row.history_id.is_none()
                && row.file_extensions.is_empty()
        );
        assert!(row
            .args
            .iter()
            .map(String::as_str)
            .eq(["private-argument", "", "last"]));
        let review = batch.review();
        assert!(
            review.contains(r"C:\Fixture\tool.exe")
                && !review.contains("secret")
                && !review.contains("private-argument")
        );
        let mut settings = Settings::default();
        assert!(batch
            .check_conflicts(&settings, Some("OWNED-IMPORT"))
            .is_err());
        settings.shortcuts.push(row.clone());
        assert!(batch.check_conflicts(&settings, None).is_err());
    }

    #[test]
    fn invalid_paths_rules_lossy_arguments_and_duplicate_keywords_reject_everything() {
        for invalid in [
            r"tool.ps1",
            r"C:\..\tool.ps1",
            r"\\share\folder\tool.exe",
            r"C:\Folder\tool.exe:stream",
            r"C:\Folder\tool.cmd",
            r"C:\A&B\tool.exe",
            "C:\\Fixture\\\u{202e}x.exe",
        ] {
            assert!(command_target(invalid).is_none());
        }
        let row = serde_json::json!({"Name":"One", "Keyword":"one", "Path":r"C:\Local\ok.ps1","Args":[""]});
        assert!(Batch::parse(
            serde_json::json!({"Shortcuts":[row.clone()]})
                .to_string()
                .as_bytes()
        )
        .is_err());
        let mut good = row.clone();
        good["Args"] = serde_json::json!(["kept"]);
        let mut bad = good.clone();
        bad["Keyword"] = serde_json::json!("ONE");
        assert!(Batch::parse(
            serde_json::json!({"Shortcuts":[good.clone(),bad]})
                .to_string()
                .as_bytes()
        )
        .is_err());
        let mut matcher = good;
        matcher["Match"] = serde_json::json!([{"Kind":"Url"}]);
        assert!(Batch::parse(
            serde_json::json!({"Shortcuts":[matcher]})
                .to_string()
                .as_bytes()
        )
        .is_err());
    }
}

// Hosted smoke hands the picker callback an owned path, but takes the real
// queued native Button activation and exercises the same subsequent reader.
impl Panel {
    pub(crate) fn fixture_shortcut_import_pick(
        &mut self,
        path: Option<&Path>,
    ) -> Option<(bool, bool)> {
        let owner = self.hwnd() as usize;
        let Event::ImportShortcuts(pressed) = EVENTS.with(|events| {
            let mut events = events.borrow_mut();
            let queue = events.get_mut(&owner)?;
            let index = queue
                .iter()
                .position(|event| matches!(event, Event::ImportShortcuts(_)))?;
            queue.remove(index)
        })?
        else {
            return None;
        };
        let offered = Cell::new(false);
        self.editor
            .start_shortcut_import_with(pressed, |_| {
                offered.set(true);
                path.map(Path::to_path_buf)
            })
            .ok()?;
        Some((offered.get(), self.editor.shortcut_import.is_some()))
    }

    pub(crate) fn fixture_shortcut_import_pending(&self) -> bool {
        self.editor.shortcut_import.is_some()
    }

    pub(crate) fn fixture_shortcut_import_stop(&mut self) {
        self.editor.cancel_shortcut_import();
    }

    pub(crate) fn fixture_shortcut_import_snapshot(
        &self,
    ) -> Option<(Vec<Shortcut>, Option<usize>, Vec<u16>, Vec<u16>, Vec<u16>)> {
        let e = &self.editor;
        Some((
            e.general.shortcuts.clone(),
            e.index,
            plugin_edit_units(e.text_at(0))?,
            plugin_edit_units(e.text_at(COMMAND_ARGUMENTS_FIELD))?,
            plugin_edit_units(e.shortcut_find_edit)?,
        ))
    }
}
