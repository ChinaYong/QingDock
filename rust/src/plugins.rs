use crate::{
    core::{self, Preset, Res, Settings, Shortcut},
    host_input::{file_stems, HostInput, InputKind, ShellItemKind},
};
use regex::{Regex, RegexBuilder};
use serde::{Deserialize, Serialize};
use std::{
    collections::{BTreeMap, HashSet},
    io::Read,
    path::{Component, Path, PathBuf},
};

const MANIFEST_MAX: u64 = 128 * 1024;
const EXACT_KEYWORD_SCORE: i32 = 160;
pub const ANYWHERE: &str = "qingdock.anywhere";
pub const SHORTCUTS: &str = "qingdock.shortcuts";
const BUILTIN_ANYWHERE: &str = include_str!("../assets/builtin/anywhere.json");
const BUILTIN_SHORTCUTS: &str = include_str!("../assets/builtin/shortcuts.json");

#[derive(Clone, Copy, Debug, Deserialize, Serialize, Eq, PartialEq)]
pub enum Surface {
    Launcher,
    Selection,
}
#[derive(Clone, Debug, Deserialize)]
#[serde(rename_all = "PascalCase", deny_unknown_fields)]
struct Manifest {
    api_version: u32,
    id: String,
    name: String,
    version: String,
    #[serde(default)]
    description: String,
    #[serde(default)]
    actions: Vec<ActionDef>,
}
#[derive(Clone, Debug, Deserialize)]
#[serde(rename_all = "PascalCase", deny_unknown_fields)]
struct ActionDef {
    id: String,
    title: String,
    surfaces: Vec<Surface>,
    #[serde(rename = "Match")]
    matchers: Vec<RuleDef>,
    #[serde(default)]
    preview: Option<InlinePreview>,
    run: RunDef,
}
#[derive(Clone, Debug, Deserialize, Serialize, PartialEq, Eq)]
#[serde(rename_all = "PascalCase", deny_unknown_fields)]
pub struct RuleDef {
    kind: RuleKind,
    #[serde(default)]
    value: Option<String>,
    #[serde(default)]
    capture: Option<usize>,
    #[serde(default)]
    surfaces: Option<Vec<Surface>>,
}
#[derive(Clone, Copy, Debug, Deserialize, Serialize, PartialEq, Eq)]
enum RuleKind {
    Keyword,
    Regex,
    Url,
    AnyText,
    NoInput,
    Image,
    Files,
}

#[derive(Clone, Debug, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "PascalCase", deny_unknown_fields)]
pub struct InlinePreview {
    pub heading: String,
    pub lines: Vec<String>,
    #[serde(default)]
    query_rows: Vec<PreviewRow>,
}
#[derive(Clone, Debug, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "PascalCase", deny_unknown_fields)]
struct PreviewRow {
    key: String,
    line: String,
}
impl InlinePreview {
    fn validate(&self) -> Res<()> {
        let plain = |s: &str, cap| {
            !s.trim().is_empty() && s.chars().count() <= cap && !s.chars().any(char::is_control)
        };
        if !plain(&self.heading, 48)
            || self.lines.len() > 3
            || self.lines.iter().any(|s| !plain(s, 125))
            || self.query_rows.len() > 128
            || self
                .query_rows
                .iter()
                .any(|r| !plain(&r.key, 64) || !plain(&r.line, 125))
            || (self.lines.is_empty() && self.query_rows.is_empty())
        {
            return Err("插件预览需要标题，最多 3 行说明以及 128 条本地索引项。".into());
        }
        Ok(())
    }
    fn resolve(&self, input: &str) -> Option<Self> {
        let query = input
            .trim()
            .chars()
            .take(64)
            .collect::<String>()
            .to_lowercase();
        let rows: Vec<String> = if query.is_empty() {
            vec![]
        } else {
            self.query_rows
                .iter()
                .filter(|r| r.key.to_lowercase().starts_with(&query))
                .take(3)
                .map(|r| r.line.clone())
                .collect()
        };
        let lines = if rows.is_empty() {
            self.lines.clone()
        } else {
            rows
        };
        (!lines.is_empty()).then(|| Self {
            heading: self.heading.clone(),
            lines,
            query_rows: vec![],
        })
    }
}
#[derive(Clone, Debug, Deserialize)]
#[serde(tag = "Kind", rename_all_fields = "PascalCase", deny_unknown_fields)]
enum RunDef {
    Process {
        path: String,
        #[serde(default)]
        args: Vec<String>,
    },
    Window {
        path: String,
        #[serde(default)]
        args: Vec<String>,
    },
}
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ReopenOutput {
    Quick(u64),
    Translation(u64),
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Run {
    System,
    OpenSettings,
    OpenAnywhereSettings,
    OpenConversation,
    OpenQuickWorkbench,
    AskAboutSelection,
    AskAboutClipboard,
    // A Selection NoInput template; only the host may bind its retained receipt.
    ReopenProcessOutput {
        receipt: Option<ReopenOutput>,
    },
    ObjectDetails,
    RevealLocalFile,
    CopyObject(ObjectCopy),
    Translation,
    ConfigureTranslation,
    Preset(Preset),
    TextPreset(Preset),
    Shortcut(Shortcut),
    External {
        plugin: String,
        root: PathBuf,
        action: String,
        path: PathBuf,
        args: Vec<String>,
    },
    #[cfg_attr(not(windows), allow(dead_code))]
    ExternalWindow {
        plugin: String,
        root: PathBuf,
        path: PathBuf,
        args: Vec<String>,
    },
}
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ObjectCopy {
    FilePaths,
    FileNames,
    FileStems,
    ImageSize,
    SelectedText,
}

impl ObjectCopy {
    pub(crate) fn text(self, input: &HostInput, kinds: &[ShellItemKind]) -> Res<String> {
        match self {
            Self::SelectedText => input
                .as_text()
                .filter(|value| !value.trim().is_empty())
                .map(str::to_owned)
                .ok_or_else(|| "没有内容可复制。".into()),
            Self::ImageSize => input
                .as_image()
                .map(|img| format!("{} × {}", img.width(), img.height()))
                .ok_or_else(|| "当前不是图片。".into()),
            Self::FileStems => file_stems(input, kinds)
                .map(|lines| lines.collect::<Vec<_>>().join("\r\n"))
                .ok_or_else(|| "只支持类型已确认且都带扩展名的文件。".into()),
            Self::FilePaths | Self::FileNames => {
                let items = input.as_files().ok_or("当前不是文件选区。")?;
                let lines = items
                    .iter()
                    .map(|path| {
                        let item = if matches!(self, Self::FileNames) {
                            path.file_name().unwrap_or(path.as_os_str())
                        } else {
                            path.as_os_str()
                        };
                        let value = item.to_str().ok_or("路径含无法无损复制的字符。")?;
                        if value.contains(['\r', '\n']) {
                            return Err("路径含换行，无法安全复制为逐行清单。");
                        }
                        Ok(value)
                    })
                    .collect::<Result<Vec<_>, _>>()?;
                Ok(lines.join("\r\n"))
            }
        }
    }
}

#[derive(Clone)]
enum Rule {
    Keyword(String),
    Alias(String),
    PresetText(String),
    Regex(Regex, Option<usize>),
    Url,
    Any,
    Featured,
    HomeTranslation,
    HomeClipboardQuestion,
    Input(InputKind),
    Files(FileRule),
}

#[derive(Clone, Debug, PartialEq, Eq)]
enum FileRule {
    Any,
    Stems,
    ShortcutExtensions(Vec<String>),
    #[cfg(test)]
    Extensions(Vec<String>),
}

impl FileRule {
    fn score(&self, input: &HostInput, kinds: &[ShellItemKind]) -> Option<i32> {
        match self {
            Self::Any => input.as_files().map(|_| 105),
            Self::Stems => file_stems(input, kinds).map(|_| 104),
            Self::ShortcutExtensions(extensions) => {
                shortcut_paths(input, kinds, extensions).map(|_| 95)
            }
            #[cfg(test)]
            Self::Extensions(extensions) => {
                let paths = input.as_files()?;
                (!paths.is_empty()
                    && paths.len() == kinds.len()
                    && paths.iter().zip(kinds).all(|(path, kind)| {
                        *kind == ShellItemKind::File
                            && path
                                .extension()
                                .and_then(|ext| ext.to_str())
                                .is_some_and(|ext| {
                                    extensions
                                        .iter()
                                        .any(|allowed| ext.eq_ignore_ascii_case(allowed))
                                })
                    }))
                .then_some(105)
            }
        }
    }

    #[cfg(test)]
    fn extensions(extensions: &[&str]) -> Self {
        let mut extensions = extensions
            .iter()
            .map(|ext| ext.to_ascii_lowercase())
            .collect::<Vec<_>>();
        extensions.sort_unstable();
        extensions.dedup();
        Self::Extensions(extensions)
    }
}

#[derive(Clone)]
struct Entry {
    id: String,
    plugin: String,
    title: String,
    surfaces: Vec<Surface>,
    rules: Vec<(Rule, Option<Vec<Surface>>)>,
    preview: Option<InlinePreview>,
    run: Run,
}
impl Entry {
    fn needs_url_payload(&self) -> bool {
        self.id == URL_INSPECT
    }

    #[cfg(any(windows, test))]
    fn supports_launcher_text(&self) -> bool {
        self.rules_for(Surface::Launcher).any(|rule| {
            matches!(
                rule,
                Rule::Keyword(_)
                    | Rule::PresetText(_)
                    | Rule::Regex(..)
                    | Rule::Url
                    | Rule::Any
                    | Rule::Input(InputKind::Text)
            )
        })
    }

    fn supports_launcher_alias(&self) -> bool {
        !self.plugin.is_empty()
            && self.id.contains('/')
            && self.surfaces.contains(&Surface::Launcher)
            && self.rules_for(Surface::Launcher).any(|rule| {
                matches!(
                    rule,
                    Rule::Keyword(_)
                        | Rule::Alias(_)
                        | Rule::PresetText(_)
                        | Rule::Regex(..)
                        | Rule::Url
                        | Rule::Any
                        | Rule::Featured
                        | Rule::HomeClipboardQuestion
                        | Rule::Input(InputKind::Text)
                )
            })
    }

    fn alias_takes_text(&self) -> bool {
        matches!(
            self.run,
            Run::Shortcut(_)
                | Run::Preset(_)
                | Run::TextPreset(_)
                | Run::External { .. }
                | Run::Translation
        ) && self.rules_for(Surface::Launcher).any(|rule| {
            matches!(
                rule,
                Rule::Keyword(_)
                    | Rule::PresetText(_)
                    | Rule::Regex(..)
                    | Rule::Url
                    | Rule::Any
                    | Rule::Input(InputKind::Text)
            )
        })
    }

    fn supports_action_hotkey(&self) -> bool {
        !self.plugin.is_empty()
            && self.id.contains('/')
            && (self.supports_launcher_alias() || matches!(self.run, Run::OpenQuickWorkbench))
    }

    fn apply_action_aliases(&mut self, aliases: &[String]) -> Vec<String> {
        if !self.supports_launcher_alias() {
            return Vec::new();
        }
        let cleaned = core::clean_action_aliases(aliases);
        if cleaned.is_empty() {
            return Vec::new();
        }
        let preset_text = self
            .rules_for(Surface::Launcher)
            .any(|r| matches!(r, Rule::PresetText(_)));
        let takes_text = self.alias_takes_text();
        let mut applied = Vec::new();
        for alias in cleaned {
            let exists = self.rules_for(Surface::Launcher).any(|r| match r {
                Rule::Keyword(k) | Rule::Alias(k) | Rule::PresetText(k) => {
                    k.eq_ignore_ascii_case(&alias)
                }
                _ => false,
            });
            if exists {
                continue;
            }
            let rule = if preset_text {
                Rule::PresetText(alias.clone())
            } else if takes_text {
                Rule::Keyword(alias.clone())
            } else {
                Rule::Alias(alias.clone())
            };
            self.rules.push((rule, Some(vec![Surface::Launcher])));
            applied.push(alias);
        }
        applied
    }

    fn rules_for(&self, surface: Surface) -> impl Iterator<Item = &Rule> {
        self.rules.iter().filter_map(move |(rule, only)| {
            (self.surfaces.contains(&surface)
                && only.as_ref().is_none_or(|set| set.contains(&surface)))
            .then_some(rule)
        })
    }
}
#[derive(Clone, Debug)]
pub struct Package {
    pub id: String,
    pub name: String,
    pub version: String,
    pub description: String,
    pub default_on: bool,
    pub enabled: bool,
    pub problem: Option<String>,
    pub root: Option<PathBuf>,
}
// An advisory UI freshness marker, not a trust check or an execution permit.
#[cfg(any(windows, test))]
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct ExternalManifestRevision {
    length: usize,
    fingerprint: u64,
}

#[cfg(any(windows, test))]
impl ExternalManifestRevision {
    pub(crate) fn new(raw: &str) -> Self {
        use std::{
            hash::{BuildHasher, RandomState},
            sync::OnceLock,
        };
        static SEED: OnceLock<RandomState> = OnceLock::new();
        Self {
            length: raw.len(),
            fingerprint: SEED.get_or_init(RandomState::new).hash_one(raw),
        }
    }

    pub(crate) fn matches(&self, raw: &str) -> bool {
        raw.len() == self.length && *self == Self::new(raw)
    }
}

#[cfg(any(windows, test))]
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum DeclarationRun {
    Process,
    Window,
}

#[cfg(any(windows, test))]
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum DeclarationState {
    NotDeclared,
    Disabled,
    Hidden,
    Effective,
    Unavailable,
}

#[cfg(any(windows, test))]
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) enum DeclarationRule {
    Keyword(String),
    Regex { capture: Option<usize> },
    Url,
    AnyText,
    NoInput,
    Image,
    Files,
}

#[cfg(any(windows, test))]
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct DeclarationSurface {
    pub state: DeclarationState,
    pub rules: Vec<DeclarationRule>,
    /// Supported in principle, regardless of package enablement or visibility.
    /// Not a guarantee that a particular object or text will match.
    pub supported_rules: Vec<DeclarationRule>,
}

#[cfg(any(windows, test))]
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct ExternalActionDeclaration {
    pub id: String,
    pub title: String,
    pub run: DeclarationRun,
    pub requires_url: bool,
    pub home: DeclarationSurface,
    pub pick: DeclarationSurface,
}

/// Management-only snapshot. It contains no callable action or selection.
/// Defer reading and compiling the selected package to the caller's worker.
#[cfg(any(windows, test))]
pub(crate) struct ExternalDeclarationSnapshot {
    id: String,
    root: PathBuf,
    revision: ExternalManifestRevision,
    enabled: bool,
    visibility: [Option<bool>; 2],
    action_visibility: BTreeMap<String, [bool; 2]>,
    registered_ids: HashSet<String>,
}

#[cfg(any(windows, test))]
impl ExternalDeclarationSnapshot {
    #[cfg(windows)]
    pub(crate) fn load(&self) -> Res<Vec<ExternalActionDeclaration>> {
        self.project(&crate::plugin_import::read_preflight_declaration_manifest(
            &self.root,
        )?)
    }

    fn project(&self, raw: &str) -> Res<Vec<ExternalActionDeclaration>> {
        if !self.revision.matches(raw) {
            return Err("清单已变化，请刷新插件。".into());
        }
        let package = manifest(raw)?;
        if package.id != self.id || package.actions.is_empty() {
            return Err("清单 ID 不匹配或没有声明动作。".into());
        }
        let mut seen = HashSet::new();
        let mut declarations = Vec::with_capacity(package.actions.len());
        // Use the real validation path, but discard executable details and
        // compiled matchers after each action. Never add these to live entries.
        for action in &package.actions {
            if !seen.insert(&action.id) {
                return Err("插件动作 ID 重复。".into());
            }
            let parsed = entry(action, &package.id, &self.root)?;
            let requires_url = parsed.needs_url_payload();
            let registered = self.registered_ids.contains(&parsed.id);
            let project_surface =
                |surface: Surface, visibility: Option<bool>| -> Res<DeclarationSurface> {
                    let mut rules = Vec::new();
                    let mut supported_rules = Vec::new();
                    for rule in parsed.rules_for(surface) {
                        let label = match rule {
                            Rule::Keyword(value) => DeclarationRule::Keyword(value.clone()),
                            Rule::Regex(_, capture) => DeclarationRule::Regex { capture: *capture },
                            Rule::Url => DeclarationRule::Url,
                            Rule::Any => DeclarationRule::AnyText,
                            Rule::Input(InputKind::None) => DeclarationRule::NoInput,
                            Rule::Input(InputKind::Image) => DeclarationRule::Image,
                            Rule::Files(FileRule::Any) => DeclarationRule::Files,
                            _ => return Err("外部插件匹配规则不受支持。".into()),
                        };
                        let supported = match label {
                            // Pick only acquires text, file groups and confirmed
                            // empty selections. Opening a local image is separate.
                            DeclarationRule::Image => surface == Surface::Launcher && !requires_url,
                            DeclarationRule::Files | DeclarationRule::NoInput => !requires_url,
                            _ => true,
                        };
                        if supported && !supported_rules.contains(&label) {
                            supported_rules.push(label.clone());
                        }
                        if !rules.contains(&label) {
                            rules.push(label);
                        }
                    }
                    let state = if rules.is_empty() {
                        DeclarationState::NotDeclared
                    } else if !self.enabled {
                        DeclarationState::Disabled
                    } else if !registered || supported_rules.is_empty() || visibility.is_none() {
                        DeclarationState::Unavailable
                    } else if visibility == Some(false) {
                        DeclarationState::Hidden
                    } else {
                        DeclarationState::Effective
                    };
                    Ok(DeclarationSurface {
                        state,
                        rules,
                        supported_rules,
                    })
                };
            let visibility = |index: usize| {
                self.visibility[index].map(|package_visible| {
                    package_visible
                        && self
                            .action_visibility
                            .get(&parsed.id)
                            .is_none_or(|choices| choices[index])
                })
            };
            let home = project_surface(Surface::Launcher, visibility(0))?;
            let pick = project_surface(Surface::Selection, visibility(1))?;
            let run = match parsed.run {
                Run::External { .. } => DeclarationRun::Process,
                Run::ExternalWindow { .. } => DeclarationRun::Window,
                _ => return Err("外部插件运行模式不受支持。".into()),
            };
            declarations.push(ExternalActionDeclaration {
                id: parsed.id,
                title: parsed.title,
                run,
                requires_url,
                home,
                pick,
            });
        }
        Ok(declarations)
    }
}

const ENABLED_FILE: &str = "plugins-enabled.json";
pub(crate) const VISIBILITY_FILE: &str = "plugin-visibility.json";

#[derive(Default)]
enum EnabledState {
    #[default]
    Missing,
    Saved {
        raw: String,
        values: BTreeMap<String, bool>,
    },
    Invalid,
}
impl EnabledState {
    fn regular(metadata: &std::fs::Metadata) -> bool {
        #[cfg(windows)]
        {
            use std::os::windows::fs::MetadataExt;
            use windows_sys::Win32::Storage::FileSystem::FILE_ATTRIBUTE_REPARSE_POINT;
            if metadata.file_attributes() & FILE_ATTRIBUTE_REPARSE_POINT != 0 {
                return false;
            }
        }
        metadata.file_type().is_file()
    }

    fn read(user: &Path) -> Res<Self> {
        let path = user.join(ENABLED_FILE);
        let meta = match path.symlink_metadata() {
            Ok(meta) => meta,
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => return Ok(Self::Missing),
            Err(error) => return Err(error.to_string()),
        };
        if !Self::regular(&meta) {
            return Err("插件启停配置必须是普通文件。".into());
        }
        let mut options = std::fs::OpenOptions::new();
        options.read(true);
        #[cfg(windows)]
        {
            use std::os::windows::fs::OpenOptionsExt;
            use windows_sys::Win32::Storage::FileSystem::FILE_FLAG_OPEN_REPARSE_POINT;
            options.custom_flags(FILE_FLAG_OPEN_REPARSE_POINT);
        }
        let file = options.open(&path).map_err(|error| error.to_string())?;
        if !Self::regular(&file.metadata().map_err(|error| error.to_string())?) {
            return Err("插件启停配置必须是普通文件。".into());
        }
        let mut raw = Vec::new();
        file.take(MANIFEST_MAX + 1)
            .read_to_end(&mut raw)
            .map_err(|error| error.to_string())?;
        if raw.len() as u64 > MANIFEST_MAX {
            return Err("插件启停配置超过 128 KiB。".into());
        }
        let raw = String::from_utf8(raw).map_err(|_| "插件启停配置必须是 UTF-8。")?;
        let values = parse_enabled_state_json(&raw)?;
        Ok(Self::Saved { raw, values })
    }

    fn enabled(&self, id: &str, default: bool) -> bool {
        match self {
            Self::Saved { values, .. } => values.get(id).copied().unwrap_or(default),
            _ => default,
        }
    }

    fn revision(&self) -> Res<Option<&str>> {
        match self {
            Self::Missing => Ok(None),
            Self::Saved { raw, .. } => Ok(Some(raw)),
            Self::Invalid => Err("插件启停配置无法读取，请修正后刷新插件。".into()),
        }
    }
}

#[cfg(any(windows, test))]
pub(crate) struct EnabledUpdate<'a> {
    expected: Option<&'a str>,
    json: String,
}
#[cfg(any(windows, test))]
impl EnabledUpdate<'_> {
    fn verify(&self, user: &Path) -> Res<()> {
        let live =
            EnabledState::read(user).map_err(|error| format!("无法核对插件启停配置：{error}"))?;
        if live.revision()? != self.expected {
            return Err("插件启停配置已在外部修改，请先刷新插件。".into());
        }
        Ok(())
    }

    #[cfg(windows)]
    pub(crate) fn save(self, user: &Path) -> Res<()> {
        self.verify(user)?;
        std::fs::create_dir_all(user).map_err(|error| error.to_string())?;
        // Compare the exact bytes again immediately before the existing
        // staged rename, not just mtime, size or the parsed map. This is
        // conflict detection, not an atomic filesystem CAS with other apps.
        crate::native::save_json_checked(user, ENABLED_FILE, &self.json, || self.verify(user))
    }
}

#[derive(Clone, Copy, Default, Deserialize, Serialize)]
#[serde(rename_all = "PascalCase", deny_unknown_fields)]
struct HiddenSurfaces {
    #[serde(default, skip_serializing_if = "is_false")]
    hide_launcher: bool,
    #[serde(default, skip_serializing_if = "is_false")]
    hide_selection: bool,
}

fn is_false(value: &bool) -> bool {
    !*value
}

#[derive(Default)]
enum Visibility {
    #[default]
    Missing,
    Saved {
        #[cfg_attr(not(windows), allow(dead_code))]
        raw: String,
        hidden: BTreeMap<String, HiddenSurfaces>,
    },
    Invalid,
}

impl Visibility {
    fn read(user: &Path) -> Res<Self> {
        let file = match std::fs::File::open(user.join(VISIBILITY_FILE)) {
            Ok(file) => file,
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => return Ok(Self::Missing),
            Err(error) => return Err(error.to_string()),
        };
        let mut raw = String::new();
        file.take(MANIFEST_MAX + 1)
            .read_to_string(&mut raw)
            .map_err(|e| e.to_string())?;
        if raw.len() as u64 > MANIFEST_MAX {
            return Err("插件入口配置超过 128 KiB。".into());
        }
        let hidden: BTreeMap<String, HiddenSurfaces> =
            serde_json::from_str(raw.trim_start_matches('\u{feff}')).map_err(|e| e.to_string())?;
        if hidden.keys().any(|id| {
            !ident(id)
                && !id.split_once('/').is_some_and(|(package, action)| {
                    ident(package)
                        && !action.is_empty()
                        && action.len() <= 289
                        && !action.chars().any(char::is_control)
                })
        }) {
            return Err("插件入口配置的 ID 无效。".into());
        }
        Ok(Self::Saved { raw, hidden })
    }

    fn allows(&self, plugin: &str, surface: Surface) -> bool {
        if plugin.is_empty() {
            return true;
        }
        match self {
            Self::Missing => true,
            Self::Invalid => false,
            Self::Saved { hidden, .. } => {
                hidden.get(plugin).is_none_or(|visibility| match surface {
                    Surface::Launcher => !visibility.hide_launcher,
                    Surface::Selection => !visibility.hide_selection,
                })
            }
        }
    }

    #[cfg(windows)]
    fn revision(&self) -> Res<Option<&str>> {
        match self {
            Self::Missing => Ok(None),
            Self::Saved { raw, .. } => Ok(Some(raw)),
            Self::Invalid => Err("插件入口配置无法读取，请修正后刷新插件。".into()),
        }
    }
}

#[derive(Clone, PartialEq, Eq)]
pub(crate) struct TranslationBinding {
    pub(crate) provider: core::Provider,
    pub(crate) target_language: String,
    pub(crate) instructions: String,
    pub(crate) host: bool,
}

impl TranslationBinding {
    pub(crate) fn from_settings(settings: &Settings) -> Option<Self> {
        let id = settings.translation_provider_id();
        if id.trim().is_empty() || settings.target_language.trim().is_empty() {
            return None;
        }
        let mut matching = settings
            .translation_providers()
            .filter(|provider| provider.id.eq_ignore_ascii_case(id));
        let provider = matching.next()?;
        if matching.next().is_some() || provider.endpoint().is_err() {
            return None;
        }
        Some(Self {
            provider: provider.clone(),
            target_language: settings.target_language.clone(),
            instructions: settings.translation().system_prompt,
            host: !settings.uses_legacy_translation(),
        })
    }

    pub(crate) fn plugin(settings: &Settings) -> &'static str {
        if settings.uses_legacy_translation() {
            ANYWHERE
        } else {
            ""
        }
    }
}

#[derive(Default)]
pub struct Registry {
    pub packages: Vec<Package>,
    entries: Vec<Entry>,
    #[cfg(any(windows, test))]
    external_revisions: BTreeMap<String, ExternalManifestRevision>,
    pub errors: Vec<String>,
    state: EnabledState,
    visibility: Visibility,
    action_aliases: BTreeMap<String, Vec<String>>,
    translation: Option<TranslationBinding>,
}
#[cfg(any(windows, test))]
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) enum ActionHotkeyTarget {
    OpenQuickWorkbench,
    OpenAnywhereSettings,
    OpenConversation,
    OpenSettings,
    System,
    LauncherQuery {
        plugin: String,
        id: String,
        title: String,
        query: String,
    },
}
#[cfg(windows)]
pub(crate) struct ManagedAction<'a> {
    pub(crate) id: &'a str,
    pub(crate) title: &'a str,
    pub(crate) surfaces: [bool; 2],
    pub(crate) supports_alias: bool,
    pub(crate) supports_hotkey: bool,
    pub(crate) aliases: &'a [String],
}
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Match {
    pub id: String,
    pub title: String,
    pub plugin: String,
    pub score: i32,
    pub input: String,
    pub preview: Option<InlinePreview>,
    pub input_kind: InputKind,
    rule: MatchRule,
    pub run: Run,
    pub surface: Surface,
}

#[derive(Debug, Clone, PartialEq, Eq)]
enum MatchRule {
    Ordinary,
    // An unchanged score and launch target do not preserve consent when
    // the file rule that produced the candidate has changed.
    Files(FileRule),
    HomeShortcut(HomeShortcutText),
}

#[derive(Debug, Clone, PartialEq, Eq)]
enum HomeShortcutText {
    Empty,
    KeywordTail,
    AlternateKeyword(String),
    WholeText,
    RegexWholeInput,
    RegexCapture(usize),
    Url,
}

