use super::*;
use crate::{
    core::HostProvider,
    credentials::{self, Changes, Namespace},
    launcher_theme::{InterfaceFont, ThemeChoice},
    local_launch::{LocalLaunchEntries, LocalLaunchEntry},
    search::ShuangpinScheme,
    web_ui::{self, Endpoint, Request},
};
use serde::{Deserialize, Serialize};
use std::sync::mpsc;
use tauri::WebviewWindow;

#[derive(Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct General {
    launcher_hotkey: String,
    selection_hotkey: String,
    mouse_side_button: String,
    mouse_hold_ms: u32,
    clipboard_fallback: bool,
    auto_translate: bool,
    engine: PickTranslationEngine,
    provider: String,
    target_language: String,
    region: String,
    allow_remote: bool,
}

impl General {
    fn read(settings: &Settings) -> Self {
        let engine = settings.pick_translation_engine();
        Self {
            launcher_hotkey: settings.launcher_hotkey.clone(),
            selection_hotkey: settings.selection_hotkey.clone(),
            mouse_side_button: settings.mouse_side_button.to_ascii_lowercase(),
            mouse_hold_ms: settings.mouse_hold_ms,
            clipboard_fallback: settings.clipboard_fallback,
            auto_translate: settings.auto_translate,
            engine,
            provider: settings.translation_provider_id().to_owned(),
            target_language: settings.target_language.clone(),
            region: settings.azure_translator_region.clone(),
            allow_remote: match engine {
                PickTranslationEngine::OnlineMachine => settings.azure_auto_translation_allowed(),
                PickTranslationEngine::Ai => settings.bound_remote_translation_is_approved(),
                PickTranslationEngine::OfflineMachine => false,
            },
        }
    }

    fn stage(self, current: &Settings, scope: &Path, key: KeyChange) -> Res<settings_ui::SettingsDraft> {
        let mut settings = current.clone();
        settings.launcher_hotkey = self.launcher_hotkey.trim().into();
        settings.selection_hotkey = self.selection_hotkey.trim().into();
        Hotkeys::desired(&settings)?;
        if !matches!(self.mouse_side_button.as_str(), "back" | "forward" | "off") {
            return Err("请选择后退侧键、前进侧键或关闭。".into());
        }
        if !(230..=1600).contains(&self.mouse_hold_ms) {
            return Err("长按时间必须在 230–1600 毫秒之间。".into());
        }
        let language = self.target_language.trim();
        if language.is_empty() || language.len() > 64 || language.chars().any(char::is_control) {
            return Err("请输入有效的翻译目标语言，例如 zh-CN。".into());
        }
        let region = online_translation::region(&self.region)?;
        let machine_target = online_translation::credential_target(scope)?;
        let mut changes = Changes::default();
        let removes_key = key.remove;
        let have_key = key.stage(&mut changes, machine_target)?;
        let approve_machine = self.allow_remote && self.engine == PickTranslationEngine::OnlineMachine && !removes_key;
        if approve_machine && !have_key {
            return Err("启用在线机翻前，请先填写微软 Translator 的 API 密钥。".into());
        }
        if self.engine == PickTranslationEngine::Ai && self.provider != current.translation_provider_id() {
            let choices: Vec<_> = current.translation_providers().cloned().collect();
            let selected = settings_ui::eligible_translation_provider(&choices, &self.provider)
                .ok_or("翻译连接已改变或不可用。请重新选择。")?;
            settings.select_translation_provider(selected.id.clone());
        }
        if self.engine == PickTranslationEngine::Ai && self.auto_translate && settings.translation_provider_id().is_empty() {
            return Err("请为 AI 翻译选择一个连接。".into());
        }
        settings.set_remote_auto_translation(self.allow_remote && self.engine == PickTranslationEngine::Ai)?;
        settings.approved_azure_auto_translation_region = approve_machine.then(|| region.clone());
        settings.azure_translator_region = region;
        settings.pick_translation_engine = if self.engine == current.pick_translation_engine() {
            current.pick_translation_engine
        } else { Some(self.engine) };
        settings.target_language = language.to_owned();
        settings.mouse_side_button = if self.mouse_side_button.eq_ignore_ascii_case(&current.mouse_side_button) {
            current.mouse_side_button.clone()
        } else { self.mouse_side_button };
        settings.mouse_hold_ms = self.mouse_hold_ms;
        settings.clipboard_fallback = self.clipboard_fallback;
        settings.auto_translate = self.auto_translate;
        Ok(settings_ui::SettingsDraft { settings, credentials: changes })
    }
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct KeyChange {
    value: String,
    remove: bool,
}

impl KeyChange {
    fn stage(self, changes: &mut Changes, target: String) -> Res<bool> {
        let key = self.value.trim();
        if self.remove && !key.is_empty() { return Err("请选择填写新密钥或移除已保存密钥。".into()); }
        if self.remove {
            changes.remove(target);
            return Ok(false);
        }
        if key.is_empty() { return Ok(credentials::exists(&target)); }
        credentials::validate(key)?;
        changes.set(target, key.into());
        Ok(true)
    }
}

#[derive(Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct Connection {
    id: String,
    url: String,
    model: String,
    token_env: String,
    enabled: bool,
}

