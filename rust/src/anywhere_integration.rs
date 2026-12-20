//! App-owned authority for the independent temporary Anywhere window.
//! The native window can't authorize a host selection, start a worker or
//! grant itself access to a model configuration.
use super::*;
use crate::{
    anywhere_question::{Document, DocumentId, DraftStamp, PreparedSend, PreparedVisionSend, PresetTextSource, ReplyOwner, VisionSource, DIRECT_IMAGE_INSTRUCTION},
    anywhere_question_window::{Action as QuestionAction, QuestionWindow, Receipt, SettingsReceipt},
    anywhere_file_text::{FileContentRule, Profile as FileProfile},
    plugin_frame::FrameEvent,
};

pub(super) struct ContextPaste {
    pub(super) id: u64,
    new_document: bool,
    receipt: Receipt,
    sequence: u32,
    deadline: std::time::Instant,
}

enum PresetHostText {
    Home { query: Vec<u16>, rows: u64 },
    Pick { input: HostInput, kinds: Vec<ShellItemKind>, session: u64, generation: u64, origin: Option<PickOrigin> },
}

/// Only the first explicitly confirmed Home typed image request can carry
/// this receipt. The containing Active job already owns the ReplyOwner.
pub(super) struct HomeVisionUse {
    action: home_vision_acquire::VisionCandidate,
    catalog_revision: u64,
    disk: ConfigRevision,
}

impl HomeVisionUse {
    fn key_for<'a>(settings: &Settings, action: &'a home_vision_acquire::VisionCandidate) -> Option<(&'static str, &'a str)> {
        (settings.question_image_target(&action.preset).as_ref() == Some(&action.target)).then_some(())?;
        launcher_history::home_vision_key(&action.preset, &settings.eligible_preset_history_ids())
    }

    fn key_at(&self, catalog_revision: u64, disk: &ConfigRevision, live: &Settings) -> Option<(&'static str, &str)> {
        if self.catalog_revision != catalog_revision || &self.disk != disk { return None; }
        Self::key_for(live, &self.action)
    }
}

struct TextPresetActivation {
    hit: plugins::Match,
    row: usize,
    stamp: ActionStamp,
    source: PresetHostText,
}

const TEXT_PRESET_CONFIRM: &str = "发送此文字预设？";
const TEXT_PRESET_SMOKE_TIMER: usize = 930;
const VISION_CONFIRM: &str = "确认发送图片提问";
const FILE_BODY_CONFIRM: &str = "确认发送文件正文";

enum DirectFileSend { Text(PreparedSend), Vision(PreparedVisionSend) }

enum ComposeSendRefusal { Other(String), BindingDrift }

impl From<String> for ComposeSendRefusal {
    fn from(message: String) -> Self { Self::Other(message) }
}
impl From<&str> for ComposeSendRefusal {
    fn from(message: &str) -> Self { Self::Other(message.into()) }
}

pub(super) fn exact_attachment_identity(value: &str, max_units: usize) -> Res<&str> {
    // Image consent may show an abbreviated preview of the *input*, but
    // never a clipped, escaped, blank, or visually hidden destination.
    if value.is_empty() || value.trim() != value || value.encode_utf16().take(max_units + 1).count() > max_units
        || value.chars().any(|ch| matches!(ch,
            '\u{115f}'..='\u{1160}' | '\u{17b4}'..='\u{17b5}' | '\u{3164}' | '\u{fe00}'..='\u{fe0f}'
            | '\u{ffa0}' | '\u{fff0}'..='\u{fff8}' | '\u{1bca0}'..='\u{1bca3}'
            | '\u{1d173}'..='\u{1d17a}' | '\u{e0000}'..='\u{e0fff}'))
    {
        return Err("附件连接的模型名、连接名或主机无法完整、清楚地显示。没有发送。".into());
    }
    let (visible, clipped) = consent_display(value, max_units);
    if clipped || visible != value {
        return Err("附件连接的模型名、连接名或主机含不明确的字符。没有发送。".into());
    }
    Ok(value)
}

pub(super) fn attachment_destination(provider: &Provider) -> Res<(String, &str, &str)> {
    let endpoint = provider.endpoint()?;
    let host = match endpoint.host().ok_or("无法确认模型主机。")? {
        url::Host::Ipv6(ip) => format!("[{ip}]"),
        host => host.to_string(),
    };
    let port = endpoint.port().map_or_else(String::new, |port| format!(":{port}"));
    let origin = format!("{}://{host}{port}", endpoint.scheme());
    exact_attachment_identity(&origin, 96)?;
    let model = exact_attachment_identity(&provider.model, 96)?;
    let alias = exact_attachment_identity(&provider.id, 48)?;
    Ok((origin, model, alias))
}

pub(crate) fn validate_direct_file_identity(preset: &core::Preset, provider: &Provider) -> Res<()> {
    exact_attachment_identity(&preset.name, 80)
        .map_err(|_| "文件直发的预设名称必须可完整、清楚地显示（最多 80 个 UTF-16 单元）。".to_owned())?;
    attachment_destination(provider)?;
    Ok(())
}

fn vision_send_notice(provider: &Provider, preset: &core::Preset, question: &str,
                      size: (u32, u32), source: VisionSource, scale_scope: Option<&str>) -> Res<String> {
    let (origin, model, alias) = attachment_destination(provider)?;
    let instructions = if preset.system_prompt.is_empty() { "无".into() }
        else { consent_identity(&preset.system_prompt, 160) };
    let file_scope = match source {
        VisionSource::SuperPanelPng => "不会另附文件名或路径。",
        VisionSource::SuperPanelJpeg => "由本地 JPEG 转换，不会另附文件名、路径或原始元数据。",
        _ => "",
    };
    let scaled = scale_scope.map_or_else(String::new, |scope| format!("\n{scope}。"));
    Ok(format!(
        "发送这个图片提问？\n\n模型：{model}\n连接：{alias}\n目标主机：{origin}\n预设：{}\n\n发送 1 张 PNG（{}×{}）、完整问题和预设指令。{file_scope}{scaled}\n问题预览：{}\n预设指令预览：{}\n\n点「确定」才发送。",
        consent_identity(&preset.name, 96), size.0, size.1, consent_identity(question, 220), instructions,
    ))
}

fn confirm_attachment_send(owner: HWND, title: &str, notice: &str) -> bool {
    use windows_sys::Win32::UI::Input::KeyboardAndMouse::{GetAsyncKeyState, VK_SPACE};
    use windows_sys::Win32::UI::WindowsAndMessaging::{MB_DEFBUTTON2, MB_ICONQUESTION, MB_OKCANCEL};
    // Pointer input must not open a modal into an independently held
    // activation key either. Keyboard Send normally reached us on keyup.
    [VK_RETURN, VK_SPACE].into_iter().all(|key| unsafe {
        GetKeyState(i32::from(key)) >= 0 && GetAsyncKeyState(i32::from(key)) >= 0
    }) && unsafe { MessageBoxW(owner, wide(notice).as_ptr(), wide(title).as_ptr(),
        MB_OKCANCEL | MB_ICONQUESTION | MB_DEFBUTTON2) } == IDOK
}

struct TextPresetConfirmSmoke {
    expected: String,
    answer: i32,
    until: std::time::Instant,
    sent_exact_answer: bool,
}

thread_local! {
    static TEXT_PRESET_CONFIRM_SMOKE: RefCell<Option<TextPresetConfirmSmoke>> = const { RefCell::new(None) };
}

unsafe extern "system" fn observe_text_preset_confirm(owner: HWND, _: u32, _: usize, _: u32) {
    TEXT_PRESET_CONFIRM_SMOKE.with(|slot| {
        let mut slot = slot.borrow_mut();
        let Some(state) = slot.as_mut() else { KillTimer(owner, TEXT_PRESET_SMOKE_TIMER); return; };
        let popup = GetWindow(owner, GW_ENABLEDPOPUP);
        let expired = std::time::Instant::now() >= state.until;
        if popup.is_null() || popup == owner || GetWindow(popup, GW_OWNER) != owner
            || GetWindowThreadProcessId(popup, null_mut()) != GetCurrentThreadId()
            || get(popup) != TEXT_PRESET_CONFIRM
        {
            if expired { KillTimer(owner, TEXT_PRESET_SMOKE_TIMER); }
            return;
        }
        let default = send(popup, DM_GETDEFID, 0, 0) as u32;
        let mut child = GetWindow(popup, GW_CHILD);
        let mut exact_text = false;
        for _ in 0..16 {
            if child.is_null() || GetParent(child) != popup { break; }
            let mut class = [0u16; 16];
            let n = GetClassNameW(child, class.as_mut_ptr(), class.len() as i32) as usize;
            if IsWindowVisible(child) != 0
                && class.get(..n).is_some_and(|name| name.iter().copied().eq("Static".encode_utf16()))
                && get(child).replace("\r\n", "\n") == state.expected
            {
                exact_text = true;
                break;
            }
            child = GetWindow(child, GW_HWNDNEXT);
        }
        let exact = exact_text && GetForegroundWindow() == popup
            && default >> 16 == DC_HASDEFID && default & 0xffff == IDCANCEL as u32;
        if !exact && !expired { return; }
        // Even a mismatched notice is never given OK. Cancel only this exact
        // native owned dialog and let the fixture fail, not the smoke hang.
        let choice = if exact && !expired { state.answer } else { IDCANCEL };
        let button = GetDlgItem(popup, choice);
        if !button.is_null() && PostMessageW(popup, WM_COMMAND, choice as usize, button as isize) != 0 {
            state.sent_exact_answer = exact && !expired;
            KillTimer(owner, TEXT_PRESET_SMOKE_TIMER);
        } else if expired {
            PostMessageW(popup, WM_CLOSE, 0, 0);
            KillTimer(owner, TEXT_PRESET_SMOKE_TIMER);
        }
    });
}

impl App {
    pub(super) fn require_anywhere_use_enabled(&self) -> Res<()> {
        let user = self.config.parent().ok_or("找不到配置目录。")?;
        if !self.registry.enabled(plugins::ANYWHERE)
            || !Registry::enabled_on_disk(user, plugins::ANYWHERE, true)?
        {
            return Err("AI Anywhere 已停用。可在轻坞插件管理中重新启用。".into());
        }
        Ok(())
    }

    fn require_scaled_jpeg_enabled(doc: &Document) -> Res<()> {
        if doc.scaled_jpeg_original().is_some() && !core::EXPLORER_LARGE_JPEG_PREVIEW_READY {
            return Err("当前版本未启用大尺寸 JPEG，未发送。".into());
        }
        Ok(())
    }

    fn require_detached_document_scope(&self, doc: &Document) -> Res<()> {
        Self::require_scaled_jpeg_enabled(doc)?;
        if let Some(profile) = doc.file_profile() {
            self.checked_file_body_profile(profile)?;
            return Ok(());
        }
        if let Some((preset, target)) = doc.vision_preset() {
            let source = doc.vision_source().ok_or("图片草稿已关闭。")?;
            self.checked_vision_configuration(preset, target, source)?;
            return Ok(());
        }
        if let Some((source, preset)) = doc.text_preset() {
            let surface = match source { PresetTextSource::Home => Surface::Launcher, PresetTextSource::SuperPanel => Surface::Selection };
            let fixed = doc.provider().ok_or("模型连接已经改变。")?;
            if &self.checked_text_preset_provider(preset, surface)? != fixed {
                return Err("文字预设的模型连接已改变。请重新选择。".into());
            }
            return Ok(());
        }
        if doc.plugin_local() {
            self.require_anywhere_use_enabled()
        } else {
            self.require_question_plugin(doc.source())
        }
    }

    pub(super) fn ensure_anywhere_frame(&mut self) -> Res<()> {
        if self.anywhere_question.is_none() {
            self.anywhere_question = Some(QuestionWindow::create(self.h, self.icon)?);
        }
        Ok(())
    }

    fn direct_text_notice(hit: &plugins::Match, provider: &Provider) -> Res<(String, String)> {
        let endpoint = provider.endpoint()?;
        let host = match endpoint.host().ok_or("模型地址无法确认。")? {
            url::Host::Ipv6(ip) => format!("[{ip}]"),
            host => host.to_string(),
        };
        let port = endpoint.port().map_or_else(String::new, |port| format!(":{port}"));
        let (alias, model) = text_preset_direct_labels(provider)?;
        let (mode, source) = match hit.surface {
            Surface::Launcher => ("主页文字", "主页输入"),
            Surface::Selection => ("所选文字", "超级面板选区"),
        };
        let destination = format!("{model} @ {host}{port}（{alias}）");
        // Keep the destination useful even when a narrow row clips the last words.
        let line = format!("{destination} · 直发预设提示词＋{mode}");
        let confirm = format!("发送预设「{}」的提示词和{source}文字（{} 个字符）？\n\n模型：{model}\n连接：{alias}\n地址：{host}{port}\n\n不会发送剪贴板、文件、图片或旧对话。",
            consent_identity(&hit.title, 70), hit.input.chars().count());
        Ok((line, confirm))
    }

    // A candidate disclosure is local and descriptive. No credential read,
    // configuration disk refresh, or request is allowed while selecting.
    pub(super) fn selected_direct_text_line(&self) -> Option<String> {
        let surface = match self.view { View::Home => Surface::Launcher, View::Pick => Surface::Selection, _ => return None };
        let (_, Action::Registered(hit)) = self.items.get(self.selected_row() as usize)? else { return None; };
        let Run::TextPreset(preset) = &hit.run else { return None; };
        if hit.surface != surface || preset.text_dispatch?.mode != core::TextDispatchMode::Direct { return None; }
        let provider = self.settings.provider(preset.provider.as_deref()?).ok()?;
        Self::direct_text_notice(hit, &provider).ok().map(|(line, _)| line)
    }

    fn direct_text_line_measure(&self, line: &str) -> Option<(i32, i32, i32, i32)> {
        use windows_sys::Win32::{Foundation::SIZE, Graphics::Gdi::{
            GetDC, GetTextExtentPoint32W, ReleaseDC, SelectObject,
        }};
        if get(self.hint) != line { return None; }
        unsafe {
            if GetForegroundWindow() != self.h || IsWindowVisible(self.hint) == 0 { return None; }
            let mut rect = RECT::default();
            if GetClientRect(self.hint, &mut rect) == 0 { return None; }
            let font = send(self.hint, WM_GETFONT, 0, 0);
            let dc = GetDC(self.hint);
            if dc.is_null() { return None; }
            let previous = if font == 0 { null_mut() } else { SelectObject(dc, font as _) };
            let text = wide(line);
            let mut extent: SIZE = std::mem::zeroed();
            let measured = !previous.is_null()
                && GetTextExtentPoint32W(dc, text.as_ptr(), (text.len() - 1) as i32, &mut extent) != 0;
            if !previous.is_null() { SelectObject(dc, previous); }
            ReleaseDC(self.hint, dc);
            measured.then_some((rect.right - rect.left, rect.bottom - rect.top, extent.cx, extent.cy))
        }
    }

    fn direct_text_line_is_visible(&self, line: &str) -> bool {
        // In doubt, require the full native notice before queuing a request.
        self.direct_text_line_measure(line).is_some_and(|(width, height, cx, cy)| cx + 8 <= width && cy + 2 <= height)
    }

    pub(super) fn text_preset_plain_modifiers() -> bool {
        use windows_sys::Win32::UI::Input::KeyboardAndMouse::{VK_LWIN, VK_RWIN};
        unsafe { [VK_CONTROL, VK_SHIFT, VK_MENU, VK_LWIN, VK_RWIN].into_iter()
            .all(|key| GetKeyState(i32::from(key)) >= 0) }
    }

    fn checked_text_preset_provider(&self, preset: &core::Preset, surface: Surface) -> Res<Provider> {
        self.checked_text_preset_with_disk(preset, surface).map(|(provider, _)| provider)
    }

    fn checked_text_preset_with_disk(&self, preset: &core::Preset, surface: Surface) -> Res<(Provider, Settings)> {
        self.require_anywhere_use_enabled()?;
        self.require_plugin_visible(plugins::ANYWHERE, surface)?;
        let policy = preset.text_dispatch.ok_or("文字预设规则已改变。")?;
        let applies = match surface { Surface::Launcher => policy.home, Surface::Selection => policy.super_panel };
        if !applies || preset.web_url.is_some() {
            return Err("这个预设不接受来自当前入口的文字。".into());
        }
        let disk = ConfigRevision::read(&self.config)?.settings()?;
        let provider = self.checked_text_preset_binding(preset, &disk)?;
        Ok((provider, disk))
    }

    // Individual entry visibility gates new host activations only. An already
    // opened draft retains the existing binding/consent checks, not this preference.
    fn require_text_preset_entry_visible(&self, preset: &core::Preset, surface: Surface) -> Res<()> {
        let user = self.config.parent().ok_or("找不到配置目录。")?;
        if !Registry::text_preset_visible_on_disk(user, preset, surface)? {
            return Err("这个预设的文字入口已隐藏，请重新选择。".into());
        }
        Ok(())
    }

    fn checked_text_preset_binding(&self, preset: &core::Preset, disk: &Settings) -> Res<Provider> {
        if !self.settings.presets.contains(preset) || !disk.presets.contains(preset) {
            return Err("文字预设已改变。请重新选择。".into());
        }
        let id = preset.provider.as_deref().ok_or("请为预设选择模型连接。")?;
        let provider = self.settings.provider(id)?;
        if disk.provider(id).as_ref() != Ok(&provider) { return Err("文字预设的模型连接已改变。".into()); }
        provider.endpoint()?;
        Ok(provider)
    }

    fn text_preset_activation_is_current(&self, claim: &TextPresetActivation) -> bool {
        if self.quit || self.action_stamp() != claim.stamp || has_pending_session_event_since(0)
            || self.selection_read.is_some() || self.selected_row() != claim.row as isize
            || !matches!(self.items.get(claim.row), Some((_, Action::Registered(current)))
                if current.as_ref() == &claim.hit)
        {
            return false;
        }
        match &claim.source {
            PresetHostText::Home { query, rows } => {
                if self.view != View::Home || self.items_view != Some(View::Home)
                    || self.launcher_object.kind() != InputKind::None || self.paste_busy
                    || self.paste_target.is_some() || self.ime_blocks_focus(self.search)
                    || HOME_RESULT_ROWS.with(Cell::get) != *rows || get_units(self.search).as_slice() != query.as_slice()
                {
                    return false;
                }
                let Ok(exact) = String::from_utf16(query) else { return false; };
                let (body, command_only) = plugins::launcher_text_query(&exact);
                let Ok(input) = HostInput::text(body) else { return false; };
                self.registry.query_launcher_input(&input, command_only, &exact).contains(&claim.hit)
            }
            PresetHostText::Pick { input, kinds, session, generation, origin } => {
                self.view == View::Pick && self.items_pick_session == Some(*session)
                    && self.pick_session == *session && self.pick_generation == *generation
                    && self.pick_origin == *origin && !has_pending_pick_change(&self.hotkeys)
                    && self.pick_input().as_ref() == Ok(input) && &self.selection_item_kinds == kinds
                    && self.registry.query_pick(input, kinds).contains(&claim.hit)
            }
        }
    }