impl HomeShortcutText {
    fn from_winner(rule: &Rule, input: &str, score: i32, primary: &str) -> Self {
        if let Rule::Keyword(keyword) = rule {
            if score == EXACT_KEYWORD_SCORE && !keyword.eq_ignore_ascii_case(primary) {
                return Self::AlternateKeyword(keyword.clone());
            }
        }
        if input.is_empty() {
            return Self::Empty;
        }
        match rule {
            Rule::Keyword(_) => Self::KeywordTail,
            Rule::Regex(_, Some(group)) => Self::RegexCapture(*group),
            Rule::Regex(_, None) => Self::RegexWholeInput,
            Rule::Url => Self::Url,
            _ => Self::WholeText,
        }
    }
}
// Internal typed lane: a Home text+image action is not a v1 Image or
// ordinary Text match. The receipt contains no question or image bytes.
#[cfg(any(windows, test))]
#[derive(Clone, Copy, PartialEq, Eq)]
pub(crate) enum HomeVisionScope {
    QuestionAndImage,
    ComposeOnly,
}

#[cfg(any(windows, test))]
#[derive(Clone, PartialEq, Eq)]
pub(crate) struct HomeVisionMatch {
    id: String,
    pub(crate) preset: Preset,
    pub(crate) target: core::VisionTarget,
}

pub(crate) fn anywhere_preset_id(keyword: &str) -> String {
    format!("{ANYWHERE}/{}", keyword.to_lowercase())
}

// A row rendered inside the independent Quick Commands window is not a
// Launcher or Selection receipt, even though it uses the same rule matcher.
#[cfg(any(windows, test))]
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct QuickWorkbenchMatch {
    id: String,
    score: i32,
    input_kind: InputKind,
    pub(crate) command: Shortcut,
    pub(crate) input: String,
}

#[derive(Clone, Copy)]
enum QueryScope {
    Host(Surface),
    #[cfg(any(windows, test))]
    QuickWorkbench,
}
impl QueryScope {
    fn rule_surface(self) -> Surface {
        match self {
            Self::Host(surface) => surface,
            // Stored Quick Command rules have only the original two scopes.
            // The workbench inherits typed-input grammar, not Home visibility.
            #[cfg(any(windows, test))]
            Self::QuickWorkbench => Surface::Launcher,
        }
    }
}

struct ScoredEntry<'entry, 'input> {
    entry: &'entry Entry,
    score: i32,
    input: &'input str,
    rule: &'entry Rule,
}

#[derive(Clone, Default, Debug, Serialize, Deserialize)]
#[serde(default, rename_all = "PascalCase", deny_unknown_fields)]
pub struct Pins {
    launcher: Vec<String>,
    selection: Vec<String>,
}
impl Pins {
    pub fn load(path: &Path) -> Res<Self> {
        if !path.exists() {
            return Ok(Self::default());
        }
        let mut p: Self = serde_json::from_str(&read(path)?).map_err(|e| e.to_string())?;
        for list in [&mut p.launcher, &mut p.selection] {
            list.retain(|s| !s.is_empty() && s.len() <= 370);
            list.truncate(32);
        }
        Ok(p)
    }
    fn list(&self, surface: Surface) -> &[String] {
        match surface {
            Surface::Launcher => &self.launcher,
            Surface::Selection => &self.selection,
        }
    }
    pub fn pinned(&self, surface: Surface, id: &str) -> bool {
        self.list(surface).iter().any(|p| p == id)
    }
    pub fn toggle(&mut self, surface: Surface, id: &str) -> bool {
        let side = match surface {
            Surface::Launcher => &mut self.launcher,
            Surface::Selection => &mut self.selection,
        };
        if side.iter().any(|p| p == id) {
            side.retain(|p| p != id);
            false
        } else {
            side.insert(0, id.into());
            side.truncate(32);
            true
        }
    }
    pub fn adjust(&self, m: &Match) -> i32 {
        // Keep match classes in order: literal keyword, contextual URL/regex, then broad actions.
        // Pinning never inserts an ineligible action and uses a bounded boost within its class.
        m.score + if self.pinned(m.surface, &m.id) { 12 } else { 0 }
    }
}
#[derive(Serialize)]
#[serde(rename_all = "PascalCase")]
pub struct Invocation<'a> {
    pub api_version: u32,
    pub action: &'a str,
    pub surface: Surface,
    pub text: &'a str,
}

pub(crate) fn ident(s: &str) -> bool {
    !s.is_empty()
        && s.len() <= 80
        && s.as_bytes()[0].is_ascii_alphanumeric()
        && s.bytes().all(|b| {
            b.is_ascii_lowercase() || b.is_ascii_digit() || matches!(b, b'.' | b'_' | b'-')
        })
}
pub(crate) fn read(path: &Path) -> Res<String> {
    read_bounded(std::fs::File::open(path).map_err(|e| e.to_string())?)
}

pub(crate) fn read_bounded(reader: impl Read) -> Res<String> {
    let mut raw = vec![];
    reader
        .take(MANIFEST_MAX + 1)
        .read_to_end(&mut raw)
        .map_err(|e| e.to_string())?;
    if raw.len() as u64 > MANIFEST_MAX {
        return Err("清单超过 128 KiB。".into());
    }
    String::from_utf8(raw).map_err(|_| "清单必须是 UTF-8。".into())
}
fn manifest(raw: &str) -> Res<Manifest> {
    let m: Manifest =
        serde_json::from_str(raw.trim_start_matches('\u{feff}')).map_err(|e| e.to_string())?;
    if m.api_version != 1
        || !ident(&m.id)
        || m.name.trim().is_empty()
        || m.name.len() > 180
        || m.version.trim().is_empty()
        || m.actions.len() > 64
    {
        return Err("插件 ID / 名称 / API 版本不符合规范。".into());
    }
    Ok(m)
}
fn relative(raw: &str) -> Res<PathBuf> {
    if raw.is_empty()
        || raw.contains(':')
        || raw.contains('\0')
        || raw.contains('\\')
        || raw.starts_with('/')
        || raw
            .split('/')
            .any(|p| p.is_empty() || p == "." || p == "..")
    {
        return Err("插件程序必须在自己的目录内，并使用 / 分隔的相对路径。".into());
    }
    let p = PathBuf::from(raw);
    if p.components().any(|x| !matches!(x, Component::Normal(_))) {
        return Err("插件程序路径无效。".into());
    }
    if !matches!(
        p.extension()
            .and_then(|v| v.to_str())
            .map(str::to_ascii_lowercase)
            .as_deref(),
        Some("exe" | "ps1")
    ) {
        return Err("插件程序必须是本地 .exe 或 .ps1。".into());
    }
    Ok(p)
}
fn compile_rule(r: &RuleDef) -> Res<Rule> {
    let rule = match r.kind {
        RuleKind::Keyword => {
            let val = r
                .value
                .as_deref()
                .filter(|k| {
                    !k.is_empty()
                        && k.len() <= 80
                        && !k.chars().any(|c| c.is_whitespace() || c == '>')
                })
                .ok_or("关键字不合法。")?;
            Rule::Keyword(val.to_owned())
        }
        RuleKind::Regex => {
            let p = r
                .value
                .as_deref()
                .filter(|x| !x.is_empty() && x.len() <= 1024)
                .ok_or("正则表达式为空或超过上限。")?;
            let exp = RegexBuilder::new(p)
                .size_limit(256 * 1024)
                .dfa_size_limit(128 * 1024)
                .build()
                .map_err(|e| e.to_string())?;
            if exp.is_match("") || r.capture.is_some_and(|i| i >= exp.captures_len()) {
                return Err("正则不能匹配空输入，捕获组也必须存在。".into());
            }
            Rule::Regex(exp, r.capture)
        }
        RuleKind::Url => Rule::Url,
        RuleKind::AnyText => Rule::Any,
        RuleKind::NoInput | RuleKind::Image | RuleKind::Files => {
            if r.value.is_some() || r.capture.is_some() {
                return Err("对象匹配不接受文本表达式或捕获组。".into());
            }
            match r.kind {
                RuleKind::NoInput => Rule::Input(InputKind::None),
                RuleKind::Image => Rule::Input(InputKind::Image),
                _ => Rule::Files(FileRule::Any),
            }
        }
    };

    Ok(rule)
}
fn entry(a: &ActionDef, id: &str, root: &Path) -> Res<Entry> {
    if !ident(&a.id)
        || a.title.trim().is_empty()
        || a.title.len() > 180
        || a.surfaces.is_empty()
        || a.matchers.is_empty()
        || a.matchers.len() > 12
    {
        return Err("动作需要有效 ID、名称、入口和匹配规则。".into());
    }
    if let Some(preview) = &a.preview {
        preview.validate()?;
    }
    let mut rules = vec![];
    for r in &a.matchers {
        let rule = compile_rule(r)?;
        rules.push((rule, r.surfaces.clone()));
    }
    let (raw_path, args) = match &a.run {
        RunDef::Process { path, args } | RunDef::Window { path, args } => (path, args),
    };
    if args.len() > 32 || args.iter().any(|a| a.len() > 2048 || a.contains('\0')) {
        return Err("静态参数过多或不合法。".into());
    }
    let path = relative(raw_path)?;
    let run = match &a.run {
        RunDef::Process { .. } => Run::External {
            plugin: id.into(),
            root: root.to_path_buf(),
            action: a.id.clone(),
            path,
            args: args.clone(),
        },
        RunDef::Window { .. } => {
            if !path
                .extension()
                .and_then(|s| s.to_str())
                .is_some_and(|s| s.eq_ignore_ascii_case("exe"))
            {
                return Err("独立窗口动作只支持插件目录内的本地 EXE。".into());
            }
            Run::ExternalWindow {
                plugin: id.into(),
                root: root.to_path_buf(),
                path,
                args: args.clone(),
            }
        }
    };
    Ok(Entry {
        id: format!("{id}/{}", a.id),
        plugin: id.into(),
        title: a.title.clone(),
        surfaces: a.surfaces.clone(),
        rules,
        preview: a.preview.clone(),
        run,
    })
}
fn builtin_entry(plugin: &str, title: String, keyword: &str, run: Run, featured: bool) -> Entry {
    let mut rules = vec![
        (Rule::Keyword(keyword.into()), Some(vec![Surface::Launcher])),
        (Rule::Any, Some(vec![Surface::Selection])),
    ];
    if matches!(&run, Run::Preset(p) if p.web_url.is_none()) {
        rules.push((Rule::Any, Some(vec![Surface::Launcher])));
    }
    if featured {
        rules.push((Rule::Featured, Some(vec![Surface::Launcher])));
    }
    Entry {
        id: format!("{plugin}/{}", keyword.to_lowercase()),
        plugin: plugin.into(),
        title,
        surfaces: vec![Surface::Launcher, Surface::Selection],
        rules,
        preview: None,
        run,
    }
}

#[cfg(windows)]
pub(crate) fn shortcut_template_keyword_conflicts(settings: &Settings, row: usize) -> bool {
    let Some(draft) = settings.shortcuts.get(row) else {
        return true;
    };
    let keyword = draft.keyword.as_str();
    let folded = keyword.to_lowercase();
    // Settings::parse uses Unicode-lowercased primary keys. The actual host
    // Keyword rule uses ASCII-insensitive equality; never treat fuzzy matches
    // or matches from a Selection-only rule as duplicate launcher triggers.
    keyword.eq_ignore_ascii_case("sys")
        || settings
            .presets
            .iter()
            .any(|preset| preset.keyword.to_lowercase() == folded)
        || settings
            .shortcuts
            .iter()
            .enumerate()
            .any(|(other, shortcut)| {
                other != row
                    && (shortcut.keyword.to_lowercase() == folded
                        || shortcut.matchers.iter().take(12).any(|rule| {
                            rule.kind == RuleKind::Keyword
                                && rule
                                    .surfaces
                                    .as_ref()
                                    .is_none_or(|surfaces| surfaces.contains(&Surface::Launcher))
                                && rule.value.as_deref().is_some_and(|value| {
                                    value.len() <= 80 && keyword.eq_ignore_ascii_case(value)
                                })
                        }))
            })
}

const SHORTCUT_FILE_MAX_COUNT: usize = 4;

fn shortcut_disk_path(path: &Path) -> bool {
    let Some(raw) = path.to_str() else {
        return false;
    };
    #[cfg(windows)]
    {
        use std::path::{Component, Prefix};
        let Some(Component::Prefix(prefix)) = path.components().next() else {
            return false;
        };
        let Some(prefix_text) = prefix.as_os_str().to_str() else {
            return false;
        };
        path.is_absolute()
            && matches!(prefix.kind(), Prefix::Disk(_) | Prefix::VerbatimDisk(_))
            && !raw[prefix_text.len()..].contains(':')
            && !path
                .components()
                .any(|part| matches!(part, Component::ParentDir))
    }
    #[cfg(not(windows))]
    {
        // Windows is the only host for this selection route. Allow owned POSIX test paths.
        !raw.contains(':')
            && path.is_absolute()
            && !path
                .components()
                .any(|part| matches!(part, std::path::Component::ParentDir))
    }
}

fn shortcut_paths<'a>(
    input: &'a HostInput,
    kinds: &[ShellItemKind],
    extensions: &[String],
) -> Option<&'a [PathBuf]> {
    let paths = input.as_files()?;
    (!paths.is_empty()
        && paths.len() <= SHORTCUT_FILE_MAX_COUNT
        && paths.len() == kinds.len()
        && paths.iter().zip(kinds).all(|(path, kind)| {
            *kind == ShellItemKind::File
                && shortcut_disk_path(path)
                && path
                    .extension()
                    .and_then(|ext| ext.to_str())
                    .is_some_and(|ext| {
                        extensions
                            .iter()
                            .any(|allowed| ext.eq_ignore_ascii_case(allowed))
                    })
        }))
    .then_some(paths)
}

#[cfg(any(windows, test))]
impl Match {
    // Format only the selected Home row. The matching pass already picked the
    // rule and extracted its text; never interpret that text as UI copy.
    pub(crate) fn home_shortcut_usage(&self) -> Option<String> {
        let (MatchRule::HomeShortcut(input), Run::Shortcut(command)) = (&self.rule, &self.run)
        else {
            return None;
        };
        let effect = if !command.use_input {
            "不传入搜索文字（已关闭）".into()
        } else {
            const EMPTY: &str = "本次无文字，可输入关键字＋空格＋文字";
            match input {
                HomeShortcutText::Empty => EMPTY.into(),
                HomeShortcutText::AlternateKeyword(_) if self.input.is_empty() => EMPTY.into(),
                HomeShortcutText::KeywordTail | HomeShortcutText::AlternateKeyword(_) => {
                    "传入关键字后的文字".into()
                }
                HomeShortcutText::WholeText => "传入整段匹配文字".into(),
                HomeShortcutText::RegexWholeInput => "传入整段输入，不限于正则命中部分".into(),
                HomeShortcutText::RegexCapture(0) => "传入正则完整命中的文字".into(),
                HomeShortcutText::RegexCapture(group) => format!("传入正则捕获的第 {group} 组"),
                HomeShortcutText::Url => "传入完整网址".into(),
            }
        };
        let confirm = if command.confirm {
            "执行前确认"
        } else {
            "不经确认直接执行"
        };
        let (label, keyword) = match input {
            HomeShortcutText::AlternateKeyword(keyword) => ("附加关键字", keyword),
            _ => ("关键字", &command.keyword),
        };
        // A hand-edited config can have an arbitrarily long keyword or WIN32
        // string terminators. Bound this display without changing matching.
        let mut keyword = keyword.chars();
        let shown: String = keyword
            .by_ref()
            .take(48)
            .map(|c| if c.is_control() { '�' } else { c })
            .collect();
        let suffix = if keyword.next().is_some() { "…" } else { "" };
        Some(format!("{label}：{shown}{suffix}\r\n{effect}\r\n{confirm}"))
    }

    pub(crate) fn shortcut_file_paths<'a>(
        &self,
        input: &'a HostInput,
        kinds: &[ShellItemKind],
    ) -> Option<&'a [PathBuf]> {
        let MatchRule::Files(FileRule::ShortcutExtensions(extensions)) = &self.rule else {
            return None;
        };
        if self.surface != Surface::Selection
            || self.input_kind != InputKind::FileList
            || self.plugin != SHORTCUTS
            || !matches!(self.run, Run::Shortcut(_))
        {
            return None;
        }
        shortcut_paths(input, kinds, extensions)
    }
}

fn shortcut_entry(v: &Shortcut, history_id: Option<String>, errors: &mut Vec<String>) -> Entry {
    let mut shortcut = v.clone();
    shortcut.history_id = history_id;
    let mut item = builtin_entry(
        SHORTCUTS,
        v.name.clone(),
        &v.keyword,
        Run::Shortcut(shortcut),
        true,
    );
    if v.matchers.iter().any(|r| {
        r.surfaces
            .as_ref()
            .is_none_or(|x| x.contains(&Surface::Selection))
    }) {
        item.rules.retain(|(r, _)| !matches!(r, Rule::Any));
    }
    if !v.file_extensions.is_empty() {
        match core::shortcut_file_extensions(v.file_extensions.iter().map(String::as_str)) {
            Ok(extensions) if core::supported_file_shortcut(Path::new(&v.path)) => {
                item.rules.push((
                    Rule::Files(FileRule::ShortcutExtensions(extensions)),
                    Some(vec![Surface::Selection]),
                ));
            }
            _ => errors.push(format!(
                "快捷指令 {}：面板文件规则仅支持普通后缀及 .ps1 / .exe。",
                v.name
            )),
        }
    }
    for rule in v.matchers.iter().take(12) {
        if matches!(
            rule.kind,
            RuleKind::NoInput | RuleKind::Image | RuleKind::Files
        ) {
            errors.push(format!("快捷指令 {}：对象规则只可用于插件清单。", v.name));
            continue;
        }
        match compile_rule(rule) {
            Ok(r) => item.rules.push((r, rule.surfaces.clone())),
            Err(e) => errors.push(format!("快捷指令 {}：{e}", v.name)),
        }
    }
    item
}

#[cfg(any(windows, test))]
pub(crate) struct CheckedShortcutSample {
    sample: String,
    keyword: String,
    matchers: Vec<RuleDef>,
    file_extensions: Vec<String>,
    use_input: bool,
    inputs: [Option<String>; 2],
}

#[cfg(any(windows, test))]
impl CheckedShortcutSample {
    pub(crate) fn check(draft: &Shortcut, sample: &str) -> Res<Self> {
        let mut inputs = Registry::preview_shortcut(draft, sample)?;
        if sample.contains(['\r', '\n']) {
            inputs[0] = None;
        }
        Ok(Self {
            sample: sample.into(),
            keyword: draft.keyword.clone(),
            matchers: draft.matchers.clone(),
            file_extensions: draft.file_extensions.clone(),
            use_input: draft.use_input,
            inputs,
        })
    }

    pub(crate) fn input(&self, draft: &Shortcut, sample: &str, surface: Surface) -> Option<&str> {
        if self.sample != sample
            || self.keyword != draft.keyword
            || self.matchers != draft.matchers
            || self.file_extensions != draft.file_extensions
            || self.use_input != draft.use_input
        {
            return None;
        }
        self.matched_input(surface)
    }

    pub(crate) fn matched_input(&self, surface: Surface) -> Option<&str> {
        self.inputs[match surface {
            Surface::Launcher => 0,
            Surface::Selection => 1,
        }]
        .as_deref()
    }
}

#[cfg(any(windows, test))]
pub(crate) fn launcher_text_query(raw: &str) -> (&str, bool) {
    let query = raw.trim();
    let command_only = query.starts_with('>');
    let text = if command_only {
        query.trim_start_matches('>').trim_start()
    } else {
        query
    };
    (text, command_only)
}

// Unlike the generic command browser, this entry requires literal raw provenance:
// one adjacent ASCII >fy, not > fy, >>fy, or a normal search for fy.
pub(crate) fn home_clipboard_question_keyword(text: &str) -> bool {
    let text = text.trim();
    matches!(text, "剪贴板" | "粘贴背景" | "用剪贴板背景提问") || text.eq_ignore_ascii_case("clip")
}

#[cfg(any(windows, test))]
fn exact_text_preset_body<'a>(raw: &'a str, keyword: &str) -> Option<&'a str> {
    let marked = raw.strip_prefix('>')?;
    if keyword.is_empty() || !marked.get(..keyword.len())?.eq_ignore_ascii_case(keyword) {
        return None;
    }
    let tail = marked.get(keyword.len()..)?;
    if tail.is_empty() {
        return Some(tail);
    }
    tail.chars()
        .next()
        .is_some_and(char::is_whitespace)
        .then(|| tail.trim_start())
}

fn home_translation_body(raw: &str) -> Option<&str> {
    if raw.contains(['\r', '\n']) {
        return None;
    }
    let raw = raw.trim_start();
    if !raw.get(..3)?.eq_ignore_ascii_case(">fy") {
        return None;
    }
    let after = raw.get(3..)?;
    if !after.chars().next().is_some_and(char::is_whitespace) {
        return None;
    }
    let body = after.trim_start();
    (body.len() <= crate::host_input::MAX_TEXT_BYTES
        && !body.as_bytes().contains(&0)
        && !body.trim().is_empty())
    .then_some(body)
}

pub(crate) fn text_preset_provider<'a>(
    settings: &'a Settings,
    id: Option<&str>,
) -> Res<&'a core::Provider> {
    let id = id
        .filter(|s| !s.trim().is_empty())
        .ok_or("未选择 API 连接。")?;
    let mut candidates = settings
        .providers
        .iter()
        .filter(|p| p.id.eq_ignore_ascii_case(id));
    let provider = candidates
        .next()
        .ok_or("找不到绑定的 API 连接，请重新选择。")?;
    if candidates.next().is_some() {
        return Err("有同名 API 连接，不能确定发送目标。".into());
    }
    provider
        .endpoint()
        .map_err(|_| "连接地址或模型名无效，请检查模型连接。".to_owned())?;
    Ok(provider)
}

fn text_preset_entry(p: &Preset, policy: core::TextDispatch) -> Option<Entry> {
    let mut surfaces = Vec::new();
    if policy.home {
        surfaces.push(Surface::Launcher);
    }
    if policy.super_panel {
        surfaces.push(Surface::Selection);
    }
    if surfaces.is_empty() {
        return None;
    }
    let verb = match policy.mode {
        core::TextDispatchMode::Direct => "直接发送",
        core::TextDispatchMode::Compose => "打开草稿",
    };
    Some(Entry {
        id: anywhere_preset_id(&p.keyword),
        plugin: ANYWHERE.into(),
        title: format!("{} · {verb}", p.name),
        surfaces,
        rules: vec![(Rule::PresetText(p.keyword.clone()), None)],
        preview: None,
        run: Run::TextPreset(p.clone()),
    })
}

impl Registry {
    #[cfg(any(windows, test))]
    pub(crate) fn translation_binding(&self) -> Option<&TranslationBinding> {
        self.translation.as_ref()
    }

    #[cfg(any(windows, test))]
    pub(crate) fn preview_shortcut(shortcut: &Shortcut, sample: &str) -> Res<[Option<String>; 2]> {
        if sample.trim().is_empty() {
            return Err("请填写样本文字。".into());
        }
        let mut errors = Vec::new();
        let entry = shortcut_entry(shortcut, None, &mut errors);
        if let Some(error) = errors.into_iter().next() {
            return Err(error);
        }
        let registry = Self {
            entries: vec![entry],
            ..Self::default()
        };
        let (query, command_only) = launcher_text_query(sample);
        let text = |value: &str| HostInput::text(value).map_err(|error| error.to_string());
        let home = if query.is_empty() {
            HostInput::None
        } else {
            text(query)?
        };
        let selection = text(sample)?;
        Ok([
            registry
                .query_input(Surface::Launcher, &home, command_only)
                .pop()
                .map(|hit| hit.input),
            registry
                .query_pick(&selection, &[])
                .pop()
                .map(|hit| hit.input),
        ])
    }