impl Connection {
    fn provider(self) -> Provider {
        let token_env = self.token_env.trim();
        Provider {
            id: self.id.trim().into(), url: self.url.trim().into(), model: self.model.trim().into(),
            token_env: (!token_env.is_empty()).then(|| token_env.to_owned()),
        }
    }
}

#[derive(Clone, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
struct ProviderRow {
    connection: Connection,
    has_key: bool,
}

#[derive(Clone, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
struct PluginRow {
    id: String,
    name: String,
    version: String,
    description: String,
    enabled: bool,
    external: bool,
    problem: Option<String>,
    home: bool,
    pick: bool,
}

#[derive(Clone, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
struct ModelReply {
    request: u64,
    values: Vec<String>,
    message: String,
}

#[derive(Clone, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct SettingsSnapshot {
    version: u64,
    revision: u64,
    catalog_revision: u64,
    visible: bool,
    theme: ThemeChoice,
    font_family: String,
    font_size: i32,
    layout: ResultLayout,
    panel_grid: bool,
    double_pinyin: ShuangpinScheme,
    general: General,
    machine_key: bool,
    offline_available: bool,
    legacy_provider: bool,
    translation_providers: Vec<(String, String, bool, String)>,
    providers: Vec<ProviderRow>,
    local: Vec<(String, String)>,
    plugins: Vec<PluginRow>,
    plugin_issues: Vec<String>,
    editing_visibility: bool,
    importing: bool,
    side_testing: bool,
    status: String,
    notice: String,
    build: String,
    picked_path: Option<String>,
    model_reply: Option<ModelReply>,
}

#[derive(Deserialize)]
#[serde(tag = "type", rename_all = "camelCase", rename_all_fields = "camelCase")]
pub(crate) enum SettingsInput {
    Snapshot,
    Interaction { dirty: bool, recording: bool },
    Back,
    Theme { revision: u64, value: ThemeChoice },
    Font { revision: u64, family: String, size: i32 },
    Layout { revision: u64, value: ResultLayout },
    PanelGrid { revision: u64, value: bool },
    DoublePinyin { revision: u64, value: ShuangpinScheme },
    SaveGeneral { revision: u64, draft: General, key: KeyChange },
    SaveLocal { revision: u64, previous: Option<String>, name: String, path: String },
    AddLocalBatch { revision: u64, paths: Vec<String> },
    RemoveLocal { revision: u64, path: String },
    Browse { revision: u64, folder: bool },
    FindLocal { revision: u64, path: String },
    SaveProvider { revision: u64, previous: Option<String>, draft: Connection, key: KeyChange },
    RemoveProvider { revision: u64, id: String },
    Models { revision: u64, request: u64, previous: Option<String>, draft: Connection, key: KeyChange },
    CancelModels,
    Reload,
    SideTest,
    RefreshPlugins,
    ImportPlugin { catalog_revision: u64 },
    SetPluginEnabled { catalog_revision: u64, id: String, enabled: bool },
    SetPluginVisibility { catalog_revision: u64, id: String, home: bool, visible: bool },
    PluginDetails { catalog_revision: u64, id: String },
    OpenQuick { catalog_revision: u64 },
    PluginFolder,
    OpenConfig,
}