    /// Only the verified native result receipt or Pick gesture calls here.
    /// Generic launcher DO, preview/hover and bare Search Enter cannot invoke it.
    pub(super) fn activate_text_preset(&mut self, surface: Surface, stamped_pick_click: bool,
                                        already_selected: bool) -> Res<bool> {
        let Ok(row) = usize::try_from(self.selected_row()) else { return Ok(false); };
        let Some((_, Action::Registered(hit))) = self.items.get(row) else { return Ok(false); };
        let Run::TextPreset(preset) = &hit.run else { return Ok(false); };
        let preset = preset.clone();
        let policy = preset.text_dispatch.ok_or("文字预设已改变。")?;
        let hit = hit.as_ref().clone();
        let changed = || "文字或选中动作已改变。请重新选择。".to_owned();
        if hit.plugin != plugins::ANYWHERE || hit.surface != surface || hit.input_kind != InputKind::Text
            || hit.input.trim().is_empty()
            || (!stamped_pick_click && unsafe { GetFocus() != self.active_results() })
            || !Self::text_preset_plain_modifiers()
            || !self.action_source_is_current(surface)
        {
            return Err(changed());
        }
        if surface == Surface::Selection && !self.focus_for_pick_action() { return Ok(true); }
        if unsafe { GetForegroundWindow() != self.h } { return Err(changed()); }
        if self.user_job_active() || self.anywhere_paste.is_some() {
            return Err("已有操作执行中，可等待或取消。".into());
        }
        if self.anywhere_question.as_ref().is_some_and(|window| window.document().is_some()) {
            return Err("已有 AI Anywhere 提问。请先完成或关闭；它的内容未被替换。".into());
        }
        let source = match surface {
            Surface::Launcher => PresetHostText::Home { query: get_units(self.search), rows: HOME_RESULT_ROWS.with(Cell::get) },
            Surface::Selection => PresetHostText::Pick { input: self.pick_input()?, kinds: self.selection_item_kinds.clone(),
                session: self.pick_session, generation: self.pick_generation, origin: self.pick_origin },
        };
        let from = match surface { Surface::Launcher => PresetTextSource::Home, Surface::Selection => PresetTextSource::SuperPanel };
        let claim = TextPresetActivation { hit, row, stamp: self.action_stamp(), source };
        if !self.text_preset_activation_is_current(&claim) { return Err(changed()); }
        self.require_text_preset_entry_visible(&preset, surface)?;
        let provider = self.checked_text_preset_provider(&preset, surface)?;
        if policy.mode == core::TextDispatchMode::Direct {
            use windows_sys::Win32::UI::WindowsAndMessaging::{MB_DEFBUTTON2, MB_ICONQUESTION, MB_OKCANCEL};
            let (line, confirmation) = Self::direct_text_notice(&claim.hit, &provider)?;
            if !already_selected || !self.direct_text_line_is_visible(&line) {
                let agreed = unsafe { MessageBoxW(self.h, wide(&confirmation).as_ptr(),
                    wide(TEXT_PRESET_CONFIRM).as_ptr(), MB_OKCANCEL | MB_ICONQUESTION | MB_DEFBUTTON2) } == IDOK;
                if !agreed { return Ok(true); }
            }
            if !self.text_preset_activation_is_current(&claim) || !Self::text_preset_plain_modifiers()
                || unsafe { GetForegroundWindow() != self.h }
                || self.checked_text_preset_provider(&preset, surface).as_ref() != Ok(&provider)
                || self.require_text_preset_entry_visible(&preset, surface).is_err()
            { return Err(changed()); }
        }
        if from == PresetTextSource::Home && lines(&claim.hit.input).encode_utf16().count() > core::MAX_TEXT {
            return Err("主页输入超过编辑器上限，未打开或发送。".into());
        }
        let id = DocumentId::allocate(&mut self.next_anywhere_document)?;
        let mut doc = Document::from_text_preset(id, claim.hit.input.clone(), from, preset.clone(), provider.clone())?;
        let staged_send = if policy.mode == core::TextDispatchMode::Direct {
            Some(doc.prepare_preset_direct()?)
        } else { None };
        self.ensure_anywhere_frame()?;
        if !self.text_preset_activation_is_current(&claim)
            || unsafe { GetForegroundWindow() != self.h } { return Err(changed()); }
        let target = self.anywhere_question.as_ref().unwrap();
        target.reveal();
        if !target.foreground() || !self.text_preset_activation_is_current(&claim) {
            target.abandon_unopened();
            return Err("未能保持当前动作和 AI Anywhere 前台。没有发送。".into());
        }
        let still_allowed = self.checked_text_preset_with_disk(&preset, surface).is_ok_and(|(live, disk)| {
            if live != provider { return false; }
            if policy.mode == core::TextDispatchMode::Compose {
                doc.track_text_repair_origin(&self.settings, &disk);
            }
            true
        });
        if !still_allowed || self.require_text_preset_entry_visible(&preset, surface).is_err()
            || !self.text_preset_activation_is_current(&claim) {
            self.anywhere_question.as_ref().unwrap().abandon_unopened();
            return Err(changed());
        }
        self.park_ordinary_composer()?;
        {
            let target = self.anywhere_question.as_mut().unwrap();
            target.park_settings(&self.settings);
            target.show_document(doc)?;
        }
        let same_view = self.anywhere_question.as_ref().is_some_and(|window| window.foreground()
            && unsafe { GetFocus() == window.editor() }
            && window.document().is_some_and(|doc| doc.stamp().document_id() == id));
        if !same_view || !self.text_preset_activation_is_current(&claim) {
            self.retire_detached_question();
            return Err(changed());
        }
        if let Some(prepared) = staged_send {
            let current_provider = self.checked_text_preset_provider(&preset, surface).as_ref() == Ok(&provider);
            if !current_provider || self.require_text_preset_entry_visible(&preset, surface).is_err()
                || !self.text_preset_activation_is_current(&claim)
                || !self.anywhere_question.as_ref().is_some_and(|window| window.foreground()
                    && unsafe { GetFocus() == window.editor() }
                    && window.document().is_some_and(|doc| doc.stamp() == prepared.owner))
            {
                self.retire_detached_question();
                return Err(changed());
            }
            let credit = self.registered_launcher_use(&claim.hit);
            if let Err(error) = self.start_detached_request(prepared, credit) {
                self.retire_detached_question();
                return Err(error);
            }
        }
        self.hide_after_open();
        Ok(true)
    }

    pub(super) fn checked_file_body_profile(&self, claimed: &FileProfile) -> Res<(FileProfile, FileProfile)> {
        self.require_anywhere_use_enabled()?;
        self.require_plugin_visible(plugins::ANYWHERE, Surface::Selection)?;
        let changed = "文件正文预设或模型连接已改变。没有发送。";
        let profile = |settings: &Settings| -> Option<FileProfile> {
            let provider = if claimed.is_compose() { settings.super_panel_file_body_provider(claimed.preset())? }
                else { settings.super_panel_direct_file_provider(claimed.preset())? };
            FileProfile::checked(FileContentRule::SingleUtf8Text, claimed.preset(), &provider)
                .filter(|candidate| candidate == claimed)
        };
        let live = profile(&self.settings).ok_or(changed)?;
        let disk = ConfigRevision::read(&self.config)?.settings()?;
        let disk = profile(&disk).ok_or(changed)?;
        attachment_destination(claimed.provider())?;
        Ok((live, disk))
    }

    pub(super) fn checked_vision_configuration(
        &self, preset: &core::Preset, selected: &core::VisionTarget, source: VisionSource,
    ) -> Res<Settings> {
        self.require_anywhere_use_enabled()?;
        if !source.enabled_in_preview() { return Err("当前版本未启用此图片操作。".into()); }
        let surface = if source == VisionSource::Home { Surface::Launcher } else { Surface::Selection };
        self.require_plugin_visible(plugins::ANYWHERE, surface)?;
        let disk = ConfigRevision::read(&self.config)?.settings()?;
        if source.configured_target(&self.settings, preset).as_ref() != Some(selected)
            || source.configured_target(&disk, preset).as_ref() != Some(selected)
        {
            return Err("图片预设或模型连接已改变。没有发送。".into());
        }
        Ok(disk)
    }

    fn home_vision_use(&self, action: &home_vision_acquire::VisionCandidate) -> Option<HomeVisionUse> {
        let key = HomeVisionUse::key_for(&self.settings, action)?;
        let disk = ConfigRevision::read(&self.config).ok()?;
        (HomeVisionUse::key_for(&disk.settings().ok()?, action) == Some(key)).then_some(())?;
        Some(HomeVisionUse { action: action.clone(), catalog_revision: self.catalog_revision, disk })
    }

    pub(super) fn complete_home_vision_use(&mut self, receipt: HomeVisionUse) {
        if self.require_anywhere_use_enabled().is_err()
            || self.require_plugin_visible(plugins::ANYWHERE, Surface::Launcher).is_err()
        {
            return;
        }
        let Ok(disk) = ConfigRevision::read(&self.config) else { return; };
        if let Some((group, id)) = receipt.key_at(self.catalog_revision, &disk, &self.settings) {
            if self.app_history.complete_action(Some((group.into(), id.into())), true) {
                self.save_completed_use();
            }
        }
    }

    pub(super) fn open_home_vision_preset(&mut self, claim: home_vision_acquire::Activation) -> Res<()> {
        let changed = || "当前问题、图片或预设已改变。没有发送。".to_owned();
        let current_host = |app: &Self| unsafe {
            GetForegroundWindow() == app.h && IsWindowVisible(app.h) != 0
        };
        if !current_host(self) || unsafe { GetFocus() } != self.results.hwnd()
            || !Self::text_preset_plain_modifiers() { return Err(changed()); }
        if self.user_job_active() || self.anywhere_paste.is_some() {
            return Err("已有操作在运行。请完成或取消后再试。".into());
        }
        if self.anywhere_question.as_ref().is_some_and(|w| w.document().is_some()) {
            return Err("AI Anywhere 已有提问，未替换它。".into());
        }
        let (question, image) = self.home_vision_source(&claim).ok_or_else(changed)?;
        let preset = &claim.candidate.preset;
        let target = &claim.candidate.target;
        let direct = preset.text_dispatch.is_some_and(|policy| policy.mode == core::TextDispatchMode::Direct);
        let mut disk = self.checked_vision_configuration(preset, target, VisionSource::Home)?;
        let credit = if direct { self.home_vision_use(&claim.candidate) } else { None };
        if direct {
            use windows_sys::Win32::UI::Input::KeyboardAndMouse::IsWindowEnabled;
            let results = self.results.hwnd();
            let size = image.metadata();
            let notice = vision_send_notice(target.provider(), preset, &question, (size.width(), size.height()), VisionSource::Home, None)?;
            let ready = |app: &Self| current_host(app) && app.results.hwnd() == results
                && unsafe { GetDlgItem(app.h, i32::from(RESULTS)) == results
                    && IsWindowVisible(results) != 0 && IsWindowEnabled(results) != 0 }
                && Self::text_preset_plain_modifiers() && app.home_vision_source(&claim).is_some()
                && !app.user_job_active() && app.anywhere_paste.is_none()
                && app.anywhere_question.as_ref().is_none_or(|window| window.document().is_none());
            if !ready(self) || unsafe { GetFocus() } != results { return Err(changed()); }
            let (approved, genuine, modal_stage) = crate::anywhere_attachment_modal::observe(
                self.h, results, VISION_CONFIRM, || confirm_attachment_send(self.h, VISION_CONFIRM, &notice));
            if !approved { return Ok(()); }
            let returned = unsafe { GetFocus() };
            let role = if returned == results { "results" } else if returned == self.h { "owner" }
                else if returned.is_null() { "none" } else { "other" };
            let exact = ready(self);
            if self.test { Self::record_smoke(format_args!(
                "Home image Direct modal: stage={modal_stage} focus={role} source_current={exact}"
            )); }
            if !exact { return Err(changed()); }
            if returned != results {
                // The exact modal can restore only the root HWND. Refocus the
                // original Results child, never take a different child's focus.
                if !genuine || !matches!(role, "none" | "owner") { return Err(changed()); }
                self.checked_vision_configuration(preset, target, VisionSource::Home)?;
                if !ready(self) || unsafe { GetFocus() } != returned { return Err(changed()); }
                unsafe { SetFocus(results); }
            }
            if !ready(self) || unsafe { GetFocus() } != results { return Err(changed()); }
            disk = self.checked_vision_configuration(preset, target, VisionSource::Home)?;
            if !ready(self) || unsafe { GetFocus() } != results { return Err(changed()); }
        }
        let id = DocumentId::allocate(&mut self.next_anywhere_document)?;
        let doc = Document::from_home_vision(id, question.clone(), preset.clone(), target.clone(), image)?;
        let prepared = if direct {
            Some(doc.prepare_vision_send(doc.stamp(), &question, &self.settings, &disk, true)?)
        } else { None };
        self.ensure_anywhere_frame()?;
        if !current_host(self) || self.home_vision_source(&claim).is_none() {
            return Err(changed());
        }
        let window = self.anywhere_question.as_ref().ok_or_else(changed)?;
        window.reveal();
        if !window.foreground() || self.home_vision_source(&claim).is_none()
            || self.checked_vision_configuration(preset, target, VisionSource::Home).is_err()
        {
            window.abandon_unopened();
            return Err(changed());
        }
        self.park_ordinary_composer()?;
        {
            let window = self.anywhere_question.as_mut().ok_or_else(changed)?;
            window.park_settings(&self.settings);
            if let Err(error) = window.show_document(doc) {
                window.abandon_unopened();
                return Err(error);
            }
        }
        let shown_question = question.replace("\r\n", "\n").replace('\n', "\r\n");
        let same = self.anywhere_question.as_ref().is_some_and(|w|
            w.foreground() && unsafe { GetFocus() == w.editor() }
                && w.raw_question().as_deref().ok() == Some(shown_question.as_str())
                && w.document().is_some_and(|doc| doc.stamp().document_id() == id));
        if !same || self.home_vision_source(&claim).is_none() || self.checked_vision_configuration(preset, target, VisionSource::Home).is_err() {
            self.retire_detached_question();
            return Err(changed());
        }
        if let Some(prepared) = prepared {
            // A harmless config rewrite need not block the existing send,
            // but it cannot transfer the earlier revision's MRU receipt.
            let credit = credit.filter(|receipt| ConfigRevision::read(&self.config).is_ok_and(|disk|
                receipt.key_at(self.catalog_revision, &disk, &self.settings).is_some()));
            if let Err(error) = self.start_detached_vision_request(prepared, credit) {
                self.retire_detached_question();
                return Err(error);
            }
        }
        // Only now consume Home's owned draft. An unsuccessful activation
        // still leaves the original question and frozen attachment in Home.
        self.hide_after_open();
        Ok(())
    }


    pub(super) fn publish_home_pasted_compose(
        &mut self, claim: home_vision_acquire::PastedComposeActivation, png: crate::anywhere_wic::NormalizedPng,
    ) -> Res<()> {
        let changed = || "主页图片、焦点或预设已改变，未打开草稿。".to_owned();
        let preset = &claim.candidate.preset;
        let target = &claim.candidate.target;
        if !self.home_pasted_compose_current(&claim, false) { return Err(changed()); }
        if !self.pasted_compose_has_room() {
            return Err("AI Anywhere 已有提问或操作在运行；没有替换原草稿。".into());
        }

        self.ensure_anywhere_frame()?;
        self.checked_vision_configuration(preset, target, VisionSource::Home)?;
        if !self.home_pasted_compose_current(&claim, false) || !self.pasted_compose_has_room() {
            return Err(changed());
        }
        let id = DocumentId::allocate(&mut self.next_anywhere_document)?;
        let doc = Document::from_home_pasted_compose(id, preset.clone(), target.clone(), Arc::new(png))?;
        let window = self.anywhere_question.as_ref().ok_or_else(changed)?;
        window.reveal();
        if !window.foreground() || !self.home_pasted_compose_current(&claim, true)
            || !self.pasted_compose_has_room()
            || self.checked_vision_configuration(preset, target, VisionSource::Home).is_err()
        {
            window.abandon_unopened();
            return Err(changed());
        }
        if let Err(error) = self.park_ordinary_composer() {
            if let Some(window) = &self.anywhere_question { window.abandon_unopened(); }
            return Err(error);
        }
        {
            let window = self.anywhere_question.as_mut().ok_or_else(changed)?;
            window.park_settings(&self.settings);
            if let Err(error) = window.show_document(doc) {
                window.abandon_unopened();
                return Err(error);
            }
        }
        let exact = self.anywhere_question.as_ref().is_some_and(|w|
            w.foreground() && unsafe { GetFocus() == w.editor() }
                && w.raw_question().as_deref().ok() == Some("")
                && w.document().is_some_and(|doc| doc.stamp().document_id() == id));
        if !exact || !self.home_pasted_compose_current(&claim, true)
            || self.checked_vision_configuration(preset, target, VisionSource::Home).is_err()
        {
            // Never retire another draft if this owned publication did not stick.
            if self.anywhere_question.as_ref().is_some_and(|w|
                w.document().is_some_and(|doc| doc.stamp().document_id() == id))
            {
                self.retire_detached_question();
            }
            return Err(changed());
        }
        // This is only a Compose handoff. No Send, history or model invocation;
        // later explicit Send checks the editor's own text and all saved grants.
        self.status("已打开图片草稿；未发送。");
        self.hide_after_open();
        Ok(())
    }

    pub(super) fn open_detached_anywhere_settings_from_management(&mut self) -> Res<()> {
        // The Host command must be a currently visible control in the Plugin
        // catalog. Opening settings does not execute or enable the plugin.
        if self.quit || self.view != View::Plugins || has_pending_session_event_since(0)
            || unsafe { GetForegroundWindow() != self.h || GetFocus() != self.plugin_settings_button
                || IsWindowVisible(self.plugin_settings_button) == 0 }
            || !matches!(self.items.get(self.selected_row() as usize),
                Some((_, Action::PluginToggle(id))) if id == plugins::ANYWHERE)
        {
            return Ok(());
        }
        let stamp = self.action_stamp();
        self.ensure_anywhere_frame()?;
        self.prepare_anywhere_settings()?;
        if self.action_stamp() != stamp || has_pending_session_event_since(0) ||
            unsafe { GetForegroundWindow() != self.h || GetFocus() != self.plugin_settings_button }
        {
            return Err("插件管理的选中项已改变，未打开设置。".into());
        }
        self.enter_anywhere_settings()
    }

    pub(super) fn prepare_anywhere_settings(&mut self) -> Res<()> {
        let Some(window) = &mut self.anywhere_question else { return Err("无法打开 AI Anywhere。".into()); };
        let config_dir = self.config.parent().ok_or("找不到配置目录。")?;
        window.prepare_settings(&self.settings, config_dir, &self.exe)
    }

    pub(super) fn enter_anywhere_settings(&mut self) -> Res<()> {
        let window = self.anywhere_question.as_mut().ok_or("无法打开 AI Anywhere 设置。")?;
        let visible = window.frame_visible();
        let focused = window.enter_settings();
        if !window.foreground() {
            if !visible { window.abandon_unopened(); }
            return Err("Windows 未切换到 AI Anywhere 设置。".into());
        }
        self.cancel_detached_question_paste();
        if focused { Ok(()) } else { Err("AI Anywhere 设置已显示，但未能恢复设置控件的焦点。".into()) }
    }

    fn publish_anywhere_settings(&mut self, claim: SettingsReceipt, edit: settings_ui::SettingsDraft) -> Res<()> {
        self.publish_settings_with_guard(SettingsArea::Anywhere, edit, true, |app| {
            if app.quit || !app.anywhere_question.as_ref().is_some_and(|window|
                window.settings_save_current(claim, &app.settings))
                || EVENTS.with(|events| events.borrow().iter().any(|event|
                    matches!(event, Event::Shutdown | Event::Command(EXIT, 0))))
            {
                return Err("模型或预设配置已改变，或已离开设置窗口。保留草稿，未保存。".into());
            }
            Ok(())
        })
    }

    fn handle_anywhere_settings_outcome(&mut self, claim: SettingsReceipt, outcome: settings_ui::Outcome) {
        match outcome {
            settings_ui::Outcome::Back | settings_ui::Outcome::Cancel => {
                let discard = matches!(outcome, settings_ui::Outcome::Cancel);
                if let Some(window) = self.anywhere_question.as_mut().filter(|window| window.settings_current(claim)) {
                    window.return_to_use(&self.settings, discard);
                }
                self.sync_ordinary_composer(true, false);
            }
            settings_ui::Outcome::Save(edit) => {
                let saved = self.publish_anywhere_settings(claim, edit);
                if let Some(window) = &mut self.anywhere_question {
                    window.settings_result(claim, &self.settings, saved);
                }
                self.sync_ordinary_composer(false, false);
            }
            _ => {}
        }
    }

    pub(super) fn detached_question_open(
        &mut self, text: String, source: core::QuestionContext, provider: Option<Provider>,
    ) -> Res<()> {
        let stamp = self.action_stamp();
        let caller = self.view;
        let focus = unsafe { GetFocus() };
        let current = |app: &Self| !app.quit && app.action_stamp() == stamp
            && app.view == caller && !has_pending_session_event_since(0)
            && unsafe { GetForegroundWindow() == app.h && IsWindowVisible(app.h) != 0
                && GetFocus() == focus && !focus.is_null()
                && (focus == app.h || IsChild(app.h, focus) != 0) };
        if !current(self) { return Err("原窗口或选区已改变，未打开临时提问。".into()); }
        self.require_question_plugin(source)?;
        self.ensure_anywhere_frame()?;
        if !current(self) { return Err("原窗口或选区已改变，未打开临时提问。".into()); }
        let already_open = self.anywhere_question.as_ref().is_some_and(|target| target.document().is_some());
        let doc = if already_open { None } else {
            Some(Document::new(DocumentId::allocate(&mut self.next_anywhere_document)?, text, source, provider)?)
        };
        let target = self.anywhere_question.as_ref().unwrap();
        target.reveal();
        if !target.foreground() {
            target.abandon_unopened();
            return Err("Windows 未切到 AI Anywhere，未导入背景。请重试。".into());
        }
        self.park_ordinary_composer()?;
        let target = self.anywhere_question.as_mut().unwrap();
        target.park_settings(&self.settings);
        if let Some(doc) = doc {
            target.show_document(doc)?;
        } else {
            // The old question remains intact. Restore the actual native
            // edit focus for a host-requested recall, without moving its range.
            target.focus_editor_on_recall();
            target.status("已有临时提问，未替换原问题或背景。");
        }
        self.remember();
        self.hide_after_open();
        // Do not focus a hidden Host control after focusing the question.
        // The next *explicit* Host summon resets a stale Answer page. Pick
        // already resets to Home in the existing launcher recall path.
        self.detached_return_home = caller == View::Answer;
        Ok(())
    }

    fn retire_anywhere_job(&mut self, owner: Option<ReplyOwner>) {
        if let Some(owner) = owner {
            if let Some(active) = self.busy.as_mut().filter(|job| job.anywhere == Some(ReplyTarget::Temporary(owner))) {
                active.stale = true;
                active.cancel.store(true, Ordering::Relaxed);
            }
        }
    }

    pub(super) fn retire_detached_question(&mut self) {
        if self.park_ordinary_composer().is_err() {
            if let Some(window) = &self.anywhere_question { window.hide_ordinary_for_recall(); }
            return;
        }
        self.cancel_detached_question_paste();
        let owner = self.anywhere_question.as_mut().and_then(|window| {
            window.park_settings(&self.settings);
            window.close()
        });
        self.retire_anywhere_job(owner);
    }

    pub(super) fn revoke_detached_question_use(&mut self) {
        self.cancel_detached_question_paste();
        let owner = self.anywhere_question.as_mut().and_then(|window| {
            window.allow_empty_paste_control(false);
            let owner = window.retire_document();
            if !window.settings_open() { window.status("AI Anywhere 已停用，仍可管理设置。"); }
            owner
        });
        self.retire_anywhere_job(owner);
        self.sync_ordinary_composer(false, false);
    }

    pub(super) fn process_detached_question(&mut self) {
        if self.anywhere_question.as_ref().is_some_and(QuestionWindow::direct_confirmation_lost) {
            self.retire_detached_question();
            return;
        }
        loop {
            let Some(event) = self.anywhere_question.as_ref().and_then(QuestionWindow::take_frame_event) else { break; };
            match event {
                FrameEvent::Layout => if let Some(w) = &mut self.anywhere_question { w.layout(); },
                FrameEvent::Close => self.retire_detached_question(),
                FrameEvent::Destroyed => {
                    self.retire_detached_question();
                    self.anywhere_question = None;
                    break;
                }
            }
        }
        if let Some(window) = &self.anywhere_question {
            window.allow_empty_paste_control(self.registry.enabled(plugins::ANYWHERE));
        }
        if let Some((claim, outcome)) = self.anywhere_question.as_mut().and_then(QuestionWindow::take_settings_outcome) {
            self.handle_anywhere_settings_outcome(claim, outcome);
        }
        let Some(receipt) = self.anywhere_question.as_ref().and_then(QuestionWindow::take_action) else { return; };
        if let Err(error) = self.apply_detached_question_action(receipt) {
            if let Some(window) = &self.anywhere_question {
                if window.foreground() { window.status(&error); }
            }
        }
    }