    // Only this staged entry is in scope: no disk scan, global ranking, or invocation.
    #[cfg(any(windows, test))]
    pub(crate) fn preview_text_preset<'a>(
        settings: &'a Settings,
        preset: &Preset,
        sample: &str,
    ) -> Res<(&'a core::Provider, [Option<usize>; 2])> {
        if sample.trim().is_empty() {
            return Err("请输入要试配的样本文字。".into());
        }
        if preset.web_url.is_some() {
            return Err("网页预设不使用 API 文字分发。".into());
        }
        let policy = preset
            .text_dispatch
            .ok_or("此预设保持原行为，未设置文字分发。")?;
        let target = text_preset_provider(settings, preset.provider.as_deref())?;
        let registry = Self {
            entries: text_preset_entry(preset, policy).into_iter().collect(),
            ..Self::default()
        };
        let text = |s: &str| HostInput::text(s).map_err(|e| e.to_string());
        let selection = registry.query_pick(&text(sample)?, &[]).pop();
        let home = if sample.contains(['\r', '\n']) {
            None
        } else {
            let raw = format!(">{} {sample}", preset.keyword);
            let (normalized, command_only) = launcher_text_query(&raw);
            registry
                .query_launcher_input(&text(normalized)?, command_only, &raw)
                .pop()
        };
        Ok((
            target,
            [home, selection].map(|hit| hit.map(|h| h.input.chars().count())),
        ))
    }

    pub fn load(settings: &Settings, app_dir: &Path, user_dir: &Path) -> Self {
        let mut s = Self::default();
        s.state = EnabledState::read(user_dir).unwrap_or_else(|error| {
            s.errors.push(format!("插件启停配置未采用：{error}"));
            EnabledState::Invalid
        });
        s.visibility = Visibility::read(user_dir).unwrap_or_else(|error| {
            s.errors
                .push(format!("插件入口配置无法读取，已暂停显示插件动作：{error}"));
            Visibility::Invalid
        });
        for raw in [BUILTIN_ANYWHERE, BUILTIN_SHORTCUTS] {
            let m = manifest(raw).expect("bundled plugin manifest");
            s.package(&m, None, true);
        }
        s.entries.push(Entry {
            id: SYSTEM_RESOURCE.into(),
            plugin: String::new(),
            title: "系统资源速览".into(),
            surfaces: vec![Surface::Launcher, Surface::Selection],
            rules: vec![
                (Rule::Keyword("sys".into()), Some(vec![Surface::Launcher])),
                (Rule::Featured, Some(vec![Surface::Launcher])),
                (Rule::Input(InputKind::None), Some(vec![Surface::Selection])),
            ],
            preview: None,
            run: Run::System,
        });
        for (id, title, run) in [
            (
                "core/panel/process-output",
                "重开快捷指令输出",
                Run::ReopenProcessOutput { receipt: None },
            ),
            (
                "core/panel/conversation",
                "打开 AI 对话",
                Run::OpenConversation,
            ),
            ("core/panel/settings", "打开设置", Run::OpenSettings),
        ] {
            s.entries.push(Entry {
                id: id.into(),
                plugin: String::new(),
                title: title.into(),
                surfaces: vec![Surface::Selection],
                rules: vec![(Rule::Input(InputKind::None), None)],
                preview: None,
                run,
            });
        }
        for (id, title, kind, run) in [
            (
                "core/object/image",
                "查看图片信息",
                InputKind::Image,
                Run::ObjectDetails,
            ),
            (
                "core/object/files",
                "查看文件清单",
                InputKind::FileList,
                Run::ObjectDetails,
            ),
            (
                "core/object/copy-size",
                "复制图片尺寸",
                InputKind::Image,
                Run::CopyObject(ObjectCopy::ImageSize),
            ),
            (
                COPY_FILE_PATHS,
                "复制文件路径",
                InputKind::FileList,
                Run::CopyObject(ObjectCopy::FilePaths),
            ),
            (
                COPY_FILE_NAMES,
                "复制文件名",
                InputKind::FileList,
                Run::CopyObject(ObjectCopy::FileNames),
            ),
            (
                "core/object/reveal",
                "在资源管理器中定位",
                InputKind::FileList,
                Run::RevealLocalFile,
            ),
        ] {
            s.entries.push(Entry {
                id: id.into(),
                plugin: String::new(),
                title: title.into(),
                surfaces: vec![Surface::Launcher, Surface::Selection],
                rules: vec![(
                    if kind == InputKind::FileList {
                        Rule::Files(FileRule::Any)
                    } else {
                        Rule::Input(kind)
                    },
                    None,
                )],
                preview: None,
                run,
            });
        }
        s.entries.push(Entry {
            id: COPY_FILE_STEMS.into(),
            plugin: String::new(),
            title: "复制文件名（不含扩展名）".into(),
            surfaces: vec![Surface::Selection],
            rules: vec![(Rule::Files(FileRule::Stems), None)],
            preview: None,
            run: Run::CopyObject(ObjectCopy::FileStems),
        });
        s.entries.push(Entry {
            id: COPY_SELECTION_TEXT.into(),
            plugin: String::new(),
            title: "复制所选文本".into(),
            surfaces: vec![Surface::Selection],
            rules: vec![(Rule::Input(InputKind::Text), None)],
            preview: None,
            run: Run::CopyObject(ObjectCopy::SelectedText),
        });
        if s.enabled(ANYWHERE) {
            // Both composers also support explicit local copy without a provider.
            s.entries.push(Entry {
                id: ASK_ABOUT_SELECTION.into(),
                plugin: ANYWHERE.into(),
                title: "带上选区提问…".into(),
                surfaces: vec![Surface::Selection],
                rules: vec![(Rule::Input(InputKind::Text), None)],
                preview: None,
                run: Run::AskAboutSelection,
            });
            s.entries.push(Entry {
                id: HOME_CLIPBOARD_QUESTION.into(),
                plugin: ANYWHERE.into(),
                title: "用剪贴板背景提问…".into(),
                surfaces: vec![Surface::Launcher],
                rules: vec![(Rule::HomeClipboardQuestion, None)],
                preview: None,
                run: Run::AskAboutClipboard,
            });
        }
        let translation_plugin = TranslationBinding::plugin(settings);
        if translation_plugin.is_empty() || s.enabled(translation_plugin) {
            s.translation = TranslationBinding::from_settings(settings);
            let (home, panel, title, run) = if s.translation.is_some() {
                (
                    HOME_TRANSLATION,
                    PICK_TRANSLATION,
                    format!("AI 翻译 → {}", settings.target_language),
                    Run::Translation,
                )
            } else {
                (
                    HOME_TRANSLATION_SETUP,
                    PICK_TRANSLATION_SETUP,
                    "设置 AI 翻译连接…".into(),
                    Run::ConfigureTranslation,
                )
            };
            for (id, surface, rule) in [
                (panel, Surface::Selection, Rule::Any),
                (home, Surface::Launcher, Rule::HomeTranslation),
            ] {
                s.entries.push(Entry {
                    id: id.into(),
                    plugin: translation_plugin.into(),
                    title: title.clone(),
                    surfaces: vec![surface],
                    rules: vec![(rule, None)],
                    preview: None,
                    run: run.clone(),
                });
            }
        }
        if s.enabled(ANYWHERE) {
            for p in &settings.presets {
                if let Some(policy) = p.text_dispatch.filter(|_| p.web_url.is_none()) {
                    if text_preset_provider(settings, p.provider.as_deref()).is_ok() {
                        s.entries.extend(text_preset_entry(p, policy));
                    }
                    continue;
                }
                s.entries.push(builtin_entry(
                    ANYWHERE,
                    p.name.clone(),
                    &p.keyword,
                    Run::Preset(p.clone()),
                    true,
                ));
            }
        }
        if s.enabled(SHORTCUTS) {
            // This opens the bundled workbench, not a user command. Keep the
            // identity outside the user keyword namespace.
            if !matches!(&s.state, EnabledState::Invalid) {
                s.entries.push(Entry {
                    id: PICK_QUICK_WORKBENCH.into(),
                    plugin: SHORTCUTS.into(),
                    title: "打开快捷指令".into(),
                    surfaces: vec![Surface::Selection],
                    rules: vec![(Rule::Input(InputKind::None), None)],
                    preview: None,
                    run: Run::OpenQuickWorkbench,
                });
            }
            let counts = settings.shortcut_history_id_counts();
            for v in &settings.shortcuts {
                let history_id = v.history_id.clone().filter(|id| counts.get(id) == Some(&1));
                s.entries.push(shortcut_entry(v, history_id, &mut s.errors));
            }
        }
        let mut roots = vec![user_dir.join("plugins"), app_dir.join("bundled-plugins")];
        if roots[0] == roots[1] {
            roots.pop();
        }
        // Classify identities over both discovery roots before publishing any
        // external package or spending its share of the live action budget.
        struct Discovered {
            root: PathBuf,
            manifest: Manifest,
            #[cfg(any(windows, test))]
            revision: ExternalManifestRevision,
        }
        let reserved: HashSet<String> = s.packages.iter().map(|p| p.id.clone()).collect();
        let mut first_sources = BTreeMap::<String, String>::new();
        let mut ambiguous = HashSet::new();
        let mut discovered = Vec::new();
        for root in roots {
            let location = root.file_name().unwrap_or_default().to_string_lossy();
            let read = match std::fs::read_dir(&root) {
                Ok(read) => read,
                Err(e) if e.kind() == std::io::ErrorKind::NotFound => continue,
                Err(e) => {
                    s.errors.push(format!("无法读取 {location}：{e}"));
                    continue;
                }
            };
            let mut sorted: Vec<_> = read
                .flatten()
                .filter(|e| e.file_type().is_ok_and(|t| t.is_dir() && !t.is_symlink()))
                .take(128)
                .collect();
            sorted.sort_by_key(|e| e.file_name());
            for item in sorted {
                let root = item.path();
                let file = root.join("plugin.json");
                let folder = item.file_name();
                let source = format!("{location}/{}", folder.to_string_lossy());
                let problem = match file.symlink_metadata() {
                    Ok(m) if m.is_file() && !m.file_type().is_symlink() => None,
                    Ok(_) => Some("plugin.json 必须是普通文件，不能是链接或目录。".into()),
                    Err(e) if e.kind() == std::io::ErrorKind::NotFound => {
                        Some("缺少 plugin.json。请检查是否多解压了一层目录。".into())
                    }
                    Err(e) => Some(format!("无法读取 plugin.json：{e}")),
                };
                if let Some(problem) = problem {
                    s.errors.push(format!("{source}：{problem}"));
                    continue;
                }
                let raw = match self::read(&file) {
                    Ok(v) => v,
                    Err(e) => {
                        s.errors.push(format!("{source}：{e}"));
                        continue;
                    }
                };
                let parsed = manifest(&raw);
                // A parseable ID in a broken second manifest is still ambiguous.
                let id = match &parsed {
                    Ok(m) => Some(m.id.clone()),
                    Err(_) => extract_manifest_id_for_conflict(&raw),
                };
                if let Some(id) = id {
                    if reserved.contains(&id) || id.starts_with("qingdock.") {
                        s.errors
                            .push(format!("{source}：插件 ID 使用了保留前缀或内置 ID。"));
                        continue;
                    }
                    match first_sources.entry(id) {
                        std::collections::btree_map::Entry::Vacant(first) => {
                            first.insert(source.clone());
                        }
                        std::collections::btree_map::Entry::Occupied(first) => {
                            ambiguous.insert(first.key().clone());
                            s.errors.push(format!(
                                "{source}：插件 ID 重复（{}，与 {} 冲突）。已暂停此 ID 下的插件，请修正后刷新。",
                                first.key(), first.get(),
                            ));
                        }
                    }
                }
                match parsed {
                    Ok(manifest) => discovered.push(Discovered {
                        root,
                        manifest,
                        #[cfg(any(windows, test))]
                        revision: ExternalManifestRevision::new(&raw),
                    }),
                    Err(e) => s.errors.push(format!("{source}：{e}")),
                }
            }
        }
        for candidate in discovered {
            let Discovered {
                root, manifest: m, ..
            } = candidate;
            if ambiguous.contains(&m.id) {
                continue;
            }
            if s.packages.len() >= 128 {
                break;
            }
            #[cfg(any(windows, test))]
            s.external_revisions
                .insert(m.id.clone(), candidate.revision);
            s.package(&m, Some(root.clone()), false);
            if !s.enabled(&m.id) {
                continue;
            }
            let actions = (|| -> Res<Vec<Entry>> {
                if m.actions.is_empty() {
                    return Err("没有声明动作。".into());
                }
                if s.entries.len().saturating_add(m.actions.len()) > 256 {
                    return Err("启用的插件动作总数超过上限。".into());
                }
                let mut ids = HashSet::new();
                let mut out = vec![];
                for a in &m.actions {
                    if !ids.insert(&a.id) {
                        return Err("插件动作 ID 重复。".into());
                    }
                    out.push(entry(a, &m.id, &root)?);
                }
                Ok(out)
            })();
            match actions {
                Ok(v) => s.entries.extend(v),
                Err(e) => {
                    s.errors.push(format!("{}：{e}", m.name));
                    if let Some(row) = s.packages.last_mut() {
                        row.problem = Some(e);
                    }
                }
            }
        }
        // Host navigation is separate from the existing external action capacity.
        s.entries.push(Entry {
            id: "core/home/settings".into(),
            plugin: String::new(),
            title: "轻坞设置".into(),
            surfaces: vec![Surface::Launcher],
            rules: ["设置", "settings"]
                .map(|word| (Rule::Keyword(word.into()), None))
                .into(),
            preview: None,
            run: Run::OpenSettings,
        });
        if s.enabled(ANYWHERE) {
            s.entries.push(Entry {
                id: "core/home/anywhere-settings".into(),
                plugin: ANYWHERE.into(),
                title: "打开 AI Anywhere 设置".into(),
                surfaces: vec![Surface::Launcher],
                rules: vec![(
                    Rule::Regex(
                        Regex::new(r"(?i)\A(?:AI[ ]+)?Anywhere\z")
                            .expect("built-in Anywhere settings matcher"),
                        None,
                    ),
                    None,
                )],
                preview: None,
                run: Run::OpenAnywhereSettings,
            });
        }
        if !settings.action_aliases.is_empty() {
            for entry in &mut s.entries {
                if let Some(aliases) = settings.action_aliases.get(&entry.id) {
                    let applied = entry.apply_action_aliases(aliases);
                    if !applied.is_empty() {
                        s.action_aliases.insert(entry.id.clone(), applied);
                    }
                }
            }
        }
        s
    }
    fn package(&mut self, m: &Manifest, root: Option<PathBuf>, default_on: bool) {
        self.packages.push(Package {
            id: m.id.clone(),
            name: m.name.clone(),
            version: m.version.clone(),
            description: m.description.clone(),
            default_on,
            enabled: self.state.enabled(&m.id, default_on),
            root,
            problem: None,
        });
    }
    pub fn issue_details(&self) -> String {
        const MAX_LINES: usize = 32;
        let mut body = String::from("加载问题\n检查清单或目录后，点击「刷新插件」。\n\n");
        for issue in self.errors.iter().take(MAX_LINES) {
            body.push_str("• ");
            // Keep each issue readable; malformed manifests may contain control characters
            // or a very long unexpected field name in the parser diagnostic.
            body.extend(
                issue
                    .chars()
                    .take(420)
                    .map(|ch| if ch.is_control() { ' ' } else { ch }),
            );
            body.push('\n');
        }
        if self.errors.len() > MAX_LINES {
            body.push_str(&format!(
                "另有 {} 条。修正后刷新可查看剩余问题。",
                self.errors.len() - MAX_LINES
            ));
        }
        body
    }
    pub fn toggled_json(&self, id: &str) -> Res<String> {
        let p = self
            .packages
            .iter()
            .find(|p| p.id == id)
            .ok_or("找不到插件。")?;
        self.state.revision()?;
        let mut state = match &self.state {
            EnabledState::Saved { values, .. } => values.clone(),
            _ => BTreeMap::new(),
        };
        if !p.enabled == p.default_on {
            state.remove(id);
        } else {
            state.insert(id.into(), !p.enabled);
        }
        let raw = serde_json::to_string_pretty(&state).map_err(|e| e.to_string())?;
        if raw.len() as u64 > MANIFEST_MAX {
            return Err("插件启停配置超过 128 KiB。".into());
        }
        Ok(raw)
    }

    #[cfg(any(windows, test))]
    pub(crate) fn prepare_enabled_update(&self, user: &Path, id: &str) -> Res<EnabledUpdate<'_>> {
        let update = EnabledUpdate {
            expected: self.state.revision()?,
            json: self.toggled_json(id)?,
        };
        update.verify(user)?;
        Ok(update)
    }

    pub(crate) fn plugin_visible(&self, plugin: &str, surface: Surface) -> bool {
        self.visibility.allows(plugin, surface)
    }

    pub(crate) fn action_visible(&self, plugin: &str, id: &str, surface: Surface) -> bool {
        self.plugin_visible(plugin, surface)
            && (plugin.is_empty() || self.visibility.allows(id, surface))
    }

    #[cfg(windows)]
    pub(crate) fn action_visibility_preference(&self, id: &str, surface: Surface) -> bool {
        self.visibility.allows(id, surface)
    }

    #[cfg(windows)]
    pub(crate) fn can_edit_visibility(&self) -> bool {
        !matches!(self.visibility, Visibility::Invalid)
    }

    #[cfg(windows)]
    pub(crate) fn toggle_visibility(
        &mut self,
        user: &Path,
        plugin: &str,
        surface: Surface,
    ) -> Res<()> {
        self.toggle_visibility_key(user, plugin, plugin, surface)
    }

    #[cfg(windows)]
    pub(crate) fn toggle_action_visibility(
        &mut self,
        user: &Path,
        plugin: &str,
        id: &str,
        surface: Surface,
    ) -> Res<()> {
        if !id.contains('/')
            || !self.entries.iter().any(|item| {
                item.plugin == plugin && item.id == id && item.rules_for(surface).next().is_some()
            })
        {
            return Err("动作已改变或不支持此入口。".into());
        }
        self.toggle_visibility_key(user, plugin, id, surface)
    }

    #[cfg(windows)]
    fn toggle_visibility_key(
        &mut self,
        user: &Path,
        plugin: &str,
        key: &str,
        surface: Surface,
    ) -> Res<()> {
        if !self
            .packages
            .iter()
            .any(|p| p.id == plugin && p.enabled && p.problem.is_none())
        {
            return Err("请先选择已启用的插件。".into());
        }
        let revision = self.visibility.revision()?;
        let verify = || {
            if Visibility::read(user)?.revision()? != revision {
                return Err("插件入口配置已在外部修改，请先刷新插件。".into());
            }
            Ok(())
        };
        verify()?;
        let mut hidden = match &self.visibility {
            Visibility::Saved { hidden, .. } => hidden.clone(),
            _ => BTreeMap::new(),
        };
        let choice = hidden.entry(key.into()).or_default();
        match surface {
            Surface::Launcher => choice.hide_launcher = !choice.hide_launcher,
            Surface::Selection => choice.hide_selection = !choice.hide_selection,
        }
        if !choice.hide_launcher && !choice.hide_selection {
            hidden.remove(key);
        }
        let raw = serde_json::to_string_pretty(&hidden).map_err(|e| e.to_string())?;
        if raw.len() as u64 > MANIFEST_MAX {
            return Err("插件入口配置超过 128 KiB。".into());
        }
        std::fs::create_dir_all(user).map_err(|e| e.to_string())?;
        crate::native::save_json_checked(user, VISIBILITY_FILE, &raw, verify)?;
        self.visibility = Visibility::Saved { raw, hidden };
        Ok(())
    }

    #[cfg(any(windows, test))]
    pub(crate) fn visibility_on_disk(user: &Path, plugin: &str, surface: Surface) -> Res<bool> {
        if plugin.is_empty() {
            return Ok(true);
        }
        Ok(Visibility::read(user)?.allows(plugin, surface))
    }

    #[cfg(any(windows, test))]
    pub(crate) fn action_visibility_on_disk(
        user: &Path,
        plugin: &str,
        id: &str,
        surface: Surface,
    ) -> Res<bool> {
        if plugin.is_empty() {
            return Ok(true);
        }
        let visibility = Visibility::read(user)?;
        Ok(visibility.allows(plugin, surface) && visibility.allows(id, surface))
    }

    #[cfg(any(windows, test))]
    pub(crate) fn enabled_on_disk(user: &Path, id: &str, default: bool) -> Res<bool> {
        Ok(EnabledState::read(user)?.enabled(id, default))
    }

    #[cfg(any(windows, test))]
    fn action_aliases_on_disk(user: &Path) -> Res<BTreeMap<String, Vec<String>>> {
        let file = match std::fs::File::open(user.join("config.json")) {
            Ok(file) => file,
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => {
                return Ok(BTreeMap::new())
            }
            Err(error) => return Err(error.to_string()),
        };
        const MAX_CONFIG: u64 = 2 * 1024 * 1024;
        let mut raw = String::new();
        file.take(MAX_CONFIG + 1)
            .read_to_string(&mut raw)
            .map_err(|e| e.to_string())?;
        if raw.len() as u64 > MAX_CONFIG {
            return Err("配置文件超过 2 MiB。".into());
        }
        Ok(Settings::parse(&raw)?.action_aliases)
    }

    #[cfg(any(windows, test))]
    pub(crate) fn external_match_is_current(
        hit: &Match,
        input: &HostInput,
        kinds: &[ShellItemKind],
        user: &Path,
    ) -> Res<bool> {
        let root = match &hit.run {
            Run::External { root, .. } | Run::ExternalWindow { root, .. } => root,
            _ => return Ok(false),
        };
        if !Self::enabled_on_disk(user, &hit.plugin, false)?
            || !Self::action_visibility_on_disk(user, &hit.plugin, &hit.id, hit.surface)?
        {
            return Ok(false);
        }
        let file = root.join("plugin.json");
        if !file
            .symlink_metadata()
            .is_ok_and(|meta| meta.file_type().is_file())
        {
            return Ok(false);
        }
        Self::external_manifest_matches_for_user(hit, input, kinds, &read(&file)?, user)
    }

    #[cfg(any(windows, test))]
    pub(crate) fn external_manifest_matches_for_user(
        hit: &Match,
        input: &HostInput,
        kinds: &[ShellItemKind],
        raw: &str,
        user: &Path,
    ) -> Res<bool> {
        let aliases = if hit.surface == Surface::Launcher {
            Some(Self::action_aliases_on_disk(user)?)
        } else {
            None
        };
        Self::external_manifest_matches_with_aliases(hit, input, kinds, raw, aliases.as_ref())
    }

    #[cfg(any(windows, test))]
    fn external_manifest_matches_with_aliases(
        hit: &Match,
        input: &HostInput,
        kinds: &[ShellItemKind],
        raw: &str,
        aliases: Option<&BTreeMap<String, Vec<String>>>,
    ) -> Res<bool> {
        let root = match &hit.run {
            Run::External { root, .. } | Run::ExternalWindow { root, .. } => root,
            _ => return Ok(false),
        };
        let package = manifest(raw)?;
        if package.id != hit.plugin {
            return Ok(false);
        }
        let mut ids = HashSet::new();
        let mut entries = Vec::new();
        for action in &package.actions {
            if !ids.insert(&action.id) {
                return Ok(false);
            }
            let mut compiled = entry(action, &package.id, root)?;
            if let Some(list) = aliases.and_then(|map| map.get(&compiled.id)) {
                compiled.apply_action_aliases(list);
            }
            entries.push(compiled);
        }
        let registry = Self {
            entries,
            ..Self::default()
        };
        Ok(registry
            .query_with_kinds(hit.surface, input, false, kinds, None, None)
            .contains(hit))
    }

    pub fn action_supports(&self, id: &str, surface: Surface) -> bool {
        self.entries.iter().any(|entry| {
            entry.id == id
                && self.action_visible(&entry.plugin, id, surface)
                && entry.rules_for(surface).next().is_some()
        })
    }
    #[cfg(any(windows, test))]
    pub(crate) fn supports_launcher_text(&self, hit: &Match) -> bool {
        self.entries.iter().any(|entry| {
            entry.id == hit.id && entry.plugin == hit.plugin && entry.supports_launcher_text()
        })
    }

    #[cfg(any(windows, test))]
    pub(crate) fn external_process_history_eligible(&self, plugin: &str, action: &str) -> bool {
        // Only a loaded, unambiguous, enabled v1 Process can keep pending
        // credit. Entry visibility is discovery-only, not plugin enablement.
        self.external_revisions.contains_key(plugin)
            && self.entries.iter().any(|entry| {
                entry.plugin == plugin
                    && entry.supports_launcher_text()
                    && matches!(&entry.run, Run::External { action: id, .. } if id == action)
            })
    }

    #[cfg(any(windows, test))]
    pub(crate) fn shortcut_history_eligible(&self, id: &str) -> bool {
        self.entries.iter().any(|entry| {
            matches!(&entry.run, Run::Shortcut(shortcut) if shortcut.history_id.as_deref() == Some(id))
                && entry.rules_for(Surface::Launcher).any(|rule| matches!(rule, Rule::Keyword(_)))
        })
    }

    #[cfg(any(windows, test))]
    pub(crate) fn external_manifest_revision(
        &self,
        plugin: &str,
    ) -> Option<ExternalManifestRevision> {
        self.external_revisions.get(plugin).copied()
    }

    #[cfg(any(windows, test))]
    pub(crate) fn external_declaration_snapshot(
        &self,
        plugin: &str,
    ) -> Res<ExternalDeclarationSnapshot> {
        let package = self
            .packages
            .iter()
            .find(|p| p.id == plugin)
            .ok_or("找不到插件。")?;
        let root = package.root.clone().ok_or("这不是外部插件。")?;
        let revision = self
            .external_manifest_revision(plugin)
            .ok_or("插件 ID 存在冲突，无法确认清单声明。")?;
        let visibility = [Surface::Launcher, Surface::Selection].map(|surface| {
            (!matches!(self.visibility, Visibility::Invalid))
                .then(|| self.plugin_visible(plugin, surface))
        });
        let registered_ids = self
            .entries
            .iter()
            .filter(|entry| entry.plugin == plugin)
            .map(|entry| entry.id.clone())
            .collect();
        let action_visibility = self
            .entries
            .iter()
            .filter(|entry| entry.plugin == plugin)
            .map(|entry| {
                (
                    entry.id.clone(),
                    [Surface::Launcher, Surface::Selection]
                        .map(|surface| self.visibility.allows(&entry.id, surface)),
                )
            })
            .collect();
        Ok(ExternalDeclarationSnapshot {
            id: plugin.into(),
            root,
            revision,
            enabled: package.enabled,
            visibility,
            action_visibility,
            registered_ids,
        })
    }

    pub(crate) fn action_titles<'a>(&'a self, plugin: &'a str) -> impl Iterator<Item = &'a str> {
        self.entries
            .iter()
            .filter(move |entry| entry.plugin == plugin)
            .take(64)
            .map(|entry| entry.title.as_str())
    }

    #[cfg(windows)]
    pub(crate) fn managed_actions<'a>(
        &'a self,
        plugin: &'a str,
    ) -> impl Iterator<Item = ManagedAction<'a>> {
        self.entries
            .iter()
            .filter(move |entry| entry.plugin == plugin && entry.id.contains('/'))
            .map(move |entry| ManagedAction {
                id: entry.id.as_str(),
                title: entry.title.as_str(),
                surfaces: [Surface::Launcher, Surface::Selection]
                    .map(|surface| entry.rules_for(surface).next().is_some()),
                supports_alias: entry.supports_launcher_alias(),
                supports_hotkey: entry.supports_action_hotkey(),
                aliases: self.action_aliases(&entry.id),
            })
    }

    pub(crate) fn action_aliases(&self, id: &str) -> &[String] {
        self.action_aliases.get(id).map_or(&[], Vec::as_slice)
    }

    #[cfg(any(windows, test))]
    pub(crate) fn action_alias_conflict(
        &self,
        target_id: &str,
        aliases: &[String],
    ) -> Option<(String, String)> {
        for alias in aliases {
            for entry in &self.entries {
                if entry.id == target_id || !entry.surfaces.contains(&Surface::Launcher) {
                    continue;
                }
                let clash = entry.rules_for(Surface::Launcher).any(|rule| match rule {
                    Rule::Keyword(word) | Rule::Alias(word) | Rule::PresetText(word) => {
                        word.eq_ignore_ascii_case(alias)
                    }
                    _ => false,
                });
                if clash {
                    return Some((alias.clone(), entry.title.clone()));
                }
            }
        }
        None
    }

    #[cfg(any(windows, test))]
    pub(crate) fn action_hotkey_target(&self, id: &str) -> Option<ActionHotkeyTarget> {
        let entry = self
            .entries
            .iter()
            .find(|entry| entry.id == id && !entry.plugin.is_empty())?;
        if !self.enabled(&entry.plugin) {
            return None;
        }
        if matches!(entry.run, Run::OpenQuickWorkbench) {
            return self
                .quick_workbench_enabled()
                .then_some(ActionHotkeyTarget::OpenQuickWorkbench);
        }
        if !entry.surfaces.contains(&Surface::Launcher)
            || !self.action_visible(&entry.plugin, &entry.id, Surface::Launcher)
        {
            return None;
        }
        match &entry.run {
            Run::OpenAnywhereSettings => Some(ActionHotkeyTarget::OpenAnywhereSettings),
            Run::OpenConversation => Some(ActionHotkeyTarget::OpenConversation),
            Run::OpenSettings => Some(ActionHotkeyTarget::OpenSettings),
            Run::System => Some(ActionHotkeyTarget::System),
            Run::OpenQuickWorkbench => Some(ActionHotkeyTarget::OpenQuickWorkbench),
            _ => {
                let query = if let Some(alias) = self.action_aliases(&entry.id).first() {
                    if entry.alias_takes_text() {
                        format!(">{alias} ")
                    } else {
                        format!(">{alias}")
                    }
                } else if let Some(word) =
                    entry
                        .rules_for(Surface::Launcher)
                        .find_map(|rule| match rule {
                            Rule::Keyword(word) | Rule::PresetText(word) | Rule::Alias(word) => {
                                Some(word.as_str())
                            }
                            _ => None,
                        })
                {
                    if entry.alias_takes_text() {
                        format!(">{word} ")
                    } else {
                        format!(">{word}")
                    }
                } else if entry
                    .rules_for(Surface::Launcher)
                    .any(|rule| matches!(rule, Rule::HomeTranslation))
                {
                    ">fy ".into()
                } else if entry
                    .rules_for(Surface::Launcher)
                    .any(|rule| matches!(rule, Rule::HomeClipboardQuestion))
                {
                    "剪贴板".into()
                } else {
                    ">".into()
                };
                Some(ActionHotkeyTarget::LauncherQuery {
                    plugin: entry.plugin.clone(),
                    id: entry.id.clone(),
                    title: entry.title.clone(),
                    query,
                })
            }
        }
    }

    #[cfg(any(windows, test))]
    pub(crate) fn action_is_enabled_for_hotkey(&self, id: &str) -> bool {
        self.action_hotkey_target(id).is_some()
    }

    pub fn action_catalog(&self, plugin: &str) -> Vec<String> {
        // These are deliberate empty-context entry points, not the blank Home
        // dashboard. Ask the actual matcher, including its payload guards.
        let browse = self.query_input(Surface::Launcher, &HostInput::None, true);
        let no_selection = self.query_pick(&HostInput::None, &[]);
        self.entries
            .iter()
            .filter(|entry| entry.plugin == plugin)
            .take(64)
            .map(|entry| {
                let mut lines = vec![entry.title.clone()];
                for (surface, caption, empty_hits, empty_label) in [
                    (Surface::Launcher, "主页", &browse, "输入 > 浏览"),
                    (Surface::Selection, "超级面板", &no_selection, "无选区"),
                ] {
                    if !self.action_visible(plugin, &entry.id, surface) {
                        lines.push(format!("{caption}：已隐藏"));
                        continue;
                    }
                    let mut rules = Vec::new();
                    for rule in entry.rules_for(surface) {
                        // Object and input-kind rules return an empty payload.
                        if entry.needs_url_payload()
                            && matches!(rule, Rule::Input(_) | Rule::Files(_))
                        {
                            continue;
                        }
                        let label = match rule {
                            Rule::HomeTranslation => "输入 >fy 加正文并选择动作".into(),
                            Rule::HomeClipboardQuestion => "搜索「剪贴板」并选择动作".into(),
                            Rule::Keyword(word) if entry.needs_url_payload() => {
                                format!("关键字 {word} 加网址")
                            }
                            Rule::Keyword(word) => format!("关键字 {word}"),
                            Rule::Alias(word) => format!("查询别名 {word}"),
                            Rule::Regex(_, _) if entry.needs_url_payload() => {
                                "正则提取有效网址".into()
                            }
                            Rule::Regex(pattern, capture) => match capture {
                                Some(group) => {
                                    format!("正则 {}，取捕获组 {group}", pattern.as_str())
                                }
                                None => format!("正则 {}", pattern.as_str()),
                            },
                            Rule::Url => "有效网页地址".into(),
                            Rule::Any if entry.needs_url_payload() => "有效网页地址".into(),
                            Rule::Any | Rule::PresetText(_) | Rule::Input(InputKind::Text) => {
                                if surface == Surface::Launcher {
                                    "输入文字".into()
                                } else {
                                    "选中文字".into()
                                }
                            }
                            Rule::Featured | Rule::Input(InputKind::None) => continue,
                            Rule::Input(InputKind::Image) => "图片".into(),
                            Rule::Input(InputKind::FileList) | Rule::Files(FileRule::Any) => {
                                "文件或文件夹".into()
                            }
                            Rule::Files(FileRule::Stems) => "带扩展名的文件".into(),
                            Rule::Files(FileRule::ShortcutExtensions(exts)) => exts.join(" / "),
                            #[cfg(test)]
                            Rule::Files(FileRule::Extensions(exts)) => exts.join(" / "),
                        };
                        if !rules.contains(&label) {
                            rules.push(label);
                        }
                    }
                    if empty_hits
                        .iter()
                        .any(|hit| hit.id == entry.id && hit.run == entry.run)
                    {
                        rules.push(empty_label.into());
                    }
                    let conditions = if rules.is_empty() {
                        "不提供".into()
                    } else {
                        rules.join(" / ")
                    };
                    lines.push(format!("{caption}：{conditions}"));
                }
                lines.join("\n")
            })
            .collect()
    }
    pub fn enabled(&self, id: &str) -> bool {
        self.packages.iter().any(|p| p.id == id && p.enabled)
    }
    #[cfg(test)]
    pub fn query(&self, surface: Surface, text: &str, command_only: bool) -> Vec<Match> {
        let Ok(input) = (if text.trim().is_empty() {
            Ok(HostInput::None)
        } else {
            HostInput::text(text)
        }) else {
            return vec![];
        };
        self.query_input(surface, &input, command_only)
    }
    // Recheck only the selected package and its state at authorization time.
    #[cfg(any(windows, test))]
    pub(crate) fn check_url_sample(
        root: &Path,
        state: &str,
        raw: &str,
        surface: Surface,
        input: &HostInput,
    ) -> Res<Match> {
        let state = parse_enabled_state_json(state)?;
        let package = manifest(raw)?;
        if package.id != "example.url-inspect" || state.get(&package.id) != Some(&true) {
            return Err("网址拆解插件未启用。".into());
        }
        let mut actions = package
            .actions
            .iter()
            .filter(|action| action.id == "inspect");
        let action = actions.next().ok_or("网址拆解动作已移除。")?;
        if actions.next().is_some() {
            return Err("网址拆解动作 ID 重复。".into());
        }
        let entry = entry(action, &package.id, root)?;
        let registry = Self {
            entries: vec![entry],
            ..Self::default()
        };
        registry
            .query_input(surface, input, false)
            .pop()
            .ok_or_else(|| "网址拆解动作已不匹配。".into())
    }

    pub fn query_input(
        &self,
        surface: Surface,
        input: &HostInput,
        command_only: bool,
    ) -> Vec<Match> {
        self.query_with_kinds(surface, input, command_only, &[], None, None)
    }

    #[cfg(any(windows, test))]
    pub(crate) fn query_home_vision(
        &self,
        settings: &Settings,
        scope: HomeVisionScope,
        filter: &str,
        identity: impl Fn(&str, usize) -> String,
    ) -> Vec<(String, HomeVisionMatch)> {
        self.query_home_vision_ranked(settings, scope, filter, None, identity, |_| None)
    }

    #[cfg(any(windows, test))]
    pub(crate) fn query_home_vision_question(
        &self,
        settings: &Settings,
        scope: HomeVisionScope,
        frozen: Option<&[HomeVisionMatch]>,
        identity: impl Fn(&str, usize) -> String,
        recent: impl Fn(&Preset) -> Option<usize>,
    ) -> Vec<(String, HomeVisionMatch)> {
        // The question is payload, not a preset filter.
        self.query_home_vision_ranked(settings, scope, "", frozen, identity, recent)
    }

    #[cfg(any(windows, test))]
    fn query_home_vision_ranked(
        &self,
        settings: &Settings,
        scope: HomeVisionScope,
        filter: &str,
        frozen: Option<&[HomeVisionMatch]>,
        identity: impl Fn(&str, usize) -> String,
        recent: impl Fn(&Preset) -> Option<usize>,
    ) -> Vec<(String, HomeVisionMatch)> {
        if !self.enabled(ANYWHERE) || !self.plugin_visible(ANYWHERE, Surface::Launcher) {
            return Vec::new();
        }
        let mut ids = BTreeMap::new();
        for preset in &settings.presets {
            *ids.entry(anywhere_preset_id(&preset.keyword))
                .or_insert(0usize) += 1;
        }
        let mut labels = BTreeMap::new();
        let mut rows = Vec::new();
        for preset in &settings.presets {
            let Some(dispatch) = preset.text_dispatch else {
                continue;
            };
            let verb = match dispatch.mode {
                core::TextDispatchMode::Compose => "打开图片草稿",
                core::TextDispatchMode::Direct if scope == HomeVisionScope::QuestionAndImage => {
                    "直接发送图片"
                }
                core::TextDispatchMode::Direct => continue,
            };
            let Some(target) = settings.question_image_target(preset) else {
                continue;
            };
            let label = format!(
                "{} [{}] · {verb}",
                identity(&preset.name, 60),
                identity(&preset.keyword, 26)
            );
            let key = label.to_lowercase();
            *labels.entry(key.clone()).or_insert(0usize) += 1;
            rows.push((
                label,
                key,
                anywhere_preset_id(&preset.keyword),
                preset,
                target,
            ));
        }
        // Check ambiguity before filtering so a hidden collision cannot become
        // actionable just because a filter matched text outside the label.
        let filter = filter.trim().to_lowercase();
        let mut rows = rows
            .into_iter()
            .filter_map(|(label, key, id, preset, target)| {
                if ids.get(&id) != Some(&1)
                    || labels.get(&key) != Some(&1)
                    || !self.action_visible(ANYWHERE, &id, Surface::Launcher)
                {
                    return None;
                }
                // A pasted draft may authorize only its original exact matches.
                // Intersect before taking the ranked shortlist, so ungranted
                // history cannot take one of the permitted slots.
                if frozen.is_some_and(|grants| {
                    !grants.iter().any(|grant| {
                        grant.id == id && &grant.preset == preset && grant.target == target
                    })
                }) {
                    return None;
                }
                let rank = if filter.is_empty() {
                    0
                } else {
                    let keyword = preset.keyword.to_lowercase();
                    let name = preset.name.to_lowercase();
                    if keyword == filter {
                        0
                    } else if name == filter {
                        1
                    } else if key.contains(&filter)
                        || name.contains(&filter)
                        || keyword.contains(&filter)
                    {
                        2
                    } else {
                        return None;
                    }
                };
                Some((rank, (label, id, preset, target)))
            })
            .collect::<Vec<_>>();
        // Exact filter tiers still take precedence. With no filter (typed
        // question), every admitted preset shares the same match tier.
        rows.sort_by_cached_key(|(rank, (_, _, preset, _))| {
            (*rank, crate::launcher_history::sort_key(recent(preset), 0))
        });
        // Clone only the shortlisted presets, not all saved system prompts.
        rows.into_iter()
            .take(40)
            .map(|(_, (label, id, preset, target))| {
                (
                    label,
                    HomeVisionMatch {
                        id,
                        preset: preset.clone(),
                        target,
                    },
                )
            })
            .collect()
    }

    #[cfg(any(windows, test))]
    pub(crate) fn quick_workbench_enabled(&self) -> bool {
        self.state.revision().is_ok() && self.enabled(SHORTCUTS)
    }

    #[cfg(any(windows, test))]
    pub(crate) fn query_quick_workbench(
        &self,
        input: &HostInput,
        command_only: bool,
    ) -> Vec<QuickWorkbenchMatch> {
        let kind = input.kind();
        if !self.quick_workbench_enabled() || !matches!(kind, InputKind::None | InputKind::Text) {
            return Vec::new();
        }
        self.score_entries(
            QueryScope::QuickWorkbench,
            input,
            command_only,
            &[],
            None,
            None,
        )
        .into_iter()
        .filter_map(|hit| {
            let Run::Shortcut(command) = &hit.entry.run else {
                return None;
            };
            Some(QuickWorkbenchMatch {
                id: hit.entry.id.clone(),
                score: hit.score,
                input_kind: kind,
                command: command.clone(),
                input: hit.input.into(),
            })
        })
        .collect()
    }

    #[cfg(any(windows, test))]
    pub(crate) fn query_launcher_input(
        &self,
        input: &HostInput,
        command_only: bool,
        raw: &str,
    ) -> Vec<Match> {
        let translation_body =
            if command_only && input.as_text() == Some(launcher_text_query(raw).0) {
                home_translation_body(raw)
            } else {
                None
            };
        let (normalized, explicit_command) = launcher_text_query(raw);
        let exact_text = (input.as_text() == Some(normalized))
            .then_some((raw, command_only && explicit_command));
        self.query_with_kinds(
            Surface::Launcher,
            input,
            command_only,
            &[],
            translation_body,
            exact_text,
        )
    }

    pub(crate) fn query_pick(&self, input: &HostInput, kinds: &[ShellItemKind]) -> Vec<Match> {
        self.query_with_kinds(Surface::Selection, input, false, kinds, None, None)
    }

    fn query_with_kinds(
        &self,
        surface: Surface,
        input: &HostInput,
        command_only: bool,
        kinds: &[ShellItemKind],
        translation_body: Option<&str>,
        launcher_exact_text: Option<(&str, bool)>,
    ) -> Vec<Match> {
        let kind = input.kind();
        let t = input.as_text().unwrap_or("").trim();
        self.score_entries(
            QueryScope::Host(surface),
            input,
            command_only,
            kinds,
            translation_body,
            launcher_exact_text,
        )
        .into_iter()
        .map(
            |ScoredEntry {
                 entry,
                 score,
                 input,
                 rule,
             }| Match {
                id: entry.id.clone(),
                score,
                title: entry.title.clone(),
                plugin: entry.plugin.clone(),
                // The text may make these eligible, but isn't an input
                // to either the config page or an external window.
                input: if matches!(
                    entry.run,
                    Run::ExternalWindow { .. } | Run::ConfigureTranslation
                ) {
                    String::new()
                } else {
                    input.to_owned()
                },
                preview: entry
                    .preview
                    .as_ref()
                    .and_then(|p| p.resolve(if input.is_empty() { t } else { input })),
                input_kind: kind,
                rule: match (rule, &entry.run) {
                    (Rule::Files(rule), _) => MatchRule::Files(rule.clone()),
                    (_, Run::Shortcut(command))
                        if surface == Surface::Launcher
                            && matches!(kind, InputKind::None | InputKind::Text) =>
                    {
                        MatchRule::HomeShortcut(HomeShortcutText::from_winner(
                            rule,
                            input,
                            score,
                            &command.keyword,
                        ))
                    }
                    _ => MatchRule::Ordinary,
                },
                run: entry.run.clone(),
                surface,
            },
        )
        .collect()
    }

    fn score_entries<'entry, 'input>(
        &'entry self,
        scope: QueryScope,
        input: &'input HostInput,
        command_only: bool,
        kinds: &[ShellItemKind],
        translation_body: Option<&'input str>,
        launcher_exact_text: Option<(&'input str, bool)>,
    ) -> Vec<ScoredEntry<'entry, 'input>> {
        let surface = scope.rule_surface();
        let kind = input.kind();
        let raw = input.as_text().unwrap_or("");
        let t = raw.trim();
        let selection_text = if surface == Surface::Selection {
            raw
        } else {
            t
        };
        let (head, tail) = core::split_command(t);
        let mut result = vec![];
        for a in &self.entries {
            let visible = match scope {
                QueryScope::Host(surface) => self.action_visible(&a.plugin, &a.id, surface),
                #[cfg(any(windows, test))]
                QueryScope::QuickWorkbench => {
                    a.plugin == SHORTCUTS && matches!(a.run, Run::Shortcut(_))
                }
            };
            if !visible
                || !a.surfaces.contains(&surface)
                || (command_only
                    && a.plugin.is_empty()
                    && !matches!(a.run, Run::Translation | Run::ConfigureTranslation))
                || (matches!(a.run, Run::RevealLocalFile)
                    && crate::local_reveal::candidate(input).is_none())
            {
                continue;
            }
            let mut best: Option<(i32, &str, &Rule)> = None;
            for r in a.rules_for(surface) {
                let res = match r {
                    Rule::Keyword(k) if !head.is_empty() && head.eq_ignore_ascii_case(k) => {
                        Some((EXACT_KEYWORD_SCORE, tail))
                    }
                    Rule::Keyword(k) if !head.is_empty() && tail.is_empty() => {
                        let a = core::rank(k, head).max(core::rank(&a.title, head));
                        (a >= 0).then_some((a, ""))
                    }
                    Rule::Alias(k) if !head.is_empty() && tail.is_empty() => {
                        if head.eq_ignore_ascii_case(k) {
                            Some((EXACT_KEYWORD_SCORE, ""))
                        } else {
                            let score = core::rank(k, head);
                            (score >= 0).then_some((score, ""))
                        }
                    }
                    Rule::Regex(p, g) if !t.is_empty() => p.captures(t).and_then(|v| {
                        if let Some(i) = g {
                            v.get(*i)
                                .filter(|x| !x.as_str().trim().is_empty())
                                .map(|x| (130, x.as_str()))
                        } else {
                            Some((130, selection_text))
                        }
                    }),
                    Rule::Url if !t.is_empty() && !t.chars().any(char::is_whitespace) => {
                        url::Url::parse(t)
                            .ok()
                            .filter(|u| {
                                matches!(u.scheme(), "http" | "https") && u.host().is_some()
                            })
                            .map(|_| (135, t))
                    }
                    Rule::PresetText(keyword) if kind == InputKind::Text && !t.is_empty() => {
                        let (exact, explicit_command) = launcher_exact_text.unwrap_or((raw, false));
                        // Unlike the global command search, only a literal
                        // adjacent > plus THIS alias is a text locator. Preserve
                        // quotes, nested markers, whitespace and other aliases.
                        let body = if surface == Surface::Launcher && explicit_command {
                            exact_text_preset_body(exact, keyword)
                        } else {
                            None
                        };
                        if let Some(body) = body {
                            (!body.trim().is_empty()).then_some((EXACT_KEYWORD_SCORE, body))
                        } else {
                            let score = match surface {
                                Surface::Selection => 65,
                                Surface::Launcher if head.eq_ignore_ascii_case(keyword) => {
                                    EXACT_KEYWORD_SCORE
                                }
                                Surface::Launcher => 25,
                            };
                            Some((score, exact))
                        }
                    }
                    Rule::Any if !t.is_empty() => Some((
                        if surface == Surface::Selection {
                            65
                        } else {
                            25
                        },
                        selection_text,
                    )),
                    Rule::HomeTranslation => translation_body.map(|body| (125, body)),
                    Rule::HomeClipboardQuestion
                        if surface == Surface::Launcher
                            && kind == InputKind::Text
                            && home_clipboard_question_keyword(t) =>
                    {
                        Some((110, ""))
                    }
                    // The generic text copy should not displace an existing text
                    // action as the initial selection unless explicitly pinned.
                    Rule::Input(InputKind::Text) if kind == InputKind::Text && !t.is_empty() => {
                        let score = if matches!(a.run, Run::AskAboutSelection) {
                            63
                        } else {
                            64
                        };
                        Some((score, ""))
                    }
                    Rule::Input(k) if *k == kind && kind != InputKind::Text => Some((105, "")),
                    Rule::Files(rule) => rule.score(input, kinds).map(|score| (score, "")),
                    Rule::Featured if kind == InputKind::None => {
                        Some((if command_only { 65 } else { 30 }, ""))
                    }
                    _ => None,
                };
                if let Some((score, input)) = res {
                    if best.is_none_or(|x| x.0 < score) {
                        best = Some((score, input, r));
                    }
                }
            }
            if let Some((score, input, rule)) = best {
                if a.needs_url_payload() && crate::url_input::parse(input).is_none() {
                    continue;
                }
                let score = match (&a.run, scope) {
                    (Run::Translation, QueryScope::Host(Surface::Selection)) => score + 42,
                    (Run::ConfigureTranslation, QueryScope::Host(Surface::Selection)) => score - 8,
                    _ => score,
                };
                result.push(ScoredEntry {
                    entry: a,
                    score,
                    input,
                    rule,
                });
            }
        }
        // An actually eligible existing exact keyword keeps its established meaning.
        // Do not treat broad, fuzzy, or currently invisible rules as collisions.
        if result.iter().any(|m| m.score == EXACT_KEYWORD_SCORE) {
            if translation_body.is_some() {
                result.retain(|m| {
                    m.entry.id != HOME_TRANSLATION && m.entry.id != HOME_TRANSLATION_SETUP
                });
            }
            if matches!(scope, QueryScope::Host(Surface::Launcher)) {
                result.retain(|m| m.entry.id != HOME_CLIPBOARD_QUESTION);
            }
        }
        // A legacy sys shortcut overrides only the exact launcher command.
        // Keep this ahead of pin scoring and keep filesystem validation in execution.
        if matches!(scope, QueryScope::Host(Surface::Launcher))
            && head.eq_ignore_ascii_case("sys")
            && result.iter().any(|m| match &m.entry.run {
                Run::Shortcut(shortcut) => {
                    shortcut.keyword.eq_ignore_ascii_case("sys")
                        && !shortcut.name.trim().is_empty()
                        && core::supported_shortcut(Path::new(&shortcut.path))
                }
                _ => false,
            })
        {
            result
                .retain(|m| m.entry.id != SYSTEM_RESOURCE || !matches!(&m.entry.run, Run::System));
        }
        result.sort_by_key(|m| std::cmp::Reverse(m.score));
        result
    }
}
pub(crate) const HOME_TRANSLATION: &str = "core/home/translate";
pub(crate) const PICK_TRANSLATION: &str = "core/panel/translate";
pub(crate) const HOME_TRANSLATION_SETUP: &str = "core/home/configure-translation";
pub(crate) const PICK_TRANSLATION_SETUP: &str = "core/panel/configure-translation";
pub(crate) const HOME_CLIPBOARD_QUESTION: &str = "core/home/clipboard-question";
pub(crate) const ASK_ABOUT_SELECTION: &str = "core/panel/ask-about-selection";
pub(crate) const PICK_QUICK_WORKBENCH: &str = "core/panel/open-quick-workbench";
pub(crate) const COPY_FILE_PATHS: &str = "core/object/copy-paths";
pub(crate) const COPY_FILE_NAMES: &str = "core/object/copy-names";
pub(crate) const COPY_FILE_STEMS: &str = "core/object/copy-file-stems";
pub(crate) const COPY_SELECTION_TEXT: &str = "core/object/copy-selection-text";
pub(crate) const SYSTEM_RESOURCE: &str = "core/sys";
pub(crate) const URL_INSPECT: &str = "example.url-inspect/inspect";