struct ModelRead {
    stop: Arc<AtomicBool>,
    answer: mpsc::Receiver<ModelReply>,
    revision: u64,
}

impl Drop for ModelRead {
    fn drop(&mut self) { self.stop.store(true, Ordering::Release); }
}

pub(super) struct WebSettings {
    window: WebviewWindow,
    pub(super) hwnd: usize,
    requests: mpsc::Receiver<Request<SettingsInput, SettingsSnapshot>>,
    visible: bool,
    dirty: bool,
    recording: bool,
    revision: u64,
    baseline: Option<ConfigRevision>,
    published: Option<SettingsSnapshot>,
    picked_path: Option<String>,
    model_read: Option<ModelRead>,
    model_reply: Option<ModelReply>,
}

impl App {
    pub(super) fn attach_web_settings(&mut self, window: WebviewWindow, hwnd: usize) {
        let (queue, requests) = mpsc::sync_channel(16);
        web_ui::connect_settings(&window, Endpoint { host: self.h as usize, queue });
        self.web_settings = Some(WebSettings {
            window, hwnd, requests, visible: false, dirty: false, recording: false, revision: 1,
            baseline: self.config_revision.clone(), published: None, picked_path: None,
            model_read: None, model_reply: None,
        });
    }

    pub(super) fn reveal_web_settings(&mut self) -> bool {
        if self.view != View::Settings || self.builtin_settings_area().is_some() { return false; }
        let Some(web) = &mut self.web_settings else { return false; };
        if !web.visible && web.window.show().is_err() {
            self.status("无法打开设置窗口。");
            return true;
        }
        web.visible = true;
        let _ = web.window.set_focus();
        show(self.h, false);
        self.publish_web_settings();
        true
    }

    pub(super) fn hide_web_settings(&mut self) {
        if let Some(web) = self.web_settings.as_mut().filter(|web| web.visible) {
            web.visible = false;
            web.recording = false;
            web.model_read = None;
            web.model_reply = None;
            let _ = web.window.hide();
        }
    }

    pub(super) fn web_settings_has_draft(&self) -> bool {
        self.web_settings.as_ref().is_some_and(|web| web.dirty)
    }

    pub(super) fn web_settings_foreground(&self) -> bool {
        self.view == View::Settings && self.web_settings.as_ref().is_some_and(|web|
            web.visible && unsafe { GetForegroundWindow() } as usize == web.hwnd)
    }

    pub(super) fn web_settings_recording(&self) -> bool {
        self.web_settings_foreground() && self.web_settings.as_ref().is_some_and(|web| web.recording)
    }

    pub(super) fn receive_web_settings_hotkey(&self, slot: usize) {
        if let Some(web) = &self.web_settings {
            let chord = if slot == 0 { &self.settings.launcher_hotkey } else { &self.settings.selection_hotkey };
            web_ui::publish_settings_hotkey(&web.window, chord);
        }
    }

    fn settings_back(&mut self) {
        self.switch(View::Home);
        self.reveal();
    }