    fn apply_detached_question_action(&mut self, receipt: Receipt) -> Res<()> {
        let Some(window) = &self.anywhere_question else { return Ok(()); };
        if self.quit || !window.current(receipt) || has_pending_session_event_since(0) { return Ok(()); }
        if receipt.ordinary.is_some() { return self.apply_ordinary_action(receipt); }
        // Back/Cancel remain possible even after a plugin is revoked.
        match receipt.action {
            QuestionAction::Back => {
                if let Some(window) = self.anywhere_question.as_mut() {
                    if window.hide_png_preview()
                        || (window.document().is_some_and(Document::preview_open) && window.preview())
                    { return Ok(()); }
                }
                self.retire_detached_question();
                return Ok(());
            }
            QuestionAction::Settings => {
                let repair = window.document().is_some_and(Document::rejected_text_binding);
                if repair {
                    self.require_anywhere_use_enabled()?;
                    let dirty = window.dirty_settings();
                    let disk_current = self.ensure_config_revision().is_ok();
                    if dirty {
                        // Always let the user reach their existing dirty editor
                        // and Cancel. Reload refuses this draft; Save still checks
                        // the same disk revision and cannot overwrite external edits.
                        if window.current(receipt) && !has_pending_session_event_since(0) {
                            self.enter_anywhere_settings()?;
                            if let Some(w) = &self.anywhere_question {
                                w.settings_notice(if disk_current {
                                    "保留未保存的设置，没有切换预设。请先保存或点「取消」，再回来检查。"
                                } else {
                                    "磁盘配置已改变，原草稿未覆盖。请点「取消」放弃这个设置草稿，再重载配置。"
                                });
                            }
                        }
                        return Ok(());
                    }
                    if !disk_current {
                        return Err("配置已在外部改变。请先重载配置，再检查此预设；当前草稿未发送。".into());
                    }
                }
                self.prepare_anywhere_settings()?;
                if repair {
                    self.ensure_config_revision()?;
                    let w = self.anywhere_question.as_mut().ok_or("提问已关闭。")?;
                    if !w.current(receipt) || has_pending_session_event_since(0) { return Ok(()); }
                    w.select_repair_target(&self.settings)?;
                }
                return self.enter_anywhere_settings();
            }
            QuestionAction::Use => {
                if let Some(window) = &mut self.anywhere_question { window.return_to_use(&self.settings, false); }
                self.sync_ordinary_composer(true, false);
                return Ok(());
            }
            QuestionAction::PasteNew => return self.start_detached_question_paste(receipt, true),
            QuestionAction::Cancel => {
                let owner = window.document().and_then(Document::pending);
                if let Some(owner) = owner {
                    if let Some(job) = self.busy.as_mut().filter(|j| j.anywhere == Some(ReplyTarget::Temporary(owner))) {
                        let window = self.anywhere_question.as_mut().unwrap();
                        if window.document_mut().is_some_and(|doc| doc.cancel(owner)) {
                            job.cancel.store(true, Ordering::Relaxed);
                            window.changed();
                            if let Some(notice) = window.document().and_then(Document::notice) {
                                window.status(notice);
                            }
                        }
                    }
                }
                return Ok(());
            }
            _ => {}
        }
        let Some(doc) = window.document() else { return Ok(()); };
        if receipt.action == QuestionAction::Send && doc.is_direct_file() {
            return self.confirm_direct_file_send(receipt);
        }
        if receipt.action == QuestionAction::Preview && doc.rejected_text_binding() {
            // The original text is already in this user's draft. This path only
            // toggles its local display, never re-authorizes a model or a plugin.
            self.require_anywhere_use_enabled()?;
            if let Some(w) = self.anywhere_question.as_mut().filter(|w| w.current(receipt)) { w.preview(); }
            return Ok(());
        }
        if receipt.action == QuestionAction::Send && doc.text_preset().is_some_and(|(_, preset)|
            preset.text_dispatch.is_some_and(|p| p.mode == core::TextDispatchMode::Compose))
        {
            return self.send_text_compose(receipt, |path| ConfigRevision::read(path)?.settings());
        }
        if receipt.action == QuestionAction::Preview && doc.direct_image_snapshot().is_some() {
            return self.toggle_direct_image_preview(receipt);
        }
        self.require_detached_document_scope(doc)?;
        if receipt.action == QuestionAction::Preview {
            if let Some((profile, _)) = doc.direct_text_details() {
                let (origin, model, alias) = attachment_destination(profile.provider())?;
                let recipient = format!("目标主机：{origin}\r\n模型：{model}\r\n连接：{alias}");
                if !has_pending_session_event_since(0) {
                    if let Some(w) = &mut self.anywhere_question { w.toggle_direct_text_details(receipt, recipient)?; }
                }
                return Ok(());
            }
        }
        match receipt.action {
            QuestionAction::CopyContext => window.copy_context(receipt,
                |_| self.require_detached_document_scope(doc),
                || !self.paste_busy && !self.object_copy_busy && !self.quit && !has_pending_session_event_since(0)),
            QuestionAction::Send => self.send_detached_question(receipt),
            QuestionAction::Preview if doc.is_vision() => self.toggle_detached_png_preview(receipt),
            QuestionAction::Preview => {
                if let Some(w) = &mut self.anywhere_question { w.preview(); }
                Ok(())
            }
            QuestionAction::Replace => self.start_detached_question_paste(receipt, false),
            QuestionAction::Model => self.detached_question_models(receipt),
            QuestionAction::CopyReply => {
                let content = doc.exportable_answer().ok_or("回答尚未完成，不能整段复制。")?;
                let sequence = receipt.clipboard_sequence.ok_or("剪贴板已改变，没有复制。")?;
                if self.paste_busy || self.object_copy_busy { return Err("其他剪贴板操作仍在进行。".into()); }
                native::copy_if_unchanged(window.hwnd(), content, sequence,
                    || (!doc.has_fixed_preset() || self.require_detached_document_scope(doc).is_ok())
                        && window.current(receipt) && !self.quit && !self.paste_busy && !self.object_copy_busy
                        && doc.exportable_answer() == Some(content) && !has_pending_session_event_since(0))?;
                window.status("已复制回答。");
                Ok(())
            }
            QuestionAction::SaveReply => self.save_detached_question_reply(receipt),
            QuestionAction::Back | QuestionAction::Cancel | QuestionAction::Settings
            | QuestionAction::Use | QuestionAction::PasteNew => unreachable!(),
        }
    }

    fn toggle_direct_image_preview(&mut self, receipt: Receipt) -> Res<()> {
        let changed = "图片确认或接收方已改变。未发送。";
        let Some(window) = self.anywhere_question.as_ref().filter(|w| w.current(receipt)) else { return Ok(()); };
        let Some(doc) = window.document() else { return Ok(()); };
        let Some(png) = doc.direct_image_snapshot().cloned() else { return Ok(()); };
        let Some(stamp) = receipt.draft else { return Ok(()); };
        if self.require_detached_document_scope(doc).is_err() {
            self.retire_detached_question();
            return Err(changed.into());
        }
        if !window.direct_image_details_open() && self.anywhere_png_preview.is_some() {
            return Err("上次图片预览仍在处理。".into());
        }
        let (preset, target) = doc.vision_preset().ok_or(changed)?;
        let (origin, model, alias) = attachment_destination(target.provider())?;
        let recipient = format!("目标主机：{origin}\r\n模型：{model}\r\n连接：{alias}");
        let (w, h) = doc.vision_size().ok_or(changed)?;
        let summary = format!("发送 PNG：{w}×{h} 像素 · 下方仅为缩览");
        let size_scope = doc.scaled_jpeg_scope().map(|scope| format!("{scope}。\r\n"))
            .unwrap_or_else(|| match doc.vision_source() {
                Some(VisionSource::SuperPanelJpegDirect) => "本地 JPEG 已按方向校正并转换为 PNG。\r\n".into(),
                _ => String::new(),
            });
        let request = lines(&format!("{size_scope}固定问题：{DIRECT_IMAGE_INSTRUCTION}\n\n预设指令：\n{}", preset.system_prompt));
        if has_pending_session_event_since(0) { return Ok(()); }
        let window = self.anywhere_question.as_mut().ok_or(changed)?;
        if window.toggle_direct_image_details(receipt, recipient, request, summary, &png)? {
            if let Err(err) = self.start_png_preview(stamp, png) {
                if let Some(w) = &mut self.anywhere_question { w.finish_direct_image_preview(stamp, None, true); }
                return Err(err);
            }
        }
        Ok(())
    }

    fn toggle_detached_png_preview(&mut self, receipt: Receipt) -> Res<()> {
        let Some(window) = self.anywhere_question.as_mut().filter(|w| w.current(receipt)) else { return Ok(()); };
        if window.hide_png_preview() { return Ok(()); }
        // Keep this lease across Close, Settings, and replacement until the
        // actual worker returns. No parallel decodes on repeated clicks.
        if self.anywhere_png_preview.is_some() { return Err("上次图片预览仍在处理。".into()); }
        let Some(stamp) = receipt.draft else { return Ok(()); };
        let Some(image) = window.document().and_then(Document::vision_preview_image).cloned() else { return Ok(()); };
        self.start_png_preview(stamp, image)?;
        if let Some(w) = &mut self.anywhere_question { w.begin_png_preview(receipt); }
        Ok(())
    }

    fn start_png_preview(&mut self, stamp: DraftStamp, image: Arc<crate::anywhere_wic::NormalizedPng>) -> Res<()> {
        let bridge = self.bridge.clone();
        if std::thread::Builder::new().name("qingdock-png-preview".into()).spawn(move || {
            let thumbnail = crate::anywhere_wic::draft_thumbnail(&image).ok();
            bridge.send(Worker::AnywherePngPreview(stamp, thumbnail));
        }).is_err() {
            return Err("无法开始生成图片预览。".into());
        }
        self.anywhere_png_preview = Some(stamp);
        Ok(())
    }

    pub(super) fn finish_detached_png_preview(&mut self, stamp: DraftStamp, result: Option<Thumbnail>) {
        if self.anywhere_png_preview != Some(stamp) { return; }
        self.anywhere_png_preview = None;
        if self.anywhere_question.as_ref().is_some_and(QuestionWindow::direct_image_details_open) {
            let current = !self.quit && !has_pending_session_event_since(0)
                && self.anywhere_question.as_ref().is_some_and(|w| w.direct_image_preview_current(stamp));
            if current && self.anywhere_question.as_ref().and_then(QuestionWindow::document)
                .is_none_or(|doc| self.require_detached_document_scope(doc).is_err())
            {
                self.retire_detached_question();
                return;
            }
            if let Some(w) = self.anywhere_question.as_mut() {
                w.finish_direct_image_preview(stamp, result, current && !has_pending_session_event_since(0));
            }
            return;
        }
        let allowed = !self.quit && !has_pending_session_event_since(0)
            && self.anywhere_question.as_ref().filter(|w| w.png_preview_current(stamp))
                .and_then(QuestionWindow::document)
                .is_some_and(|doc| self.require_detached_document_scope(doc).is_ok());
        if let Some(w) = self.anywhere_question.as_mut() {
            w.finish_png_preview(stamp, result, allowed && !has_pending_session_event_since(0));
        }
    }

    fn send_text_compose(&mut self, receipt: Receipt,
                         mut read_disk: impl FnMut(&Path) -> Res<Settings>) -> Res<()> {
        let attempt = (|| -> Result<PreparedSend, ComposeSendRefusal> {
            if self.user_job_active() { return Err("已有操作执行中，可等待或取消。".into()); }
            if self.anywhere_paste.is_some() { return Err("背景仍在读取，请稍后发送。".into()); }
            let changed = "窗口或问题已改变，未发送。";
            let window = self.anywhere_question.as_ref().filter(|w| w.current(receipt)).ok_or(changed)?;
            let doc = window.document().ok_or(changed)?;
            let stamp = receipt.draft.ok_or(changed)?;
            let (source, preset) = doc.text_preset().ok_or(changed)?;
            if !doc.can_send() || !preset.text_dispatch.is_some_and(|p| p.mode == core::TextDispatchMode::Compose) {
                return Err(changed.into());
            }
            let surface = match source { PresetTextSource::Home => Surface::Launcher,
                PresetTextSource::SuperPanel => Surface::Selection };
            let raw = window.raw_question()?;
            let current = || -> Res<()> {
                if !window.current(receipt) || has_pending_session_event_since(0) || self.quit
                    || window.raw_question()? != raw { return Err(changed.into()); }
                Ok(())
            };
            let mut binding = || -> Result<Provider, ComposeSendRefusal> {
                self.require_anywhere_use_enabled()?;
                self.require_plugin_visible(plugins::ANYWHERE, surface)?;
                let disk = read_disk(&self.config)?;
                if doc.text_binding_drift(&self.settings) || doc.text_binding_drift(&disk) {
                    return Err(ComposeSendRefusal::BindingDrift);
                }
                let provider = self.checked_text_preset_binding(preset, &disk)?;
                if doc.provider() != Some(&provider) {
                    return Err(ComposeSendRefusal::BindingDrift);
                }
                Ok(provider)
            };
            current()?;
            let provider = binding()?;
            // binding() already checked this exact provider against both snapshots.
            let prepared = doc.prepare_send(stamp, &raw, Some(&provider), Some(&provider))?;
            current()?;
            binding()?; // A later refusal also permanently retires this exact draft.
            current()?;
            Ok(prepared)
        })();
        match attempt {
            Ok(prepared) => self.start_detached_request(prepared, None),
            Err(ComposeSendRefusal::Other(message)) => Err(message),
            Err(ComposeSendRefusal::BindingDrift) => {
                if !self.quit && !has_pending_session_event_since(0) {
                    if let Some(window) = self.anywhere_question.as_mut().filter(|w| w.current(receipt)) {
                        if let Some(doc) = window.document_mut().filter(|doc| Some(doc.stamp()) == receipt.draft) {
                            doc.reject_text_binding();
                            window.changed();
                            window.layout();
                            return Err("文字预设或模型连接已改变，未发送。点「检查此预设」；原草稿已保留。".into());
                        }
                    }
                }
                Err("窗口或问题已改变，未发送。".into())
            }
        }
    }

    fn send_detached_question(&mut self, receipt: Receipt) -> Res<()> {
        if self.user_job_active() { return Err("已有操作执行中，可等待或取消。".into()); }
        if self.anywhere_paste.is_some() { return Err("背景仍在读取，请稍后发送。".into()); }
        let window = self.anywhere_question.as_ref().filter(|w| w.current(receipt)).ok_or("提问已改变。")?;
        let doc = window.document().ok_or("提问已关闭。")?;
        let provider = doc.provider().ok_or("未连接模型，可手动复制到网页。")?;
        let raw = window.raw_question()?;
        let stamp = receipt.draft.ok_or("提问已关闭。")?;
        if let Some(profile) = doc.file_profile() {
            let changed = "窗口或文件草稿已改变，未发送。";
            let current = || -> bool {
                !self.quit && !self.user_job_active() && self.anywhere_paste.is_none()
                    && window.current(receipt) && doc.stamp() == stamp
                    && window.raw_question().as_ref() == Ok(&raw) && !has_pending_session_event_since(0)
                    && !EVENTS.with(|events| events.borrow().iter().any(|event| matches!(event, Event::Tray(_))))
            };
            let (live, disk) = self.checked_file_body_profile(profile)?;
            let prepared = doc.prepare_file_send(stamp, &raw, Some(&live), Some(&disk))?;
            let (format, body_bytes) = doc.file_summary().ok_or(changed)?;
            let (origin, model, alias) = attachment_destination(profile.provider())?;
            let notice = format!(
                "发送这个文件提问？

模型：{model}
连接：{alias}
目标主机：{origin}
预设：{}

发送填写的问题、预设提示词及 1 个 {} 文件的完整 UTF-8 正文（{} 字节）。不会另附文件名或路径。

点「确定」才发送。",
                consent_identity(&profile.preset().name, 96), format.label(), body_bytes,
            );
            if !current() { return Err(changed.into()); }
            if !confirm_attachment_send(window.hwnd(), FILE_BODY_CONFIRM, &notice) { return Ok(()); }
            if !current() { return Err(changed.into()); }
            self.checked_file_body_profile(profile)?;
            if !current() { return Err(changed.into()); }
            return self.start_detached_request(prepared, None);
        }
        let disk = ConfigRevision::read(&self.config).and_then(|revision| revision.settings())
            .map_err(|_| "无法验证模型配置，未发送。")?;
        if let Some((preset, target)) = doc.vision_preset() {
            let source = doc.vision_source().ok_or("图片草稿已关闭。")?;
            let changed = "窗口或问题已改变，未发送。";
            let source_current = || -> bool {
                !self.quit && !self.user_job_active() && self.anywhere_paste.is_none()
                    && doc.stamp() == stamp && window.raw_question().as_ref() == Ok(&raw)
                    && !has_pending_session_event_since(0)
                    && !EVENTS.with(|events| events.borrow().iter().any(|event| matches!(event, Event::Tray(_))))
            };
            let current = || window.current(receipt) && source_current();
            Self::require_scaled_jpeg_enabled(doc)?;
            let prepared = doc.prepare_vision_send(stamp, &raw, &self.settings, &disk, false)?;
            let size = doc.vision_size().ok_or(changed)?;
            let scope = doc.scaled_jpeg_scope();
            let notice = vision_send_notice(target.provider(), preset, prepared.request.question(), size, source, scope.as_deref())?;
            if !current() { return Err(changed.into()); }
            let modal = || confirm_attachment_send(window.hwnd(), VISION_CONFIRM, &notice);
            if preset.text_dispatch.is_some_and(|policy| policy.mode == core::TextDispatchMode::Compose) {
                let report = |stage: &str, role: &str| {
                    if self.test { Self::record_smoke(format_args!(
                        "Compose image Send modal: stage={stage} focus={role}"
                    )); }
                };
                let revalidate = || -> Res<()> {
                    if !source_current() { report("document_or_pending_changed", "unchanged_only"); return Err(changed.into()); }
                    let checked = self.checked_vision_configuration(preset, target, source);
                    report(if checked.is_ok() { "pinned_target_current" } else { "pinned_target_rejected" }, "unchanged_only");
                    checked.map(|_| ())
                };
                if !window.approve_compose_image_send(receipt, VISION_CONFIRM, modal, revalidate, &report)? { return Ok(()); }
            } else {
                if !modal() { return Ok(()); }
                if !current() { return Err(changed.into()); }
                self.checked_vision_configuration(preset, target, source)?;
            }
            if !current() { return Err(changed.into()); }
            return self.start_detached_vision_request(prepared, None);
        }
        let prepared = doc.prepare_send(stamp, &raw, self.settings.provider(&provider.id).ok().as_ref(),
            disk.provider(&provider.id).ok().as_ref())?;
        if !window.current(receipt) || window.raw_question()? != raw
            || has_pending_session_event_since(0) || self.quit { return Err("窗口或问题已改变，未发送。".into()); }
        self.require_detached_document_scope(doc)?;
        if !window.current(receipt) || has_pending_session_event_since(0) {
            return Err("窗口或问题已改变，未发送。".into());
        }
        self.start_detached_request(prepared, None)
    }

    pub(super) fn direct_file_disclosure(&self, doc: &Document) -> Res<String> {
        if !doc.direct_file_waiting() { return Err("文件确认不存在。".into()); }
        Self::require_scaled_jpeg_enabled(doc)?;
        if let Some(profile) = doc.file_profile() {
            let (origin, model, alias) = attachment_destination(profile.provider())?;
            let name = exact_attachment_identity(&profile.preset().name, 80)?;
            let (format, bytes) = doc.file_summary().ok_or("文件确认不存在。")?;
            return Ok(format!("预设：{name}\n模型：{model}\n连接：{alias}\n目标主机：{origin}\n\n发送保存的预设指令和 1 个 {} 的完整 UTF-8 正文（{bytes} 字节）。\n不会另附文件名、路径、剪贴板或聊天记录。", format.label()));
        }
        let (preset, target) = doc.vision_preset().ok_or("图片确认不存在。")?;
        let (origin, model, alias) = attachment_destination(target.provider())?;
        let name = exact_attachment_identity(&preset.name, 80)?;
        let (w, h) = doc.vision_size().ok_or("图片确认不存在。")?;
        let (image_scope, withheld) = match doc.vision_source() {
            Some(VisionSource::SuperPanelPngDirect) => ("处理后的 PNG", "文件名、路径、剪贴板或聊天记录"),
            Some(VisionSource::SuperPanelJpegDirect) => ("从本地 JPEG 转换后的 PNG", "文件名、路径、原始元数据、剪贴板或聊天记录"),
            _ => return Err("图片确认不存在。".into()),
        };
        let scaled = doc.scaled_jpeg_scope().map_or_else(String::new, |scope| format!("\n{scope}。"));
        Ok(format!("预设：{name}\n模型：{model}\n连接：{alias}\n目标主机：{origin}\n\n发送 1 张{image_scope}（{w}×{h}）和保存的预设指令。{scaled}\n固定问题：{DIRECT_IMAGE_INSTRUCTION}\n不会另附{withheld}。"))
    }