#[cfg(test)]
fn read_manifest(path: &Path) -> Res<Manifest> {
    manifest(&read(path)?)
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct ValidatedPackage {
    pub id: String,
    pub name: String,
    pub action_paths: Vec<PathBuf>,
}

/// Validate a raw UTF-8 plugin.json manifest and all v1 action/path rules
/// without executing any program or probing files outside the package.
pub(crate) fn validate_package_manifest(raw: &str, root: &Path) -> Res<ValidatedPackage> {
    let m = manifest(raw)?;
    if m.id.starts_with("qingdock.") {
        return Err("插件 ID 不能使用保留前缀 qingdock.。".into());
    }
    if m.actions.is_empty() {
        return Err("插件清单没有声明动作。".into());
    }
    let mut ids = HashSet::new();
    let mut action_paths = Vec::with_capacity(m.actions.len());
    for a in &m.actions {
        if !ids.insert(&a.id) {
            return Err("插件动作 ID 重复。".into());
        }
        let compiled = entry(a, &m.id, root)?;
        match compiled.run {
            Run::External { path, .. } | Run::ExternalWindow { path, .. } => {
                action_paths.push(path);
            }
            _ => return Err("外部插件动作配置无效。".into()),
        }
    }
    Ok(ValidatedPackage {
        id: m.id,
        name: m.name,
        action_paths,
    })
}

/// Extract a plugin ID for duplicate-ID protection even if an already-installed
/// package is disabled or has a partially broken manifest.
pub(crate) fn extract_manifest_id_for_conflict(raw: &str) -> Option<String> {
    if let Ok(m) = manifest(raw) {
        return Some(m.id);
    }
    let value: serde_json::Value = serde_json::from_str(raw.trim_start_matches('\u{feff}')).ok()?;
    let id = value.get("Id")?.as_str()?.trim();
    ident(id).then(|| id.to_string())
}

/// Shared UTF-8 JSON policy for discovery, import and execution checks.
pub(crate) fn parse_enabled_state_json(raw: &str) -> Res<BTreeMap<String, bool>> {
    if raw.len() as u64 > MANIFEST_MAX {
        return Err("插件启停配置超过 128 KiB。".into());
    }
    let json = raw.strip_prefix('\u{feff}').unwrap_or(raw);
    serde_json::from_str(json).map_err(|error| {
        format!(
            "插件启停配置不是有效的启停映射（第 {} 行，第 {} 列）。",
            error.line(),
            error.column(),
        )
    })
}

#[cfg(test)]
mod tests {
    #[test]
    fn home_finds_settings_without_displacing_the_empty_dashboard() {
        let settings = Settings::default();
        let dir = Path::new("synthetic-home-settings");
        let registry = Registry::load(&settings, dir, dir);
        for query in ["设置", "settings"] {
            let input = HostInput::text(query).unwrap();
            assert!(registry
                .query_input(Surface::Launcher, &input, false)
                .iter()
                .any(|hit| hit.plugin.is_empty() && hit.run == Run::OpenSettings));
        }
        assert!(!registry
            .query_input(Surface::Launcher, &HostInput::None, false)
            .iter()
            .any(|hit| hit.run == Run::OpenSettings));
        let anywhere = HostInput::text("AI Anywhere").unwrap();
        assert!(registry
            .query_input(Surface::Launcher, &anywhere, false)
            .iter()
            .any(|hit| hit.plugin == ANYWHERE && hit.run == Run::OpenAnywhereSettings));
        assert!(!registry
            .query_pick(&anywhere, &[])
            .iter()
            .any(|hit| hit.run == Run::OpenAnywhereSettings));
    }

    #[test]
    fn shortcut_trial_uses_checked_surface_input_and_latest_program_fields() {
        let settings = Settings::parse(
            r#"{"Shortcuts":[
            {"Name":"回显","Keyword":"echo","Path":"old.ps1","UseInput":true,"Confirm":false}
        ]}"#,
        )
        .unwrap();
        let mut draft = settings.shortcuts[0].clone();
        let sample = "echo 苹果";
        let checked = CheckedShortcutSample::check(&draft, sample).unwrap();
        draft.path = "new.ps1".into();
        draft.args = vec!["--trial".into()];

        assert_eq!(
            checked.input(&draft, sample, Surface::Launcher),
            Some("苹果")
        );
        assert_eq!(
            checked.input(&draft, sample, Surface::Selection),
            Some(sample)
        );
        assert_eq!(checked.input(&draft, "echo 梨", Surface::Selection), None);
        draft.use_input = false;
        assert_eq!(checked.input(&draft, sample, Surface::Selection), None);
        draft.use_input = true;
        draft.keyword = "other".into();
        assert_eq!(checked.input(&draft, sample, Surface::Selection), None);
    }

    #[test]
    fn ambiguous_shortcut_history_ids_do_not_remove_candidates() {
        let settings = Settings::parse(r#"{"Shortcuts":[
            {"Name":"One","Keyword":"one","Path":"fixture.exe","HistoryId":"11111111111111111111111111111111"},
            {"Name":"Two","Keyword":"two","Path":"fixture.exe","HistoryId":"11111111111111111111111111111111"},
            {"Name":"Three","Keyword":"three","Path":"fixture.exe","HistoryId":false},
            {"Name":"Four","Keyword":"four","Path":"fixture.exe","HistoryId":"44444444444444444444444444444444"}
        ]}"#).unwrap();
        let dir = Path::new("synthetic-shortcut-history");
        let catalog = Registry::load(&settings, dir, dir);
        let key = |surface, query| {
            let hit = catalog.query(surface, query, false).into_iter().find(|item| {
                matches!(&item.run, Run::Shortcut(shortcut) if shortcut.keyword == query)
            }).unwrap();
            assert_eq!(hit.id, format!("{SHORTCUTS}/{query}"));
            crate::launcher_history::registered_key(&hit).map(|(_, id)| id.to_owned())
        };
        for word in ["one", "two", "three"] {
            assert_eq!(key(Surface::Launcher, word), None);
        }
        let id = "44444444444444444444444444444444";
        assert!(catalog.shortcut_history_eligible(id));
        assert_eq!(key(Surface::Launcher, "four").as_deref(), Some(id));
        assert_eq!(key(Surface::Selection, "four").as_deref(), Some(id));
        assert!(!catalog.shortcut_history_eligible("11111111111111111111111111111111"));
    }
    use super::*;

    #[test]
    fn shortcut_files_require_the_entire_owned_batch_and_do_not_change_text() {
        let settings = Settings::parse(
            r#"{"Shortcuts":[
            {"Name":"Typed","Keyword":"typed","Path":"fixture.ps1","Confirm":false,"UseInput":true,
             "FileExtensions":[".PNG","jpg","png"]},
            {"Name":"Text only","Keyword":"legacy","Path":"fixture.cmd"}
        ]}"#,
        )
        .unwrap();
        assert_eq!(settings.shortcuts[0].file_extensions, ["jpg", "png"]);
        assert!(settings.shortcuts[1].file_extensions.is_empty());
        let root = Path::new("synthetic-shortcut-files");
        let registry = Registry::load(&settings, root, root);
        let typed = format!("{SHORTCUTS}/typed");
        let legacy = format!("{SHORTCUTS}/legacy");
        let local = |name: &str| {
            let root = if cfg!(windows) {
                Path::new(r"C:\QingDock-Fixture")
            } else {
                Path::new("/qingdock-fixture")
            };
            root.join(name)
        };
        use ShellItemKind::{File, Folder, Unknown};
        let ordered = vec![local("次序 & 草稿🦊.PNG"), local("second.jpg")];
        let input = HostInput::files(ordered.clone()).unwrap();
        let hits = registry.query_pick(&input, &[File, File]);
        let hit = hits.iter().find(|m| m.id == typed).unwrap();
        assert_eq!(
            hit.shortcut_file_paths(&input, &[File, File]),
            Some(ordered.as_slice())
        );
        assert!(hit.input.is_empty() && hits.iter().all(|m| m.id != legacy));
        for kinds in [
            &[][..],
            &[File][..],
            &[File, Folder][..],
            &[Unknown, File][..],
        ] {
            assert!(registry
                .query_pick(&input, kinds)
                .iter()
                .all(|m| m.id != typed));
            assert!(hit.shortcut_file_paths(&input, kinds).is_none());
        }
        let wrong = HostInput::files(vec![local("good.png"), local("wrong.pdf")]).unwrap();
        let too_many =
            HostInput::files((0..5).map(|i| local(&format!("{i}.png"))).collect()).unwrap();
        assert!(registry
            .query_pick(&wrong, &[File, File])
            .iter()
            .all(|m| m.id != typed));
        assert!(registry
            .query_pick(&too_many, &[File; 5])
            .iter()
            .all(|m| m.id != typed));
        assert!(registry
            .query_input(Surface::Launcher, &input, false)
            .iter()
            .all(|m| m.id != typed));
        assert!(registry
            .query_pick(&HostInput::None, &[])
            .iter()
            .all(|m| m.id != typed));
        let text = HostInput::text(" 中文 原文 ").unwrap();
        assert!(registry
            .query_pick(&text, &[])
            .iter()
            .any(|m| m.id == typed && m.input == " 中文 原文 "));
        for (script, extensions) in [
            ("fixture.cmd", r#"["png"]"#),
            ("fixture.exe", r#"["*"]"#),
            ("fixture.exe", r#"["lnk"]"#),
        ] {
            assert!(Settings::parse(&format!(r#"{{"Shortcuts":[{{"Name":"Invalid","Keyword":"bad","Path":"{script}","FileExtensions":{extensions}}}]}}"#)).is_err());
        }
        #[cfg(windows)]
        {
            let network = HostInput::files(vec![PathBuf::from(
                r"\\example.invalid\fixture\not-local.png",
            )])
            .unwrap();
            assert!(registry
                .query_pick(&network, &[File])
                .iter()
                .all(|m| m.id != typed));
        }
    }

    #[test]
    fn draft_preview_uses_runtime_url_priority() {
        let shortcut: Shortcut = serde_json::from_str(
            r#"{
            "Name":"Fixture","Keyword":"sample","Path":"",
            "Match":[{"Kind":"Regex","Value":"^https://example[.]invalid/(.+)$","Capture":1},
                     {"Kind":"Url"}]
        }"#,
        )
        .unwrap();
        let url = "https://example.invalid/fixture";
        assert_eq!(
            Registry::preview_shortcut(&shortcut, url).unwrap(),
            [Some(url.to_owned()), Some(url.to_owned())]
        );
    }

    fn fixture() -> (PathBuf, Registry) {
        use std::sync::atomic::{AtomicUsize, Ordering};
        static ID: AtomicUsize = AtomicUsize::new(0);
        let root = std::env::temp_dir().join(format!(
            "qingdock-plugin-test-{}-{}",
            std::process::id(),
            ID.fetch_add(1, Ordering::Relaxed)
        ));
        std::fs::create_dir_all(root.join("plugins/sample")).unwrap();
        std::fs::write(
            root.join("plugins/sample/plugin.json"),
            include_str!("../assets/sample/url-inspect/plugin.json"),
        )
        .unwrap();
        let r = Registry::load(&Settings::default(), &root, &root);
        (root, r)
    }
    #[test]
    fn external_declarations_are_separate_from_live_rules_and_capture() {
        use DeclarationRule as RuleLabel;
        use DeclarationState as State;
        let (root, _) = fixture();
        let file = root.join("plugins/sample/plugin.json");
        let raw = r#"{"ApiVersion":1,"Id":"fixture.declared","Name":"Demo","Version":"1","Actions":[
            {"Id":"report","Title":"同名","Surfaces":["Launcher","Selection"],"Match":[
                {"Kind":"Keyword","Value":"report","Surfaces":["Launcher"]},
                {"Kind":"Regex","Value":"^report (.+)$","Capture":1,"Surfaces":["Launcher"]},
                {"Kind":"Files"},{"Kind":"Image","Surfaces":["Launcher"]}],
                "Run":{"Kind":"Process","Path":"not-installed.ps1"}},
            {"Id":"window","Title":"同名","Surfaces":["Selection"],"Match":[{"Kind":"Image"}],
                "Run":{"Kind":"Window","Path":"not-installed.exe","Args":["fixed-only"]}},
            {"Id":"ready","Title":"独立窗口","Surfaces":["Selection"],
                "Match":[{"Kind":"NoInput"},{"Kind":"AnyText"}],
                "Run":{"Kind":"Window","Path":"not-installed.exe","Args":["fixed-only"]}}
        ]}"#;
        std::fs::write(&file, raw).unwrap();
        let id = "fixture.declared";
        let report = "fixture.declared/report";
        let load = || Registry::load(&Settings::default(), &root, &root);
        let registry = load();
        let snapshot = registry.external_declaration_snapshot(id).unwrap();
        let declared = snapshot.project(&read(&file).unwrap()).unwrap();
        assert_eq!(declared[0].id, report);
        assert_eq!(declared[0].title, declared[1].title);
        assert_ne!(declared[0].id, declared[1].id);
        assert_eq!(declared[0].run, DeclarationRun::Process);
        assert_eq!(
            declared[0].home.rules,
            [
                RuleLabel::Keyword("report".into()),
                RuleLabel::Regex { capture: Some(1) },
                RuleLabel::Files,
                RuleLabel::Image,
            ]
        );
        assert_eq!(declared[0].home.rules, declared[0].home.supported_rules);
        assert_eq!(declared[0].pick.rules, [RuleLabel::Files]);
        assert_eq!(declared[0].home.state, State::Disabled);
        assert_eq!(declared[1].run, DeclarationRun::Window);
        assert_eq!(declared[1].home.state, State::NotDeclared);
        assert_eq!(declared[1].pick.rules, [RuleLabel::Image]);
        assert!(declared[1].pick.supported_rules.is_empty());
        assert_eq!(declared[1].pick.state, State::Disabled);
        assert!(!registry.action_supports(report, Surface::Launcher));
        assert!(!registry
            .query(Surface::Launcher, "report example", false)
            .iter()
            .any(|hit| hit.id == report));
        assert!(registry.action_catalog(id).is_empty());

        std::fs::write(root.join(ENABLED_FILE), registry.toggled_json(id).unwrap()).unwrap();
        std::fs::write(
            root.join(VISIBILITY_FILE),
            r#"{"fixture.declared":{"HideSelection":true}}"#,
        )
        .unwrap();
        let registry = load();
        let declared = registry
            .external_declaration_snapshot(id)
            .unwrap()
            .project(&read(&file).unwrap())
            .unwrap();
        assert_eq!(declared[0].home.state, State::Effective);
        assert_eq!(declared[0].pick.state, State::Hidden);
        assert_eq!(declared[1].pick.state, State::Unavailable);
        assert_eq!(declared[2].pick.state, State::Hidden);
        assert_eq!(
            registry
                .query(Surface::Launcher, "report example", false)
                .into_iter()
                .find(|hit| hit.id == report)
                .unwrap()
                .input,
            "example"
        );

        let input = HostInput::text("report example").unwrap();
        let former = registry
            .query_launcher_input(&input, false, "report example")
            .into_iter()
            .find(|hit| hit.id == report)
            .unwrap();
        std::fs::write(
            root.join(VISIBILITY_FILE),
            r#"{"fixture.declared/report":{"HideLauncher":true}}"#,
        )
        .unwrap();
        let hidden = load();
        let declared = hidden
            .external_declaration_snapshot(id)
            .unwrap()
            .project(&read(&file).unwrap())
            .unwrap();
        assert_eq!(declared[0].home.state, State::Hidden);
        assert_eq!(declared[0].pick.state, State::Effective);
        assert_eq!(declared[2].pick.state, State::Effective);
        assert!(!hidden
            .query_launcher_input(&input, false, "report example")
            .iter()
            .any(|hit| hit.id == report));
        assert!(!Registry::external_match_is_current(&former, &input, &[], &root).unwrap());

        std::fs::remove_file(root.join(VISIBILITY_FILE)).unwrap();
        let registry = load();
        let declared = registry
            .external_declaration_snapshot(id)
            .unwrap()
            .project(&read(&file).unwrap())
            .unwrap();
        assert_eq!(declared[2].pick.state, State::Effective);
        let window = registry
            .query(Surface::Selection, "private sample", false)
            .into_iter()
            .find(|hit| hit.id == "fixture.declared/ready")
            .unwrap();
        assert!(window.input.is_empty());
        assert!(matches!(window.run, Run::ExternalWindow { args, .. } if args == ["fixed-only"]));
        let path_group = HostInput::files(vec![root.join("two.txt"), root.join("one")]).unwrap();
        let hits = registry.query_pick(&path_group, &[ShellItemKind::File, ShellItemKind::Folder]);
        assert!(hits
            .iter()
            .any(|hit| hit.id == report && hit.input.is_empty()));
        std::fs::remove_dir_all(root).unwrap();
    }

    #[test]
    fn external_declarations_reject_changed_invalid_or_ambiguous_manifests() {
        let (root, initial) = fixture();
        let id = "example.url-inspect";
        let file = root.join("plugins/sample/plugin.json");
        let raw = read(&file).unwrap();
        let initial_revision = initial.external_manifest_revision(id).unwrap();
        let snapshot = initial.external_declaration_snapshot(id).unwrap();
        let rows = snapshot.project(&read(&file).unwrap()).unwrap();
        assert!(rows[0].requires_url);
        assert!(initial_revision.matches(&raw));
        assert!(initial.external_declaration_snapshot(ANYWHERE).is_err());
        let load = || Registry::load(&Settings::default(), &root, &root);
        let mut manifest: serde_json::Value = serde_json::from_str(&raw).unwrap();
        let original = manifest.clone();
        manifest["Actions"][0]["Title"] = serde_json::json!("Changed");
        std::fs::write(&file, manifest.to_string()).unwrap();
        assert!(!initial_revision.matches(&manifest.to_string()));
        assert!(snapshot
            .project(&read(&file).unwrap())
            .unwrap_err()
            .contains("刷新"));
        assert_eq!(
            load()
                .external_declaration_snapshot(id)
                .unwrap()
                .project(&read(&file).unwrap())
                .unwrap()[0]
                .title,
            "Changed"
        );

        manifest = original.clone();
        let duplicate = manifest["Actions"][0].clone();
        manifest["Actions"].as_array_mut().unwrap().push(duplicate);
        std::fs::write(&file, manifest.to_string()).unwrap();
        assert!(load()
            .external_declaration_snapshot(id)
            .unwrap()
            .project(&read(&file).unwrap())
            .unwrap_err()
            .contains("重复"));

        manifest = original.clone();
        manifest["Actions"][0]["Match"] = serde_json::json!([{"Kind":"Regex","Value":"[bad"}]);
        std::fs::write(&file, manifest.to_string()).unwrap();
        assert!(load()
            .external_declaration_snapshot(id)
            .unwrap()
            .project(&read(&file).unwrap())
            .is_err());

        manifest = original.clone();
        manifest["ApiVersion"] = serde_json::json!(2);
        std::fs::write(&file, manifest.to_string()).unwrap();
        assert!(load().external_declaration_snapshot(id).is_err());

        std::fs::write(&file, &raw).unwrap();
        let duplicate_folder = root.join("plugins/second");
        std::fs::create_dir(&duplicate_folder).unwrap();
        for duplicate_bytes in [&raw, &manifest.to_string()] {
            std::fs::write(duplicate_folder.join("plugin.json"), duplicate_bytes).unwrap();
            let registry = load();
            assert!(registry.external_manifest_revision(id).is_none());
            assert!(registry.external_declaration_snapshot(id).is_err());
        }
        std::fs::remove_dir_all(root).unwrap();
    }

    #[test]
    fn duplicate_external_ids_quarantine_both_routes_until_discovery_refreshes() {
        let (root, _) = fixture();
        let id = "fixture.collision";
        let sibling = "fixture.distinct";
        let untouched = "fixture.unrelated";
        let manifest = |id: &str, program: &str| {
            serde_json::json!({
                "ApiVersion": 1, "Id": id, "Name": "同名插件", "Version": "1",
                "Actions": [
                    { "Id": "process", "Title": "同名进程", "Surfaces": ["Launcher", "Selection"], "Match": [{"Kind": "AnyText"}],
                      "Run": {"Kind": "Process", "Path": program}},
                    { "Id": "window", "Title": "同名窗口", "Surfaces": ["Launcher", "Selection"], "Match": [{"Kind": "AnyText"}],
                      "Run": {"Kind": "Window", "Path": program, "Args": ["static-only"]}},
                ],
            })
        };
        let owned = root.join("plugins/owned");
        let shadow = root.join("bundled-plugins/shadow");
        let distinct = root.join("plugins/distinct");
        let unrelated = root.join("bundled-plugins/unrelated");
        let reserved = root.join("bundled-plugins/reserved");
        for (dir, value) in [
            (&owned, manifest(id, "not-present.exe")),
            (&distinct, manifest(sibling, "not-present.exe")),
            (&unrelated, manifest(untouched, "not-present.exe")),
            (&reserved, manifest(ANYWHERE, "not-present.exe")),
        ] {
            std::fs::create_dir_all(dir).unwrap();
            std::fs::write(dir.join("plugin.json"), value.to_string()).unwrap();
        }
        let enabled =
            r#"{"fixture.collision":true,"fixture.distinct":true,"fixture.unrelated":true}"#;
        let visibility = r#"{"fixture.collision":{"HideLauncher":false,"HideSelection":false}}"#;
        std::fs::write(root.join(ENABLED_FILE), enabled).unwrap();
        std::fs::write(root.join(VISIBILITY_FILE), visibility).unwrap();
        let load = || Registry::load(&Settings::default(), &root, &root);
        let input = HostInput::text("known fixture input").unwrap();
        let surfaces = |registry: &Registry| {
            [
                registry.query_input(Surface::Launcher, &input, false),
                registry.query_pick(&input, &[]),
            ]
        };
        let original = load();
        let original_hits = surfaces(&original);
        for hits in &original_hits {
            let process = hits
                .iter()
                .find(|hit| hit.id == "fixture.collision/process")
                .unwrap();
            let window = hits
                .iter()
                .find(|hit| hit.id == "fixture.collision/window")
                .unwrap();
            assert!(matches!(&process.run, Run::External { root, .. } if root == &owned));
            assert!(
                matches!(&window.run, Run::ExternalWindow { root, args, .. } if root == &owned && args == &["static-only"])
            );
        }

        std::fs::create_dir_all(&shadow).unwrap();
        for dir in [&shadow, &root.join("plugins/aaa-shadow")] {
            std::fs::create_dir_all(dir).unwrap();
            for raw in [
                manifest(id, "different.exe").to_string(),
                serde_json::json!({"ApiVersion": 2, "Id": id, "Actions": []}).to_string(),
            ] {
                let duplicate = dir.join("plugin.json");
                std::fs::write(&duplicate, raw).unwrap();
                let quarantined = load();
                for (hits, stale) in surfaces(&quarantined).iter().zip(&original_hits) {
                    assert!(hits.iter().all(|hit| hit.plugin != id));
                    assert!(stale
                        .iter()
                        .filter(|hit| hit.plugin == id)
                        .all(|receipt| !hits.contains(receipt)));
                    for distinct_id in [sibling, untouched] {
                        assert_eq!(
                            hits.iter().filter(|hit| hit.plugin == distinct_id).count(),
                            2
                        );
                    }
                }
                assert!(quarantined.enabled(ANYWHERE) && quarantined.enabled(SHORTCUTS));
                assert!(!quarantined.enabled(id));
                assert!(quarantined.external_manifest_revision(id).is_none());
                assert!(quarantined.external_declaration_snapshot(id).is_err());
                assert!(quarantined.action_catalog(id).is_empty());
                assert!(quarantined.prepare_enabled_update(&root, id).is_err());
                assert!(
                    !quarantined.action_supports("fixture.collision/process", Surface::Launcher)
                );
                assert!(
                    !quarantined.action_supports("fixture.collision/window", Surface::Selection)
                );
                let diagnostic = quarantined.issue_details();
                assert!(diagnostic.contains("插件 ID 重复"));
                assert!(diagnostic.contains("plugins/owned"));
                assert!(diagnostic.contains(dir.file_name().unwrap().to_str().unwrap()));
                assert_eq!(read(&root.join(ENABLED_FILE)).unwrap(), enabled);
                assert_eq!(read(&root.join(VISIBILITY_FILE)).unwrap(), visibility);
                std::fs::remove_file(&duplicate).unwrap();
                assert!(surfaces(&quarantined)
                    .iter()
                    .flatten()
                    .all(|hit| hit.plugin != id));
                let refreshed = load();
                assert!(refreshed.enabled(id));
                assert_eq!(surfaces(&refreshed), original_hits);
            }
            std::fs::remove_dir(dir).unwrap();
        }
        // Resolving an ambiguity never enables an originally disabled ID.
        let disabled_config = enabled.replace(
            r#""fixture.collision":true"#,
            r#""fixture.collision":false"#,
        );
        std::fs::write(root.join(ENABLED_FILE), &disabled_config).unwrap();
        std::fs::create_dir(&shadow).unwrap();
        std::fs::write(
            shadow.join("plugin.json"),
            manifest(id, "different.exe").to_string(),
        )
        .unwrap();
        let quarantined = load();
        assert!(quarantined.external_declaration_snapshot(id).is_err());
        assert_eq!(read(&root.join(ENABLED_FILE)).unwrap(), disabled_config);
        std::fs::remove_dir_all(&shadow).unwrap();
        let disabled = load();
        assert!(!disabled.enabled(id));
        assert!(disabled.external_declaration_snapshot(id).is_ok());
        assert!(surfaces(&disabled)
            .iter()
            .flatten()
            .all(|hit| hit.plugin != id));
        std::fs::remove_dir_all(root).unwrap();
    }

    #[test]
    fn pick_quick_workbench_is_only_a_confirmed_empty_visible_shortcuts_entry() {
        let (root, default) = fixture();
        let matches = |registry: &Registry| {
            registry
                .query_pick(&HostInput::None, &[])
                .into_iter()
                .filter(|hit| hit.id == PICK_QUICK_WORKBENCH)
                .collect::<Vec<_>>()
        };
        let rows = matches(&default);
        assert!(matches!(rows.as_slice(), [hit] if hit.plugin == SHORTCUTS
            && hit.surface == Surface::Selection && hit.input_kind == InputKind::None
            && hit.input.is_empty() && matches!(hit.run, Run::OpenQuickWorkbench)));
        for (input, kinds) in [
            (HostInput::text("打开快捷指令").unwrap(), vec![]),
            (
                HostInput::image(
                    crate::host_input::ImageMetadata::new(
                        2,
                        1,
                        crate::host_input::ImageFormat::Dib,
                    )
                    .unwrap(),
                ),
                vec![],
            ),
            (
                HostInput::files(vec![root.join("fixture.txt")]).unwrap(),
                vec![ShellItemKind::File],
            ),
        ] {
            assert!(default
                .query_pick(&input, &kinds)
                .iter()
                .all(|hit| hit.id != PICK_QUICK_WORKBENCH));
            assert!(default
                .query_input(Surface::Launcher, &input, true)
                .iter()
                .all(|hit| hit.id != PICK_QUICK_WORKBENCH));
        }
        assert!(default
            .query_input(Surface::Launcher, &HostInput::None, true)
            .iter()
            .all(|hit| hit.id != PICK_QUICK_WORKBENCH));
        let load = || Registry::load(&Settings::default(), &root, &root);
        std::fs::write(
            root.join(VISIBILITY_FILE),
            r#"{"qingdock.shortcuts":{"HideLauncher":true}}"#,
        )
        .unwrap();
        assert_eq!(matches(&load()).len(), 1);
        std::fs::write(
            root.join(VISIBILITY_FILE),
            r#"{"qingdock.shortcuts":{"HideSelection":true}}"#,
        )
        .unwrap();
        assert!(matches(&load()).is_empty());
        std::fs::remove_file(root.join(VISIBILITY_FILE)).unwrap();
        std::fs::write(root.join(ENABLED_FILE), r#"{"qingdock.shortcuts":false}"#).unwrap();
        assert!(matches(&load()).is_empty());
        std::fs::write(root.join(ENABLED_FILE), b"{").unwrap();
        assert!(matches(&load()).is_empty());
        std::fs::remove_dir_all(root).unwrap();
    }
    #[test]
    fn portable_profile_copy_preserves_legacy_choices_without_opening_targets() {
        use crate::launcher_history::{registered_key, AppHistory};
        use std::{
            fs,
            time::{SystemTime, UNIX_EPOCH},
        };

        const SHORTCUT_ID: &str = "11111111111111111111111111111111";
        const TARGET: &str = r"C:\QingDock-fixture\viewer.exe";
        const PACKAGE: &str = "fixture.portable";
        const ACTION: &str = "fixture.portable/report";
        // A fixed alpha.19-shaped profile. None of the referenced programs
        // exists; Registry checks declarations and applicability, not execution.
        const FILES: &[(&str, &str)] = &[
            (
                "config.json",
                r#"{"PanelGrid":true,"ClipboardFallback":false,"MouseHoldMs":680,
                "Providers":[],"Presets":[],"Shortcuts":[{"HistoryId":"11111111111111111111111111111111",
                "Name":"合成指令","Keyword":"oldfixture","Path":"scripts/literal.ps1","Confirm":true}]}"#,
            ),
            (
                "pinned-actions.json",
                r#"{"Launcher":["qingdock.shortcuts/oldfixture"],
                "Selection":["fixture.portable/report"]}"#,
            ),
            (
                "app-history.json",
                r#"{"recent":["C:\\QingDock-fixture\\viewer.exe"],
                "launcher":["C:\\QingDock-fixture\\viewer.exe"],"panel":["C:\\QingDock-fixture\\viewer.exe"],
                "used":[{"Registered":["qingdock.shortcuts","11111111111111111111111111111111"]},
                {"App":"C:\\QingDock-fixture\\viewer.exe"}]}"#,
            ),
            (
                "plugins-enabled.json",
                r#"{"qingdock.anywhere":false,"fixture.portable":true}"#,
            ),
            (
                "plugin-visibility.json",
                r#"{"fixture.portable":{"HideLauncher":true}}"#,
            ),
            (
                "plugins/fixture/plugin.json",
                r#"{"ApiVersion":1,"Id":"fixture.portable",
                "Name":"合成插件","Version":"1","Actions":[{"Id":"report","Title":"合成输出",
                "Surfaces":["Launcher","Selection"],"Match":[{"Kind":"AnyText"}],
                "Run":{"Kind":"Process","Path":"not-installed.exe"}}]}"#,
            ),
        ];
        struct OwnedRoot(PathBuf);
        impl Drop for OwnedRoot {
            fn drop(&mut self) {
                let _ = fs::remove_dir_all(&self.0);
            }
        }
        let nonce = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .unwrap()
            .as_nanos();
        let root = std::env::temp_dir().join(format!(
            "qingdock-profile-test-{}-{nonce}",
            std::process::id()
        ));
        fs::create_dir(&root).unwrap();
        let owned = OwnedRoot(root);
        let old = owned.0.join("old");
        let new = owned.0.join("new");
        for dir in [&old, &new] {
            fs::create_dir_all(dir.join("plugins/fixture")).unwrap();
            fs::write(dir.join("portable.flag"), "").unwrap();
        }
        for &(path, value) in FILES {
            fs::write(old.join(path), value).unwrap();
        }
        let copy = |path: &str| {
            fs::copy(old.join(path), new.join(path)).unwrap();
        };
        for &(path, _) in FILES {
            if !matches!(path, "plugins-enabled.json" | VISIBILITY_FILE) {
                copy(path);
            }
        }
        let settings_from = |root: &Path| {
            Settings::parse(&fs::read_to_string(root.join("config.json")).unwrap()).unwrap()
        };
        let settings = settings_from(&new);
        assert!(settings.panel_grid && !settings.clipboard_fallback);
        assert_eq!(settings.mouse_hold_ms, 680);
        assert_eq!(settings.shortcuts[0].path, "scripts/literal.ps1");
        assert!(settings.shortcuts[0].confirm);
        assert_eq!(
            settings.shortcuts[0].history_id.as_deref(),
            Some(SHORTCUT_ID)
        );

        let text = HostInput::text("oldfixture 合成文字").unwrap();
        let action_on = |registry: &Registry, surface| {
            registry
                .query_input(surface, &text, false)
                .into_iter()
                .any(|hit| hit.id == ACTION)
        };
        let defaults = Registry::load(&settings, &new, &new);
        assert!(defaults.enabled(ANYWHERE) && !defaults.enabled(PACKAGE));
        assert!(
            !action_on(&defaults, Surface::Launcher) && !action_on(&defaults, Surface::Selection)
        );
        copy("plugins-enabled.json");
        let missing_visibility = Registry::load(&settings, &new, &new);
        assert!(!missing_visibility.enabled(ANYWHERE) && missing_visibility.enabled(PACKAGE));
        assert!(
            action_on(&missing_visibility, Surface::Launcher)
                && action_on(&missing_visibility, Surface::Selection)
        );
        copy(VISIBILITY_FILE);

        let saved = Registry::load(&settings_from(&old), &old, &old);
        let restored = Registry::load(&settings, &new, &new);
        for registry in [&saved, &restored] {
            assert!(registry.errors.is_empty());
            assert!(!registry.enabled(ANYWHERE) && registry.enabled(PACKAGE));
            assert!(
                !action_on(registry, Surface::Launcher) && action_on(registry, Surface::Selection)
            );
        }
        let pins = Pins::load(&new.join("pinned-actions.json")).unwrap();
        let launcher = restored.query_input(Surface::Launcher, &text, false);
        let shortcut = launcher
            .iter()
            .find(|hit| hit.id == "qingdock.shortcuts/oldfixture")
            .unwrap();
        assert!(
            pins.pinned(Surface::Launcher, &shortcut.id)
                && !pins.pinned(Surface::Selection, &shortcut.id)
        );
        assert!(pins.pinned(Surface::Selection, ACTION) && !pins.pinned(Surface::Launcher, ACTION));

        let history =
            AppHistory::read(fs::File::open(new.join("app-history.json")).unwrap()).unwrap();
        let target = Path::new(TARGET);
        assert_eq!(history.recent, [target.to_path_buf()]);
        assert_eq!(history.launcher, history.recent);
        assert_eq!(history.panel, history.recent);
        let order = history.order();
        assert_eq!(order.action(registered_key(shortcut).unwrap()), Some(0));
        assert_eq!(order.app(target), Some(1));
        for &(path, value) in FILES {
            assert_eq!(
                fs::read(old.join(path)).unwrap().as_slice(),
                value.as_bytes(),
                "old fixture changed: {path}"
            );
            assert_eq!(
                fs::read(new.join(path)).unwrap().as_slice(),
                value.as_bytes(),
                "new fixture changed: {path}"
            );
        }
        for dir in [&old, &new] {
            assert!(fs::read(dir.join("portable.flag")).unwrap().is_empty());
        }
    }

    #[test]
    fn workbench_has_its_own_scope_but_keeps_quick_command_rules() {
        let settings = Settings::parse(
            r#"{"Shortcuts":[
            {"Name":"Mirror","Keyword":"mirror","Path":"fixture.exe","Confirm":true,"UseInput":true}
        ]}"#,
        )
        .unwrap();
        let mut registry = Registry::default();
        registry.package(&manifest(BUILTIN_SHORTCUTS).unwrap(), None, true);
        registry.entries.push(shortcut_entry(
            &settings.shortcuts[0],
            None,
            &mut registry.errors,
        ));
        // A matching action from outside Quick Commands can never appear here.
        registry.entries.push(builtin_entry(
            "",
            "Mirror".into(),
            "mirror",
            Run::System,
            true,
        ));

        let input = HostInput::text("MiRrOr  正文 🦊  ").unwrap();
        let workbench = registry.query_quick_workbench(&input, false);
        let [row] = workbench.as_slice() else {
            panic!("one Quick Commands row");
        };
        let home = registry
            .query_input(Surface::Launcher, &input, false)
            .into_iter()
            .find(|hit| hit.plugin == SHORTCUTS)
            .unwrap();
        let pick = registry.query_pick(&input, &[]);
        assert!(pick.iter().any(|hit| hit.plugin == SHORTCUTS));
        assert_eq!(row.command, settings.shortcuts[0]);
        assert_eq!(
            (row.id.as_str(), row.score, row.input.as_str()),
            (home.id.as_str(), home.score, "正文 🦊")
        );
        assert_eq!(row.input, home.input);
        assert_eq!(registry.query_quick_workbench(&input, true), workbench);
        assert_eq!(
            registry
                .query_quick_workbench(&HostInput::None, false)
                .len(),
            1
        );

        registry.visibility = Visibility::Saved {
            raw: String::new(),
            hidden: BTreeMap::from([(
                SHORTCUTS.into(),
                HiddenSurfaces {
                    hide_launcher: true,
                    hide_selection: false,
                },
            )]),
        };
        assert!(registry
            .query_input(Surface::Launcher, &input, false)
            .iter()
            .all(|hit| hit.plugin != SHORTCUTS));
        assert_eq!(registry.query_pick(&input, &[]), pick);
        assert_eq!(registry.query_quick_workbench(&input, false), workbench);

        registry.state = EnabledState::Invalid;
        assert!(registry.query_quick_workbench(&input, false).is_empty());
        registry.state = EnabledState::Missing;
        registry.packages[0].enabled = false;
        assert!(registry.query_quick_workbench(&input, false).is_empty());
        registry.packages.clear();
        assert!(registry.query_quick_workbench(&input, false).is_empty());
    }

    #[test]
    fn user_visibility_narrows_plugin_rules_and_rechecks_old_matches() {
        let (root, legacy) = fixture();
        let id = "example.url-inspect";
        let home = Surface::Launcher;
        let panel = Surface::Selection;
        let settings = Settings::default();
        let url = HostInput::text("https://example.invalid/a").unwrap();
        let registry = || Registry::load(&settings, &root, &root);
        let find = |registry: &Registry, surface, plugin: &str| {
            let matches = if surface == home {
                registry.query_input(home, &url, false)
            } else {
                registry.query_pick(&url, &[])
            };
            matches.into_iter().find(|hit| hit.plugin == plugin)
        };
        let state = root.join("plugins-enabled.json");
        let visibility = root.join(VISIBILITY_FILE);
        assert!(find(&legacy, home, ANYWHERE).is_some());
        assert!(find(&legacy, panel, ANYWHERE).is_some());
        assert!(find(&legacy, home, id).is_none());
        std::fs::write(&state, r#"{"example.url-inspect":true}"#).unwrap();
        let enabled = registry();
        let old_home = find(&enabled, home, id).unwrap();
        let old_panel = find(&enabled, panel, id).unwrap();

        std::fs::write(&visibility, r#"{"example.url-inspect":{"HideLauncher":true},"qingdock.anywhere":{"HideSelection":true}}"#).unwrap();
        let narrowed = registry();
        assert!(find(&narrowed, home, id).is_none());
        assert!(find(&narrowed, panel, id).is_some());
        assert!(find(&narrowed, home, ANYWHERE).is_some());
        assert!(find(&narrowed, panel, ANYWHERE).is_none());
        assert!(!narrowed.action_supports(&old_home.id, home));
        assert!(narrowed.supports_launcher_text(&old_panel));
        assert!(!Registry::external_match_is_current(&old_home, &url, &[], &root).unwrap());
        assert!(Registry::external_match_is_current(&old_panel, &url, &[], &root).unwrap());

        std::fs::write(&state, "{}").unwrap();
        assert!(find(&registry(), panel, id).is_none());
        std::fs::write(&state, r#"{"example.url-inspect":true}"#).unwrap();
        assert!(find(&registry(), home, id).is_none());
        assert!(find(&registry(), panel, id).is_some());

        std::fs::write(&visibility, "{}").unwrap();
        let restored = registry();
        assert!(find(&restored, home, id).is_some());
        assert!(find(&restored, panel, ANYWHERE).is_some());
        let manifest = root.join("plugins/sample/plugin.json");
        let mut content: serde_json::Value =
            serde_json::from_str(&read(&manifest).unwrap()).unwrap();
        content["Actions"][0]["Surfaces"] = serde_json::json!(["Launcher"]);
        std::fs::write(&manifest, content.to_string()).unwrap();
        let one_surface = registry();
        assert!(find(&one_surface, home, id).is_some());
        assert!(find(&one_surface, panel, id).is_none());
        assert!(!Registry::external_match_is_current(&old_panel, &url, &[], &root).unwrap());

        std::fs::write(&visibility, "invalid").unwrap();
        let invalid = registry();
        assert!(!invalid.errors.is_empty());
        assert!(find(&invalid, home, id).is_none());
        assert!(find(&invalid, panel, ANYWHERE).is_none());
        assert!(invalid
            .query(home, "sys", false)
            .iter()
            .any(|hit| hit.id == SYSTEM_RESOURCE));
        assert!(Registry::visibility_on_disk(&root, id, home).is_err());
        assert_eq!(std::fs::read_to_string(&visibility).unwrap(), "invalid");
        std::fs::remove_dir_all(root).unwrap();
    }

    #[test]
    fn manifest_problems_have_actionable_locations_and_clear_on_rescan() {
        let (root, _) = fixture();
        std::fs::create_dir_all(root.join("plugins/wrapped/inner")).unwrap();
        std::fs::write(root.join("plugins/wrapped/inner/plugin.json"), "{}").unwrap();
        std::fs::create_dir_all(root.join("plugins/broken/plugin.json")).unwrap();
        let r = Registry::load(&Settings::default(), &root, &root);
        let details = r.issue_details();
        assert!(details.contains("plugins/wrapped：缺少 plugin.json"));
        assert!(details.contains("plugins/broken：plugin.json 必须是普通文件"));
        assert_eq!(r.errors.len(), 2);
        assert!(!r.enabled("example.url-inspect"));
        std::fs::remove_dir_all(root.join("plugins/wrapped")).unwrap();
        std::fs::remove_dir_all(root.join("plugins/broken")).unwrap();
        assert!(Registry::load(&Settings::default(), &root, &root)
            .errors
            .is_empty());
        std::fs::remove_dir_all(root).unwrap();
    }
    #[test]
    fn enabled_state_distinguishes_missing_valid_and_invalid_and_never_merges_stale_bytes() {
        const ID: &str = "example.url-inspect";
        let (root, missing) = fixture();
        let path = root.join(ENABLED_FILE);
        let registry = || Registry::load(&Settings::default(), &root, &root);

        assert!(!Registry::enabled_on_disk(&root, ID, false).unwrap());
        assert!(Registry::enabled_on_disk(&root, SHORTCUTS, true).unwrap());
        let plan = missing.prepare_enabled_update(&root, ID).unwrap();
        assert_eq!(plan.expected, None);
        assert_eq!(
            parse_enabled_state_json(&plan.json).unwrap().get(ID),
            Some(&true)
        );

        std::fs::write(&path, b"{}").unwrap();
        assert!(plan.verify(&root).is_err());
        assert!(missing.prepare_enabled_update(&root, ID).is_err());
        assert_eq!(registry().state.revision().unwrap(), Some("{}"));

        let original = "\u{feff}{\"example.url-inspect\":true,\"unknown.future-a\":false}";
        let external = original.replace("future-a", "future-b");
        assert_eq!(original.len(), external.len());
        std::fs::write(&path, original).unwrap();
        let loaded = registry();
        assert!(loaded.enabled(ID) && Registry::enabled_on_disk(&root, ID, false).unwrap());
        let url = HostInput::text("https://example.invalid/fixture").unwrap();
        assert!(Registry::check_url_sample(
            &root.join("plugins/sample"),
            original,
            include_str!("../assets/sample/url-inspect/plugin.json"),
            Surface::Launcher,
            &url,
        )
        .is_ok());
        let plan = loaded.prepare_enabled_update(&root, ID).unwrap();
        assert_eq!(plan.expected, Some(original));
        let updated = parse_enabled_state_json(&plan.json).unwrap();
        assert!(!updated.contains_key(ID));
        assert_eq!(updated.get("unknown.future-a"), Some(&false));

        std::fs::write(&path, &external).unwrap();
        assert!(plan.verify(&root).is_err());
        assert!(loaded.prepare_enabled_update(&root, ID).is_err());
        #[cfg(windows)]
        assert!(plan.save(&root).is_err());
        assert_eq!(std::fs::read(&path).unwrap(), external.as_bytes());

        for invalid in [
            Vec::new(),
            b"{\"bad\":42}".to_vec(),
            vec![0xff],
            vec![b' '; MANIFEST_MAX as usize + 1],
        ] {
            std::fs::write(&path, &invalid).unwrap();
            let loaded = registry();
            assert!(!loaded.enabled(ID) && !loaded.errors.is_empty());
            assert!(Registry::enabled_on_disk(&root, ID, false).is_err());
            assert!(loaded.prepare_enabled_update(&root, ID).is_err());
            assert_eq!(std::fs::read(&path).unwrap(), invalid);
        }
        std::fs::remove_file(&path).unwrap();
        std::fs::create_dir(&path).unwrap();
        assert!(!registry().errors.is_empty());
        assert!(Registry::enabled_on_disk(&root, ID, false).is_err());
        assert!(path.is_dir());
        std::fs::remove_dir_all(root).unwrap();
    }

    #[test]
    fn installed_plugin_is_disabled_and_only_matches_when_enabled() {
        let (p, r) = fixture();
        assert!(!r.enabled("example.url-inspect"));
        assert!(!r
            .query(Surface::Launcher, "https://example.com", false)
            .iter()
            .any(|m| m.plugin == "example.url-inspect"));
        std::fs::write(
            p.join("plugins-enabled.json"),
            r.toggled_json("example.url-inspect").unwrap(),
        )
        .unwrap();
        let r = Registry::load(&Settings::default(), &p, &p);
        assert!(r.enabled("example.url-inspect"));
        for (surface, text, expected) in [
            (
                Surface::Launcher,
                "url https://example.com",
                "https://example.com",
            ),
            (
                Surface::Launcher,
                "https://example.com",
                "https://example.com",
            ),
            (
                Surface::Selection,
                "链接：https://example.com",
                "https://example.com",
            ),
            (
                Surface::Selection,
                "https://example.invalid/a?x=1",
                "https://example.invalid/a?x=1",
            ),
        ] {
            let matches = r.query(surface, text, false);
            let m = matches
                .iter()
                .find(|m| matches!(m.run, Run::External { .. }))
                .unwrap();
            if let Run::External {
                plugin,
                root,
                action,
                path,
                args,
            } = &m.run
            {
                assert_eq!(plugin, "example.url-inspect");
                assert!(root.ends_with("sample"));
                assert_eq!(action, "inspect");
                assert_eq!(path, Path::new("url-inspect.exe"));
                assert!(args.is_empty());
            }
            assert_eq!(m.input, expected);
            assert_eq!(m.surface, surface);
            assert_eq!(m.id, URL_INSPECT);
            assert!(m.preview.is_some());
            // The fixture has only the manifest. Discovery and preview need no executable.
            assert!(!p.join("plugins/sample/url-inspect.exe").exists());
        }
        assert!(!r
            .query(Surface::Launcher, "prefix url https://example.com", false)
            .iter()
            .any(|x| matches!(x.run, Run::External { .. })));
        for input in [
            "url",
            "url https:/example.invalid",
            "url https:///example.invalid",
            "url https://exa mple.invalid",
            "url file:///C:/test",
            "url https://",
            "https://example.invalid\\path",
        ] {
            assert!(
                !r.query(Surface::Launcher, input, false)
                    .iter()
                    .any(|m| m.id == URL_INSPECT),
                "{input}"
            );
        }
        std::fs::write(
            p.join("plugins-enabled.json"),
            r.toggled_json("example.url-inspect").unwrap(),
        )
        .unwrap();
        let disabled = Registry::load(&Settings::default(), &p, &p);
        for surface in [Surface::Launcher, Surface::Selection] {
            assert!(!disabled
                .query(surface, "https://example.invalid/a?x=1", false)
                .iter()
                .any(|m| m.id == URL_INSPECT));
        }
        std::fs::remove_dir_all(p).unwrap();
    }
    #[test]
    fn url_sample_authorization_rechecks_enabled_state_and_live_rules() {
        let root = Path::new("url-inspect");
        let manifest = include_str!("../assets/sample/url-inspect/plugin.json");
        let input = HostInput::text("https://example.invalid/a?x=1").unwrap();
        let enabled = r#"{"example.url-inspect":true}"#;
        for surface in [Surface::Launcher, Surface::Selection] {
            let action =
                Registry::check_url_sample(root, enabled, manifest, surface, &input).unwrap();
            assert_eq!(action.id, URL_INSPECT);
            assert_eq!(action.input, input.as_text().unwrap());
            assert!(Registry::check_url_sample(root, "{}", manifest, surface, &input).is_err());
        }

        let renamed = manifest.replace(r#""Kind":"Url""#, r#""Kind":"Keyword","Value":"changed""#);
        assert!(
            Registry::check_url_sample(root, enabled, &renamed, Surface::Launcher, &input).is_err()
        );
    }

    #[test]
    fn standalone_window_is_opt_in_and_does_not_get_query_input() {
        let (p, r) = fixture();
        let file = p.join("plugins/sample/plugin.json");
        let mut json: serde_json::Value =
            serde_json::from_str(&std::fs::read_to_string(&file).unwrap()).unwrap();
        let actions = json["Actions"].as_array_mut().unwrap();
        let mut window = actions[0].clone();
        window["Id"] = "window".into();
        window["Run"] = serde_json::json!({
            "Kind": "Window",
            "Path": "bin/window.EXE",
            "Args": ["--name", "a title with spaces"]
        });
        actions.push(window);
        std::fs::write(file, serde_json::to_vec(&json).unwrap()).unwrap();
        let disabled = Registry::load(&Settings::default(), &p, &p);
        assert!(!disabled.enabled("example.url-inspect"));
        assert!(!disabled.external_process_history_eligible("example.url-inspect", "inspect"));
        for surface in [Surface::Launcher, Surface::Selection] {
            assert!(!disabled
                .query(surface, "https://example.com/private", false)
                .iter()
                .any(|m| matches!(m.run, Run::ExternalWindow { .. })));
        }
        std::fs::write(
            p.join("plugins-enabled.json"),
            r.toggled_json("example.url-inspect").unwrap(),
        )
        .unwrap();
        let enabled = Registry::load(&Settings::default(), &p, &p);
        assert!(enabled.external_process_history_eligible("example.url-inspect", "inspect"));
        assert!(!enabled.external_process_history_eligible("example.url-inspect", "window"));
        assert!(!enabled.external_process_history_eligible("example.url-inspect", "missing"));
        for surface in [Surface::Launcher, Surface::Selection] {
            let items = enabled.query(surface, "https://example.com/private", false);
            let window = items
                .iter()
                .find(|m| matches!(m.run, Run::ExternalWindow { .. }))
                .unwrap();
            let Run::ExternalWindow {
                plugin,
                root,
                path,
                args,
            } = &window.run
            else {
                unreachable!()
            };
            assert_eq!(plugin, "example.url-inspect");
            assert_eq!(root, &p.join("plugins/sample"));
            assert_eq!(path, Path::new("bin/window.EXE"));
            assert_eq!(args, &["--name", "a title with spaces"]);
            assert!(window.input.is_empty());
            assert!(items.iter().any(|m| matches!(m.run, Run::External { .. })
                && m.input == "https://example.com/private"));
        }
        std::fs::remove_dir_all(p).unwrap();
    }

    #[test]
    fn standalone_window_rejects_scripts_and_unsafe_launch_options() {
        let m = manifest(include_str!("../assets/sample/url-inspect/plugin.json")).unwrap();
        let mut action = m.actions[0].clone();
        for path in [
            "window.ps1",
            "window.bat",
            "../window.exe",
            "//server/share/window.exe",
            "C:/Tools/window.exe",
        ] {
            action.run = RunDef::Window {
                path: path.into(),
                args: vec![],
            };
            assert!(entry(&action, &m.id, Path::new(".")).is_err(), "{path}");
        }
        for extra in [r#","Elevate":true"#, r#","Input":true"#] {
            let raw = format!(r#"{{"Kind":"Window","Path":"window.exe"{extra}}}"#);
            assert!(serde_json::from_str::<RunDef>(&raw).is_err());
        }
    }

    #[test]
    fn catalog_uses_same_surface_filters_as_matching() {
        let (root, default) = fixture();
        let rows = default.action_catalog(ANYWHERE);
        let description = rows.iter().find(|s| s.starts_with("润色\n")).unwrap();
        assert!(description
            .lines()
            .any(|s| s.starts_with("主页：关键字 rw") && s.contains("输入 >")));
        assert!(description.contains("超级面板：选中文字"));
        let mut custom = Registry::default();
        let mut add =
            |id: &str, placements: Vec<Surface>, rule: Rule, scope: Option<Vec<Surface>>| {
                custom.entries.push(Entry {
                    id: format!("fixture/{id}"),
                    plugin: "fixture".into(),
                    title: id.into(),
                    surfaces: placements,
                    rules: vec![(rule, scope)],
                    preview: None,
                    run: Run::ObjectDetails,
                });
            };
        let home = Surface::Launcher;
        let pick = Surface::Selection;
        add("主页动作", vec![home], Rule::Any, None);
        add("面板动作", vec![home, pick], Rule::Any, Some(vec![pick]));
        add(
            "双入口动作",
            vec![home, pick],
            Rule::Input(InputKind::None),
            None,
        );
        add("无入口动作", vec![home], Rule::Any, Some(vec![pick]));
        add(
            "选图",
            vec![home, pick],
            Rule::Input(InputKind::Image),
            Some(vec![pick]),
        );
        assert_eq!(
            custom.action_catalog("fixture"),
            [
                "主页动作\n主页：输入文字\n超级面板：不提供",
                "面板动作\n主页：不提供\n超级面板：选中文字",
                "双入口动作\n主页：输入 > 浏览\n超级面板：无选区",
                "无入口动作\n主页：不提供\n超级面板：不提供",
                "选图\n主页：不提供\n超级面板：图片",
            ]
        );
        let sample = HostInput::text("fixture text").unwrap();
        assert_eq!(
            custom
                .query_input(home, &sample, false)
                .into_iter()
                .map(|hit| hit.title)
                .collect::<Vec<_>>(),
            ["主页动作"]
        );
        assert_eq!(
            custom
                .query_pick(&sample, &[])
                .into_iter()
                .map(|hit| hit.title)
                .collect::<Vec<_>>(),
            ["面板动作"]
        );
        assert_eq!(
            custom.query_input(home, &HostInput::None, true)[0].title,
            "双入口动作"
        );
        assert_eq!(
            custom.query_pick(&HostInput::None, &[])[0].title,
            "双入口动作"
        );
        let image = HostInput::image(
            crate::host_input::ImageMetadata::new(32, 16, crate::host_input::ImageFormat::Dib)
                .unwrap(),
        );
        assert!(custom.query_input(home, &image, false).is_empty());
        assert_eq!(custom.query_pick(&image, &[])[0].title, "选图");

        let sample_id = "example.url-inspect";
        let url = HostInput::text("https://example.invalid/a").unwrap();
        assert!(!default.enabled(sample_id) && default.action_catalog(sample_id).is_empty());
        assert!(!default
            .query_pick(&url, &[])
            .iter()
            .any(|hit| hit.plugin == sample_id));
        std::fs::write(
            root.join("plugins-enabled.json"),
            r#"{"example.url-inspect":true}"#,
        )
        .unwrap();
        let enabled = Registry::load(&Settings::default(), &root, &root);
        assert!(enabled.action_catalog(sample_id)[0].contains("关键字 url 加网址"));
        let keyword_only = HostInput::text("url").unwrap();
        assert!(!enabled
            .query_input(home, &keyword_only, false)
            .iter()
            .any(|hit| hit.plugin == sample_id));
        assert!([home, pick].into_iter().all(|surface| enabled
            .query_input(surface, &url, false)
            .iter()
            .any(|hit| hit.plugin == sample_id)));
        std::fs::remove_dir_all(root).unwrap();
    }

    #[test]
    fn host_translation_uses_its_enabled_provider_without_anywhere() {
        let (profile, _) = fixture();
        std::fs::write(
            profile.join("plugins-enabled.json"),
            r#"{"qingdock.anywhere":false}"#,
        )
        .unwrap();
        let mut settings = Settings::parse(r#"{
            "TranslationProvider":"same",
            "HostTranslationProvider":"same",
            "Providers":[{"Id":"same","Url":"https://example.invalid/shared","Model":"shared"}],
            "HostProviders":[{"Id":"same","Url":"https://example.invalid/host","Model":"host","Enabled":true}]
        }"#).unwrap();
        let actions = |settings: &Settings| {
            let registry = Registry::load(settings, &profile, &profile);
            let raw = ">fy synthetic text";
            let input = HostInput::text(launcher_text_query(raw).0).unwrap();
            let find = |hits: Vec<Match>| {
                hits.into_iter()
                    .find(|hit| matches!(hit.run, Run::Translation | Run::ConfigureTranslation))
                    .unwrap()
            };
            let home = find(registry.query_launcher_input(&input, true, raw));
            let pick = find(registry.query_pick(&HostInput::text("synthetic text").unwrap(), &[]));
            ([home, pick], registry.translation_binding().cloned())
        };
        let (fresh, starter) = actions(&Settings::default());
        assert!(fresh
            .iter()
            .all(|hit| hit.plugin.is_empty() && hit.run == Run::ConfigureTranslation));
        assert!(starter.is_none());
        let (hits, binding) = actions(&settings);
        for hit in hits {
            assert_eq!(hit.run, Run::Translation);
            assert!(hit.plugin.is_empty());
            assert_eq!(hit.input, "synthetic text");
        }
        let binding = binding.unwrap();
        assert!(binding.host);
        assert_eq!(binding.provider.model, "host");
        assert_eq!(settings.provider("same").unwrap().model, "shared");
        let serialized = serde_json::to_value(&settings).unwrap();
        assert_eq!(serialized["TranslationProvider"], "");
        assert_eq!(serialized["HostTranslationProvider"], "same");

        let mut plugin_draft = settings.clone();
        plugin_draft.providers[0].model = "anywhere-only draft".into();
        plugin_draft.host_providers = None;
        let saved = core::SettingsArea::Anywhere.merge(&settings, &plugin_draft);
        assert!(actions(&saved).1.is_some_and(|current| current == binding));
        assert_eq!(saved.provider("same").unwrap().model, "anywhere-only draft");

        settings.host_providers.as_mut().unwrap()[0].enabled = false;
        let (hits, binding) = actions(&settings);
        for hit in hits {
            assert_eq!(hit.run, Run::ConfigureTranslation);
            assert!(hit.input.is_empty());
        }
        assert!(binding.is_none());
        let _ = std::fs::remove_dir_all(profile);
    }

    #[test]
    fn translation_first_run_requires_exact_config_and_only_offers_settings_without_it() {
        let (root, _) = fixture();
        let routes = |registry: &Registry, raw: &str, surface: Surface| {
            let (query, command_only) = launcher_text_query(raw);
            let results = match surface {
                Surface::Launcher => registry.query_launcher_input(
                    &HostInput::text(query).unwrap(),
                    command_only,
                    raw,
                ),
                Surface::Selection => registry.query_pick(&HostInput::text(raw).unwrap(), &[]),
            };
            results
                .into_iter()
                .filter(|hit| matches!(hit.run, Run::Translation | Run::ConfigureTranslation))
                .collect::<Vec<_>>()
        };
        let fresh = Settings::default();
        let omitted = Settings::parse(r#"{"TargetLanguage":"ja-JP"}"#).unwrap();
        assert!(fresh.translation_provider.is_empty() && omitted.translation_provider.is_empty());
        assert_eq!(fresh.providers[0], omitted.providers[0]);
        assert_eq!(fresh.providers[0].id, "local");
        // An old explicit binding, even ASCII-cased, still works. A running
        // server isn't needed to read or list the saved options.
        let configured = Settings::parse(r#"{"TranslationProvider":"LOCAL"}"#).unwrap();
        let bound_registry = Registry::load(&configured, &root, &root);
        let original = bound_registry.translation_binding().unwrap();
        assert_eq!(original.provider, fresh.providers[0]);
        for (surface, id, raw, expected) in [
            (Surface::Launcher, HOME_TRANSLATION, ">fy  A 🦊  ", "A 🦊  "),
            (Surface::Selection, PICK_TRANSLATION, " A 🦊  ", " A 🦊  "),
        ] {
            let found = routes(&bound_registry, raw, surface);
            assert_eq!(found.len(), 1);
            assert_eq!(found[0].id, id);
            assert_eq!(found[0].run, Run::Translation);
            assert_eq!(found[0].input, expected);
        }
        let mut retargeted = configured.clone();
        retargeted.providers[0].model.push_str("-different");
        assert_ne!(
            TranslationBinding::from_settings(&retargeted)
                .as_ref()
                .unwrap()
                .provider,
            original.provider
        );

        let mut unbound = configured.clone();
        unbound.translation_provider.clear();
        let mut absent = configured.clone();
        absent.translation_provider = "deleted".into();
        let mut invalid_url = configured.clone();
        invalid_url.providers[0].url = "http://example.invalid/v1".into();
        let mut invalid_model = configured.clone();
        invalid_model.providers[0].model = "  ".into();
        let mut ambiguous = configured;
        ambiguous.providers.push(ambiguous.providers[0].clone());
        for settings in [
            fresh,
            omitted,
            unbound,
            absent,
            invalid_url,
            invalid_model,
            ambiguous,
        ] {
            let registry = Registry::load(&settings, &root, &root);
            assert!(registry.translation_binding().is_none()); // Never fall back to another configured provider.
            for (surface, id, raw) in [
                (Surface::Launcher, HOME_TRANSLATION_SETUP, ">fy  A 🦊  "),
                (Surface::Selection, PICK_TRANSLATION_SETUP, " A 🦊  "),
            ] {
                let found = routes(&registry, raw, surface);
                assert_eq!(found.len(), 1);
                assert_eq!(found[0].id, id);
                assert_eq!(found[0].title, "设置 AI 翻译连接…");
                assert_eq!(found[0].run, Run::ConfigureTranslation);
                assert!(found[0].input.is_empty() && found[0].preview.is_none());
            }
            assert!(routes(&registry, "fy A", Surface::Launcher).is_empty());
            for input in [
                HostInput::None,
                HostInput::files(vec![root.join("unused.txt")]).unwrap(),
            ] {
                assert!(registry
                    .query_pick(&input, &[])
                    .iter()
                    .all(|hit| !matches!(hit.run, Run::Translation | Run::ConfigureTranslation)));
            }
        }
        let _ = std::fs::remove_dir_all(root);
    }

    #[test]
    fn home_translation_requires_literal_command_and_yields_exact_user_keywords() {
        let (root, _) = fixture();
        let mut settings = Settings::parse(r#"{"TranslationProvider":"local"}"#).unwrap();
        let registry = Registry::load(&settings, &root, &root);
        let home = |registry: &Registry, raw: &str| {
            let (query, only) = launcher_text_query(raw);
            let input = if query.is_empty() {
                HostInput::None
            } else {
                HostInput::text(query).unwrap()
            };
            registry.query_launcher_input(&input, only, raw)
        };
        for raw in ["clip", "剪贴板", "用剪贴板背景提问"] {
            assert!(home(&registry, raw)
                .iter()
                .any(|m| m.id == HOME_CLIPBOARD_QUESTION
                    && m.input.is_empty()
                    && m.preview.is_none()
                    && matches!(m.run, Run::AskAboutClipboard)));
        }
        for raw in ["", "cli", "clipboard text", "剪贴板 文字"] {
            assert!(
                !home(&registry, raw)
                    .iter()
                    .any(|m| m.id == HOME_CLIPBOARD_QUESTION),
                "{raw:?}"
            );
        }
        for raw in [
            ">fy",
            ">fy \t",
            "fy text",
            "tr text",
            "hello >fy text",
            ">fyy text",
            ">  fy text",
            ">>fy text",
            "＞fy text",
            ">fy\ntext",
            ">fy x\r\ny",
        ] {
            assert!(
                !home(&registry, raw)
                    .iter()
                    .any(|m| m.id == HOME_TRANSLATION),
                "{raw:?}"
            );
        }
        let fitting = format!(">fy a{}", " ".repeat(crate::host_input::MAX_TEXT_BYTES - 1));
        assert!(home(&registry, &fitting).iter().any(
            |m| m.id == HOME_TRANSLATION && m.input.len() == crate::host_input::MAX_TEXT_BYTES
        ));
        let too_long = fitting + " ";
        assert_eq!(launcher_text_query(&too_long).0, "fy a");
        assert!(!home(&registry, &too_long)
            .iter()
            .any(|m| m.id == HOME_TRANSLATION));
        assert!(home_translation_body(">fy synthetic\0words").is_none());

        let raw = ">FY　\tMiX  内容 🦊  ";
        let hits = home(&registry, raw);
        let hit = hits.iter().find(|m| m.id == HOME_TRANSLATION).unwrap();
        assert_eq!(hit.input, "MiX  内容 🦊  ");
        assert_eq!(hit.surface, Surface::Launcher);
        assert_eq!(hit.run, Run::Translation);
        assert!(hit.preview.is_none());
        assert!(!registry
            .query_pick(&HostInput::text(raw).unwrap(), &[])
            .iter()
            .any(|m| m.id == HOME_TRANSLATION));
        let image = HostInput::image(
            crate::host_input::ImageMetadata::new(2, 1, crate::host_input::ImageFormat::Dib)
                .unwrap(),
        );
        assert!(!registry
            .query_launcher_input(&image, true, raw)
            .iter()
            .any(|m| m.id == HOME_TRANSLATION));

        settings.shortcuts.push(
            serde_json::from_str(r#"{"Name":"用户 fy","Keyword":"fY","Path":"fixture.exe"}"#)
                .unwrap(),
        );
        let custom = Registry::load(&settings, &root, &root);
        let hits = home(&custom, raw);
        assert!(hits
            .iter()
            .any(|m| matches!(&m.run, Run::Shortcut(s) if s.name == "用户 fy")));
        assert!(hits.iter().all(|m| m.id != HOME_TRANSLATION));
        std::fs::write(
            root.join(VISIBILITY_FILE),
            r#"{"qingdock.shortcuts":{"HideLauncher":true}}"#,
        )
        .unwrap();
        let hidden_shortcut = Registry::load(&settings, &root, &root);
        assert!(home(&hidden_shortcut, raw)
            .iter()
            .any(|m| m.id == HOME_TRANSLATION));
        std::fs::remove_dir_all(root).unwrap();
    }

    #[test]
    fn object_actions_copy_only_explicit_matching_values() {
        use crate::host_input::{ImageFormat, ImageMetadata};
        let image = HostInput::image(ImageMetadata::new(320, 180, ImageFormat::Dib).unwrap());
        let files = if cfg!(windows) {
            [r"C:\work\notes.txt", r"D:\图像\猫.png"]
        } else {
            ["/work/notes.txt", "/图像/猫.png"]
        };
        let paths = HostInput::files(files.into_iter().map(PathBuf::from).collect()).unwrap();
        assert_eq!(
            ObjectCopy::FilePaths.text(&paths, &[]).unwrap(),
            files.join("\r\n")
        );
        assert_eq!(
            ObjectCopy::FileNames.text(&paths, &[]).unwrap(),
            "notes.txt\r\n猫.png"
        );
        assert_eq!(
            ObjectCopy::ImageSize.text(&image, &[]).unwrap(),
            "320 × 180"
        );
        assert!(ObjectCopy::ImageSize.text(&paths, &[]).is_err());
        assert!(ObjectCopy::FilePaths.text(&image, &[]).is_err());
        let root = std::env::temp_dir().join("QingDock-object-catalog-fixture");
        let r = Registry::load(&Settings::default(), &root, &root);
        for surface in [Surface::Launcher, Surface::Selection] {
            assert_eq!(
                r.query_input(surface, &image, false)
                    .iter()
                    .filter(|m| matches!(m.run, Run::CopyObject(ObjectCopy::ImageSize)))
                    .count(),
                1
            );
            assert_eq!(
                r.query_input(surface, &paths, false)
                    .iter()
                    .filter(|m| matches!(
                        m.run,
                        Run::CopyObject(ObjectCopy::FilePaths | ObjectCopy::FileNames)
                    ))
                    .count(),
                2
            );
            assert!(!r.query(surface, "text", false).iter().any(|m| {
                matches!(m.run, Run::CopyObject(kind) if kind != ObjectCopy::SelectedText)
            }));
        }
    }

    #[test]
    fn selection_text_copy_is_exact_and_only_offered_for_valid_selected_text() {
        use crate::host_input::{ImageFormat, ImageMetadata};

        let original = "  indentation 🦊\r\n\t第二行\n尾行  \r\n";
        let input = HostInput::text(original).unwrap();
        let root = std::env::temp_dir().join("QingDock-text-copy-catalog-fixture");
        let mut registry = Registry::load(&Settings::default(), &root, &root);
        // A normal plugin action should retain its existing default order.
        registry.entries.push(Entry {
            id: "fixture/ordinary".into(),
            plugin: String::new(),
            title: "测试动作".into(),
            surfaces: vec![Surface::Selection],
            rules: vec![(Rule::Any, None)],
            preview: None,
            run: Run::ObjectDetails,
        });
        let hits = registry.query_pick(&input, &[]);
        let copies: Vec<_> = hits
            .iter()
            .filter(|hit| hit.id == COPY_SELECTION_TEXT)
            .collect();
        assert_eq!(copies.len(), 1);
        assert_eq!(copies[0].title, "复制所选文本");
        assert!(copies[0].input.is_empty() && copies[0].preview.is_none());
        assert_eq!(copies[0].run, Run::CopyObject(ObjectCopy::SelectedText));
        assert!(
            hits.iter()
                .find(|hit| hit.id == "fixture/ordinary")
                .unwrap()
                .score
                > copies[0].score
        );
        assert_eq!(
            ObjectCopy::SelectedText.text(&input, &[]).as_deref(),
            Ok(original)
        );
        assert!(!registry
            .query_input(Surface::Launcher, &input, false)
            .iter()
            .any(|hit| hit.id == COPY_SELECTION_TEXT));
        assert!(HostInput::text("no\0").is_err());
        for other in [
            HostInput::None,
            HostInput::text("").unwrap(),
            HostInput::text(" \r\n\t　").unwrap(),
            HostInput::image(ImageMetadata::new(2, 1, ImageFormat::Dib).unwrap()),
            HostInput::files(vec![root.join("fixture.txt")]).unwrap(),
        ] {
            assert!(ObjectCopy::SelectedText.text(&other, &[]).is_err());
            assert!(!registry
                .query_pick(&other, &[])
                .iter()
                .any(|hit| hit.id == COPY_SELECTION_TEXT));
        }
    }
    #[test]
    fn pick_requires_a_complete_typed_batch_for_file_stems() {
        use ShellItemKind::{File, Folder, Unknown};
        let root = std::env::temp_dir().join("QingDock-stem-matching-fixture");
        let mut registry = Registry::load(&Settings::default(), &root, &root);
        registry.entries.push(Entry {
            id: "fixture/whole-batch".into(),
            plugin: "fixture".into(),
            title: "原始路径".into(),
            surfaces: vec![Surface::Selection],
            rules: vec![(Rule::Files(FileRule::Any), None)],
            preview: None,
            run: Run::ObjectDetails,
        });
        for (names, kinds, expected) in [
            (&["photo.PNG"][..], &[File][..], Some("photo")),
            (
                &["photo.PNG", "第二张.PNG"][..],
                &[File, File][..],
                Some("photo\r\n第二张"),
            ),
            (&["archive.tar.gz"][..], &[File][..], Some("archive.tar")),
            (&["album.png"][..], &[Folder][..], None),
            (&["archive.zip"][..], &[Unknown][..], None),
            (&["photo.PNG", "album.png"][..], &[File, Folder][..], None),
            (
                &["photo.PNG", "archive.zip"][..],
                &[File, Unknown][..],
                None,
            ),
            (&["photo.PNG", "readme"][..], &[File, File][..], None),
            (&["name."][..], &[File][..], None),
            (&[".gitignore"][..], &[File][..], None),
            (&["photo.PNG"][..], &[][..], None),
        ] {
            let paths = names.iter().map(|name| root.join(name)).collect::<Vec<_>>();
            let input = HostInput::files(paths.clone()).unwrap();
            let hits = registry.query_pick(&input, kinds);
            assert_eq!(
                hits.iter().filter(|m| m.id == COPY_FILE_STEMS).count(),
                usize::from(expected.is_some())
            );
            assert_eq!(
                ObjectCopy::FileStems.text(&input, kinds).ok().as_deref(),
                expected
            );
            assert!(hits.iter().any(|m| m.id == "fixture/whole-batch"));
            assert!(hits
                .iter()
                .any(|m| matches!(m.run, Run::CopyObject(ObjectCopy::FilePaths))));
            assert_eq!(input.as_files(), Some(paths.as_slice()));
            assert!(registry
                .query_input(Surface::Launcher, &input, false)
                .iter()
                .all(|m| m.id != COPY_FILE_STEMS));
        }
        assert!(registry
            .query_pick(&HostInput::None, &[])
            .iter()
            .all(|m| m.id != COPY_FILE_STEMS));
    }

    #[test]
    fn narrow_file_rules_check_the_batch_and_bind_the_actual_constraint() {
        use ShellItemKind::{File, Folder, Unknown};
        let (root, mut registry) = fixture();
        let dir = root.join("plugins/files");
        std::fs::create_dir(&dir).unwrap();
        let manifest = r#"{
            "ApiVersion":1,"Id":"fixture.files","Name":"Files fixture","Version":"1",
            "Actions":[{"Id":"probe","Title":"Object probe","Surfaces":["Launcher","Selection"],
                "Match":[{"Kind":"Files"}],"Run":{"Kind":"Process","Path":"probe.exe"}}]
        }"#;
        let path = dir.join("plugin.json");
        let state = root.join("plugins-enabled.json");
        std::fs::write(&path, manifest).unwrap();
        std::fs::write(&state, r#"{"fixture.files":true}"#).unwrap();
        let parsed = read_manifest(&path).unwrap();
        let generic = entry(&parsed.actions[0], &parsed.id, &dir).unwrap();
        let mut narrow = generic.clone();
        narrow.rules[0].0 = Rule::Files(FileRule::extensions(&["png"]));
        registry.entries = vec![narrow];
        let mut generic_registry = Registry {
            entries: vec![generic],
            ..Registry::default()
        };

        for (names, kinds, expected) in [
            (&["photo.PNG"][..], &[File][..], true),
            (&["后张.png", "photo.PNG"][..], &[File, File][..], true),
            (&["album.png"][..], &[Folder][..], false),
            (&["photo.png"][..], &[Unknown][..], false),
            (&["archive.zip"][..], &[Unknown][..], false),
            (&["archive.zip"][..], &[File][..], false),
            (&["photo.PNG"][..], &[][..], false),
            (&["photo.PNG", "后张.png"][..], &[File][..], false),
            (&["photo.PNG", "album.png"][..], &[File, Folder][..], false),
            (&["photo.PNG", "photo.jpg"][..], &[File, File][..], false),
        ] {
            let paths = names.iter().map(|name| dir.join(name)).collect::<Vec<_>>();
            let input = HostInput::files(paths.clone()).unwrap();
            assert_eq!(
                registry.query_pick(&input, kinds).len(),
                usize::from(expected)
            );
            assert_eq!(generic_registry.query_pick(&input, kinds).len(), 1);
            assert_eq!(input.as_files(), Some(paths.as_slice()));
        }
        let input = HostInput::files(vec![dir.join("photo.PNG")]).unwrap();
        assert!(registry.query_pick(&HostInput::None, &[]).is_empty());
        assert!(registry
            .query_input(Surface::Selection, &input, false)
            .is_empty());
        let original = registry.query_pick(&input, &[File]).pop().unwrap();
        let generic = generic_registry.query_pick(&input, &[File]).pop().unwrap();

        registry.entries[0].rules[0].0 = Rule::Files(FileRule::extensions(&["PNG", "png"]));
        assert!(registry.query_pick(&input, &[File]).contains(&original));
        registry.entries[0].rules[0].0 = Rule::Files(FileRule::extensions(&["jpg", "png"]));
        let widened = registry.query_pick(&input, &[File]).pop().unwrap();
        assert_eq!(original.score, widened.score);
        assert_ne!(original, widened);
        assert!(!generic_registry
            .query_pick(&input, &[File])
            .contains(&original));
        assert!(Registry::external_match_is_current(&generic, &input, &[File], &root).unwrap());
        let home = generic_registry
            .query_input(Surface::Launcher, &input, false)
            .pop()
            .unwrap();
        assert!(Registry::external_match_is_current(&home, &input, &[], &root).unwrap());
        // The actual on-disk V1 manifest matches at the same score, but cannot
        // authorize a candidate that was selected under the test-only rule.
        assert!(!Registry::external_match_is_current(&original, &input, &[File], &root).unwrap());
        assert!(!Registry::external_match_is_current(&widened, &input, &[File], &root).unwrap());
        generic_registry.entries[0].rules[0].0 = Rule::Files(FileRule::extensions(&["png"]));
        assert!(!generic_registry
            .query_pick(&input, &[File])
            .contains(&generic));

        std::fs::write(
            &path,
            manifest.replace(r#""Kind":"Files""#, r#""Kind":"Image""#),
        )
        .unwrap();
        assert!(!Registry::external_match_is_current(&generic, &input, &[File], &root).unwrap());
        std::fs::write(&path, manifest).unwrap();
        std::fs::write(&state, "{}").unwrap();
        assert!(!Registry::external_match_is_current(&generic, &input, &[File], &root).unwrap());
        assert!(!Registry::external_match_is_current(&home, &input, &[], &root).unwrap());
        std::fs::remove_dir_all(root).unwrap();
    }

    #[test]
    fn typed_preview_filters_objects_without_running_plugins() {
        use crate::host_input::{ImageFormat, ImageMetadata};
        let parsed = super::manifest(
            r#"{
            "ApiVersion":1,"Id":"example.image","Name":"示例","Version":"1.0.0",
            "Actions":[{"Id":"inspect","Title":"图片检查","Surfaces":["Launcher","Selection"],
              "Match":[{"Kind":"Image"}],"Preview":{"Heading":"图片","Lines":["离线展示尺寸"]},
              "Run":{"Kind":"Process","Path":"fixture.exe"}}]
        }"#,
        )
        .unwrap();
        let mut registry = Registry::default();
        registry
            .entries
            .push(entry(&parsed.actions[0], &parsed.id, Path::new(".")).unwrap());
        let image = HostInput::image(ImageMetadata::new(16, 30, ImageFormat::Png).unwrap());
        for surface in [Surface::Launcher, Surface::Selection] {
            let found = registry.query_input(surface, &image, false);
            assert_eq!(found.len(), 1);
            assert_eq!(found[0].input_kind, InputKind::Image);
            assert!(found[0].input.is_empty());
            assert_eq!(found[0].preview.as_ref().unwrap().heading, "图片");
            assert!(registry.query(surface, "hello", false).is_empty());
            assert!(registry.query(surface, "", false).is_empty());
        }
        let preview: InlinePreview = serde_json::from_str(
            r#"{"Heading":"Words","Lines":[],"QueryRows":[{"Key":"testing","Line":"testing: 检测"},{"Key":"score","Line":"score: 得分"}]}"#
        ).unwrap();
        assert!(preview.validate().is_ok());
        assert_eq!(
            preview.resolve("TEST").unwrap().lines,
            vec!["testing: 检测"]
        );
        assert!(preview.resolve("none").is_none());
    }
    #[test]
    fn empty_panel_shows_core_and_opted_in_plugin_actions_without_text() {
        let (root, mut r) = fixture();
        let parsed = manifest(
            r#"{
            "ApiVersion":1,"Id":"example.no-input","Name":"No input","Version":"1",
            "Actions":[{
                "Id":"open","Title":"Open","Surfaces":["Selection"],
                "Match":[{"Kind":"NoInput"}],
                "Run":{"Kind":"Window","Path":"bin/example.exe"}
            }]
        }"#,
        )
        .unwrap();
        r.entries
            .push(entry(&parsed.actions[0], &parsed.id, &root).unwrap());
        let empty = r.query_input(Surface::Selection, &HostInput::None, false);
        for id in [
            "core/sys",
            "core/panel/process-output",
            "core/panel/conversation",
            "core/panel/settings",
            "example.no-input/open",
        ] {
            assert!(
                empty.iter().any(|m| m.id == id && m.input.is_empty()),
                "{id}"
            );
        }
        assert!(!empty.iter().any(|m| matches!(m.run, Run::Translation)));
        let selected = r.query(Surface::Selection, "some text", false);
        assert!(!selected.iter().any(|m| empty.iter().any(|n| m.id == n.id)));
        let launcher = r.query_input(Surface::Launcher, &HostInput::None, false);
        assert!(!launcher.iter().any(|m| m.id.starts_with("core/panel/")));
        std::fs::remove_dir_all(root).unwrap();
    }

    #[test]
    fn only_identified_registered_actions_can_share_launcher_usage() {
        use crate::launcher_history::{registered_key, AppHistory};
        let package = manifest(include_str!("../assets/sample/url-inspect/plugin.json")).unwrap();
        let entry = entry(&package.actions[0], &package.id, Path::new("fixture")).unwrap();
        let mut registry = Registry {
            entries: vec![entry],
            ..Default::default()
        };
        let url = "https://example.invalid/a?private=fixture";
        let launcher = registry.query(Surface::Launcher, url, false).pop().unwrap();
        let panel = registry
            .query(Surface::Selection, url, false)
            .pop()
            .unwrap();
        let key = registered_key(&panel).unwrap();
        assert_eq!(Some(key), registered_key(&launcher));
        assert!(registry.supports_launcher_text(&panel));
        let mut history = AppHistory::default();
        history.complete_action(Some((key.0.into(), key.1.into())), true);
        let json = history.json().unwrap();
        assert!(json.contains("example.url-inspect"));
        assert!(!json.contains(url));
        assert!(!json.contains(&panel.title));

        registry.entries[0].surfaces = vec![Surface::Selection];
        assert!(!registry.supports_launcher_text(&panel));
        assert!(registry.query(Surface::Launcher, url, false).is_empty());
    }

    #[test]
    fn configured_sys_only_overrides_the_exact_launcher_command() {
        let (root, _) = fixture();
        let mut settings = Settings::default();
        let command: crate::core::Shortcut = serde_json::from_str(
            r#"{"Name":"自定义资源查看","Keyword":"SYS","Path":"fixture.EXE","Confirm":true}"#,
        )
        .unwrap();
        settings.shortcuts.push(command.clone());
        let mut registry = Registry::load(&settings, &root, &root);
        let id = format!("{SHORTCUTS}/sys");
        let has_core = |matches: &[Match]| matches.iter().any(|m| m.id == SYSTEM_RESOURCE);
        let mut pins = Pins::default();
        pins.toggle(Surface::Launcher, SYSTEM_RESOURCE);
        let core = registry
            .query(Surface::Launcher, "系统资源速览", false)
            .into_iter()
            .find(|m| m.id == SYSTEM_RESOURCE)
            .unwrap();
        assert!(pins.adjust(&core) > core.score);
        for (query, tail) in [("sys", ""), (" SYS   sample args ", "sample args")] {
            let mut matches = registry.query(Surface::Launcher, query, false);
            matches.sort_by_key(|m| std::cmp::Reverse(pins.adjust(m)));
            assert!(!has_core(&matches));
            assert_eq!(matches[0].id, id);
            assert_eq!(matches[0].input, tail);
            assert!(matches!(&matches[0].run, Run::Shortcut(s) if s.confirm));
        }
        assert!(has_core(&registry.query(Surface::Launcher, "sy", false)));
        assert!(has_core(&registry.query(
            Surface::Launcher,
            "系统资源速览",
            false
        )));
        assert!(has_core(&registry.query(Surface::Selection, "", false)));
        assert!(!has_core(&registry.query(
            Surface::Selection,
            "sys 文本",
            false
        )));
        assert!(registry
            .query(Surface::Selection, "sys 文本", false)
            .iter()
            .any(|m| m.id == id));
        assert!(!registry
            .query(Surface::Selection, "", false)
            .iter()
            .any(|m| m.id == id));

        let external = manifest(
            r#"{
            "ApiVersion":1,"Id":"core","Name":"Collision fixture","Version":"1",
            "Actions":[{"Id":"sys","Title":"External sys","Surfaces":["Launcher"],
                "Match":[{"Kind":"Keyword","Value":"sys"}],
                "Run":{"Kind":"Process","Path":"fixture.exe"}}]
        }"#,
        )
        .unwrap();
        registry
            .entries
            .push(entry(&external.actions[0], &external.id, &root).unwrap());
        let matches = registry.query(Surface::Launcher, "sys", false);
        assert!(!matches.iter().any(|m| matches!(m.run, Run::System)));
        assert!(matches
            .iter()
            .any(|m| m.id == SYSTEM_RESOURCE && m.plugin == external.id));

        let state = root.join("plugins-enabled.json");
        std::fs::write(&state, registry.toggled_json(SHORTCUTS).unwrap()).unwrap();
        let disabled = Registry::load(&settings, &root, &root);
        let matches = disabled.query(Surface::Launcher, "sys tail", false);
        assert!(has_core(&matches));
        assert!(!matches.iter().any(|m| m.id == id));
        std::fs::remove_file(state).unwrap();

        for invalid in [
            crate::core::Shortcut {
                path: "fixture.txt".into(),
                ..command.clone()
            },
            crate::core::Shortcut {
                name: " ".into(),
                ..command.clone()
            },
            crate::core::Shortcut {
                keyword: "sys key".into(),
                ..command.clone()
            },
        ] {
            *settings.shortcuts.last_mut().unwrap() = invalid;
            let registry = Registry::load(&settings, &root, &root);
            assert!(has_core(&registry.query(Surface::Launcher, "sys", false)));
        }

        // A regex on a different shortcut must not gain the legacy override.
        *settings.shortcuts.last_mut().unwrap() = serde_json::from_str(
            r#"{"Name":"另一指令","Keyword":"other","Path":"fixture.exe","Match":[{"Kind":"Regex","Value":"^sys$","Surfaces":["Launcher"]}]}"#,
        ).unwrap();
        let registry = Registry::load(&settings, &root, &root);
        let matches = registry.query(Surface::Launcher, "sys", false);
        assert!(has_core(&matches));
        assert!(matches.iter().any(|m| m.id == format!("{SHORTCUTS}/other")));
        assert!(registry
            .query(Surface::Launcher, "other", false)
            .iter()
            .any(|m| m.id == format!("{SHORTCUTS}/other")));
        std::fs::remove_dir_all(root).unwrap();
    }

    #[test]
    fn legacy_adapters_share_search_and_selection() {
        let (p, _) = fixture();
        let settings = Settings::parse(r#"{"TranslationProvider":"local"}"#).unwrap();
        let r = Registry::load(&settings, &p, &p);
        let first = r.query(Surface::Launcher, "rw   片段", false).remove(0);
        assert!(matches!(&first.run, Run::Preset(p) if p.keyword=="rw"));
        assert_eq!(first.input, "片段");
        let results = r.query(Surface::Selection, "选中的文本", false);
        assert!(results.iter().any(|x| x.plugin == SHORTCUTS
            && x.input == "选中的文本"
            && matches!(&x.run,Run::Shortcut(s) if s.keyword=="echo")));
        assert_eq!(results[0].title, "AI 翻译 → zh-CN");
        assert!(r
            .packages
            .iter()
            .filter(|p| p.root.is_none())
            .all(|p| !p.version.is_empty() && !p.description.is_empty()));
        std::fs::write(
            p.join("plugins-enabled.json"),
            r.toggled_json(ANYWHERE).unwrap(),
        )
        .unwrap();
        let r = Registry::load(&Settings::default(), &p, &p);
        assert!(r.query(Surface::Launcher, "rw 片段", false).is_empty());
        std::fs::remove_dir_all(p).unwrap();
    }
    #[test]
    fn reject_escape_and_bad_regex() {
        for v in [
            "../bad.exe",
            "../x/b.exe",
            "/tmp/x.exe",
            "C:/win.exe",
            "foo\\bar.exe",
            "./x.exe",
            "x/../../app.exe",
            "x.js",
        ] {
            assert!(relative(v).is_err(), "{v}");
        }
        let m = manifest(include_str!("../assets/sample/url-inspect/plugin.json")).unwrap();
        let action = &mut m.actions[0].clone();
        action.matchers[2].capture = Some(999);
        assert!(entry(action, &m.id, Path::new(".")).is_err());
    }
    #[test]
    fn user_shortcut_can_match_a_capture_without_its_keyword() {
        let (p, _) = fixture();
        let settings=Settings::parse(r#"{"Shortcuts":[{"Name":"链接存档","Keyword":"archive","Path":"archive.ps1","UseInput":true,"Match":[{"Kind":"Regex","Value":"^链接：(.+)$","Capture":1},{"Kind":"Url"}]}]}"#).unwrap();
        let registry = Registry::load(&settings, &p, &p);
        for surface in [Surface::Selection, Surface::Launcher] {
            let m = registry
                .query(surface, "链接：https://example.com", false)
                .into_iter()
                .find(|m| m.plugin == SHORTCUTS)
                .unwrap();
            assert_eq!(m.input, "https://example.com");
            assert!(matches!(m.run, Run::Shortcut(_)));
            assert!(!registry
                .query(surface, "no match", false)
                .iter()
                .any(|m| m.plugin == SHORTCUTS));
        }
        assert!(registry.packages.iter().any(|p| p.name == "快捷指令"));
        std::fs::remove_dir_all(p).unwrap();
    }
    #[test]
    fn invalid_enabled_package_is_reported_but_can_be_turned_off() {
        let (p, r) = fixture();
        let file = p.join("plugins/sample/plugin.json");
        let malformed = std::fs::read_to_string(&file)
            .unwrap()
            .replace("url-inspect.exe", "../url-inspect.exe");
        std::fs::write(file, malformed).unwrap();
        std::fs::write(
            p.join("plugins-enabled.json"),
            r.toggled_json("example.url-inspect").unwrap(),
        )
        .unwrap();
        let r = Registry::load(&Settings::default(), &p, &p);
        assert!(r
            .packages
            .iter()
            .find(|p| p.id == "example.url-inspect")
            .and_then(|p| p.problem.as_ref())
            .is_some());
        assert!(!r
            .query(Surface::Launcher, "https://example.com", false)
            .iter()
            .any(|p| matches!(p.run, Run::External { .. })));
        assert_eq!(r.toggled_json("example.url-inspect").unwrap(), "{}");
        std::fs::remove_dir_all(p).unwrap();
    }
    #[test]
    fn favorites_are_per_surface_and_never_show_an_unmatched_action() {
        let (root, r) = fixture();
        let mut pins = Pins::default();
        std::fs::write(
            root.join("plugins-enabled.json"),
            r.toggled_json("example.url-inspect").unwrap(),
        )
        .unwrap();
        let r = Registry::load(&Settings::default(), &root, &root);
        let first = r
            .query(Surface::Launcher, "https://example.com", false)
            .into_iter()
            .find(|m| m.plugin == "example.url-inspect")
            .unwrap();
        assert!(pins.toggle(first.surface, &first.id));
        assert!(!pins.pinned(Surface::Selection, &first.id));
        assert_eq!(pins.adjust(&first), first.score + 12);
        assert!(!r
            .query(Surface::Launcher, "unmatched text", false)
            .iter()
            .any(|m| m.id == first.id));
        let file = root.join("pins.json");
        std::fs::write(&file, serde_json::to_vec(&pins).unwrap()).unwrap();
        let mut pins = Pins::load(&file).unwrap();
        assert!(pins.pinned(Surface::Launcher, &first.id));
        assert!(!pins.toggle(first.surface, &first.id));
        std::fs::remove_dir_all(root).unwrap();
    }
    #[test]
    fn invocation_json_keeps_text_as_data() {
        let j = serde_json::to_value(Invocation {
            api_version: 1,
            action: "inspect",
            surface: Surface::Selection,
            text: "hello\n; 'test'",
        })
        .unwrap();
        assert_eq!(j["Text"], "hello\n; 'test'");
        assert_eq!(j["Surface"], "Selection");
    }

    #[test]
    fn selection_preserves_leading_indentation_and_trailing_crlf_without_changing_matching() {
        let (root, _) = fixture();
        let dir = root.join("plugins/code-any");
        std::fs::create_dir(&dir).unwrap();
        std::fs::write(
            dir.join("plugin.json"),
            r#"{
                "ApiVersion":1,"Id":"fixture.code-any","Name":"Code fixture","Version":"1",
                "Actions":[
                    {"Id":"any","Title":"Code Any","Surfaces":["Selection"],"Match":[{"Kind":"AnyText"}],"Run":{"Kind":"Process","Path":"probe.exe"}},
                    {"Id":"regex","Title":"Code Regex","Surfaces":["Selection"],"Match":[{"Kind":"Regex","Value":"if ok"}],"Run":{"Kind":"Process","Path":"probe.exe"}}
                ]
            }"#,
        )
        .unwrap();
        std::fs::write(
            root.join("plugins-enabled.json"),
            r#"{"example.url-inspect":true,"fixture.code-any":true}"#,
        )
        .unwrap();
        let settings = Settings::parse(r#"{"TranslationProvider":"local"}"#).unwrap();
        let registry = Registry::load(&settings, &root, &root);

        let indented = "  if ok {\r\n    run()\r\n";
        let input = HostInput::text(indented).unwrap();
        let hits = registry.query_pick(&input, &[]);
        assert_eq!(
            hits.iter()
                .find(|m| matches!(m.run, Run::Translation))
                .unwrap()
                .input,
            indented
        );
        assert_eq!(
            hits.iter()
                .find(|m| matches!(m.run, Run::Preset(_)))
                .unwrap()
                .input,
            indented
        );
        assert_eq!(
            hits.iter()
                .find(|m| matches!(m.run, Run::Shortcut(_)))
                .unwrap()
                .input,
            indented
        );
        let ext_any = hits
            .iter()
            .find(|m| m.id == "fixture.code-any/any")
            .unwrap();
        let ext_regex = hits
            .iter()
            .find(|m| m.id == "fixture.code-any/regex")
            .unwrap();
        assert_eq!(ext_any.input, indented);
        assert_eq!(ext_regex.input, indented);
        assert!(Registry::external_match_is_current(ext_any, &input, &[], &root).unwrap());
        assert!(Registry::external_match_is_current(ext_regex, &input, &[], &root).unwrap());
        assert!(!hits.iter().any(|m| m.id == URL_INSPECT));

        // Padded URL and capture regex keep existing matching and clean extracted payloads.
        for padded in [
            "  https://example.invalid/a?x=1\r\n",
            "  链接：https://example.invalid/a?x=1\r\n",
        ] {
            let url_hits = registry.query_pick(&HostInput::text(padded).unwrap(), &[]);
            let url_hit = url_hits.iter().find(|m| m.id == URL_INSPECT).unwrap();
            assert_eq!(url_hit.input, "https://example.invalid/a?x=1");
        }

        // Whitespace-only input never activates text actions even if passed directly as Text.
        let blank_text = HostInput::text("  \r\n\t ").unwrap();
        assert!(registry.query_pick(&blank_text, &[]).is_empty());

        // Shortcut preview reflects the same Selection whitespace preservation.
        let shortcut = Settings::default().shortcuts.into_iter().next().unwrap();
        let [home_preview, panel_preview] =
            Registry::preview_shortcut(&shortcut, indented).unwrap();
        assert_eq!(home_preview, None);
        assert_eq!(panel_preview.as_deref(), Some(indented));

        std::fs::remove_dir_all(root).unwrap();
    }
}

#[cfg(test)]
mod text_preset_dispatch_tests {
    use super::*;

    fn home_vision_settings() -> Settings {
        let mut settings = Settings::default();
        let provider = settings.providers[0].clone();
        let declaration = core::VisionConnection::for_provider(&provider).unwrap();
        settings
            .stage_vision_connection(&provider, &provider, Some(declaration))
            .unwrap();
        let mut policy: core::TextDispatch = serde_json::from_str(
            r#"{"Mode":"Compose","Home":true,"SuperPanel":false,"QuestionImage":true}"#,
        )
        .unwrap();
        let mut first = settings.presets[0].clone();
        first.name = "同名预设".into();
        first.keyword = "vision-extra".into();
        first.provider = Some(provider.id);
        first.system_prompt = "fixture exact instruction".into();
        first.text_dispatch = Some(policy);
        let mut second = first.clone();
        second.keyword = "vision".into();
        let mut direct = first.clone();
        direct.keyword = "vision-direct".into();
        policy.mode = core::TextDispatchMode::Direct;
        direct.text_dispatch = Some(policy);
        let mut text_only = first.clone();
        text_only.keyword = "text-only".into();
        policy.question_image = false;
        text_only.text_dispatch = Some(policy);
        settings.presets = vec![first, second, direct, text_only];
        settings
    }

    #[test]
    fn staged_trial_uses_home_locator_and_preserves_pick_selection_without_registering_it() {
        let settings = home_vision_settings();
        let mut p = settings.presets[0].clone();
        p.keyword = "unsaved".into();
        p.text_dispatch.as_mut().unwrap().super_panel = true;
        // Home consumes the locator and its separating whitespace. Pick consumes the entire selection.
        let trial = |p: &Preset, sample| {
            Registry::preview_text_preset(&settings, p, sample).map(|(_, rows)| rows)
        };
        assert_eq!(trial(&p, "  正🦊  ").unwrap(), [Some(4), Some(6)]);
        assert_eq!(trial(&p, "甲\r\n乙").unwrap(), [None, Some(4)]);
        p.text_dispatch.as_mut().unwrap().super_panel = false;
        assert_eq!(trial(&p, "甲").unwrap(), [Some(1), None]);
        p.text_dispatch.as_mut().unwrap().home = false;
        assert_eq!(trial(&p, "甲").unwrap(), [None, None]);
        assert!(trial(&p, "  ").is_err());
        p.provider = None;
        assert!(trial(&p, "甲").unwrap_err().contains("未选择"));
        let mut ambiguous = settings.clone();
        ambiguous.providers.push(settings.providers[0].clone());
        assert!(
            Registry::preview_text_preset(&ambiguous, &settings.presets[0], "甲")
                .unwrap_err()
                .contains("同名")
        );
        assert_ne!(p, settings.presets[0]);
    }

    #[test]
    fn typed_home_vision_shares_identity_with_text_but_never_inherits_text_or_direct_grants() {
        let settings = home_vision_settings();
        let sample = std::env::temp_dir().join("QingDock-CI-Empty");
        let registry = Registry::load(&settings, &sample, &sample);
        let identity = |s: &str, _: usize| s.to_string();
        let question =
            registry.query_home_vision(&settings, HomeVisionScope::QuestionAndImage, "", identity);
        let pasted = registry.query_home_vision(
            &settings,
            HomeVisionScope::ComposeOnly,
            " ViSioN ",
            identity,
        );
        assert_eq!(
            question
                .iter()
                .map(|(_, hit)| hit.id.as_str())
                .collect::<Vec<_>>(),
            [
                "qingdock.anywhere/vision-extra",
                "qingdock.anywhere/vision",
                "qingdock.anywhere/vision-direct"
            ]
        );
        assert!(question[2].0.contains("直接发送图片"));
        assert_eq!(
            pasted
                .iter()
                .map(|(_, hit)| hit.id.as_str())
                .collect::<Vec<_>>(),
            ["qingdock.anywhere/vision", "qingdock.anywhere/vision-extra"]
        );
        assert!(pasted[0].0.contains("[vision]") && pasted[1].0.contains("[vision-extra]"));
        assert!(pasted[0].1 == question[1].1 && pasted[1].1 == question[0].1);
        let raw = ">vision 提问 🦊  ";
        let input = HostInput::text("vision 提问 🦊").unwrap();
        let text = registry.query_launcher_input(&input, true, raw);
        assert!(text.iter().any(|hit| hit.id == pasted[0].1.id
            && matches!(&hit.run, Run::TextPreset(preset) if preset == &pasted[0].1.preset)
            && hit.input == "提问 🦊  "));
        assert!(registry
            .query_home_vision(
                &settings,
                HomeVisionScope::ComposeOnly,
                "not a preset",
                identity
            )
            .is_empty());

        let mut hidden = Registry::load(&settings, &sample, &sample);
        let hidden_raw = r#"{"qingdock.anywhere":{"HideLauncher":true}}"#;
        hidden.visibility = Visibility::Saved {
            raw: hidden_raw.into(),
            hidden: serde_json::from_str(hidden_raw).unwrap(),
        };
        assert!(hidden
            .query_home_vision(&settings, HomeVisionScope::QuestionAndImage, "", identity)
            .is_empty());
        let mut disabled = Registry::default();
        let disabled_raw = r#"{"qingdock.anywhere":false}"#;
        disabled.state = EnabledState::Saved {
            raw: disabled_raw.into(),
            values: parse_enabled_state_json(disabled_raw).unwrap(),
        };
        disabled.package(&manifest(BUILTIN_ANYWHERE).unwrap(), None, true);
        assert!(!disabled.enabled(ANYWHERE));
        assert!(disabled
            .query_home_vision(&settings, HomeVisionScope::ComposeOnly, "", identity)
            .is_empty());
    }

    #[test]
    fn typed_vision_direct_recency_is_mode_scoped_and_promotes_before_shortlist() {
        use crate::launcher_history::{
            home_vision_key, AppHistory, HOME_VISION_HISTORY, PRESET_HISTORY,
        };

        let mut settings = home_vision_settings();
        settings.presets[0].history_id = Some("a".repeat(32));
        let direct = settings.presets[2].clone();
        for idx in 0..42 {
            let mut candidate = direct.clone();
            candidate.keyword = format!("vision-{idx:02}");
            candidate.history_id = Some(format!("{idx:032x}"));
            settings.presets.push(candidate);
        }
        let oldest = format!("{:032x}", 40);
        let newest = format!("{:032x}", 41);
        let text = format!("{:032x}", 39);
        let missing = "d".repeat(32);
        let mut history = AppHistory::default();
        for (group, id) in [
            (HOME_VISION_HISTORY, oldest.as_str()),
            (HOME_VISION_HISTORY, newest.as_str()),
            (PRESET_HISTORY, text.as_str()),
            (HOME_VISION_HISTORY, "a".repeat(32).as_str()),
            (HOME_VISION_HISTORY, missing.as_str()),
            (HOME_VISION_HISTORY, "malformed"),
        ] {
            assert!(history.complete_action(Some((group.into(), id.into())), true));
        }
        let history = AppHistory::read(history.json().unwrap().as_bytes()).unwrap();
        let order = history.order();
        assert!(order.action((PRESET_HISTORY, &newest)).is_none());
        assert!(order.action((HOME_VISION_HISTORY, "malformed")).is_none());
        let root = Path::new("never-index-typed-vision-fixture");
        let registry = Registry::load(&settings, root, root);
        let identity = |s: &str, _: usize| s.to_string();
        let ranked = |settings: &Settings, scope, filter| {
            let eligible = settings.eligible_preset_history_ids();
            registry
                .query_home_vision_ranked(settings, scope, filter, None, identity, |p| {
                    home_vision_key(p, &eligible).and_then(|key| order.action(key))
                })
                .into_iter()
                .map(|(_, row)| row.preset.keyword)
                .collect::<Vec<_>>()
        };
        let normal = ranked(&settings, HomeVisionScope::QuestionAndImage, "");
        assert_eq!(normal.len(), 40);
        assert_eq!(
            &normal[..6],
            [
                "vision-41",
                "vision-40",
                "vision-extra",
                "vision",
                "vision-direct",
                "vision-00"
            ]
        );
        assert_eq!(
            ranked(&settings, HomeVisionScope::ComposeOnly, ""),
            ["vision-extra", "vision"]
        );
        assert_eq!(
            ranked(&settings, HomeVisionScope::QuestionAndImage, "vision-9"),
            Vec::<String>::new()
        );
        assert_eq!(
            ranked(&settings, HomeVisionScope::QuestionAndImage, "vision-40"),
            ["vision-40"]
        );
        let original =
            registry.query_home_vision(&settings, HomeVisionScope::QuestionAndImage, "", identity);
        let frozen: Vec<_> = original
            .into_iter()
            .map(|(_, candidate)| candidate)
            .collect();
        assert_eq!(frozen.len(), 40);
        assert!(!frozen
            .iter()
            .any(|row| ["vision-40", "vision-41"].contains(&row.preset.keyword.as_str())));
        let with_frozen = |settings: &Settings| {
            let eligible = settings.eligible_preset_history_ids();
            registry
                .query_home_vision_question(
                    settings,
                    HomeVisionScope::QuestionAndImage,
                    Some(&frozen),
                    identity,
                    |p| home_vision_key(p, &eligible).and_then(|key| order.action(key)),
                )
                .into_iter()
                .map(|(_, row)| row)
                .collect::<Vec<_>>()
        };
        let pinned = with_frozen(&settings);
        assert_eq!(pinned.len(), frozen.len());
        assert!(pinned == frozen); // all forty, including the last unused preset

        let mut collided = settings.clone();
        let ungranted = collided.presets.last_mut().unwrap();
        ungranted.keyword = frozen.last().unwrap().preset.keyword.to_uppercase();
        let pinned = with_frozen(&collided);
        assert_eq!(pinned.len(), 39);
        assert!(pinned == frozen[..39]); // collisions still count globally
                                         // Even an inadmissible preset with a duplicate persistent ID poisons
                                         // history for that identity, without changing valid candidate grants.
        settings.presets[3].history_id = Some(newest);
        let dup = ranked(&settings, HomeVisionScope::QuestionAndImage, "");
        assert_eq!(dup[0], "vision-40");
        assert!(!dup.iter().any(|keyword| keyword == "vision-41"));
    }

    #[test]
    fn typed_home_vision_rejects_duplicate_ids_and_label_collisions_before_filtering() {
        let mut settings = home_vision_settings();
        let sample = std::env::temp_dir().join("QingDock-CI-Empty");
        let registry = Registry::load(&settings, &sample, &sample);
        let identity = |s: &str, units: usize| s.chars().take(units).collect::<String>();
        let prefix = "x".repeat(26);
        settings.presets[0].keyword = format!("{prefix}-first");
        settings.presets[1].keyword = format!("{prefix}-second");
        assert!(registry
            .query_home_vision(
                &settings,
                HomeVisionScope::ComposeOnly,
                &settings.presets[0].keyword,
                identity
            )
            .is_empty());
        assert_eq!(
            registry
                .query_home_vision(&settings, HomeVisionScope::QuestionAndImage, "", identity)
                .len(),
            1
        );
        settings.presets[0].keyword = "Duplicate".into();
        settings.presets[1].keyword = "duplicate".into();
        settings.presets[1].name = "另一个显示名".into();
        assert!(registry
            .query_home_vision(
                &settings,
                HomeVisionScope::ComposeOnly,
                "duplicate",
                identity
            )
            .is_empty());
        settings.revoke_vision_connection(&settings.providers[0].id.clone());
        assert!(registry
            .query_home_vision(&settings, HomeVisionScope::QuestionAndImage, "", identity)
            .is_empty());
    }

    #[test]
    fn opted_in_text_dispatch_respects_surfaces_non_text_and_legacy_actions() {
        let mut settings = Settings::default();
        settings.providers[0].model = "owned-text-fixture".into();
        let provider = settings.providers[0].id.clone();
        let preset = core::Preset {
            history_id: None,
            keyword: "dispatch-fixture".into(),
            name: "合成文字预设".into(),
            system_prompt: String::new(),
            provider: Some(provider),
            web_url: None,
            quick_reply: true,
            text_dispatch: Some(core::TextDispatch {
                mode: core::TextDispatchMode::Compose,
                home: true,
                super_panel: false,
                question_image: false,
                super_panel_file_body: false,
                super_panel_file_direct: false,
                super_panel_png: false,
                super_panel_png_direct: false,
                super_panel_jpeg: false,
                super_panel_jpeg_direct: false,
                super_panel_jpeg_downsample: false,
            }),
        };
        settings.presets.push(preset.clone());
        let empty = std::env::temp_dir().join("QingDock-CI-Empty");
        let registry = Registry::load(&settings, &empty, &empty);
        let is_opt_in =
            |hit: &Match| matches!(&hit.run, Run::TextPreset(current) if current == &preset);
        let text = HostInput::text("dispatch-fixture 保留 🦊").unwrap();
        let hits = registry.query_launcher_input(&text, true, ">dispatch-fixture 保留 🦊  ");
        assert!(hits
            .iter()
            .any(|hit| is_opt_in(hit) && hit.input == "保留 🦊  "));
        let natural = registry.query_launcher_input(&text, false, "  dispatch-fixture 保留 🦊  ");
        assert!(natural
            .iter()
            .any(|hit| is_opt_in(hit) && hit.input == "  dispatch-fixture 保留 🦊  "));
        let inconsistent = registry.query_launcher_input(&text, true, "dispatch-fixture 保留 🦊  ");
        assert!(inconsistent
            .iter()
            .any(|hit| is_opt_in(hit) && hit.input == "dispatch-fixture 保留 🦊  "));
        for exact in [
            "> quote 🦊  ",
            ">>dispatch-fixture 保留 🦊  ",
            "> dispatch-fixture 保留 🦊  ",
            "   >dispatch-fixture 保留 🦊  ",
            ">other-alias 原文  ",
            ">dispatch-fixture-long 原文  ",
        ] {
            let (normalized, command_only) = launcher_text_query(exact);
            let input = HostInput::text(normalized).unwrap();
            let hits = registry.query_launcher_input(&input, command_only, exact);
            assert!(
                hits.iter().any(|hit| is_opt_in(hit) && hit.input == exact),
                "did not preserve {exact:?}"
            );
        }
        let phrase = HostInput::text("保留 🦊").unwrap();
        let hits = registry.query_launcher_input(&phrase, false, "  保留 🦊  ");
        assert!(hits
            .iter()
            .any(|hit| is_opt_in(hit) && hit.input == "  保留 🦊  "));
        assert!(registry
            .query_pick(&phrase, &[])
            .iter()
            .all(|hit| !is_opt_in(hit)));
        assert!(registry
            .query_input(Surface::Launcher, &HostInput::None, false)
            .iter()
            .all(|hit| !is_opt_in(hit)));
        assert!(registry
            .query_launcher_input(
                &HostInput::text("dispatch-fixture").unwrap(),
                true,
                ">dispatch-fixture"
            )
            .iter()
            .all(|hit| !is_opt_in(hit)));
        let image = HostInput::image(
            crate::host_input::ImageMetadata::new(4, 4, crate::host_input::ImageFormat::Png)
                .unwrap(),
        );
        assert!(registry
            .query_input(Surface::Launcher, &image, false)
            .iter()
            .all(|hit| !is_opt_in(hit)));
        let files = HostInput::files(vec![empty.join("sample.txt")]).unwrap();
        assert!(registry
            .query_pick(&files, &[ShellItemKind::File])
            .iter()
            .all(|hit| !is_opt_in(hit)));
        assert!(registry
            .query_input(Surface::Launcher, &phrase, false)
            .iter()
            .any(|hit| matches!(hit.run, Run::Preset(_))));
    }

    #[test]
    fn action_aliases_match_builtins_external_and_recheck_disk() {
        let root = std::env::temp_dir().join(format!("QingDock-AliasTest-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&root);
        let ext_dir = root.join("plugins").join("alias-tool");
        std::fs::create_dir_all(&ext_dir).unwrap();
        std::fs::write(
            ext_dir.join("plugin.json"),
            r#"{
            "ApiVersion": 1,
            "Id": "fixture.alias",
            "Name": "别名测试工具",
            "Version": "1.0.0",
            "Description": "验证动作别名",
            "Actions": [{
                "Id": "run",
                "Title": "别名外部工具",
                "Surfaces": ["Launcher"],
                "Run": { "Kind": "Process", "Path": "tool.ps1" },
                "Match": [{ "Kind": "Keyword", "Value": "orig", "Surfaces": ["Launcher"] }]
            }]
        }"#,
        )
        .unwrap();
        std::fs::write(
            root.join("plugins-enabled.json"),
            r#"{"fixture.alias":true}"#,
        )
        .unwrap();

        let mut settings = Settings::default();
        settings
            .action_aliases
            .insert("qingdock.shortcuts/echo".into(), vec!["huixian".into()]);
        settings
            .action_aliases
            .insert("core/home/anywhere-settings".into(), vec!["aaset".into()]);
        settings
            .action_aliases
            .insert(PICK_QUICK_WORKBENCH.into(), vec!["should-not-leak".into()]);
        settings
            .action_aliases
            .insert("fixture.alias/run".into(), vec!["extalias".into()]);
        std::fs::write(
            root.join("config.json"),
            serde_json::to_string_pretty(&settings).unwrap(),
        )
        .unwrap();

        let registry = Registry::load(&settings, &root, &root);
        // Shortcut alias works in Home and QuickWorkbench with payload extraction.
        let input = HostInput::text("huixian 轻坞").unwrap();
        let home_hit = registry
            .query_launcher_input(&input, false, "huixian 轻坞")
            .into_iter()
            .find(|hit| hit.id == "qingdock.shortcuts/echo")
            .expect("shortcut alias hit");
        assert_eq!(home_hit.input, "轻坞");
        assert_eq!(home_hit.score, EXACT_KEYWORD_SCORE);
        assert!(registry
            .query_quick_workbench(&input, false)
            .iter()
            .any(|hit| hit.input == "轻坞"));

        // Command-only action alias matches bare alias, not alias with tail text.
        let bare = HostInput::text("aaset").unwrap();
        assert!(registry
            .query_launcher_input(&bare, false, "aaset")
            .iter()
            .any(|hit| hit.id == "core/home/anywhere-settings" && hit.input.is_empty()));
        let with_tail = HostInput::text("aaset extra").unwrap();
        assert!(!registry
            .query_launcher_input(&with_tail, false, "aaset extra")
            .iter()
            .any(|hit| hit.id == "core/home/anywhere-settings"));

        // Selection-only action must not gain a Launcher alias.
        let leaked = HostInput::text("should-not-leak").unwrap();
        assert!(!registry
            .query_launcher_input(&leaked, false, "should-not-leak")
            .iter()
            .any(|hit| hit.id == PICK_QUICK_WORKBENCH));

        // External v1 alias matches and validates against disk config.json.
        let ext_in = HostInput::text("extalias payload").unwrap();
        let ext_hit = registry
            .query_launcher_input(&ext_in, false, "extalias payload")
            .into_iter()
            .find(|hit| hit.id == "fixture.alias/run")
            .expect("external alias hit");
        assert_eq!(ext_hit.input, "payload");
        assert!(Registry::external_match_is_current(&ext_hit, &ext_in, &[], &root).unwrap());

        // Removing the alias from disk invalidates the old external match.
        settings.action_aliases.remove("fixture.alias/run");
        std::fs::write(
            root.join("config.json"),
            serde_json::to_string_pretty(&settings).unwrap(),
        )
        .unwrap();
        assert!(!Registry::external_match_is_current(&ext_hit, &ext_in, &[], &root).unwrap());

        // Conflict detection catches another action's existing keyword.
        assert!(registry
            .action_alias_conflict("core/home/anywhere-settings", &["echo".into()])
            .is_some());
        assert!(registry
            .action_alias_conflict("qingdock.shortcuts/echo", &["echo".into()])
            .is_none());

        // Hotkey targets resolve cleanly.
        assert_eq!(
            registry.action_hotkey_target(PICK_QUICK_WORKBENCH),
            Some(ActionHotkeyTarget::OpenQuickWorkbench)
        );
        assert!(matches!(
            registry.action_hotkey_target("qingdock.shortcuts/echo"),
            Some(ActionHotkeyTarget::LauncherQuery { ref id, .. }) if id == "qingdock.shortcuts/echo"
        ));

        let _ = std::fs::remove_dir_all(&root);
    }
}