    fn settings_snapshot(&self) -> Option<SettingsSnapshot> {
        let web = self.web_settings.as_ref()?;
        let settings = &self.settings;
        let scope = self.config.parent().unwrap_or(&self.exe);
        let cached = web.published.as_ref().filter(|state| state.revision == web.revision && state.visible);
        let providers = || settings.host_providers.iter().flatten().map(|entry| {
            let provider = &entry.provider;
            ProviderRow {
                connection: Connection { id: provider.id.clone(), url: provider.url.clone(), model: provider.model.clone(),
                    token_env: provider.token_env.clone().unwrap_or_default(), enabled: entry.enabled },
                has_key: credentials::target_in(scope, provider, Namespace::Host).is_ok_and(|target| credentials::exists(&target)),
            }
        }).collect();
        let plugins = || self.registry.packages.iter().map(|package| PluginRow {
            id: package.id.clone(), name: package.name.clone(), version: package.version.clone(),
            description: package.description.clone(), enabled: package.enabled, external: package.root.is_some(),
            problem: package.problem.clone(),
            home: self.registry.plugin_visible(&package.id, Surface::Launcher),
            pick: self.registry.plugin_visible(&package.id, Surface::Selection),
        }).collect();
        Some(SettingsSnapshot {
            version: web.published.as_ref().map_or(0, |state| state.version),
            revision: web.revision, catalog_revision: self.catalog_revision, visible: web.visible,
            theme: settings.ui_theme, font_family: settings.interface_font.family().into(), font_size: settings.interface_font.size(),
            layout: settings.result_layout, panel_grid: settings.panel_grid, double_pinyin: settings.double_pinyin,
            general: General::read(settings), providers: cached.map_or_else(providers, |state| state.providers.clone()),
            machine_key: cached.map_or_else(|| online_translation::credential_target(scope).is_ok_and(|target|
                credentials::exists(&target)), |state| state.machine_key),
            offline_available: cached.map_or_else(|| offline_translation::Pack::installed(&self.exe).is_some(),
                |state| state.offline_available),
            legacy_provider: settings.uses_legacy_translation(),
            translation_providers: settings.translation_providers().filter(|p| p.endpoint().is_ok())
                .map(|p| (p.id.clone(), p.model.clone(), p.is_local(), p.endpoint().ok().and_then(|url|
                    url.host_str().map(str::to_owned)).unwrap_or_default())).collect(),
            local: settings.local_launch.as_slice().iter().map(|entry| (entry.label().into(), entry.path().to_string_lossy().into_owned())).collect(),
            plugins: cached.filter(|state| state.catalog_revision == self.catalog_revision)
                .map_or_else(plugins, |state| state.plugins.clone()),
            plugin_issues: self.registry.errors.iter().take(64).cloned().collect(),
            editing_visibility: self.registry.can_edit_visibility(), importing: self.plugin_import_job.is_some(),
            side_testing: self.side_test_until.is_some(),
            status: if self.view == View::Settings { get(self.status) } else { String::new() },
            notice: [self.hotkey_registration_issue(), self.mouse_registration_issue, self.side_test_notice].into_iter().flatten()
                .collect::<Vec<_>>().join(" "),
            build: crate::build_info::label(), picked_path: web.picked_path.clone(),
            model_reply: web.model_reply.clone(),
        })
    }

    fn publish_web_settings(&mut self) {
        let Some(web) = &mut self.web_settings else { return; };
        if !web.visible && web.published.as_ref().is_none_or(|state| !state.visible) { return; }
        if web.baseline != self.config_revision {
            web.baseline.clone_from(&self.config_revision);
            web.revision = web.revision.wrapping_add(1);
            web.model_read = None;
            web.model_reply = None;
        }
        let Some(mut state) = self.settings_snapshot() else { return; };
        let Some(web) = &mut self.web_settings else { return; };
        if web.published.as_ref() != Some(&state) {
            state.version += 1;
            web_ui::publish_settings(&web.window, &state);
            web.published = Some(state);
        }
    }

    fn settings_revision(&self, expected: u64) -> Res<()> {
        if self.web_settings.as_ref().is_none_or(|web| web.revision != expected || web.baseline != self.config_revision) {
            return Err("设置已改变。草稿已保留，请核对后重试。".into());
        }
        self.ensure_config_revision()
    }

    fn settings_catalog_revision(&self, expected: u64) -> Res<()> {
        if self.catalog_revision == expected { Ok(()) } else { Err("插件清单已刷新，请重新选择。".into()) }
    }