    fn confirm_direct_file_send(&mut self, receipt: Receipt) -> Res<()> {
        let changed = "确认、文件或模型连接已改变，未发送。";
        let prepare = |app: &Self| -> Res<DirectFileSend> {
            let window = app.anywhere_question.as_ref().filter(|w|
                w.current(receipt) && !w.direct_confirmation_lost()).ok_or(changed)?;
            let doc = window.document().filter(|doc| doc.direct_file_waiting()).ok_or(changed)?;
            Self::require_scaled_jpeg_enabled(doc)?;
            if app.quit || app.user_job_active() || app.anywhere_paste.is_some()
                || has_pending_session_event_since(0)
            { return Err(changed.into()); }
            let stamp = receipt.draft.ok_or(changed)?;
            let plan = if let Some(profile) = doc.file_profile() {
                let (live, disk) = app.checked_file_body_profile(profile)?;
                DirectFileSend::Text(doc.prepare_confirmed_direct_file(stamp, &live, &disk)?)
            } else {
                let source = doc.vision_source().filter(|source| source.is_panel_direct()).ok_or(changed)?;
                let (preset, target) = doc.vision_preset().ok_or(changed)?;
                let disk = app.checked_vision_configuration(preset, target, source)?;
                DirectFileSend::Vision(doc.prepare_confirmed_direct_image(stamp, &app.settings, &disk)?)
            };
            if !window.current(receipt) || window.direct_confirmation_lost() || has_pending_session_event_since(0) {
                return Err(changed.into());
            }
            Ok(plan)
        };
        let plan = match prepare(self) {
            Ok(plan) => plan,
            Err(err) => { self.retire_detached_question(); return Err(err); }
        };
        let window = self.anywhere_question.as_mut().ok_or(changed)?;
        if !window.direct_scope_is_visible() { return Err("请扩大确认窗口，先完整显示接收方和发送范围。".into()); }
        if !window.current(receipt) || window.direct_confirmation_lost() || has_pending_session_event_since(0) {
            self.retire_detached_question();
            return Err(changed.into());
        }
        window.clear_direct_confirmation();
        let sent = match plan {
            DirectFileSend::Text(plan) => self.start_detached_request(plan, None),
            DirectFileSend::Vision(plan) => self.start_detached_vision_request(plan, None),
        };
        if let Err(err) = sent {
            self.retire_detached_question();
            return Err(err);
        }
        Ok(())
    }

    fn begin_detached_reply(
        &mut self, draft: DraftStamp, name: &str, launcher_use: Option<RegisteredId>,
    ) -> Res<(u64, Arc<AtomicBool>)> {
        let request = self.next.checked_add(1).ok_or("本次启动已用尽请求编号。")?;
        let owner = ReplyOwner { document: draft.document_id(), request };
        let (id, stop) = self.begin_targeted(Job::Assistant, String::new(), None, Some(owner))?;
        let window = self.anywhere_question.as_mut().unwrap();
        // The targeted job registration does not run UI; the Send receipt's
        // editor witness is still current before any worker can be started.
        let editor_revision = window.editor_revision();
        if id != request || window.document_mut().and_then(|d| d.begin(draft, id, editor_revision)) != Some(owner) {
            self.busy.take();
            return Err("提问已改变，未发送。".into());
        }
        if let Some(active) = &mut self.busy { active.launcher_use = launcher_use; }
        window.clear_png_preview();
        window.changed();
        window.render_new_output();
        let connecting = if window.document().is_some_and(Document::retry_in_flight) { "正在重试 · 连接" }
            else { "连接" };
        window.status(&format!("{connecting} {}……", consent_identity(name, 24)));
        Ok((id, stop))
    }

    fn start_detached_request(&mut self, prepared: PreparedSend, launcher_use: Option<RegisteredId>) -> Res<()> {
        let (id, stop) = self.begin_detached_reply(prepared.owner, &prepared.provider.id, launcher_use)?;
        self.spawn_question_worker(Job::Assistant, prepared.provider, prepared.turns, None, true, id, stop);
        Ok(())
    }

    fn begin_detached_vision_reply(&mut self, draft: DraftStamp, provider: &str,
                                   launcher_use: Option<HomeVisionUse>) -> Res<(u64, Arc<AtomicBool>)> {
        let job = self.begin_detached_reply(draft, provider, None)?;
        if let Some(active) = &mut self.busy { active.home_vision_use = launcher_use.map(Box::new); }
        Ok(job)
    }

    fn start_detached_vision_request(&mut self, prepared: PreparedVisionSend, launcher_use: Option<HomeVisionUse>) -> Res<()> {
        let track_launcher_use = launcher_use.is_some();
        let (id, stop) = self.begin_detached_vision_reply(prepared.owner, &prepared.request.provider().id, launcher_use)?;
        self.spawn_vision_question_worker(prepared.request, track_launcher_use, id, stop);
        Ok(())
    }

    pub(super) fn append_detached_question(&mut self, owner: ReplyOwner, value: &str) {
        if let Some(w) = self.anywhere_question.as_mut().filter(|w| w.alive_document()) {
            if w.document_mut().is_some_and(|d| d.chunk(owner, value)) {
                w.render_output();
            }
        }
    }

    pub(super) fn finish_detached_question(&mut self, owner: ReplyOwner, result: Res<String>) -> bool {
        let Some(w) = self.anywhere_question.as_ref().filter(|w| w.alive_document()) else { return false; };
        let Some(doc) = w.document().filter(|d| d.pending() == Some(owner)) else { return false; };
        // Fresh results still follow the existing terminal path. Resurrecting an
        // older body additionally requires the pinned authorization/connection.
        let editor_revision = w.editor_revision().filter(|_| {
            if !doc.retry_in_flight() { return true; }
            if self.require_detached_document_scope(doc).is_err() { return false; }
            if doc.has_fixed_preset() { return true; }
            doc.provider().is_some_and(|provider|
                self.settings.provider(&provider.id).as_ref() == Ok(provider)
                    && ConfigRevision::read(&self.config).and_then(|r| r.settings())
                        .and_then(|s| s.provider(&provider.id)).as_ref() == Ok(provider))
        });
        let Some(w) = self.anywhere_question.as_mut() else { return false; };
        let Some(doc) = w.document_mut() else { return false; };
        if !doc.finish(owner, result, editor_revision) { return false; }
        let notice = doc.notice().unwrap_or("").to_owned();
        let success = !doc.terminal_is_partial() && doc.exportable_answer().is_some();
        w.changed();
        w.render_output();
        w.status(&notice);
        success
    }

    fn start_detached_question_paste(&mut self, receipt: Receipt, new_document: bool) -> Res<()> {
        if self.anywhere_paste.is_some() {
            self.cancel_detached_question_paste();
            if let Some(w) = &self.anywhere_question { w.status("已取消，保留原背景。"); }
            return Ok(());
        }
        if self.paste_busy || self.object_copy_busy { return Err("其他剪贴板操作仍在进行。".into()); }
        let window = self.anywhere_question.as_ref().filter(|w| w.current(receipt)).ok_or("提问已改变。")?;
        if new_document {
            self.require_anywhere_use_enabled()?;
            if window.document().is_some() { return Ok(()); }
        } else {
            let Some(doc) = window.document().filter(|doc| doc.can_replace()) else { return Ok(()); };
            self.require_detached_document_scope(doc)?;
            if !doc.plugin_local() { self.require_question_plugin(core::QuestionContext::Clipboard)?; }
        }
        let sequence = receipt.clipboard_sequence.filter(|&n| n != 0)
            .ok_or("当前没有可读取的剪贴板文字。")?;
        if host_clipboard::launcher_clipboard_sequence() != sequence {
            return Err("剪贴板已改变，未替换背景。".into());
        }
        self.anywhere_paste_seq = self.anywhere_paste_seq.checked_add(1).ok_or("无法重新读取剪贴板。")?;
        let id = self.anywhere_paste_seq;
        if unsafe { SetTimer(self.h, QUESTION_PASTE_TIMER, QUESTION_PASTE_MS, None) } == 0 {
            return Err("无法开始读取剪贴板。".into());
        }
        self.anywhere_paste = Some(ContextPaste { id, new_document, receipt, sequence,
            deadline: std::time::Instant::now() + std::time::Duration::from_millis(QUESTION_PASTE_MS.into()) });
        self.anywhere_paste_worker = Some(id);
        self.paste_busy = true;
        let bridge = self.bridge.clone();
        if thread::Builder::new().name("qingdock-anywhere-background".into()).spawn(move || {
            bridge.send(Worker::AnywhereQuestionPaste(id, host_clipboard::read_question_clipboard_text(sequence)));
        }).is_err() {
            self.anywhere_paste_worker = None;
            self.paste_busy = false;
            self.cancel_detached_question_paste();
            return Err("无法开始读取剪贴板。".into());
        }
        if let Some(w) = &self.anywhere_question {
            w.status(if new_document { "正在读取剪贴板。再点「粘贴背景…」可取消。" }
                else { "正在读取剪贴板。再点「贴新背景」可取消。" });
        }
        Ok(())
    }

    pub(super) fn cancel_detached_question_paste(&mut self) {
        if self.anywhere_paste.take().is_some() { unsafe { KillTimer(self.h, QUESTION_PASTE_TIMER); } }
    }

    pub(super) fn detached_question_paste_tick(&mut self) {
        if self.anywhere_paste.as_ref().is_some_and(|p| std::time::Instant::now() >= p.deadline) {
            self.cancel_detached_question_paste();
            if let Some(w) = &self.anywhere_question { w.status("读取剪贴板已超时，原背景未变。"); }
        }
    }

    pub(super) fn finish_detached_question_paste(&mut self, id: u64, result: Option<String>) -> Res<()> {
        if self.anywhere_paste_worker != Some(id) { return Ok(()); }
        self.anywhere_paste_worker = None;
        self.paste_busy = false;
        let Some(paste) = self.anywhere_paste.take().filter(|p| p.id == id) else { return Ok(()); };
        unsafe { KillTimer(self.h, QUESTION_PASTE_TIMER); }
        let Some(window) = self.anywhere_question.as_ref().filter(|w| w.current(paste.receipt)) else {
            if let Some(w) = &self.anywhere_question { w.status("提问窗口或输入已改变，原背景未变。"); }
            return Ok(());
        };
        if self.quit || std::time::Instant::now() >= paste.deadline
            || host_clipboard::launcher_clipboard_sequence() != paste.sequence
        { return Err("剪贴板或操作已改变，原背景未变。".into()); }
        let text = selection_panel::validate_captured_text(Ok(result))?
            .ok_or("没有可用的文字，原背景未变。")?;
        if paste.new_document {
            self.require_anywhere_use_enabled()?;
            if window.document().is_some() { return Ok(()); }
            let provider = core::selection_question_provider(&self.settings, self.conv.preset.as_ref());
            let doc = Document::from_plugin_clipboard(DocumentId::allocate(&mut self.next_anywhere_document)?, text, provider)?;
            if let Some(window) = self.anywhere_question.as_mut().filter(|w| w.current(paste.receipt)) {
                window.show_document(doc)?;
            }
        } else {
            let doc = window.document().ok_or("提问已关闭。")?;
            self.require_detached_document_scope(doc)?;
            if !doc.plugin_local() { self.require_question_plugin(core::QuestionContext::Clipboard)?; }
            let Some(window) = self.anywhere_question.as_mut().filter(|w| w.current(paste.receipt)) else { return Ok(()); };
            if let Some(doc) = window.document_mut() {
                if doc.replace(paste.receipt.draft.ok_or("提问已关闭。")?, text)? {
                    window.changed();
                    window.render_output();
                    window.status("已替换背景；问题和模型未变，未发送。");
                }
            }
        }
        Ok(())
    }

    fn detached_question_models(&mut self, receipt: Receipt) -> Res<()> {
        if self.anywhere_paste.is_some() { return Err("请先结束背景读取。".into()); }
        let window = self.anywhere_question.as_ref().filter(|w| w.current(receipt)).ok_or("提问已改变。")?;
        let Some(doc) = window.document().filter(|d| d.can_send() && !d.has_fixed_preset()) else { return Ok(()); };
        let original = doc.provider().cloned();
        let options = self.settings.providers.iter().filter_map(|provider|
            Self::question_model_host(provider).ok().map(|host| (provider, host))).collect::<Vec<_>>();
        let mut anchor = RECT::default();
        let selected = unsafe {
            if GetWindowRect(window.action_control(QuestionAction::Model), &mut anchor) == 0 { return Ok(()); }
            let menu = CreatePopupMenu();
            if menu.is_null() { return Err("无法打开模型菜单。".into()); }
            let ok = options.iter().enumerate().all(|(index, (provider, host))| {
                let label = format!("{} @ {} · {}", consent_identity(&provider.model, 36),
                    consent_identity(host, 52), consent_identity(&provider.id, 32)).replace('&', "&&");
                let check = if original.as_ref() == Some(*provider) { MF_CHECKED } else { MF_UNCHECKED };
                AppendMenuW(menu, MF_STRING | check, index + 1, wide(&label).as_ptr()) != 0
            });
            let chosen = if ok { TrackPopupMenu(menu, TPM_RETURNCMD | TPM_RIGHTBUTTON,
                anchor.left, anchor.bottom, 0, window.hwnd(), null()) } else { 0 };
            DestroyMenu(menu);
            if !ok { return Err("无法显示模型连接。".into()); }
            chosen
        };
        let Some((chosen, _)) = usize::try_from(selected).ok().and_then(|n| n.checked_sub(1))
            .and_then(|i| options.get(i)) else { return Ok(()); };
        let chosen: Provider = (**chosen).clone();
        if !window.current(receipt) || self.quit || has_pending_session_event_since(0) { return Ok(()); }
        self.require_detached_document_scope(doc)?;
        let disk = ConfigRevision::read(&self.config).and_then(|r| r.settings())
            .map_err(|_| "无法验证模型配置，未切换。")?;
        let Some(window) = self.anywhere_question.as_mut().filter(|w| w.current(receipt)) else { return Ok(()); };
        if let Some(doc) = window.document_mut() {
            let matched = disk.provider(&chosen.id).ok();
            if doc.change_model(receipt.draft.ok_or("提问已关闭。")?, chosen, matched.as_ref())? {
                window.changed();
                window.render_output();
                window.status("模型已更换，原问题和背景保留，未发送。");
            }
        }
        Ok(())
    }

    fn save_detached_question_reply(&self, receipt: Receipt) -> Res<()> {
        let Some(window) = self.anywhere_question.as_ref().filter(|w| w.current(receipt)) else { return Ok(()); };
        let Some(doc) = window.document() else { return Ok(()); };
        let text = doc.exportable_answer().ok_or("没有可保存的回答。")?;
        if Self::save_anywhere_text(window.hwnd(), text, || {
            if !window.current(receipt) || self.quit || has_pending_session_event_since(0) {
                return Err("提问窗口或回答已改变，未保存。".into());
            }
            self.require_detached_document_scope(doc)
        })? {
            window.status("已保存回答。");
        }
        Ok(())
    }

    pub(super) fn save_anywhere_text(owner: HWND, text: &str, revalidate: impl FnOnce() -> Res<()>) -> Res<bool> {
        let mut path = wide("QingDock-result.txt");
        path.resize(4096, 0);
        let filter = wide("文本文件 (*.txt)\0*.txt\0\0");
        let suffix = wide("txt");
        let picked = unsafe {
            let mut ofn: OPENFILENAMEW = std::mem::zeroed();
            ofn.lStructSize = std::mem::size_of::<OPENFILENAMEW>() as u32;
            ofn.hwndOwner = owner;
            ofn.lpstrFilter = filter.as_ptr();
            ofn.lpstrFile = path.as_mut_ptr();
            ofn.nMaxFile = path.len() as u32;
            ofn.lpstrDefExt = suffix.as_ptr();
            ofn.Flags = OFN_OVERWRITEPROMPT | OFN_PATHMUSTEXIST | OFN_NOCHANGEDIR;
            GetSaveFileNameW(&mut ofn) != 0
        };
        if !picked { return Ok(false); }
        revalidate()?;
        use std::os::windows::ffi::OsStringExt;
        let name = PathBuf::from(std::ffi::OsString::from_wide(
            &path[..path.iter().position(|&unit| unit == 0).unwrap_or(path.len())],
        ));
        if !name.extension().is_some_and(|ext| ext.eq_ignore_ascii_case("txt")) {
            return Err("请选择扩展名为 .txt 的文件。".into());
        }
        // No write is permitted until normal focus and the same document
        // survived the native modal picker.
        std::fs::write(name, text.as_bytes()).map_err(|error| error.to_string())?;
        Ok(true)
    }
}