    fn save_web_host(&mut self, draft: settings_ui::SettingsDraft) -> Res<()> {
        let (settings, reindex, choose_translation) = self.commit_host_settings(draft, true)?;
        self.settings = settings;
        if let Some(web) = &mut self.web_settings {
            web.baseline.clone_from(&self.config_revision);
            web.revision = web.revision.wrapping_add(1);
            web.model_read = None;
            web.model_reply = None;
        }
        self.refresh_configuration(false, reindex);
        self.status(if choose_translation {
            "已保存。请重新选择翻译连接。"
        } else { self.mouse_registration_issue.unwrap_or("已保存。") });
        Ok(())
    }

    fn save_web_appearance(&mut self, revision: u64, change: AppearanceChange) -> Res<()> {
        self.settings_revision(revision)?;
        self.apply_appearance(&change)?;
        match change {
            AppearanceChange::Theme(_) => self.refresh_theme(),
            AppearanceChange::Font(_) => self.layout(),
            _ => {}
        }
        self.status("外观已生效。");
        Ok(())
    }

    fn save_web_local(&mut self, previous: Option<&str>, entry: Option<LocalLaunchEntry>) -> Res<()> {
        let mut settings = self.settings.clone();
        let mut entries = settings.local_launch.as_slice().to_vec();
        if let Some(path) = previous {
            let row = entries.iter().position(|entry| entry.path() == Path::new(path))
                .ok_or("启动入口已改变，请重新选择。")?;
            if let Some(entry) = entry { entries[row] = entry; } else { entries.remove(row); }
        } else if let Some(entry) = entry { entries.push(entry); }
        settings.local_launch = LocalLaunchEntries::new(entries).map_err(|error| error.to_string())?;
        self.save_web_host(settings_ui::SettingsDraft { settings, credentials: Changes::default() })
    }

    fn stage_web_provider(&self, previous: Option<&str>, connection: Option<(Connection, KeyChange)>) -> Res<settings_ui::SettingsDraft> {
        let mut settings = self.settings.clone();
        let old_binding = settings.translation_provider_id().to_owned();
        let legacy = settings.uses_legacy_translation();
        let mut changes = Changes::default();
        let providers = settings.host_providers.get_or_insert_default();
        let row = previous.map(|id| providers.iter().position(|entry| entry.provider.id == id)
            .ok_or("连接已改变，请重新选择。")).transpose()?;
        let previous_entry = row.map(|row| providers[row].clone());
        let next_entry = if let Some((connection, key)) = connection {
            let enabled = connection.enabled;
            let provider = connection.provider();
            let entry = HostProvider { provider, enabled };
            entry.validate()?;
            if providers.iter().enumerate().any(|(index, existing)| Some(index) != row
                && existing.provider.id.eq_ignore_ascii_case(&entry.provider.id))
            { return Err("连接 ID 已被使用，请换一个。".into()); }
            let scope = self.config.parent().ok_or("找不到配置目录。")?;
            if key.remove || !key.value.trim().is_empty() {
                let target = credentials::target_in(scope, &entry.provider, Namespace::Host)?;
                key.stage(&mut changes, target)?;
            }
            Some(entry)
        } else { None };
        match (row, &next_entry) {
            (Some(row), Some(entry)) => providers[row] = entry.clone(),
            (Some(row), None) => { providers.remove(row); }
            (None, Some(entry)) => providers.push(entry.clone()),
            (None, None) => return Err("请先选择连接。".into()),
        }
        if legacy || previous_entry.as_ref().is_some_and(|old| old.provider.id.eq_ignore_ascii_case(&old_binding)
            && previous_entry != next_entry)
        {
            settings.pick_translation_engine = Some(self.settings.pick_translation_engine());
            settings.host_translation_provider.clear();
            settings.translation_provider.clear();
            settings.set_remote_auto_translation(false)?;
        }
        let scope = self.config.parent().ok_or("找不到配置目录。")?;
        changes.reconcile(&settings_ui::host_credential_targets(scope, &self.settings),
            &settings_ui::host_credential_targets(scope, &settings));
        Ok(settings_ui::SettingsDraft { settings, credentials: changes })
    }

    fn start_web_models(&mut self, revision: u64, request: u64, previous: Option<&str>, draft: Connection, key: KeyChange) -> Res<()> {
        self.settings_revision(revision)?;
        let provider = draft.provider();
        if provider.id.is_empty() || self.settings.host_providers.iter().flatten().any(|row|
            row.provider.id.eq_ignore_ascii_case(&provider.id) && previous != Some(row.provider.id.as_str()))
        { return Err("请填写唯一的连接 ID。".into()); }
        let (endpoint, models_url) = core::catalog_urls(&provider)?;
        let scope = self.config.parent().ok_or("找不到配置目录。")?;
        let target = credentials::target_for_endpoint_in(scope, &provider.id, &endpoint, Namespace::Host)?;
        let password = key.value.trim();
        if key.remove && !password.is_empty() { return Err("请选择填写新密钥或移除已保存密钥。".into()); }
        let token = if !password.is_empty() {
            credentials::validate(password)?;
            Some(password.to_owned())
        } else if !key.remove && self.settings.host_providers.iter().flatten()
            .any(|entry| previous == Some(entry.provider.id.as_str())
                && credentials::target_in(scope, &entry.provider, Namespace::Host).as_deref() == Ok(target.as_str()))
        { credentials::read(&target)? } else { None };
        if token.is_none() && provider.token_env.is_some() {
            return Err("使用密钥环境变量时请手动填写模型名。".into());
        }
        let web = self.web_settings.as_mut().ok_or("设置暂不可用。")?;
        let slot = settings_ui::CatalogSlot::acquire()?;
        let stop = Arc::new(AtomicBool::new(false));
        let cancel = stop.clone();
        let (send, answer) = mpsc::channel();
        let owner = self.h as usize;
        if thread::Builder::new().name("qingdock-settings-models".into()).spawn(move || {
            let result = network::fetch_model_catalog(&models_url, token.as_deref(), &cancel);
            drop(slot);
            let reply = match result {
                Ok(list) => ModelReply { request, values: list.models, message: if list.clipped {
                    "模型较多，已显示前一部分。".into()
                } else { String::new() } },
                Err(message) => ModelReply { request, values: Vec::new(), message },
            };
            if send.send(reply).is_ok() { unsafe { PostMessageW(owner as HWND, web_ui::WAKE, 0, 0); } }
        }).is_err() {
            return Err("无法开始读取模型列表。".into());
        }
        web.model_read = Some(ModelRead { stop, answer, revision });
        web.model_reply = None;
        Ok(())
    }