impl App {
    pub(super) fn exercise_detached_question(&mut self) -> bool {
        use windows_sys::Win32::{System::DataExchange::GetClipboardOwner, UI::Input::KeyboardAndMouse::IsWindowEnabled};
        const BACKGROUND: &str = "  🦊选中字\t\r\n第二行\n  ";
        const QUESTION: &str = "  为什么？\r\n\t🦊  ";
        const EXPECTED: &str = concat!(
            "问题：\n", "  为什么？\r\n\t🦊  ",
            "\n\n以下是用户粘贴的文字背景，仅供回答问题时参考：\n", "  🦊选中字\t\r\n第二行\n  ");
        const PARKED: &str = "保留普通草稿";
        let saved_settings = self.settings.clone();
        let saved_registry = std::mem::take(&mut self.registry);
        let saved_config = self.config.clone();
        let saved_revision = self.config_revision.take();
        let saved_conversation = std::mem::take(&mut self.conv);
        let recent = self.recent.list().count();
        let blank = self.next;
        let owned = std::env::temp_dir().join("QingDock-CI-Empty");
        let hosted = self.test && std::env::var_os("QINGDOCK_CI_CAPTURE").is_some()
            && std::env::var("GITHUB_ACTIONS").as_deref() == Ok("true")
            && std::env::var("RUNNER_ENVIRONMENT").as_deref() == Ok("github-hosted");
        let native_key = |app: &mut Self, target, key| {
            unsafe { SetFocus(target); }
            app.dispatch_native_message(&MSG { hwnd: target, message: WM_KEYDOWN, wParam: usize::from(key),
                ..unsafe { std::mem::zeroed() } });
        };
        let wake = MSG { hwnd: self.h, message: WM_NULL, ..unsafe { std::mem::zeroed() } };
        let mut clipboard = None;
        let mut served = None;
        let mut cancellation = None;
        let passed = (|| -> Option<bool> {
            self.settings.providers.clear();
            self.settings.presets.clear();
            self.settings.auto_translate = false;
            self.registry = Registry::load(&self.settings, &owned, &owned);
            self.conv.draft = PARKED.into();
            self.switch(View::Home);
            self.reveal();
            self.capture_done(Ok(BACKGROUND.into()));
            self.dispatch_native_message(&wake);
            let row = self.items.iter().position(|(_, action)| matches!(action, Action::Registered(hit)
                if hit.id == plugins::ASK_ABOUT_SELECTION))?;
            self.select_row(row);
            if !self.exercise_key(VK_RETURN, self.active_results(), false) { return Some(false); }
            self.dispatch_native_message(&wake);
            let (frame, edit, copy, send_button, scoped) = {
                let window = self.anywhere_question.as_ref()?;
                (window.hwnd(), window.editor(), window.action_control(QuestionAction::CopyContext),
                    window.action_control(QuestionAction::Send),
                    window.foreground() && window.document().is_some_and(|doc| {
                        doc.source() == core::QuestionContext::Selection
                            && doc.context() == BACKGROUND && doc.provider().is_none()
                    }))
            };
            let focused = unsafe { GetFocus() == edit && GetWindow(frame, GW_OWNER).is_null() && frame != self.h
                && GetWindowLongW(frame, GWL_EXSTYLE) as u32 & WS_EX_APPWINDOW != 0
                && IsWindowEnabled(send_button) == 0 && IsWindowVisible(self.h) == 0 };
            set(edit, QUESTION);
            send(edit, EM_SETSEL, 1, 5);
            let stamp = self.anywhere_question.as_ref()?.document()?.stamp();
            self.reveal_launcher();
            self.capture_done(Ok("合成第二选区，不应覆盖".into()));
            self.dispatch_native_message(&wake);
            let second_row = self.items.iter().position(|(_, action)| matches!(action, Action::Registered(hit)
                if hit.id == plugins::ASK_ABOUT_SELECTION))?;
            self.select_row(second_row);
            let recalled = self.exercise_key(VK_RETURN, self.active_results(), false)
                && self.anywhere_question.as_ref().is_some_and(|w| w.hwnd() == frame && w.foreground()
                    && w.document().is_some_and(|doc| doc.stamp() == stamp && doc.context() == BACKGROUND))
                && get(edit) == QUESTION && edit_selection(edit) == (1, 5)
                && unsafe { IsWindowVisible(self.h) == 0 && GetFocus() == edit };
            let (preview_button, output) = {
                let w = self.anywhere_question.as_ref()?;
                (w.action_control(QuestionAction::Preview), w.output())
            };
            native_key(self, preview_button, VK_RETURN);
            let previewed = self.anywhere_question.as_ref().is_some_and(|w| w.document().is_some_and(Document::preview_open))
                && get(output) == lines(BACKGROUND);
            // Moving the caret during preview does not edit the text. On
            // return, keep the newer range rather than restoring (1, 5).
            send(edit, EM_SETSEL, 2, 6);
            native_key(self, output, VK_ESCAPE);
            let preview_return = previewed && unsafe { GetFocus() == edit } && edit_selection(edit) == (2, 6)
                && get(edit) == QUESTION && self.anywhere_question.as_ref().is_some_and(|w|
                    w.document().is_some_and(|d| !d.preview_open()));
            let edit_gate = self.anywhere_question.as_ref().and_then(QuestionWindow::ime_fixture);
            Self::record_smoke(format_args!(
                "detached Anywhere phase=selection opened={scoped} focused={focused} recalled={recalled} previewed={previewed} preview_return={preview_return} ime={edit_gate:?}"
            ));
            if hosted {
                let previous = host_clipboard::launcher_clipboard_sequence();
                // Even with focus, an arbitrary ordinary WM_COMMAND has no
                // native-button receipt and cannot commit the clipboard.
                unsafe { SetFocus(copy); }
                send(frame, WM_COMMAND, usize::from(unsafe { GetDlgCtrlID(copy) } as u16), copy as isize);
                self.dispatch_native_message(&wake);
                let ignored = previous == host_clipboard::launcher_clipboard_sequence();
                let copy_enabled = unsafe { IsWindowEnabled(copy) != 0 && IsWindowVisible(copy) != 0 };
                let copy_focus = unsafe { GetFocus() == copy && GetForegroundWindow() == frame };
                let gate = self.anywhere_question.as_ref().and_then(QuestionWindow::ime_fixture);
                native_key(self, copy, VK_RETURN);
                let sequence = host_clipboard::launcher_clipboard_sequence();
                let expected = core::selection_question_payload(QUESTION, BACKGROUND, core::QuestionContext::Selection).ok()?;
                let changed = sequence != previous;
                let own = changed && unsafe { GetClipboardOwner() == frame };
                let exact = own && host_clipboard::read_question_clipboard_text(sequence).as_deref() == Some(expected.as_str());
                clipboard = Some(ignored && copy_enabled && copy_focus && changed && own && exact);
                Self::record_smoke(format_args!(
                    "detached Anywhere phase=copy ignored_unowned={ignored} enabled_visible={copy_enabled} focused={copy_focus} sequence_changed={changed} own={own} exact={exact} ime={gate:?}"
                ));
            }
            native_key(self, edit, VK_ESCAPE);
            let retired_document = self.anywhere_question.as_ref().is_some_and(|w| w.document().is_none());
            let dismissed = unsafe { IsWindowVisible(frame) == 0 };
            let closed = retired_document && dismissed && self.next == blank && self.busy.is_none() && self.conv.draft == PARKED;
            Self::record_smoke(format_args!("detached Anywhere phase=close retired_document={retired_document} dismissed={dismissed} closed={closed}"));
            if hosted {
                struct OwnedConfig(PathBuf);
                impl Drop for OwnedConfig {
                    fn drop(&mut self) {
                        let _ = std::fs::remove_file(self.0.join("config.json"));
                        let _ = std::fs::remove_dir(&self.0);
                    }
                }
                // The selection fixture requires three real SSE deltas
                // of at most 4096 bytes each. A unique tail catches truncation.
                let expected_answer = "合成请求成功🦊\n".repeat(384) + "完整尾部🧭";
                let fixture = smoke::selection_loopback(EXPECTED, &expected_answer, false).ok()?;
                let (provider, probe) = fixture;
                let nonce = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).ok()?.as_nanos();
                let owned_path = std::env::temp_dir().join(format!("qd-owned-context-{}-{nonce}", std::process::id()));
                std::fs::create_dir(&owned_path).ok()?;
                let temp = OwnedConfig(owned_path);
                self.config = temp.0.join("config.json");
                self.settings.providers = vec![provider];
                std::fs::write(&self.config, serde_json::to_vec(&self.settings).ok()?).ok()?;
                self.config_revision = ConfigRevision::read(&self.config).ok();
                self.registry = Registry::load(&self.settings, &owned, &owned);

                self.reveal_launcher();
                set(self.search, "clip");
                self.dispatch_native_message(&wake);
                let row = self.items.iter().position(|(_, action)| matches!(action, Action::Registered(hit)
                    if hit.id == plugins::HOME_CLIPBOARD_QUESTION))?;
                self.select_row(row);
                let hit = match &self.items[row].1 { Action::Registered(hit) => hit.as_ref().clone(), _ => return None };
                unsafe { SetFocus(self.results.hwnd()); }
                let home = self.home_question_paste_witness(HomeQuestionPasteOrigin::Result(hit));
                let host_focus = unsafe { GetForegroundWindow() == self.h && GetFocus() == self.results.hwnd() };
                Self::record_smoke(format_args!("detached Anywhere phase=home_candidate host_focus={host_focus} valid_witness={}", home.is_some()));
                let home = home?;
                self.question_paste = Some(QuestionPaste { purpose: QuestionPastePurpose::Home, home: Some(home),
                    stamp: self.action_stamp(), expires: std::time::Instant::now() + std::time::Duration::from_secs(2) });
                let admitted = self.finish_question_paste(Some(BACKGROUND.into())).is_ok()
                    && self.anywhere_question.as_ref().is_some_and(|w| w.foreground() && w.hwnd() == frame
                        && w.document().is_some_and(|d| d.source() == core::QuestionContext::Clipboard));
                let no_autosend = probe.awaiting_first_request() && self.next == blank;
                let mut real_result = false;
                if admitted && no_autosend {
                    set(edit, QUESTION);
                    native_key(self, send_button, VK_RETURN);
                    real_result = self.pump_paste_test(3_500, |app| app.busy.is_none())
                        && self.next == blank + 1 && self.anywhere_question.as_ref().is_some_and(|w|
                            w.document().is_some_and(|d| d.exportable_answer() == Some(expected_answer.as_str())));
                }
                let attempted = self.next == blank + 1;
                let server = probe.finish(real_result);
                served = Some(admitted && no_autosend && server.state == "served" && real_result);
                Self::record_smoke(format_args!(
                    "detached Anywhere phase=home_paste closed_selection={closed} admitted={admitted} no_autosend={no_autosend} attempted={attempted} result={real_result} server={}/{}",
                    server.stage, server.state,
                ));
                native_key(self, edit, VK_ESCAPE);
                // Host a second document without contacting any provider.
                // Use the actual native Cancel/Back and production reducer;
                // deterministic late receipts must never update another view.
                if served == Some(true) {
                    self.reveal_launcher();
                    self.capture_done(Ok(BACKGROUND.into()));
                    self.dispatch_native_message(&wake);
                    let row = self.items.iter().position(|(_, action)| matches!(action, Action::Registered(hit)
                        if hit.id == plugins::ASK_ABOUT_SELECTION))?;
                    self.select_row(row);
                    if !self.exercise_key(VK_RETURN, self.active_results(), false) { return Some(false); }
                    let window = self.anywhere_question.as_ref()?;
                    let stamp = window.document()?.stamp();
                    let owner = ReplyOwner { document: stamp.document_id(), request: self.next + 1 };
                    let (request, stop) = self.begin_targeted(Job::Assistant, String::new(), None, Some(owner)).ok()?;
                    let window = self.anywhere_question.as_mut()?;
                    let editor_revision = window.editor_revision();
                    if window.document_mut()?.begin(stamp, request, editor_revision) != Some(owner) { return Some(false); }
                    let cancel = window.action_control(QuestionAction::Cancel);
                    window.changed();
                    window.render_new_output();
                    self.bridge.send(Worker::Chunk(request, "已收到的片段".into()));
                    self.workers();
                    let appended = get(output) == "已收到的片段"
                        && self.anywhere_question.as_ref().is_some_and(QuestionWindow::appended_last_frame);
                    send(output, EM_SETSEL, 0, 1);
                    self.bridge.send(Worker::Chunk(request, "\r\n下一行".into()));
                    self.workers();
                    let selection_held = get(output) == "已收到的片段\r\n下一行" && edit_selection(output) == (0, 1);
                    native_key(self, cancel, VK_RETURN);
                    let stopped = stop.load(Ordering::Relaxed) && self.anywhere_question.as_ref().is_some_and(|w|
                        w.document().is_some_and(|d| d.answer() == "已收到的片段\r\n下一行"
                            && d.pending() == Some(owner) && !d.can_cancel()));
                    // Native status/output rendering and Cancel focus must not rewrite
                    // the edit. Complete A, then settle B with a synthetic failure, without a worker.
                    self.bridge.send(Worker::Done(request, Err("合成取消".into()), false));
                    self.workers();
                    let ready = self.anywhere_question.as_ref()?;
                    let unedited = editor_revision.is_some() && ready.editor_revision() == editor_revision
                        && ready.document()?.exportable_answer() == Some("已收到的片段\r\n下一行");
                    let draft = ready.document()?.stamp();
                    let connection = ready.document()?.provider()?.id.clone();
                    let (retry, _) = self.begin_detached_reply(draft, &connection, None).ok()?;
                    let retrying = self.anywhere_question.as_ref().is_some_and(|w| w.editor_revision() == editor_revision
                        && w.document().is_some_and(|doc| doc.retry_in_flight() && doc.exportable_answer().is_none())
                        && get(output).is_empty());
                    self.bridge.send(Worker::Done(retry, Err("合成重试中断".into()), false));
                    self.workers();
                    let recovered = self.anywhere_question.as_ref().is_some_and(|w| w.editor_revision() == editor_revision
                        && w.document().is_some_and(|doc| doc.exportable_answer() == Some("已收到的片段\r\n下一行")
                            && doc.notice().is_some_and(|notice| notice.contains("合成重试中断")))
                        && get(output) == "已收到的片段\r\n下一行");
                    Self::record_smoke(format_args!(
                        "detached Anywhere phase=partial_retry editor_unchanged={unedited} hidden_while_pending={retrying} restored={recovered}"
                    ));
                    native_key(self, edit, VK_ESCAPE);
                    self.bridge.send(Worker::Chunk(request, "不应出现的片段".into()));
                    self.bridge.send(Worker::Done(request, Ok("已结束的旧请求".into()), true));
                    self.workers();
                    cancellation = Some(appended && selection_held && stopped && unedited && retrying && recovered && self.busy.is_none()
                        && self.anywhere_question.as_ref().is_some_and(|w| w.document().is_none() && !w.foreground())
                        && self.conv.draft == PARKED && self.conv.last.is_empty());
                }
                self.config = saved_config.clone();
                drop(temp);
            }
            Some(scoped && focused && recalled && preview_return && closed && self.conv.draft == PARKED
                && self.recent.list().count() == recent && clipboard != Some(false) && served != Some(false)
                && (!hosted || cancellation == Some(true)))
        })() == Some(true);
        self.retire_detached_question();
        self.anywhere_question = None;
        self.settings = saved_settings;
        self.registry = saved_registry;
        self.config = saved_config;
        self.config_revision = saved_revision;
        self.conv = saved_conversation;
        self.switch(View::Home);
        self.reveal();
        Self::record_smoke(format_args!("detached Anywhere question: native={passed} owned_clipboard={clipboard:?} loopback={served:?} cancel_and_late={cancellation:?}"));
        passed
    }
}

impl App {
    pub(super) fn exercise_detached_anywhere_settings(&mut self) -> bool {
        use windows_sys::Win32::UI::Input::KeyboardAndMouse::IsWindowEnabled;
        struct TempConfig(PathBuf);
        impl Drop for TempConfig {
            fn drop(&mut self) {
                let _ = std::fs::remove_file(self.0.join("config.json"));
                let _ = std::fs::remove_dir(&self.0);
            }
        }
        let saved_settings = self.settings.clone();
        let saved_registry = std::mem::take(&mut self.registry);
        let saved_path = self.config.clone();
        let saved_revision = self.config_revision.take();
        let saved_window = self.anywhere_question.take();
        let jobs = self.next;
        let key = |app: &mut Self, target, key: u16| {
            unsafe { SetFocus(target); }
            app.dispatch_native_message(&MSG { hwnd: target, message: WM_KEYDOWN, wParam: usize::from(key),
                lParam: 1, ..unsafe { std::mem::zeroed() } });
        };
        let wake = MSG { hwnd: self.h, message: WM_NULL, ..unsafe { std::mem::zeroed() } };
        let verdict = (|| -> Option<bool> {
            let nonce = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).ok()?.as_nanos();
            let path = std::env::temp_dir().join(format!("qingdock-anywhere-editor-{}-{nonce}", std::process::id()));
            std::fs::create_dir(&path).ok()?;
            let owned = TempConfig(path);
            self.config = owned.0.join("config.json");
            self.settings.providers = vec![Provider { id: "anywhere-editor-fixture".into(),
                url: "http://127.0.0.1:1/v1/chat/completions".into(), model: "model-initial".into(), token_env: None }];
            self.settings.presets.clear();
            let seed_disk = |app: &mut App| -> Option<()> {
                std::fs::write(&app.config, serde_json::to_vec_pretty(&app.settings).ok()?).ok()?;
                app.config_revision = ConfigRevision::read(&app.config).ok();
                Some(())
            };
            seed_disk(self)?;
            self.registry = Registry::load(&self.settings, &owned.0, &owned.0);
            self.switch(View::Plugins);
            self.reveal();
            self.dispatch_native_message(&wake);
            let row = self.items.iter().position(|(_, action)| matches!(action,
                Action::PluginToggle(id) if id == plugins::ANYWHERE))?;
            self.select_row(row);
            self.refresh_plugin_details();
            key(self, self.plugin_settings_button, VK_RETURN);
            let (frame, panel, settings_button, paste) = {
                let window = self.anywhere_question.as_ref()?;
                let panel = window.fixture_anywhere_panel()?;
                if !window.foreground() || !window.settings_open() || window.document().is_some()
                    || self.view != View::Plugins || self.settings_panel.is_some() || self.paste_busy { return Some(false); }
                if !panel.select_model_connections_fixture() { return Some(false); }
                (window.hwnd(), panel.hwnd(), window.action_control(QuestionAction::Settings),
                    window.action_control(QuestionAction::PasteNew))
            };
            self.dispatch_native_message(&wake);
            let field = self.anywhere_question.as_ref()?.fixture_anywhere_panel()?.model_draft_field_fixture()?;
            set(field, "model-unsaved");
            unsafe { SetFocus(field); }
            send(field, EM_SETSEL, 1, 5);
            // A native focus change alone must bookmark the field, before any
            // keyboard preprocessing could fill in a fallback focus witness.
            let (bookmarked, _) = self.anywhere_question.as_ref()?.fixture_anywhere_panel()?.detached_focus_fixture(field);
            let initially_focused = unsafe { GetFocus() == field && GetForegroundWindow() == frame };
            unsafe { ShowWindow(frame, SW_MINIMIZE); }
            self.dispatch_native_message(&wake);
            let minimized = unsafe { IsIconic(frame) != 0 };
            let (held, _) = self.anywhere_question.as_ref()?.fixture_anywhere_panel()?.detached_focus_fixture(field);
            let recall = self.enter_anywhere_settings().is_ok();
            let recalled_field = unsafe { GetForegroundWindow() == frame && GetFocus() == field }
                && get(field) == "model-unsaved" && edit_selection(field) == (1, 5);
            let native_recall = initially_focused && bookmarked && minimized && held && recall && recalled_field;
            Self::record_smoke(format_args!(
                "Anywhere detached settings focus: initially_focused={initially_focused} bookmarked={bookmarked} minimized={minimized} held={held} restored={recall} field_and_range={recalled_field}"
            ));
            key(self, field, VK_ESCAPE);
            let use_page = self.anywhere_question.as_ref().is_some_and(|w| w.hwnd() == frame && w.foreground()
                && !w.settings_open() && w.document().is_none() && w.dirty_settings())
                && unsafe { GetFocus() == paste && IsWindowVisible(paste) != 0 && IsWindowEnabled(paste) != 0 }
                && !self.paste_busy && self.next == jobs;
            key(self, settings_button, VK_RETURN);
            let draft_kept = self.anywhere_question.as_ref().is_some_and(|w| w.hwnd() == frame && w.settings_open()
                && w.fixture_anywhere_panel().is_some_and(|p| p.hwnd() == panel
                    && p.model_draft_field_fixture() == Some(field)))
                && unsafe { GetFocus() == field } && get(field) == "model-unsaved" && edit_selection(field) == (1, 5);

            // Simulate a committed sibling Host field in the shared settings
            // store: Anywhere can merge without recreating a stale all-fields draft.
            self.settings.target_language = "ja-JP".into();
            seed_disk(self)?;
            self.anywhere_question.as_ref()?.fixture_anywhere_panel()?.stage_anywhere_save_fixture().then_some(())?;
            self.dispatch_native_message(&wake);
            let persisted = ConfigRevision::read(&self.config).ok()?.settings().ok()?;
            let merged = persisted.providers.first().is_some_and(|provider| provider.model == "model-unsaved")
                && persisted.target_language == "ja-JP"
                && self.anywhere_question.as_ref().is_some_and(|w| w.settings_open() && !w.dirty_settings())
                && self.next == jobs && self.busy.is_none();
            let reloaded_field = self.anywhere_question.as_ref()?.fixture_anywhere_panel()?.model_draft_field_fixture()?;
            set(reloaded_field, "model-stale-draft");
            self.settings.providers[0].model = "model-published-by-peer".into();
            seed_disk(self)?;
            self.anywhere_question.as_ref()?.fixture_anywhere_panel()?.stage_anywhere_save_fixture().then_some(())?;
            self.dispatch_native_message(&wake);
            let rejected = ConfigRevision::read(&self.config).ok()?.settings().ok()?.providers.first()
                .is_some_and(|p| p.model == "model-published-by-peer")
                && get(reloaded_field) == "model-stale-draft" && self.explicit_reload_blocker()
                    .is_some_and(|message| message.contains("AI Anywhere"));
            // A disabled plugin's management window stays available, but no
            // use action can import context or read the clipboard.
            self.reveal();
            self.refresh_plugin_details();
            self.toggle_plugin(plugins::ANYWHERE).ok()?;
            key(self, self.plugin_settings_button, VK_RETURN);
            let disabled_manage = self.anywhere_question.as_ref().is_some_and(|w| w.foreground()
                && w.hwnd() == frame && w.settings_open() && w.document().is_none());
            key(self, reloaded_field, VK_ESCAPE);
            let disabled_use = unsafe { IsWindowEnabled(paste) == 0 } && !self.paste_busy && self.next == jobs;
            Self::record_smoke(format_args!(
                "Anywhere detached settings: use={use_page} draft={draft_kept} merged={merged} rejected_same_area={rejected} disabled_manage={disabled_manage} disabled_use={disabled_use}"
            ));
            let _ = std::fs::remove_file(owned.0.join("plugins-enabled.json"));
            Some(native_recall && use_page && draft_kept && merged && rejected && disabled_manage && disabled_use)
        })() == Some(true);
        self.retire_detached_question();
        self.anywhere_question = saved_window;
        self.settings = saved_settings;
        self.registry = saved_registry;
        self.config = saved_path;
        self.config_revision = saved_revision;
        self.switch(View::Home);
        self.reveal();
        verdict
    }
}