    fn handle_web_settings(&mut self, input: SettingsInput) -> Res<()> {
        match input {
            SettingsInput::Snapshot => return Ok(()),
            SettingsInput::Interaction { dirty, recording } => {
                if let Some(web) = &mut self.web_settings {
                    web.dirty = dirty;
                    web.recording = web.visible && recording;
                }
                return Ok(());
            }
            SettingsInput::CancelModels => {
                if let Some(web) = &mut self.web_settings { web.model_read = None; web.model_reply = None; }
                return Ok(());
            }
            _ => {}
        }
        if !self.web_settings_foreground() || self.quit { return Err("请回到设置窗口后重试。".into()); }
        let owner = self.web_settings.as_ref().ok_or("设置暂不可用。")?.hwnd as HWND;
        match input {
            SettingsInput::Back => self.settings_back(),
            SettingsInput::Theme { revision, value } => self.save_web_appearance(revision, AppearanceChange::Theme(value))?,
            SettingsInput::Layout { revision, value } => self.save_web_appearance(revision, AppearanceChange::Layout(value))?,
            SettingsInput::PanelGrid { revision, value } => self.save_web_appearance(revision, AppearanceChange::PanelGrid(value))?,
            SettingsInput::DoublePinyin { revision, value } => self.save_web_appearance(revision, AppearanceChange::DoublePinyin(value))?,
            SettingsInput::Font { revision, family, size } => {
                let family = family.trim();
                let font = InterfaceFont { family: family.into(), size };
                if font.family() != family || font.size() != size { return Err("请填写有效字体名称，并选择 13–17 px。".into()); }
                self.save_web_appearance(revision, AppearanceChange::Font(font))?;
            }
            SettingsInput::SaveGeneral { revision, draft, key } => {
                self.settings_revision(revision)?;
                let scope = self.config.parent().ok_or("找不到配置目录。")?;
                self.save_web_host(draft.stage(&self.settings, scope, key)?)?;
            }
            SettingsInput::SaveLocal { revision, previous, name, path } => {
                self.settings_revision(revision)?;
                let path = Path::new(settings_ui::unquote_windows_path(path.trim()));
                let entry = LocalLaunchEntry::from_editor(&name, path, settings_ui::local_plain_file)
                    .map_err(|error| error.to_string())?;
                self.save_web_local(previous.as_deref(), Some(entry))?;
            }
            SettingsInput::RemoveLocal { revision, path } => {
                self.settings_revision(revision)?;
                self.save_web_local(Some(&path), None)?;
            }
            SettingsInput::AddLocalBatch { revision, paths } => {
                self.settings_revision(revision)?;
                if paths.is_empty() || paths.len() > 32 {
                    return Err("每次最多拖入 32 个本地启动项。".into());
                }
                let paths: Vec<_> = paths.into_iter().map(PathBuf::from).collect();
                if !native::shortcut_files_on_local_drives(&paths) {
                    return Err("请选择本地磁盘上的文件或文件夹。".into());
                }
                let entries = paths.iter().map(|path|
                    LocalLaunchEntry::from_editor("", path, settings_ui::local_plain_file))
                    .collect::<Result<Vec<_>, _>>().map_err(|error| error.to_string())?;
                let mut settings = self.settings.clone();
                let (next, duplicates) = settings.local_launch.with_added(entries).map_err(|error| error.to_string())?;
                settings.local_launch = next;
                self.save_web_host(settings_ui::SettingsDraft { settings, credentials: Changes::default() })?;
                if duplicates > 0 { self.status(&format!("已保存。跳过 {duplicates} 个已有入口。")); }
            }
            SettingsInput::Browse { revision, folder } => {
                self.settings_revision(revision)?;
                let chosen = settings_ui::pick_local_launch_path(owner, folder)?;
                if let Some(path) = chosen {
                    if !self.web_settings_foreground() { return Err("设置窗口已离开前台。".into()); }
                    self.settings_revision(revision)?;
                    if !native::shortcut_files_on_local_drives(&[path.clone()]) {
                        return Err("请选择本地磁盘上的文件或文件夹。".into());
                    }
                    if let Some(web) = &mut self.web_settings {
                        web.picked_path = Some(path.to_str().ok_or("无法读取所选本地路径。")?.into());
                    }
                }
            }
            SettingsInput::FindLocal { revision, path } => {
                self.settings_revision(revision)?;
                let label = self.settings.local_launch.as_slice().iter().find(|entry| entry.path() == Path::new(&path))
                    .ok_or("启动入口已改变，请重新选择。")?.label().to_owned();
                self.settings_back();
                if self.launcher_object.kind() != InputKind::None { self.restore_launcher_draft(); }
                self.apply_web_query(label)?;
            }
            SettingsInput::SaveProvider { revision, previous, draft, key } => {
                self.settings_revision(revision)?;
                let edit = self.stage_web_provider(previous.as_deref(), Some((draft, key)))?;
                self.save_web_host(edit)?;
            }
            SettingsInput::RemoveProvider { revision, id } => {
                self.settings_revision(revision)?;
                let edit = self.stage_web_provider(Some(&id), None)?;
                self.save_web_host(edit)?;
            }
            SettingsInput::Models { revision, request, previous, draft, key } => {
                self.start_web_models(revision, request, previous.as_deref(), draft, key)?;
            }
            SettingsInput::Reload => {
                self.apply_disk_reload(|hotkeys, window, draft| hotkeys.replace(window, Hotkeys::desired(draft)?, || Ok(())))?;
                if let Some(web) = &mut self.web_settings { web.revision = web.revision.wrapping_add(1); }
                self.refresh_configuration(true, true);
                self.status("配置已重载。");
            }
            SettingsInput::SideTest => self.toggle_side_test()?,
            SettingsInput::RefreshPlugins => self.rescan_plugins(),
            SettingsInput::ImportPlugin { catalog_revision } => {
                self.settings_catalog_revision(catalog_revision)?;
                if self.plugin_import_job.is_some() { return Err(PLUGIN_IMPORT_BUSY.into()); }
                if let Some(source) = plugin_import::pick_plugin_folder(owner)? {
                    if !self.web_settings_foreground() { return Err("设置窗口已离开前台。".into()); }
                    self.settings_catalog_revision(catalog_revision)?;
                    self.start_plugin_import(source)?;
                }
            }
            SettingsInput::SetPluginEnabled { catalog_revision, id, enabled } => {
                self.settings_catalog_revision(catalog_revision)?;
                if self.registry.packages.iter().any(|p| p.id == id && p.enabled != enabled) {
                    self.toggle_plugin_from(&id, owner)?;
                }
            }
            SettingsInput::SetPluginVisibility { catalog_revision, id, home, visible } => {
                self.settings_catalog_revision(catalog_revision)?;
                let surface = if home { Surface::Launcher } else { Surface::Selection };
                if self.registry.plugin_visible(&id, surface) != visible {
                    let user = self.config.parent().ok_or("找不到配置目录。")?;
                    self.registry.toggle_visibility(user, &id, surface)?;
                    self.invalidate_plugin_detail_receipts();
                    self.invalidate_action_catalog();
                    self.status("插件入口偏好已保存。");
                }
            }
            SettingsInput::OpenQuick { catalog_revision } => {
                self.settings_catalog_revision(catalog_revision)?;
                self.open_quick_workbench()?;
            }
            SettingsInput::PluginDetails { catalog_revision, id } => {
                self.settings_catalog_revision(catalog_revision)?;
                if !self.registry.packages.iter().any(|package| package.id == id) { return Err("插件已改变。".into()); }
                self.plugins_return_to_settings = true;
                self.switch(View::Plugins);
                if let Some(row) = self.items.iter().position(|(_, item)| matches!(item, Action::PluginToggle(found) if found == &id)) {
                    self.select_row(row);
                    self.refresh_plugin_details();
                }
                self.reveal();
            }
            SettingsInput::PluginFolder => {
                let path = self.plugin_dir();
                std::fs::create_dir_all(&path).map_err(|error| error.to_string())?;
                native::open(path.as_os_str())?;
            }
            SettingsInput::OpenConfig => self.open_config()?,
            SettingsInput::Snapshot | SettingsInput::Interaction { .. } | SettingsInput::CancelModels => {}
        }
        Ok(())
    }

    pub(super) fn update_web_settings(&mut self, message: u32) {
        let Some(web) = &mut self.web_settings else { return; };
        if message == web_ui::SETTINGS_CLOSE && web.visible {
            self.hide_web_settings();
        }
        if let Some(web) = &mut self.web_settings {
            if let Some(reply) = web.model_read.as_ref().and_then(|read| (read.revision == web.revision)
                .then(|| read.answer.try_recv().ok()).flatten())
            {
                web.model_read = None;
                web.model_reply = Some(reply);
            }
        }
        if self.view == View::Settings && self.web_settings.as_ref().is_some_and(|web| web.visible) {
            if let Some(pending) = self.take_matching_pending_plugin_import() {
                match pending.outcome {
                    PendingPluginImportOutcome::Imported { name, folder_name, .. } => {
                        self.refresh_registry();
                        self.status(&format!("已导入插件「{name}」（{folder_name}）。默认已停用。"));
                    }
                    PendingPluginImportOutcome::Failed(error) => self.status(&error),
                }
            }
        }
        for _ in 0..16 {
            let Some(request) = self.web_settings.as_ref().and_then(|web| web.requests.try_recv().ok()) else { break; };
            if let Some(web) = &mut self.web_settings { web.picked_path = None; }
            let result = self.handle_web_settings(request.input);
            self.publish_web_settings();
            let _ = request.answer.try_send(result.map(|()| self.web_settings.as_ref().and_then(|web| web.published.clone())));
        }
        self.publish_web_settings();
    }
}