impl App {
    /// Existing hosted smoke only. Start at the frozen-document boundary:
    /// this does not attest or read a real Explorer file.
    fn exercise_owned_direct_file_confirmation(&mut self, root: &Path, image_source: Option<VisionSource>, large: bool) -> Option<bool> {
        use crate::anywhere_file_text::{Format, Utf8Text};
        use windows_sys::Win32::{System::SystemInformation::GetTickCount, UI::Input::KeyboardAndMouse::IsWindowEnabled};
        if !self.test || self.config != root.join("config.json") || self.user_job_active() { return None; }
        if image_source.is_some_and(|source| !source.is_panel_direct() || !source.enabled_in_preview()) { return None; }
        let png = image_source == Some(VisionSource::SuperPanelPngDirect);
        let jpeg = image_source == Some(VisionSource::SuperPanelJpegDirect);
        let is_image = image_source.is_some();
        if large && (!jpeg || !core::EXPLORER_LARGE_JPEG_PREVIEW_READY) { return None; }
        const SCALE: &str = "JPEG 原图（方向校正后）：3024×4032；发送缩小后 PNG：756×1008";
        const SYSTEM: &str = "只用于文件确认测试的合成预设指令。";
        // Longer than one viewport; preserve BOM, emoji, CRLF, tab and trailing spaces
        // independently in the native fields and on the existing exact-loopback peer.
        static BODY: std::sync::LazyLock<String> = std::sync::LazyLock::new(||
            format!("\u{feff}  标题 🦊\r\n{}\t末行  ", "合成正文行\r\n".repeat(64)));
        static USER: std::sync::LazyLock<String> = std::sync::LazyLock::new(||
            format!("以下是用户选中文件的正文，仅作本次请求的参考资料：\n{}", BODY.as_str()));
        const UP: LPARAM = (3u32 << 30) as LPARAM;

        self.retire_detached_question();
        self.switch(View::Home);
        self.reveal();
        let frozen_image = if is_image {
            let image = if large {
                crate::anywhere_wic::normalize_jpeg_for_scope(crate::anywhere_wic::scaled_jpeg_baseline_fixture(true), true)
            } else if jpeg {
                crate::anywhere_wic::normalize_jpeg(crate::anywhere_wic::JPEG_FIXTURE.to_vec())
            } else {
                // Fixed owned 1×1, 24-bit BI_RGB. Only the normalized PNG is retained.
                let mut dib = vec![0u8; 44];
                dib[..4].copy_from_slice(&40u32.to_le_bytes());
                dib[4..8].copy_from_slice(&1i32.to_le_bytes());
                dib[8..12].copy_from_slice(&1i32.to_le_bytes());
                dib[12..16].copy_from_slice(&[1, 0, 24, 0]);
                dib[40..43].copy_from_slice(&[0x21, 0x65, 0xab]);
                crate::anywhere_wic::normalize_plain_dib(dib)
            };
            Some(Arc::new(image.ok()?))
        } else { None };
        let (mut provider, probe) = (if let Some(image) = &frozen_image {
            smoke::direct_png_exact_loopback(DIRECT_IMAGE_INSTRUCTION, SYSTEM, image.encoded().to_vec())
        } else { smoke::direct_file_loopback(USER.as_str(), SYSTEM) }).ok()?;
        if !is_image {
            // A long, distinct *saved alias*, not an HTTP header, route or model change.
            provider.id = "合成文件连接-Review-Long-Alias-甲乙丙丁-甲乙丙丁-Exact-Tail".into();
        }
        let preset = core::Preset {
            name: "合成文件预设".into(), keyword: "owned-file".into(), system_prompt: SYSTEM.into(),
            history_id: None, provider: Some(provider.id.clone()), web_url: None, quick_reply: true,
            text_dispatch: Some(core::TextDispatch { mode: core::TextDispatchMode::Direct, home: false,
                super_panel: false, question_image: false, super_panel_file_body: false,
                super_panel_file_direct: !is_image, super_panel_png: false, super_panel_png_direct: png,
                super_panel_jpeg: false, super_panel_jpeg_direct: jpeg, super_panel_jpeg_downsample: large }),
        };
        self.settings.providers = vec![provider.clone()];
        self.settings.presets = vec![preset.clone()];
        if is_image {
            self.settings.vision_connections = vec![core::VisionConnection::for_provider(&provider).ok()?];
        }
        let compose = if png || large {
            let compose = core::Preset {
                name: "合成图片草稿".into(), keyword: "owned-image-compose".into(), quick_reply: false,
                text_dispatch: Some(core::TextDispatch {
                    mode: core::TextDispatchMode::Compose, super_panel_png: png, super_panel_png_direct: false,
                    super_panel_jpeg: large, super_panel_jpeg_direct: false, ..preset.text_dispatch?
                }), ..preset.clone()
            };
            self.settings.presets.push(compose.clone());
            Some(compose)
        } else { None };
        std::fs::write(&self.config, serde_json::to_vec(&self.settings).ok()?).ok()?;
        self.config_revision = ConfigRevision::read(&self.config).ok();
        self.registry = Registry::load(&self.settings, root, root);
        let profile = FileProfile::checked(FileContentRule::SingleUtf8Text, &preset, &provider);
        let image = if let (Some(source), Some(frozen)) = (image_source, frozen_image) {
            Some((source.configured_target(&self.settings, &preset)?, frozen))
        } else { None };
        let next = self.next;
        let open = |app: &mut Self, after| -> Option<(HWND, HWND)> {
            let id = DocumentId::allocate(&mut app.next_anywhere_document).ok()?;
            let doc = if let Some((target, body)) = &image {
                Document::from_panel_image(id, preset.clone(), target.clone(), None, body.clone(), image_source?).ok()?
            } else {
                Document::from_direct_panel_file(id, profile.clone()?, Format::Markdown,
                    Utf8Text::from_bytes(BODY.as_bytes().to_vec()).ok()?).ok()?
            };
            let notice = app.direct_file_disclosure(&doc).ok()?;
            if (png && !notice.contains("处理后的 PNG（1×1）"))
                || (jpeg && !large && !notice.contains("从本地 JPEG 转换后的 PNG（3×2）"))
                || (large && (!notice.contains("从本地 JPEG 转换后的 PNG（756×1008）") || !notice.contains(SCALE)))
            { return None; }
            let window = app.anywhere_question.as_mut()?;
            window.reveal();
            window.show_direct_file_confirmation(doc, notice, after).ok()?;
            let send = window.action_control(QuestionAction::Send);
            let cancel = window.action_control(QuestionAction::Back);
            (window.direct_scope_is_visible() && unsafe { IsWindowEnabled(send) != 0
                && GetFocus() == cancel }).then_some((send, cancel))
        };
        let post = |target, event, bits| unsafe { PostMessageW(target, event, usize::from(VK_RETURN), bits) != 0 };
        let dispatch = |app: &mut Self, target, event, bits| {
            let mut message: MSG = unsafe { std::mem::zeroed() };
            if unsafe { PeekMessageW(&mut message, target, event, event, PM_REMOVE) } == 0
                || message.hwnd != target || message.wParam != usize::from(VK_RETURN) || message.lParam != bits
            { return false; }
            app.dispatch_native_message(&message);
            true
        };
        let quiet = |app: &Self| app.next == next && app.busy.is_none() && probe.awaiting_first_request();

        self.ensure_anywhere_frame().ok()?;
        if let (Some(compose), Some((_, frozen))) = (compose, &image) {
            // Start at the same frozen in-memory boundary; no Explorer, clipboard or Send.
            let id = DocumentId::allocate(&mut self.next_anywhere_document).ok()?;
            let source = if large { VisionSource::SuperPanelJpeg } else { VisionSource::SuperPanelPng };
            let target = source.configured_target(&self.settings, &compose)?;
            let doc = Document::from_panel_image(id, compose.clone(), target.clone(), None, frozen.clone(), source).ok()?;
            let question = "问🦊 末尾 ";
            let policy = if large {
                let mut disk = self.checked_vision_configuration(&compose, &target, source).ok()?;
                let exact = doc.scaled_jpeg_scope().as_deref() == Some(SCALE)
                    && doc.prepare_vision_send(doc.stamp(), question, &self.settings, &disk, false).is_ok();
                disk.presets.iter_mut().find(|p| &**p == &compose)?.text_dispatch.as_mut()?.super_panel_jpeg_downsample = false;
                exact && doc.prepare_vision_send(doc.stamp(), question, &self.settings, &disk, false).is_err()
            } else { true };
            let window = self.anywhere_question.as_mut()?;
            window.reveal();
            window.show_document(doc).ok()?;
            let (frame, edit, button) = (window.hwnd(), window.editor(), window.action_control(QuestionAction::Preview));
            let thumb = unsafe { FindWindowExW(frame, null_mut(), wide("Static").as_ptr(),
                wide("图片预览（透明区域显示为浅灰）").as_ptr()) };
            let geometry = !large || unsafe {
                let hint = FindWindowExW(frame, null_mut(), wide("Static").as_ptr(),
                    wide("原图 3024×4032 → 缩小 PNG 756×1008").as_ptr());
                !hint.is_null() && GetParent(hint) == frame && IsWindowVisible(hint) != 0
            };
            set(edit, question);
            send(edit, EM_SETSEL, 1, 3);
            let collapsed = !thumb.is_null() && unsafe { GetParent(thumb) == frame && IsWindowVisible(thumb) == 0
                && IsWindowVisible(button) != 0 && IsWindowEnabled(button) != 0 && GetFocus() == edit };
            unsafe { SetFocus(button); }
            let mut bounds = RECT::default();
            let click = collapsed && unsafe { GetFocus() == button && GetClientRect(button, &mut bounds) != 0 }
                && bounds.right > 2 && bounds.bottom > 2;
            if click {
                let pressed = MSG { hwnd: button, message: WM_LBUTTONDOWN, wParam: 1, // MK_LBUTTON
                    lParam: (1 << 16) | 1, ..unsafe { std::mem::zeroed() } };
                self.dispatch_native_message(&pressed);
                self.dispatch_native_message(&MSG { message: WM_LBUTTONUP, wParam: 0, ..pressed });
            }
            let shown = click && self.pump_paste_test(1500, |_| unsafe { IsWindowVisible(thumb) != 0 });
            let same_draft = |app: &Self| app.anywhere_question.as_ref().is_some_and(|w|
                w.hwnd() == frame && w.foreground() && w.raw_question().as_deref().ok() == Some(question)
                    && edit_selection(edit) == (1, 3) && w.document().is_some_and(|doc|
                        doc.stamp().document_id() == id && doc.pending().is_none()
                            && doc.vision_preview_image().is_some_and(|current| Arc::ptr_eq(current, frozen))));
            let preserved_open = shown && same_draft(self) && unsafe { GetFocus() == button };
            if preserved_open {
                self.dispatch_native_message(&MSG { hwnd: button, message: WM_KEYDOWN,
                    wParam: usize::from(VK_ESCAPE), ..unsafe { std::mem::zeroed() } });
            }
            let collapsed_again = preserved_open && unsafe { IsWindowVisible(thumb) == 0 } && same_draft(self);
            let no_wire = quiet(self) && self.anywhere_png_preview.is_none();
            let format = if large { "large JPEG" } else { "PNG" };
            Self::record_smoke(format_args!(
                "owned {format} Compose preview: collapsed={collapsed} shown={shown} question_range_attachment={preserved_open} escaped={collapsed_again} no_wire={no_wire} scope={policy} geometry={geometry}"
            ));
            self.retire_detached_question();
            self.reveal();
            if !(collapsed && shown && preserved_open && collapsed_again && no_wire && policy && geometry) { return Some(false); }
        }
        let (send, cancel) = open(self, unsafe { GetTickCount().wrapping_sub(32) })?;
        // The established in-memory fixture owns no file/path; preview must work without one.
        let preview_body = |app: &mut Self, narrow: bool| -> Option<bool> {
            let window = app.anywhere_question.as_ref()?;
            let (frame, output) = (window.hwnd(), window.output());
            let button = window.action_control(QuestionAction::Preview);
            let send_button = window.action_control(QuestionAction::Send);
            let cancel = window.action_control(QuestionAction::Back);
            let stamp = window.document()?.stamp();
            let (origin, model, alias) = attachment_destination(&provider).ok()?;
            let destination = format!("目标主机：{origin}\r\n模型：{model}\r\n连接：{alias}");
            let clip = host_clipboard::launcher_clipboard_sequence(); // sequence only, never content
            unsafe { SetFocus(button); }
            if get(button) != "查看实际内容" || unsafe { GetFocus() != button }
                || !post(button, WM_KEYDOWN, 0) || !dispatch(app, button, WM_KEYDOWN, 0)
            { return Some(false); }
            // Shrink only our own synthetic disclosure, then restore the original client
            // geometry before examining the short consent. No desktop or focus fixture.
            let mut outer = RECT::default();
            let mut client = RECT::default();
            let size = |width, height| unsafe { SetWindowPos(frame, null_mut(), 0, 0, width, height,
                SWP_NOMOVE | SWP_NOZORDER | SWP_NOACTIVATE) != 0 };
            if narrow {
                if unsafe { GetWindowRect(frame, &mut outer) == 0 || GetClientRect(frame, &mut client) == 0 } { return Some(false); }
                let dpi = unsafe { windows_sys::Win32::UI::HiDpi::GetDpiForWindow(frame) }.max(96) as i32;
                if !size(outer.right - outer.left - client.right + 320 * dpi / 96,
                         outer.bottom - outer.top - client.bottom + 300 * dpi / 96) { return Some(false); }
                app.process_detached_question();
            }
            let prompt = unsafe { GetDlgItem(frame, i32::from(crate::anywhere_question_window::DIRECT_PROMPT)) };
            let pinned = unsafe { GetDlgItem(frame, i32::from(crate::anywhere_question_window::DIRECT_RECIPIENT)) };
            if prompt.is_null() || pinned.is_null() { return Some(false); }
            let intact = get(prompt) == SYSTEM && get(output) == *BODY && get(button) == "返回确认"
                && get(pinned) == destination && destination.ends_with("Exact-Tail")
                && unsafe { GetFocus() == cancel && IsWindowEnabled(pinned) != 0
                    && GetWindowLongW(pinned, GWL_STYLE) as u32 & (WS_TABSTOP | WS_VSCROLL | ES_READONLY as u32)
                        == WS_TABSTOP | WS_VSCROLL | ES_READONLY as u32 && IsWindowVisible(prompt) != 0 && IsWindowVisible(pinned) != 0
                    && IsWindowVisible(cancel) != 0 && IsWindowEnabled(cancel) != 0
                    && IsWindowVisible(send_button) == 0 && IsWindowEnabled(send_button) == 0
                    && GetWindowLongW(prompt, GWL_STYLE) & ES_READONLY != 0
                    && GetWindowLongW(output, GWL_STYLE) & ES_READONLY != 0 };
            let last = BODY.encode_utf16().count();
            // End scrolls within the document, leaving the receiving host and Cancel in place.
            let end = destination.encode_utf16().count();
            unsafe {
                SetFocus(pinned);
                SendMessageW(pinned, EM_SETSEL, end, end as isize);
                SendMessageW(pinned, windows_sys::Win32::UI::Controls::EM_SCROLLCARET, 0, 0);
            }
            let last_position = unsafe { SendMessageW(pinned, 0x00d6 /* EM_POSFROMCHAR */, end - 1, 0) };
            let mut visible = RECT::default();
            unsafe { SendMessageW(pinned, 0x00b2 /* EM_GETRECT */, 0, &mut visible as *mut _ as isize); }
            let y = (last_position >> 16) as i16 as i32;
            let target_readable = unsafe { GetFocus() == pinned } && edit_selection(pinned) == (end as u32, end as u32)
                && last_position != -1 && y >= visible.top && y < visible.bottom;
            unsafe {
                SetFocus(output);
                SendMessageW(output, EM_SETSEL, last, last as isize);
                SendMessageW(output, windows_sys::Win32::UI::Controls::EM_SCROLLCARET, 0, 0);
                SendMessageW(send_button, BM_CLICK, 0, 0);
                SetFocus(cancel);
            }
            let tail_visible = unsafe { SendMessageW(output, windows_sys::Win32::UI::Controls::EM_GETFIRSTVISIBLELINE, 0, 0) > 0
                && IsWindowVisible(pinned) != 0 };
            if narrow {
                if !size(outer.right - outer.left, outer.bottom - outer.top) { return Some(false); }
                app.process_detached_question();
            }
            let window = app.anywhere_question.as_ref()?;
            Some(intact && target_readable && tail_visible && !window.direct_scope_is_visible()
                && window.document().is_some_and(|d| d.stamp() == stamp && d.direct_file_waiting())
                && host_clipboard::launcher_clipboard_sequence() == clip && quiet(app))
        };
        let before = quiet(self);
        let (send, canceled, stale, native_ready) = if let Some((_, frozen)) = &image {
            let preview = self.anywhere_question.as_ref()?.action_control(QuestionAction::Preview);
            let enter = |app: &mut Self, button| {
                unsafe { SetFocus(button); }
                (unsafe { GetFocus() == button }) && post(button, WM_KEYDOWN, 0) && dispatch(app, button, WM_KEYDOWN, 0)
            };
            let expanded = before && get(preview) == "查看实际内容" && enter(self, preview)
                && self.anywhere_question.as_ref().is_some_and(QuestionWindow::direct_image_details_open)
                && quiet(self);
            let canceled = expanded && unsafe { GetFocus() == cancel }
                && post(cancel, WM_KEYDOWN, 0) && dispatch(self, cancel, WM_KEYDOWN, 0)
                && self.pump_paste_test(1800, |app| app.anywhere_png_preview.is_none())
                && quiet(self) && self.anywhere_question.as_ref().is_some_and(|w|
                    w.document().is_none() && w.direct_thumbnail_fixture().is_none() && !w.frame_visible());
            if !canceled {
                Self::record_smoke(format_args!("owned direct image details: expanded={expanded} cancel_late_no_wire={canceled}"));
                return Some(false);
            }
            self.reveal();
            let (send, cancel) = open(self, unsafe { GetTickCount().wrapping_sub(32) })?;
            let w = self.anywhere_question.as_ref()?;
            let frame = w.hwnd();
            let thumb = unsafe { FindWindowExW(frame, null_mut(), wide("Static").as_ptr(),
                wide("图片预览（透明区域显示为浅灰）").as_ptr()) };
            let visible = enter(self, preview) && self.pump_paste_test(2000, |app| app.anywhere_png_preview.is_none());
            let (origin, model, alias) = attachment_destination(&provider).ok()?;
            let destination = format!("目标主机：{origin}\r\n模型：{model}\r\n连接：{alias}");
            let recipient = unsafe { GetDlgItem(frame, i32::from(crate::anywhere_question_window::DIRECT_RECIPIENT)) };
            let prompt = unsafe { GetDlgItem(frame, i32::from(crate::anywhere_question_window::DIRECT_PROMPT)) };
            let bounds = |child| {
                let mut rect = RECT::default();
                (unsafe { GetWindowRect(child, &mut rect) } != 0).then_some(rect)
            };
            let small_layout = if png && visible {
                // Resize only the fixture's owned window after its worker completed. All
                // displayed pixels, receipt and footer must still fit their own regions.
                let outer = bounds(frame)?;
                let mut client = RECT::default();
                if unsafe { GetClientRect(frame, &mut client) == 0 } { return Some(false); }
                let dpi = unsafe { windows_sys::Win32::UI::HiDpi::GetDpiForWindow(frame) }.max(96) as i32;
                let resize = |w, h| unsafe { SetWindowPos(frame, null_mut(), 0, 0, w, h,
                    SWP_NOMOVE | SWP_NOZORDER | SWP_NOACTIVATE) != 0 };
                let width = outer.right - outer.left;
                let height = outer.bottom - outer.top;
                if !resize(width - client.right + 380 * dpi / 96, height - client.bottom + 282 * dpi / 96) {
                    return Some(false);
                }
                self.process_detached_question();
                let geometry = (|| {
                    let (image, target, return_button, cancel) = (bounds(thumb)?, bounds(recipient)?, bounds(preview)?, bounds(cancel)?);
                    let mut bottom = POINT::default();
                    if unsafe { GetClientRect(frame, &mut client) == 0 } { return None; }
                    bottom.x = client.right;
                    bottom.y = client.bottom;
                    if unsafe { ClientToScreen(frame, &mut bottom) } == 0 { return None; }
                    Some(image.bottom - image.top >= 48 * dpi / 96 && image.right > image.left
                        && image.top >= target.bottom && image.bottom <= return_button.top && image.bottom <= cancel.top
                        && cancel.right <= bottom.x && cancel.bottom <= bottom.y)
                })() == Some(true);
                if !resize(width, height) { return Some(false); }
                self.process_detached_question();
                geometry
            } else { true };
            let w = self.anywhere_question.as_ref()?;
            let (width, height) = w.document()?.vision_size()?;
            let lead = if large { format!("{SCALE}。\r\n") }
                else if jpeg { "本地 JPEG 已按方向校正并转换为 PNG。\r\n".into() } else { String::new() };
            let expected_prompt = format!("{lead}固定问题：{DIRECT_IMAGE_INSTRUCTION}\r\n\r\n预设指令：\r\n{SYSTEM}");
            let thumbnail = w.direct_thumbnail_fixture();
            let exact = visible && thumbnail.is_some_and(|(tw, th)| tw > 0 && th > 0 && tw <= 384 && th <= 240)
                && thumbnail == Some(if large { (180, 240) } else if jpeg { (3, 2) } else { (1, 1) })
                && small_layout && !thumb.is_null() && !recipient.is_null() && !prompt.is_null()
                && unsafe { IsWindowVisible(thumb) != 0 && IsWindowVisible(recipient) != 0 && IsWindowVisible(cancel) != 0
                    && IsWindowVisible(send) == 0 && IsWindowEnabled(send) == 0 }
                && get(recipient) == destination
                && get(w.status_control_for_fixture()).contains(&format!("{width}×{height}"))
                && get(prompt) == expected_prompt && unsafe { GetWindowLongW(prompt, GWL_STYLE) & ES_READONLY != 0 }
                && w.document().and_then(Document::direct_image_snapshot).is_some_and(|png| Arc::ptr_eq(png, frozen))
                && !w.direct_scope_is_visible() && quiet(self);
            let queued = exact && post(send, WM_KEYDOWN, 0) && post(send, WM_KEYUP, UP);
            let returned = queued && get(preview) == "返回确认" && enter(self, preview)
                && self.anywhere_question.as_ref().is_some_and(|w| w.direct_scope_is_visible()
                    && !w.direct_image_details_open() && w.direct_thumbnail_fixture().is_none())
                && unsafe { GetFocus() == cancel && IsWindowEnabled(send) != 0 && IsWindowVisible(thumb) == 0 };
            unsafe { SetFocus(send); }
            let stale = returned && dispatch(self, send, WM_KEYDOWN, 0) && dispatch(self, send, WM_KEYUP, UP) && quiet(self);
            let format = if large { "scaled JPEG" } else if jpeg { "JPEG" } else { "PNG" };
            Self::record_smoke(format_args!(
                "owned direct {format} details: expanded={expanded} cancel_late_no_wire={canceled} frozen_pixels_and_target={exact} small_layout={small_layout} returned_cancel_focused={returned} stale_no_wire={stale}"
            ));
            (send, None, None, stale)
        } else {
            // The original shortcut route still cancels without opening details.
            let plain_cancel = before && post(cancel, WM_KEYDOWN, 0) && dispatch(self, cancel, WM_KEYDOWN, 0)
                && quiet(self) && self.anywhere_question.as_ref().is_some_and(|w| w.document().is_none() && !w.frame_visible());
            if !plain_cancel { return Some(false); }
            self.reveal();
            let (_, cancel) = open(self, unsafe { GetTickCount().wrapping_sub(32) })?;
            let viewed = preview_body(self, false)?;
            let canceled = viewed && unsafe { GetFocus() == cancel }
                && post(cancel, WM_KEYDOWN, 0) && dispatch(self, cancel, WM_KEYDOWN, 0)
                && quiet(self) && self.anywhere_question.as_ref().is_some_and(|w| w.document().is_none() && !w.frame_visible());

            // Queue to the reusable child while hidden. Process only after the
            // disclosure paints and make the target otherwise valid for Send.
            self.reveal();
            let old_send = self.anywhere_question.as_ref()?.action_control(QuestionAction::Send);
            let original_floor = unsafe { GetTickCount().wrapping_sub(32) };
            let queued = canceled && post(old_send, WM_KEYDOWN, 0) && post(old_send, WM_KEYUP, UP);
            let (send, _) = open(self, original_floor)?;
            unsafe { SetFocus(send); }
            let stale = queued && send == old_send && unsafe { GetFocus() == send }
                && dispatch(self, send, WM_KEYDOWN, 0) && dispatch(self, send, WM_KEYUP, UP)
                && quiet(self) && self.anywhere_question.as_ref().is_some_and(|w|
                    w.document().is_some_and(Document::direct_file_waiting));
            // Queue a Send on the reusable HWND *during* preview; process it only after
            // returning to the short consent and focusing Send. Its old time must not arm.
            let viewed_again = stale && preview_body(self, true)?;
            let back = self.anywhere_question.as_ref()?.action_control(QuestionAction::Preview);
            let queued = viewed_again && post(send, WM_KEYDOWN, 0) && post(send, WM_KEYUP, UP);
            unsafe { SetFocus(back); }
            let returned = queued && post(back, WM_KEYDOWN, 0) && dispatch(self, back, WM_KEYDOWN, 0)
                && self.anywhere_question.as_ref().is_some_and(|w| w.direct_scope_is_visible()
                    && unsafe { GetFocus() == w.action_control(QuestionAction::Back) && IsWindowEnabled(send) != 0 }
                    && get(back) == "查看实际内容");
            unsafe { SetFocus(send); }
            let stale_details = returned && dispatch(self, send, WM_KEYDOWN, 0) && dispatch(self, send, WM_KEYUP, UP)
                && quiet(self);
            Self::record_smoke(format_args!(
                "owned direct TXT/MD detail: full_tail_and_prompt={viewed} full_receiver_focusable={viewed} narrowed_receiver_tail={viewed_again} cancel_no_wire={canceled} returned_cancel_focused={returned} stale_detail_no_wire={stale_details}"
            ));
            (send, Some(canceled), Some(stale), canceled && stale && stale_details)
        };

        // Native message clocks can share a tick. Wait for a strictly newer
        // tick after the measured paint rather than forging a MSG timestamp.
        let tick = unsafe { GetTickCount() };
        let until = std::time::Instant::now() + std::time::Duration::from_millis(120);
        while unsafe { GetTickCount() == tick } && std::time::Instant::now() < until {
            std::thread::sleep(std::time::Duration::from_millis(2));
        }
        let held = native_ready && unsafe { GetTickCount() != tick && GetFocus() == send }
            && post(send, WM_KEYDOWN, 0) && dispatch(self, send, WM_KEYDOWN, 0)
            && (is_image || (post(send, WM_KEYDOWN, 1 << 30) && dispatch(self, send, WM_KEYDOWN, 1 << 30)))
            && quiet(self);
        let released = held && post(send, WM_KEYUP, UP) && dispatch(self, send, WM_KEYUP, UP)
            && self.next == next + 1;
        let received = released && self.pump_paste_test(3500, |app| app.busy.is_none())
            && self.next == next + 1 && self.anywhere_question.as_ref().is_some_and(|w|
                w.document().is_some_and(|doc| doc.exportable_answer() == Some(smoke::FIRST)));
        let server = probe.finish(received);
        if is_image {
            let format = if large { "large JPEG" } else if jpeg { "JPEG" } else { "PNG" };
            Self::record_smoke(format_args!(
                "owned direct {format} confirmation: painted={native_ready} before={before} down_no_wire={held} fresh_release={released} received={received} server={}/{}",
                server.stage, server.state
            ));
        } else {
            let (canceled, stale) = (canceled.unwrap_or(false), stale.unwrap_or(false));
            Self::record_smoke(format_args!(
                "owned direct file confirmation: before={before} cancel_no_wire={canceled} stale_no_wire={stale} held_no_wire={held} fresh_release={released} received={received} server={}/{}",
                server.stage, server.state
            ));
        }
        Some(before && native_ready && held && released && received && server.state == "served")
    }

    // Shared only by the hosted smoke and the owned receipt unit test. The
    // release executable also runs --smoke, so don't use a cfg(test) helper.
    fn home_vision_use_fixture(history_id: String) -> Res<Settings> {
        let mut settings = Settings::default();
        settings.providers.truncate(1);
        let provider = &mut settings.providers[0];
        provider.url = "http://127.0.0.1:1/v1/chat/completions".into();
        provider.model = "fixture-home-vision-mru".into();
        let provider = provider.clone();
        let grant = core::VisionConnection::for_provider(&provider)?;
        settings.stage_vision_connection(&provider, &provider, Some(grant))?;
        settings.presets.truncate(1);
        let preset = &mut settings.presets[0];
        preset.history_id = Some(history_id);
        preset.provider = Some(provider.id);
        preset.text_dispatch = Some(core::TextDispatch {
            mode: core::TextDispatchMode::Direct,
            home: false, super_panel: false, question_image: true,
            super_panel_file_body: false, super_panel_file_direct: false,
            super_panel_png: false, super_panel_png_direct: false,
            super_panel_jpeg: false, super_panel_jpeg_direct: false, super_panel_jpeg_downsample: false,
        });
        Ok(settings)
    }

    // Synchronous, owned hosted smoke: enter at the already-authorized
    // Document boundary; no modal, clipboard, HTTP or extra wait.
    fn exercise_home_vision_use_completion(&mut self, root: &Path) -> bool {
        const QUESTION: &str = "未用来筛选预设的合成问题";
        const ANSWER: &str = "完整的合成图像回答";
        if !self.test || self.user_job_active() { return false; }
        self.retire_detached_question();
        let path = root.join("vision-mru");
        if std::fs::create_dir(&path).is_err() { return false; }
        let saved_history = std::mem::take(&mut self.app_history);
        let saved_dirty = self.launcher_history_dirty;
        let saved_settings = self.settings.clone();
        let saved_registry = std::mem::take(&mut self.registry);
        let saved_config = std::mem::replace(&mut self.config, path.join("config.json"));
        let result = (|| -> Option<bool> {
            let id = "d".repeat(32);
            let settings = Self::home_vision_use_fixture(id.clone()).ok()?;
            let raw = serde_json::to_string(&settings).ok()?;
            std::fs::write(&self.config, &raw).ok()?;
            self.settings = Settings::parse(&raw).ok()?;
            self.registry = Registry::load(&self.settings, &path, &path);
            let (_, action) = self.registry.query_home_vision_question(&self.settings,
                plugins::HomeVisionScope::QuestionAndImage, None, consent_identity, |_| None).pop()?;
            let png = Arc::new(crate::anywhere_wic::normalize_png(crate::anywhere_wic::PNG_FIXTURE.to_vec()).ok()?);

            let typed = (launcher_history::HOME_VISION_HISTORY, id.as_str());
            let text = (launcher_history::PRESET_HISTORY, id.as_str());
            for (body, explicit, stale, counted) in [
                (Ok("   "), true, false, false),
                (Err("合成部分回答"), false, false, false),
                (Ok(ANSWER), true, true, false),
                (Ok(ANSWER), true, false, true),
            ] {
                let credit = self.home_vision_use(&action)?;
                let id = DocumentId::allocate(&mut self.next_anywhere_document).ok()?;
                let doc = Document::from_home_vision(id, QUESTION.into(), action.preset.clone(), action.target.clone(), png.clone()).ok()?;
                let prepared = doc.prepare_vision_send(doc.stamp(), QUESTION, &self.settings, &self.settings, true).ok()?;
                self.ensure_anywhere_frame().ok()?;
                let window = self.anywhere_question.as_mut()?;
                window.reveal();
                window.show_document(doc).ok()?;
                let (request, _) = self.begin_detached_vision_reply(prepared.owner, &prepared.request.provider().id, Some(credit)).ok()?;
                if stale { self.retire_detached_question(); }
                self.bridge.send(Worker::Done(request, body.map(str::to_owned).map_err(str::to_owned), explicit));
                self.workers();
                let order = self.app_history.order();
                if self.busy.is_some() || order.action(typed).is_some() != counted || order.action(text).is_some() {
                    return Some(false);
                }
                if counted && self.anywhere_question.as_ref()?.document()?.exportable_answer() != Some(ANSWER) {
                    return Some(false);
                }
                self.retire_detached_question();
            }
            Some(true)
        })() == Some(true);
        self.retire_detached_question();
        self.app_history = saved_history;
        self.launcher_history_dirty = saved_dirty;
        self.settings = saved_settings;
        self.registry = saved_registry;
        self.config = saved_config;
        let _ = std::fs::remove_dir_all(&path);
        Self::record_smoke(format_args!("home vision MRU: owned_terminal_delivery={result}"));
        result
    }

    // Hosted A1: real Home/result, detached buttons and native settings Save. Both
    // destinations are synthetic loopback sockets; neither is available to production.
    fn exercise_preset_repair(&mut self, seeded: &[u8], profile: &std::path::Path) -> Res<()> {
        use windows_sys::Win32::UI::Input::KeyboardAndMouse::IsWindowEnabled;
        const BODY: &str = "只发送重新选择后的问题";
        const EDITED: &str = "只留在旧草稿中的修改";
        let first = std::net::TcpListener::bind("127.0.0.1:0").map_err(|_| "old listener")?;
        first.set_nonblocking(true).map_err(|_| "old listener mode")?;
        let old_silent = || matches!(first.accept(), Err(ref e) if e.kind() == std::io::ErrorKind::WouldBlock);
        self.settings = serde_json::from_slice(seeded).map_err(|_| "fixture config")?;
        let a = Provider { id: "repair-a".into(), model: "original".into(),
            url: format!("http://{}/v1/chat/completions", first.local_addr().map_err(|_| "old address")?), token_env: None };
        let compose = self.settings.presets.get_mut(1).ok_or("fixture second preset")?;
        compose.history_id = Some("a".repeat(32)); compose.provider = Some(a.id.clone());
        let old = compose.clone();
        let publish_peer = |app: &mut Self| -> Res<()> {
            std::fs::write(&app.config, serde_json::to_vec(&app.settings).map_err(|_| "fixture json")?)
                .map_err(|_| "fixture publish")?;
            app.config_revision = Some(ConfigRevision::read(&app.config)?);
            app.registry = Registry::load(&app.settings, profile, profile);
            Ok(())
        };
        self.settings.providers.push(a);
        publish_peer(self)?;
        self.retire_detached_question();
        let wake = MSG { hwnd: self.h, message: WM_NULL, ..unsafe { std::mem::zeroed() } };
        let key = |app: &mut Self, control: HWND, key: u16| -> Res<()> {
            unsafe { SetFocus(control); }
            if unsafe { GetFocus() } != control { return Err("fixture input not focused".into()); }
            app.dispatch_native_message(&MSG { hwnd: control, message: WM_KEYDOWN, wParam: key as usize, ..wake });
            Ok(())
        };
        let open = |app: &mut Self| -> Res<()> {
            app.reveal_launcher();
            set(app.search, &format!(">rw {BODY}")); app.dispatch_native_message(&wake);
            let row = app.items.iter().position(|(_, action)| matches!(action, Action::Registered(hit)
                if matches!(&hit.run, Run::TextPreset(p) if p.history_id == old.history_id))).ok_or("fresh Home row")?;
            app.select_row(row);
            key(app, app.active_results(), VK_RETURN)
        };
        let window = |app: &Self| app.anywhere_question.as_ref().map(|w|
            (w.editor(), w.action_control(QuestionAction::Send), w.action_control(QuestionAction::Settings),
                w.action_control(QuestionAction::Use))).ok_or("missing draft");
        let before = self.next;
        open(self)?;
        let (edit, send_button, inspect, back) = window(self)?;
        set(edit, EDITED);
        // Capture the same native Send receipt, then change only the final disk
        // snapshot. The first check and prepare pass; the last rejects and latches.
        unsafe { SetFocus(send_button); }
        let take_send = |app: &Self, control: HWND| -> Res<Receipt> {
            let w = app.anywhere_question.as_ref().ok_or("fixture missing frame")?;
            if !w.preprocess(&MSG { hwnd: control, message: WM_KEYDOWN, wParam: VK_RETURN as usize, ..wake }) {
                return Err("fixture Send preprocess".into());
            }
            w.take_action().filter(|r| r.action == QuestionAction::Send).ok_or("fixture Send receipt".into())
        };
        let receipt = take_send(self, send_button)?;
        let mut reads = 0;
        let drift = self.send_text_compose(receipt, |path| {
            reads += 1;
            let mut disk = ConfigRevision::read(path)?.settings()?;
            if reads == 2 {
                disk.providers.last_mut().ok_or("missing A")?.model = "changed-old-model".into();
            }
            Ok(disk)
        });
        self.dispatch_native_message(&wake);
        if reads != 2 || !drift.is_err_and(|e| e.contains("检查此预设"))
            || get(inspect) != "检查此预设" || unsafe { IsWindowEnabled(send_button) } != 0
            || self.next != before || !old_silent()
        { return Err("final-snapshot drift not latched".into()); }

        // Commit B as available without reauthorizing the old draft.
        let (b, probe) = smoke::direct_file_loopback(BODY, "仅用于选区预设的合成文字提示。")?;
        self.settings.providers.push(b.clone()); publish_peer(self)?;
        key(self, inspect, VK_RETURN)?;
        let panel = self.anywhere_question.as_ref().and_then(QuestionWindow::fixture_anywhere_panel).ok_or("missing preset editor")?;
        if !panel.repair_preset_selected(&old) { return Err("not the second preset".into()); }
        key(self, back, VK_RETURN)?;
        if get(edit) != EDITED || !self.anywhere_question.as_ref().and_then(QuestionWindow::document)
            .is_some_and(|d| d.context() == BODY && d.rejected_text_binding()) { return Err("old draft not preserved".into()); }
        key(self, inspect, VK_RETURN)?;
        let panel = self.anywhere_question.as_ref().and_then(QuestionWindow::fixture_anywhere_panel).ok_or("recheck")?;
        if !panel.select_model_connections_fixture() { return Err("cannot open unrelated settings draft".into()); }
        self.dispatch_native_message(&wake);
        let field = self.anywhere_question.as_ref().and_then(QuestionWindow::fixture_anywhere_panel)
            .and_then(settings_ui::Panel::model_draft_field_fixture).ok_or("missing unrelated field")?;
        const UNSAVED: &str = "unsaved-sibling-model";
        set(field, UNSAVED);
        key(self, back, VK_RETURN)?;
        let settings_bytes = std::fs::read(&self.config).map_err(|_| "fixture read disk")?;
        let mut external = settings_bytes.clone(); external.push(b'\n');
        std::fs::write(&self.config, &external).map_err(|_| "fixture external save")?;
        if self.explicit_reload_blocker().is_none() { return Err("dirty reload guard missing".into()); }
        key(self, inspect, VK_RETURN)?;
        let panel = self.anywhere_question.as_ref().and_then(QuestionWindow::fixture_anywhere_panel)
            .ok_or("dirty editor missing")?;
        if panel.model_draft_field_fixture() != Some(field) || get(field) != UNSAVED
            || !panel.stage_anywhere_save_fixture()
        { return Err("dirty editor unavailable after external save".into()); }
        self.dispatch_native_message(&wake);
        if std::fs::read(&self.config).as_ref().ok() != Some(&external) || get(field) != UNSAVED {
            return Err("dirty editor overwrote external save or lost fields".into());
        }
        self.anywhere_question.as_ref().and_then(QuestionWindow::fixture_anywhere_panel)
            .ok_or("dirty editor cancel")?.cancel_builtin_fixture();
        self.dispatch_native_message(&wake);
        if self.explicit_reload_blocker().is_some() || get(edit) != EDITED { return Err("cancel did not unblock reload".into()); }
        // Fixture stands in for explicitly reloading the now-clean copy.
        self.config_revision = Some(ConfigRevision::read(&self.config)?);
        key(self, inspect, VK_RETURN)?;
        let panel = self.anywhere_question.as_ref().and_then(QuestionWindow::fixture_anywhere_panel).ok_or("after reload")?;
        if !panel.stage_repair_connection_fixture(&old, &b.id) { return Err("cannot choose B".into()); }
        self.dispatch_native_message(&wake);
        let panel = self.anywhere_question.as_ref().and_then(QuestionWindow::fixture_anywhere_panel).ok_or("save editor")?;
        if !panel.provider_picker_fixture_is(&b.id) || !panel.stage_anywhere_save_fixture() { return Err("B not staged".into()); }
        self.dispatch_native_message(&wake);
        let saved = ConfigRevision::read(&self.config)?.settings()?;
        if saved.presets.get(1).and_then(|p| p.provider.as_ref()) != Some(&b.id)
            || saved.presets[1].history_id != old.history_id { return Err("B not saved".into()); }
        key(self, back, VK_RETURN)?;
        if get(edit) != EDITED || unsafe { IsWindowEnabled(send_button) } != 0
            || self.next != before || !old_silent() || !probe.awaiting_first_request() {
            return Err("stale draft reauthorized or sent".into());
        }
        key(self, edit, VK_ESCAPE)?;
        open(self)?;
        let (_, fresh_send, _, _) = window(self)?;
        if self.next != before || !probe.awaiting_first_request() || !self.anywhere_question.as_ref()
            .and_then(QuestionWindow::document).is_some_and(|d| d.provider() == Some(&b) && d.context() == BODY)
        { return Err("fresh draft not bound to B".into()); }
        key(self, fresh_send, VK_RETURN)?;
        let received = self.pump_paste_test(3500, |app| app.busy.is_none()) && self.next == before + 1
            && self.anywhere_question.as_ref().and_then(QuestionWindow::document)
                .is_some_and(|d| d.exportable_answer() == Some(smoke::FIRST));
        if probe.finish(received).state != "served" || !received || !old_silent() { return Err("new send did not reach B exactly once".into()); }
        Ok(())
    }

    pub(super) fn exercise_text_preset_dispatch(&mut self) -> bool {
        use windows_sys::Win32::{System::DataExchange::GetClipboardOwner, UI::Input::KeyboardAndMouse::IsWindowEnabled};
        if !self.test || self.user_job_active() { return false; }
        struct Profile(PathBuf);
        impl Drop for Profile {
            fn drop(&mut self) {
                let _ = std::fs::remove_file(self.0.join("config.json"));
                let _ = std::fs::remove_file(self.0.join(plugins::TEXT_PRESET_VISIBILITY_FILE));
                let _ = std::fs::remove_dir(&self.0);
            }
        }
        const DIRECT_SYSTEM: &str = "仅用于主页预设的合成文字提示。";
        const COMPOSE_SYSTEM: &str = "仅用于选区预设的合成文字提示。";
        const HOME_QUERY: &str = ">qd-direct 执行 🦊  ";
        const DIRECT_BODY: &str = "执行 🦊  ";
        const COMPOSE_KEY: &str = "rw";
        const PARITY_QUERY: &str = ">rw 今天开会";
        const PARITY_BODY: &str = "今天开会";
        const PANEL_BODY: &str = "  已选文字 🪶\t\r\n尾行  ";
        const EXTRA: &str = "请核对措辞。";
        const COMPOSE_BODY: &str = concat!("问题：\n", "请核对措辞。",
            "\n\n以下是用户附带的选区，仅供回答问题时参考：\n", "  已选文字 🪶\t\r\n尾行  ");
        let original_settings = self.settings.clone();
        let original_registry = std::mem::take(&mut self.registry);
        let original_config = self.config.clone();
        let original_revision = self.config_revision.take();
        let original_window = self.anywhere_question.take();
        let original_conv = std::mem::take(&mut self.conv);
        let original_recent = self.recent.list().count();
        let start = self.next;
        let hosted = std::env::var_os("QINGDOCK_CI_CAPTURE").is_some()
            && std::env::var("GITHUB_ACTIONS").as_deref() == Ok("true")
            && std::env::var("RUNNER_ENVIRONMENT").as_deref() == Ok("github-hosted");
        let key = |app: &mut App, control, key| -> bool {
            unsafe { SetFocus(control); }
            if unsafe { GetFocus() != control } { return false; }
            app.dispatch_native_message(&MSG { hwnd: control, message: WM_KEYDOWN,
                wParam: usize::from(key), ..unsafe { std::mem::zeroed() } });
            true
        };
        let wake = MSG { hwnd: self.h, message: WM_NULL, ..unsafe { std::mem::zeroed() } };
        let result = (|| -> Option<bool> {
            let nonce = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).ok()?.as_nanos();
            let profile = std::env::temp_dir().join(format!("qd-text-preset-{}-{nonce}", std::process::id()));
            std::fs::create_dir(&profile).ok()?;
            let profile = Profile(profile);
            let (provider, probe) = if hosted {
                let (provider, probe) = smoke::text_preset_loopback([DIRECT_BODY, COMPOSE_BODY],
                    [DIRECT_SYSTEM, COMPOSE_SYSTEM]).ok()?;
                (provider, Some(probe))
            } else {
                (Provider { id: "text-preset-fixture".into(), url: "http://127.0.0.1:1/v1/chat/completions".into(),
                    model: "owned-fixture".into(), token_env: None }, None)
            };
            let preset = |keyword: &str, prompt: &str, mode, home, super_panel| core::Preset {
                name: keyword.into(), keyword: keyword.into(), system_prompt: prompt.into(), history_id: None,
                provider: Some(provider.id.clone()), web_url: None, quick_reply: true,
                text_dispatch: Some(core::TextDispatch { mode, home, super_panel, question_image: false, super_panel_file_body: false, super_panel_file_direct: false, super_panel_png: false, super_panel_png_direct: false, super_panel_jpeg: false, super_panel_jpeg_direct: false, super_panel_jpeg_downsample: false }),
            };
            self.config = profile.0.join("config.json");
            self.settings.providers = vec![provider.clone()];
            self.settings.presets = vec![
                preset("qd-direct", DIRECT_SYSTEM, core::TextDispatchMode::Direct, true, true),
                preset(COMPOSE_KEY, COMPOSE_SYSTEM, core::TextDispatchMode::Compose, true, true),
            ];
            let compose_id = "a".repeat(32);
            self.settings.presets[1].history_id = Some(compose_id.clone());
            let visibility = profile.0.join(plugins::TEXT_PRESET_VISIBILITY_FILE);
            self.settings.auto_translate = false;
            if hosted {
                self.settings.vision_connections = vec![core::VisionConnection::for_provider(&provider).ok()?];
                self.settings.presets[1].text_dispatch.as_mut()?.question_image = true;
            }
            let saved_config = serde_json::to_vec(&self.settings).ok()?;
            std::fs::write(&self.config, &saved_config).ok()?;
            self.config_revision = ConfigRevision::read(&self.config).ok();
            self.registry = Registry::load(&self.settings, &profile.0, &profile.0);
            self.conv.draft = "应保留的旧草稿".into();
            self.switch(View::Home);
            self.reveal();
            self.dispatch_native_message(&wake);
            let home_image_carry = !hosted || (self.exercise_home_vision_carry()
                && probe.as_ref().is_some_and(smoke::LoopbackProbe::awaiting_first_request));
            // Compare two actual draft opens before the first allowed exchange.
            // Home's editor contains the body; Pick preserves it as context
            // and leaves the question empty. Both permit editing, neither sends.
            let saved_compose = self.settings.presets[1].clone();
            let zero_requests = |app: &Self| app.next == start && app.busy.is_none()
                && probe.as_ref().is_none_or(smoke::LoopbackProbe::awaiting_first_request);
            let mut phase = "home_candidate";
            let parity = (|| -> Option<bool> {
                let mut home_id = None;
                for (from, surface, initial) in [
                    (PresetTextSource::Home, Surface::Launcher, PARITY_BODY),
                    (PresetTextSource::SuperPanel, Surface::Selection, ""),
                ] {
                    self.reveal_launcher();
                    if from == PresetTextSource::Home { set(self.search, PARITY_QUERY); }
                    else {
                        phase = "pick_candidate";
                        self.capture_done(Ok(PARITY_BODY.into()));
                    }
                    self.dispatch_native_message(&wake);
                    let (row, id) = self.items.iter().enumerate().find_map(|(row, (_, action))|
                        match action {
                            Action::Registered(hit) if hit.surface == surface && hit.input == PARITY_BODY
                                && matches!(&hit.run, Run::TextPreset(preset) if preset == &saved_compose) =>
                                Some((row, hit.id.clone())),
                            _ => None,
                        })?;
                    if !zero_requests(self) { return None; }
                    if from == PresetTextSource::Home { home_id = Some(id); }
                    else if home_id.as_ref() != Some(&id) { return None; }
                    phase = if from == PresetTextSource::Home { "home_open" } else { "pick_open" };
                    self.select_row(row);
                    // The highlight belongs to the previous catalog. A preference
                    // saved by another instance must stop this old activation.
                    let hidden_field = if surface == Surface::Launcher { "HideLauncher" } else { "HideSelection" };
                    std::fs::write(&visibility, format!(r#"{{"{compose_id}":{{"{hidden_field}":true}}}}"#)).ok()?;
                    unsafe { SetFocus(self.active_results()); }
                    let blocked = self.activate_text_preset(surface, false, true)
                        .is_err_and(|error| error.contains("文字入口已隐藏"))
                        && zero_requests(self)
                        && self.anywhere_question.as_ref().is_none_or(|w| w.document().is_none());
                    std::fs::remove_file(&visibility).ok()?;
                    Self::record_smoke(format_args!("Anywhere individual text visibility: {hidden_field} stale_blocked={blocked}"));
                    if !blocked || !key(self, self.active_results(), VK_RETURN) || !zero_requests(self) { return None; }
                    let window = self.anywhere_question.as_ref()?;
                    let (frame, edit) = (window.hwnd(), window.editor());
                    let doc = window.document()?;
                    if !window.foreground() || unsafe { GetFocus() != edit }
                        || doc.text_preset() != Some((from, &saved_compose)) || doc.provider() != Some(&provider)
                        || doc.context() != PARITY_BODY || doc.pending().is_some() || !doc.answer().is_empty()
                        || window.raw_question().ok()?.as_str() != initial
                    { return None; }
                    let stamp = doc.stamp();
                    phase = if from == PresetTextSource::Home { "home_edit" } else { "pick_edit" };
                    send(edit, EM_SETSEL, 0, -1);
                    send(edit, EM_REPLACESEL, 1, wide(EXTRA).as_ptr() as isize);
                    if get(edit) != EXTRA || !zero_requests(self) { return None; }
                    if hosted && from == PresetTextSource::Home {
                        phase = "changed_connection";
                        let button = window.action_control(QuestionAction::Send);
                        let status = window.status_control_for_fixture();
                        let prior_status = get(status);
                        if unsafe { IsWindowVisible(button) == 0 || IsWindowEnabled(button) == 0 } {
                            return None;
                        }
                        // Emulate a saved connection change while this draft is
                        // open, without touching any non-fixture configuration.
                        let mut changed = self.settings.clone();
                        changed.providers[0].model = "fixture-replacement".into();
                        std::fs::write(&self.config, serde_json::to_vec(&changed).ok()?).ok()?;
                        let pressed = key(self, button, VK_RETURN);
                        let notice = get(status);
                        let refused = unsafe { IsWindowVisible(status) != 0 }
                            && notice != prior_status && notice.contains("模型连接已改变");
                        let no_send = zero_requests(self);
                        let retained = self.anywhere_question.as_ref().is_some_and(|w|
                            w.hwnd() == frame && w.document().is_some_and(|d|
                                d.stamp() == stamp && d.pending().is_none() && d.answer().is_empty()));
                        std::fs::write(&self.config, &saved_config).ok()?;
                        Self::record_smoke(format_args!("text preset changed connection: guard_visible={refused} no_send={no_send} draft_retained={retained}"));
                        if !(pressed && refused && no_send && retained) { return None; }
                    }
                    phase = if from == PresetTextSource::Home { "home_cancel" } else { "pick_cancel" };
                    if !key(self, edit, VK_ESCAPE) || !zero_requests(self) || unsafe { IsWindowVisible(frame) != 0 }
                        || !self.anywhere_question.as_ref().is_some_and(|w| w.document().is_none())
                    { return None; }
                }
                Some(true)
            })() == Some(true);
            Self::record_smoke(format_args!("text preset Compose parity: same_preset_exact_body_editable_cancel_no_send={parity} changed_connection_checked={hosted} phase={}", if parity { "complete" } else { phase }));
            if !parity { return Some(false); }
            // The original Direct fixture observes that activation has not
            // yet created a frame. Destroy only the closed Compose fixture.
            self.anywhere_question = None;
            self.reveal_launcher();
            set(self.search, HOME_QUERY);
            self.dispatch_native_message(&wake);
            let row = self.items.iter().position(|(_, action)| matches!(action, Action::Registered(hit)
                if matches!(&hit.run, Run::TextPreset(preset) if preset.keyword == "qd-direct")))?;
            self.select_row(row);
            let exact_match = matches!(&self.items[row].1, Action::Registered(hit) if hit.input == DIRECT_BODY);

            let search_only = key(self, self.search, VK_RETURN) && self.next == start && self.anywhere_question.is_none();
            unsafe { SetFocus(self.results.hwnd()); }
            self.event(home_result_invoke(row)).ok()?;
            let generic_refused = self.next == start && self.anywhere_question.is_none()
                && probe.as_ref().is_none_or(smoke::LoopbackProbe::awaiting_first_request);
            let home_line = self.selected_direct_text_line()?;
            let home_notice = home_line.contains("预设提示词＋主页文字") && home_line.contains("127.0.0.1")
                && get(self.hint) == home_line && unsafe { IsWindowVisible(self.hint) != 0 };
            let home_fit = self.direct_text_line_is_visible(&home_line);
            let home_measure = self.direct_text_line_measure(&home_line);
            Self::record_smoke(format_args!("text preset Home notice: shown={home_notice} exact_fit={home_fit} client_and_text_px={home_measure:?}"));
            let result_list = self.results.hwnd();
            let keydown = key(self, result_list, VK_RETURN) && self.direct_preset_enter.is_some()
                && self.next == start && self.anywhere_question.is_none();
            self.dispatch_native_message(&MSG { hwnd: result_list, message: WM_KEYDOWN,
                wParam: usize::from(VK_RETURN), lParam: 1 << 30, ..wake });
            let repeat_refused = self.direct_preset_enter.is_some() && self.next == start;
            unsafe { SetFocus(self.search); }
            self.dispatch_native_message(&MSG { hwnd: self.search, message: WM_KEYUP,
                wParam: usize::from(VK_RETURN), ..wake });
            let moved_focus_refused = self.direct_preset_enter.is_none() && self.next == start
                && self.anywhere_question.is_none();
            unsafe { SetFocus(result_list); }
            let bounds = self.results.visible_bounds(row)?;
            let y = bounds.top + (bounds.bottom - bounds.top) / 2;
            let pointer = |x: i32, y: i32, event| MSG {
                hwnd: result_list, message: event,
                lParam: (x as u16 as usize | ((y as u16 as usize) << 16)) as isize,
                ..unsafe { std::mem::zeroed() }
            };
            let down = [bounds.left + 8, bounds.left + (bounds.right - bounds.left) / 2]
                .into_iter().map(|x| pointer(x, y, WM_LBUTTONDBLCLK))
                .find(|msg| self.home_text_preset_at_pointer(msg).is_some())?;
            self.dispatch_native_message(&down);
            let down_refused = self.home_text_preset_press.is_some()
                && self.next == start && self.anywhere_question.is_none();
            self.dispatch_native_message(&pointer(-1, -1, WM_LBUTTONUP));
            let wrong_release = self.home_text_preset_press.is_none() && self.next == start
                && self.anywhere_question.is_none();

            let mut direct = None;
            let mut direct_frame = None;
            let mut fallback = None;
            if hosted && exact_match && generic_refused && search_only && down_refused && wrong_release
                && keydown && repeat_refused && moved_focus_refused
            {
                let (_, Action::Registered(hit)) = self.items.get(row)? else { return Some(false); };
                let (_, expected) = Self::direct_text_notice(hit, &provider).ok()?;
                let mut geometry = RECT::default();
                if unsafe { GetWindowRect(self.hint, &mut geometry) } == 0 { return Some(false); }
                let mut origin = POINT { x: geometry.left, y: geometry.top };
                if unsafe { ScreenToClient(self.h, &mut origin) } == 0 { return Some(false); }
                let height = geometry.bottom - geometry.top;
                let width = geometry.right - geometry.left;
                let observe = |app: &mut Self, answer| -> bool {
                    // Resize only our native label, not the list or the
                    // pointer witness; exercise the actual fit-fallback gate.
                    unsafe { SetFocus(result_list); }
                    if unsafe { GetFocus() != result_list
                        || MoveWindow(app.hint, origin.x, origin.y, 32, height, 1) == 0 }
                    { return false; }
                    if app.direct_text_line_is_visible(&home_line) {
                        unsafe { MoveWindow(app.hint, origin.x, origin.y, width, height, 1); }
                        return false;
                    }
                    TEXT_PRESET_CONFIRM_SMOKE.set(Some(TextPresetConfirmSmoke {
                        expected: expected.clone(), answer, sent_exact_answer: false,
                        until: std::time::Instant::now() + std::time::Duration::from_millis(850),
                    }));
                    let owner = app.h;
                    let armed = unsafe { SetTimer(owner, TEXT_PRESET_SMOKE_TIMER, 20, Some(observe_text_preset_confirm)) } != 0;
                    if armed {
                        app.dispatch_native_message(&down);
                        app.dispatch_native_message(&MSG { message: WM_LBUTTONUP, ..down });
                        unsafe { KillTimer(owner, TEXT_PRESET_SMOKE_TIMER); }
                    }
                    unsafe { MoveWindow(app.hint, origin.x, origin.y, width, height, 1); }
                    TEXT_PRESET_CONFIRM_SMOKE.take().is_some_and(|state| state.sent_exact_answer)
                };
                let canceled = observe(self, IDCANCEL) && self.next == start && self.anywhere_question.is_none()
                    && probe.as_ref().is_some_and(smoke::LoopbackProbe::awaiting_first_request);
                let approved = canceled && observe(self, IDOK);
                fallback = Some(canceled && approved);
                Self::record_smoke(format_args!("text preset owned confirmation: canceled_no_send={canceled} exact_ok={approved}"));
                let invoked = approved && self.next == start + 1;
                let result = invoked && self.pump_paste_test(3500, |app| app.busy.is_none())
                    && self.next == start + 1 && self.anywhere_question.as_ref().is_some_and(|w| w.foreground()
                        && w.document().is_some_and(|doc| doc.exportable_answer() == Some(smoke::FIRST)));
                direct = Some(result);
                if let Some(window) = &self.anywhere_question {
                    direct_frame = Some(window.hwnd());
                    let editor = window.editor();
                    key(self, editor, VK_ESCAPE);
                }
            }
            self.reveal_launcher();
            let next = self.next;
            self.capture_done(Ok(PANEL_BODY.into()));
            self.dispatch_native_message(&wake);
            let panel_direct = self.items.iter().position(|(_, action)| matches!(action, Action::Registered(hit)
                if matches!(&hit.run, Run::TextPreset(preset) if preset.keyword == "qd-direct")))?;
            self.select_row(panel_direct);
            let panel_notice = self.selected_direct_text_line().is_some_and(|line|
                line.contains("预设提示词＋所选文字") && line.contains("127.0.0.1")
                    && get(self.hint) == line && unsafe { IsWindowVisible(self.hint) != 0 });
            let row = self.items.iter().position(|(_, action)| matches!(action, Action::Registered(hit)
                if matches!(&hit.run, Run::TextPreset(preset) if preset == &saved_compose)))?;
            self.select_row(row);
            let invoked = key(self, self.active_results(), VK_RETURN);
            let (frame, edit, button) = self.anywhere_question.as_ref().map(|w|
                (w.hwnd(), w.editor(), w.action_control(QuestionAction::Send)))?;
            let draft = invoked && self.next == next && self.busy.is_none() && self.anywhere_question.as_ref().is_some_and(|w|
                w.foreground() && direct_frame.is_none_or(|previous| previous == frame)
                    && w.document().is_some_and(|doc| doc.text_preset().is_some_and(|(from, _)| from == PresetTextSource::SuperPanel)
                        && doc.context() == PANEL_BODY && doc.pending().is_none() && doc.answer().is_empty()));
            let mut sent = None;
            let mut copied_return = None;
            if let Some(probe) = probe {
                let received = draft && direct == Some(true) && {
                    set(edit, EXTRA);
                    key(self, button, VK_RETURN) && self.pump_paste_test(3500, |app| app.busy.is_none())
                        && self.next == start + 2 && self.anywhere_question.as_ref().is_some_and(|w|
                            w.document().is_some_and(|doc| doc.exportable_answer() == Some(smoke::SECOND)))
                };
                let server = probe.finish(received);
                sent = Some(received && server.state == "served");
                Self::record_smoke(format_args!("text preset wire: received={received} server={}/{}", server.stage, server.state));
                if sent == Some(true) {
                    let copy = self.anywhere_question.as_ref()?.action_control(QuestionAction::CopyReply);
                    let before = host_clipboard::launcher_clipboard_sequence();
                    let copied = unsafe { IsWindowVisible(copy) != 0 && IsWindowEnabled(copy) != 0 }
                        && key(self, copy, VK_RETURN);
                    let after = host_clipboard::launcher_clipboard_sequence();
                    let exact = copied && after != before && unsafe { GetClipboardOwner() == frame }
                        && host_clipboard::read_question_clipboard_text(after).as_deref() == Some(smoke::SECOND);
                    let returned = key(self, edit, VK_ESCAPE) && unsafe { IsWindowVisible(frame) == 0 }
                        && self.anywhere_question.as_ref().is_some_and(|w| w.document().is_none())
                        && self.next == start + 2 && self.busy.is_none();
                    copied_return = Some(exact && returned);
                    Self::record_smoke(format_args!("text preset Compose reply: exact_copy={exact} returned_no_resend={returned}"));
                }
            }
            // Keep the clipboard owner and WIC work outside the text
            // loopback's existing response window.
            let pasted_image = !hosted || {
                self.retire_detached_question();
                self.switch(View::Home);
                self.reveal();
                self.dispatch_native_message(&wake);
                self.exercise_pasted_home_image() && self.exercise_home_offline_image()
                    && self.exercise_owned_home_pasted_compose(&profile.0)
            };
            let file_confirm = if hosted { self.exercise_owned_direct_file_confirmation(&profile.0, None, false) } else { None };
            let png_confirm = if hosted && core::EXPLORER_DIRECT_PNG_PREVIEW_READY && file_confirm == Some(true) {
                self.exercise_owned_direct_file_confirmation(&profile.0, Some(VisionSource::SuperPanelPngDirect), false)
            } else { None };
            let jpeg_enabled = hosted && core::EXPLORER_DIRECT_JPEG_PREVIEW_READY && file_confirm == Some(true)
                && (!core::EXPLORER_DIRECT_PNG_PREVIEW_READY || png_confirm == Some(true));
            let jpeg_confirm = if jpeg_enabled {
                self.exercise_owned_direct_file_confirmation(&profile.0, Some(VisionSource::SuperPanelJpegDirect), false)
            } else { None };
            let large_jpeg_confirm = if jpeg_enabled && core::EXPLORER_LARGE_JPEG_PREVIEW_READY && jpeg_confirm == Some(true) {
                self.exercise_owned_direct_file_confirmation(&profile.0, Some(VisionSource::SuperPanelJpegDirect), true)
            } else { None };
            let vision_mru = !hosted || self.exercise_home_vision_use_completion(&profile.0);
            let isolated = self.conv.draft == "应保留的旧草稿" && self.conv.last.is_empty() && self.recent.list().count() == original_recent;
            Self::record_smoke(format_args!(
                "text preset dispatch: exact_match={exact_match} search_only={search_only} generic_refused={generic_refused} home_notice={home_notice} panel_notice={panel_notice} keydown={keydown} repeat_refused={repeat_refused} moved_focus_refused={moved_focus_refused} down_refused={down_refused} wrong_release={wrong_release} fallback={fallback:?} direct={direct:?} compose_no_send={draft} composed_send={sent:?} separate_from_chat={isolated} file_confirm={file_confirm:?} png_confirm={png_confirm:?} jpeg_confirm={jpeg_confirm:?} scaled_jpeg_confirm={large_jpeg_confirm:?}"
            ));
            let repaired = !hosted || {
                let result = self.exercise_preset_repair(&saved_config, &profile.0);
                Self::record_smoke(format_args!("Anywhere stale preset repair: {result:?}"));
                result.is_ok()
            };
            Some(repaired && home_image_carry && pasted_image && exact_match && search_only && generic_refused && home_notice && panel_notice && keydown && repeat_refused
                && moved_focus_refused && down_refused && wrong_release && draft && isolated && vision_mru
                && (!hosted || (fallback == Some(true) && direct == Some(true) && sent == Some(true) && copied_return == Some(true) && file_confirm == Some(true)
                    && (!core::EXPLORER_DIRECT_PNG_PREVIEW_READY || png_confirm == Some(true))
                    && (!core::EXPLORER_DIRECT_JPEG_PREVIEW_READY || jpeg_confirm == Some(true))
                    && (!(core::EXPLORER_DIRECT_JPEG_PREVIEW_READY && core::EXPLORER_LARGE_JPEG_PREVIEW_READY)
                        || large_jpeg_confirm == Some(true)))))
        })() == Some(true);
        self.retire_detached_question();
        self.anywhere_question = original_window;
        self.settings = original_settings;
        self.registry = original_registry;
        self.config = original_config;
        self.config_revision = original_revision;
        self.conv = original_conv;
        self.switch(View::Home);
        self.reveal();
        result
    }
}


#[cfg(test)]
mod image_consent_tests {
    use super::*;

    #[test]
    fn typed_vision_credit_is_exact_to_live_candidate_catalog_and_disk_revision() {
        use crate::plugins::HomeVisionScope;
        let id = format!("{:032x}", 1);
        let saved = App::home_vision_use_fixture(id.clone()).unwrap();
        let raw = serde_json::to_string(&saved).unwrap();
        let mut live = ConfigRevision::File(raw.clone()).settings().unwrap();
        let root = Path::new("never-index-home-vision-use-fixture");
        let registry = Registry::load(&live, root, root);
        let (_, action) = registry.query_home_vision(&live, HomeVisionScope::QuestionAndImage, "", consent_identity)
            .pop().expect("eligible typed Direct action");
        let disk = ConfigRevision::File(raw.clone());
        let receipt = HomeVisionUse { action, catalog_revision: 7, disk };
        let on_disk = ConfigRevision::File(raw.clone());
        assert_eq!(receipt.key_at(7, &on_disk, &live), Some((launcher_history::HOME_VISION_HISTORY, id.as_str())));
        assert!(receipt.key_at(8, &on_disk, &live).is_none()); // observed refresh/regrant
        assert!(receipt.key_at(7, &ConfigRevision::Missing, &live).is_none());
        assert!(receipt.key_at(7, &ConfigRevision::File(format!("{raw} ")), &live).is_none());

        let mut renamed = live.clone();
        renamed.presets[0].name.push('!');
        assert!(receipt.key_at(7, &on_disk, &renamed).is_none());
        let mut regranted = live.clone();
        regranted.presets[0].text_dispatch.as_mut().unwrap().mode = core::TextDispatchMode::Compose;
        assert!(receipt.key_at(7, &on_disk, &regranted).is_none());
        let duplicate = live.presets[0].clone();
        live.presets.push(duplicate);
        assert!(receipt.key_at(7, &on_disk, &live).is_none());
    }

    #[test]
    fn vision_consent_shows_complete_origin_model_and_alias_or_refuses() {
        let mut profile = Settings::default();
        let mut provider = profile.providers.remove(0);
        let preset = profile.presets.remove(0);
        provider.url = "http://[::1]:4567/private/synthetic?secret=not-disclosed".into();
        provider.id = "自建连接".into();
        provider.model = "vision/model-精确".into();
        let notice = vision_send_notice(&provider, &preset, "完整问题", (12, 14), VisionSource::SuperPanelPng, None).unwrap();
        assert!(notice.contains("模型：vision/model-精确\n连接：自建连接\n目标主机：http://[::1]:4567\n"));
        assert!(notice.contains("1 张 PNG（12×14）") && notice.contains("不会另附文件名或路径。"));
        assert!(!notice.contains("synthetic") && !notice.contains("secret") && !notice.contains("not-disclosed"));

        for invalid in ["safe\n不同的目标", "model\u{202e}", "model\u{e0001}", "model ", "model&hidden"] {
            provider.model = invalid.into();
            assert!(vision_send_notice(&provider, &preset, "正文", (1, 1), VisionSource::Home, None).is_err());
        }
        provider.model = "m".repeat(97);
        assert!(vision_send_notice(&provider, &preset, "正文", (1, 1), VisionSource::Home, None).is_err());
        provider.model = "model".into();
        provider.id = "a".repeat(49);
        assert!(vision_send_notice(&provider, &preset, "正文", (1, 1), VisionSource::Home, None).is_err());
        provider.id = "local".into();
        provider.url = format!("https://{}.{}.example/ignored", "a".repeat(50), "b".repeat(50));
        assert!(vision_send_notice(&provider, &preset, "正文", (1, 1), VisionSource::Home, None).is_err());
    }
}
