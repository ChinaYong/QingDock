//! Shared, side-effect-free candidate planning for Home and the Super Panel.
//! These rows describe what can be offered, never what may be invoked.
//! Native focus, capture, exact input/window generations and confirmation stay
//! with the host; family-specific candidates enter as already projected rows.

use crate::{
    core::Settings,
    host_input::{HostInput, InputKind, ShellItemKind},
    launcher_history::{self, AppHistory},
    plugins::{self, Pins, Registry, ReopenOutput, Run, Surface},
    search::{SearchKey, SearchQuery},
};
use std::{cmp::Reverse, path::{Path, PathBuf}, sync::Arc};

pub(crate) struct IndexedApp {
    pub(crate) label: String,
    pub(crate) path: PathBuf,
    pub(crate) search: SearchKey,
}

#[derive(Clone, PartialEq, Eq)]
pub(crate) struct PackagedRow {
    version: u64,
    slot: usize,
    bookmark: Arc<str>,
}

impl PackagedRow {
    // Home return may re-select a fresh native row of the same registered app,
    // but this equality never authorizes execution or replaces version checks.
    pub(crate) fn same_bookmark(&self, other: &Self) -> bool { self.bookmark == other.bookmark }
}

// Checked on both direct and menu activation: the pasted object is
// caller-owned even while the Home result still shows a text-search row.
pub(crate) fn packaged_activation_input(kind: InputKind, queued: bool, reading: bool) -> Result<(), &'static str> {
    if queued || reading { return Err("仍在读取剪贴板，请稍后重试。"); }
    if kind != InputKind::None { return Err("输入对象正在改变，请重新选择。"); }
    Ok(())
}

pub(crate) struct IndexedPackagedApp {
    name: String,
    provenance: Option<String>,
    search: SearchKey,
    row: PackagedRow,
}

pub(crate) struct PackagedIndex<T> {
    apps: Vec<IndexedPackagedApp>,
    native: Vec<T>,
}

impl<T> Default for PackagedIndex<T> {
    fn default() -> Self { Self { apps: vec![], native: vec![] } }
}

impl<T> PackagedIndex<T> {
    /// Only the OS enumerator supplies these tuples in production. Saved
    /// history strings never manufacture a native ID or an activation row.
    pub(crate) fn from_catalog(version: u64, entries: impl IntoIterator<Item = (String, String, T)>) -> Self {
        let mut index = Self::default();
        let mut seen = std::collections::HashSet::new();
        for (name, key, native) in entries {
            if name.trim().is_empty() || !launcher_history::valid_packaged_key(&key) || !seen.insert(key.clone()) {
                continue;
            }
            let row = PackagedRow { version, slot: index.native.len(), bookmark: Arc::from(key) };
            index.apps.push(IndexedPackagedApp { search: SearchKey::new(&name), row, name, provenance: None });
            index.native.push(native);
        }
        index.disambiguate_names();
        index
    }

    fn disambiguate_names(&mut self) {
        use std::collections::HashMap;
        let mut names = HashMap::<String, usize>::new();
        for app in &self.apps { *names.entry(app.name.to_lowercase()).or_default() += 1; }

        // This is display-only, never package provenance for authorization.
        // For a canonical AUMID like family_publisher!entry, prefer the more
        // recognizable family name + entry; retain publisher when needed.
        let short = |key: &str| -> String {
            key.split_once('!').and_then(|(family, entry)| {
                let (name, _) = family.rsplit_once('_')?;
                Some(format!("{name} / {entry}"))
            }).unwrap_or_else(|| key.into())
        };
        let mut sources = HashMap::<(String, String), usize>::new();
        for app in &self.apps {
            let name = app.name.to_lowercase();
            if names[&name] > 1 { *sources.entry((name, short(app.key()))).or_default() += 1; }
        }
        for app in &mut self.apps {
            let name = app.name.to_lowercase();
            if names[&name] > 1 {
                let displayed = (name, short(app.key()));
                app.provenance = Some(if sources[&displayed] == 1 { displayed.1 } else { app.key().to_owned() });
            }
        }
    }

    pub(crate) fn apps(&self) -> &[IndexedPackagedApp] { &self.apps }

    pub(crate) fn restore_row(&self, previous: &Self, row: &PackagedRow) -> Option<PackagedRow>
    where T: Eq {
        let (key, old_id) = previous.resolve(row)?;
        self.apps.iter().find(|app| app.key() == key && self.native.get(app.row.slot) == Some(old_id))
            .map(|app| app.row.clone())
    }

    pub(crate) fn resolve(&self, row: &PackagedRow) -> Option<(&str, &T)> {
        let app = self.apps.get(row.slot).filter(|app| &app.row == row)?;
        Some((app.key(), self.native.get(row.slot)?))
    }
}

impl IndexedPackagedApp {
    fn key(&self) -> &str { &self.row.bookmark }

    fn label(&self) -> String {
        match &self.provenance {
            Some(source) => format!("{}  ·  {source}  ·  Windows 应用", self.name),
            None => format!("{}  ·  Windows 应用", self.name),
        }
    }
}

pub(crate) enum SurfaceInput<'a> {
    Home { raw: &'a str, object: &'a HostInput },
    Pick { raw: &'a str, object: &'a HostInput, kinds: &'a [ShellItemKind], unavailable: bool },
}

pub(crate) const HOME_RECENT_FOLDED: usize = 12;

pub(crate) struct SurfaceQuery<'a> {
    surface: Surface,
    raw: &'a str,
    query: &'a str,
    payload: Option<HostInput>,
    kinds: &'a [ShellItemKind],
    command_only: bool,
    home_object: bool,
    confirmed_pick_empty: bool,
    expanded_home_recents: bool,
}

impl<'a> SurfaceQuery<'a> {
    pub(crate) fn new(input: SurfaceInput<'a>) -> Self {
        let (surface, raw, object, kinds, unavailable) = match input {
            SurfaceInput::Home { raw, object } => (Surface::Launcher, raw, object, &[][..], false),
            SurfaceInput::Pick { raw, object, kinds, unavailable } => (Surface::Selection, raw, object, kinds, unavailable),
        };
        let launcher = surface == Surface::Launcher;
        let home_object = launcher && object.kind() != InputKind::None;
        let (query, command_only) = if launcher && !home_object { plugins::launcher_text_query(raw) }
            else { (raw.trim(), false) };
        // Pick receives one Shell kind per captured path. A missing or extra
        // record is an incomplete receipt, not a smaller or empty selection.
        // Unknown is itself a record: generic path-only actions can still
        // accept the whole group, without treating those items as files.
        let incomplete_files = !launcher && object.as_files().is_some_and(|paths| paths.len() != kinds.len());
        let payload = if unavailable || incomplete_files {
            None
        } else if object.kind() != InputKind::None {
            Some(object.clone())
        } else if query.is_empty() {
            Some(HostInput::None)
        } else {
            HostInput::text(if launcher { query } else { raw }).ok()
        };
        Self { surface, raw, query, payload, kinds, command_only, home_object,
            confirmed_pick_empty: false, expanded_home_recents: false }
    }

    pub(crate) fn with_confirmed_pick_empty(mut self, confirmed: bool) -> Self {
        self.confirmed_pick_empty = confirmed;
        self
    }

    pub(crate) fn with_expanded_home_recents(mut self, expanded: bool) -> Self {
        self.expanded_home_recents = expanded;
        self
    }

    pub(crate) fn pick_files(&self) -> Option<&HostInput> {
        self.payload.as_ref().filter(|input| self.surface == Surface::Selection && input.kind() == InputKind::FileList)
    }

    /// Resolve activation input exactly as H1 did when rendering a non-object
    /// Home candidate. The native caller still has to prove current ownership.
    #[cfg(windows)]
    pub(crate) fn home_external_payload(&self) -> Option<(&HostInput, bool)> {
        if self.surface != Surface::Launcher || self.home_object { return None; }
        let input = self.payload.as_ref()?;
        (input.kind() != InputKind::None || self.command_only).then_some((input, self.command_only))
    }

    // This is already the bounded descriptor used to match an object row.
    // It is not authority to read the clipboard, raster or a path.
    #[cfg(windows)]
    pub(crate) fn home_external_object(&self) -> Option<&HostInput> {
        self.payload.as_ref().filter(|_| self.surface == Surface::Launcher && self.home_object)
    }

    // Reuse the candidate's typed input without rereading the source window.
    #[cfg(windows)]
    pub(crate) fn pick_external_text(&self) -> Option<&HostInput> {
        self.payload.as_ref().filter(|input|
            self.surface == Surface::Selection && input.kind() == InputKind::Text)
    }

    pub(crate) fn home_highlight_query(&self) -> &'a str {
        if self.surface == Surface::Launcher { self.query } else { "" }
    }
}

pub(crate) struct Catalog<'a> {
    pub(crate) registry: &'a Registry,
    pub(crate) pins: &'a Pins,
    pub(crate) apps: &'a [IndexedApp],
    pub(crate) packaged: &'a [IndexedPackagedApp],
    pub(crate) history: &'a AppHistory,
    pub(crate) settings: &'a Settings,
    // Exact display-only receipt for a retained terminal output; never a launch.
    pub(crate) terminal_quick_output: Option<u64>,
    // Already restricted by the native owner to this exact source window.
    pub(crate) terminal_pick_translation: Option<u64>,
}

/// User jobs serialize in one host and share its monotonically increasing
/// IDs: eligible terminal jobs finish in that order, with no history needed.
pub(crate) fn reopen_output(quick: Option<u64>, translation: Option<u64>, confirmed: bool) -> Option<ReopenOutput> {
    if let Some(id) = translation.filter(|id| confirmed && quick.is_none_or(|quick| quick < *id)) {
        return Some(ReopenOutput::Translation(id));
    }
    quick.map(ReopenOutput::Quick)
}

pub(crate) enum Target<T> {
    App(PathBuf),
    Packaged(PackagedRow),
    Registered(Box<plugins::Match>),
    Extra(T),
}
type Ranked<T> = (i32, (String, Target<T>));

pub(crate) struct Plan<T> {
    pub(crate) rows: Vec<(String, Target<T>)>,
    pub(crate) blank_home: bool,
    pub(crate) home_recent_count: usize,
    pub(crate) filtered_out: bool,
    pub(crate) default_row: usize,
}

pub(crate) fn plan<T>(
    q: &SurfaceQuery<'_>, catalog: Catalog<'_>, extras: impl IntoIterator<Item = (i32, (String, T))>,
) -> Plan<T> {
    let Catalog { registry, pins, apps, packaged, history, settings, terminal_quick_output, terminal_pick_translation } = catalog;
    let launcher = q.surface == Surface::Launcher;
    if launcher && !q.home_object && q.raw.trim().is_empty() {
        // Blank Home is an MRU view. The cache, not the history file, is
        // authoritative about which applications still exist.
        let order = history.order();
        let mut recent: Vec<_> = apps.iter().filter_map(|app|
            history.recent.contains(&app.path).then(|| {
                let prefix = if history.launcher.contains(&app.path) { "★  " } else { "" };
                (order.app(&app.path), format!("{prefix}{}", app.label), Target::App(app.path.clone()))
            })
        ).chain(packaged.iter().filter_map(|app|
            order.packaged(app.key()).map(|rank| (Some(rank), app.label(), Target::Packaged(app.row.clone())))
        )).collect();
        recent.sort_by_key(|(rank, _, _)| *rank);
        let home_recent_count = recent.len();
        let limit = if q.expanded_home_recents { home_recent_count } else { HOME_RECENT_FOLDED };
        let rows = recent.into_iter().take(limit).map(|(_, label, target)| (label, target)).collect();
        return Plan { rows, blank_home: true, home_recent_count, filtered_out: false, default_row: 0 };
    }
    // Unavailable is deliberately not HostInput::None; an error never
    // inherits generic no-selection shortcuts or pinned apps.
    let kind = q.payload.as_ref().map_or(InputKind::Text, HostInput::kind);
    let object = matches!(kind, InputKind::Image | InputKind::FileList);
    let mut matches = q.payload.as_ref().map(|input| {
        if launcher && !q.home_object { registry.query_launcher_input(input, q.command_only, q.raw) }
        else if launcher { registry.query_input(q.surface, input, q.command_only) }
        else { registry.query_pick(input, q.kinds) }
    }).unwrap_or_default();
    let mut filtered_out = false;
    if q.home_object && !q.query.is_empty() {
        let had_compatible = !matches.is_empty();
        let filter = q.query.to_lowercase();
        matches.retain(|hit| hit.title.to_lowercase().contains(&filter));
        filtered_out = had_compatible && matches.is_empty();
    }

    let mut rows: Vec<Ranked<T>> = vec![];
    for mut hit in matches {
        // Legacy empty presentation can still offer built-ins. Only a
        // complete, owned Pick receipt admits the external no-input actions.
        if !launcher && kind == InputKind::None && !q.confirmed_pick_empty
            && matches!(hit.run, Run::External { .. } | Run::ExternalWindow { .. })
        {
            continue;
        }
        if let Run::ReopenProcessOutput { receipt } = &mut hit.run {
            let Some(output) = reopen_output(terminal_quick_output, terminal_pick_translation, q.confirmed_pick_empty)
                else { continue; };
            if let ReopenOutput::Translation(_) = output {
                hit.title = "重开上次输出（翻译）".into();
            }
            *receipt = Some(output);
        }
        if launcher && kind == InputKind::None && !q.command_only { continue; }
        let label = if hit.plugin.is_empty() {
            format!("工具  ·  {}", hit.title)
        } else {
            registry.packages.iter().find(|p| p.id == hit.plugin)
                .map(|p| format!("{}  ·  {}", p.name, hit.title)).unwrap_or_else(|| hit.title.clone())
        };
        let label = if pins.pinned(hit.surface, &hit.id) { format!("★  {label}") } else { label };
        rows.push((pins.adjust(&hit), (label, Target::Registered(Box::new(hit)))));
    }
    // Registered, specialized rows, then applications is the old stable tie
    // order. An extra supplied by the owner does not inherit registry/MRU keys.
    rows.extend(extras.into_iter().map(|(score, (label, target))| (score, (label, Target::Extra(target)))));
    if (!object && launcher && !q.command_only) || (!launcher && kind == InputKind::None) {
        let existing = |paths: &[PathBuf], target: &Path| paths.iter().position(|p| p == target);
        let empty_dashboard = launcher && q.query.is_empty();
        let searched = SearchQuery::new(q.query);
        for a in apps {
            let pinned = existing(if launcher { &history.launcher } else { &history.panel }, &a.path);
            let score = if !launcher {
                let Some(i) = pinned else { continue; };
                90 - i as i32
            } else if empty_dashboard {
                // Preserve the other (non-blank Home) object projections.
                let Some(i) = existing(&history.recent, &a.path) else { continue; };
                200 - i as i32
            } else {
                let base = a.search.rank_query_with(&searched, settings.double_pinyin);
                if base < 0 { continue; }
                base + if pinned.is_some() { 4 } else { 0 }
            };
            let prefix = if pinned.is_some() { "★  " } else { "" };
            rows.push((score, (format!("{prefix}{}", a.label), Target::App(a.path.clone()))));
        }
        if launcher && !q.home_object && !empty_dashboard {
            for app in packaged {
                let score = app.search.rank_query_with(&searched, settings.double_pinyin);
                if score >= 0 { rows.push((score, (app.label(), Target::Packaged(app.row.clone())))); }
            }
        }
    }

    let limit = if q.home_object { 12 } else { 80 };
    let mut default_row = 0;
    if launcher && !q.query.is_empty() && kind == InputKind::Text {
        let order = history.order();
        let preset_ids = settings.eligible_preset_history_ids();
        rows.sort_by_cached_key(|(score, (_, target))| {
            let rank = match target {
                Target::App(path) => order.app(path),
                Target::Packaged(row) => packaged.get(row.slot).filter(|app| app.row == *row)
                    .and_then(|app| order.packaged(app.key())),
                Target::Registered(hit) => launcher_history::registered_key(hit)
                    .filter(|(group, id)| *group != launcher_history::PRESET_HISTORY || preset_ids.contains(id))
                    .and_then(|key| order.action(key)),
                Target::Extra(_) => None,
            };
            launcher_history::sort_key(rank, *score)
        });
    } else if kind == InputKind::FileList {
        // The catalog and, on Home, its label filter have already admitted the
        // whole input; ranking cannot put an incompatible action back in.
        let order = history.order();
        let mut indexed: Vec<_> = rows.into_iter().enumerate().collect();
        // A user's first Enter on a new object must not turn into a
        // clipboard write just because a copy action moved up visually.
        let original = indexed.iter().max_by_key(|(index, (score, _))|
            (*score, Reverse(*index))).map(|(index, _)| *index);
        indexed.sort_by_cached_key(|(_, (score, (_, target)))| {
            let rank = match target {
                Target::Registered(hit) => launcher_history::file_copy_action_id(hit)
                    .and_then(|id| order.action((launcher_history::FILE_COPY_HISTORY, id)))
                    .or_else(|| launcher_history::file_process_key(hit)
                        .and_then(|(group, id)| order.action((&group, &id))))
                    .or_else(|| launcher_history::file_shortcut_key(hit).and_then(|key| order.action(key))),
                _ => None,
            };
            launcher_history::sort_key(rank, *score)
        });
        default_row = indexed.iter().position(|(index, _)| Some(*index) == original).unwrap_or(0);
        if default_row >= limit {
            let original = indexed.remove(default_row);
            default_row = limit - 1;
            indexed.insert(default_row, original);
        }
        rows = indexed.into_iter().map(|(_, row)| row).collect();
    } else {
        rows.sort_by_key(|row| Reverse(row.0));
    }
    Plan {
        rows: rows.into_iter().take(limit).map(|row| row.1).collect(),
        blank_home: false, home_recent_count: 0, filtered_out, default_row,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const RAW_URL: &str = "https://fixture.invalid/a?x=1#mark";
    const OTHER: &str = "fixture.other-url";

    struct Profile(PathBuf);
    impl Profile {
        fn create() -> Self {
            use std::sync::atomic::{AtomicUsize, Ordering};
            static NEXT: AtomicUsize = AtomicUsize::new(0);
            let stamp = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).unwrap().as_nanos();
            let path = std::env::temp_dir().join(format!("qingdock-candidates-{}-{stamp:x}-{}",
                std::process::id(), NEXT.fetch_add(1, Ordering::Relaxed)));
            std::fs::create_dir(&path).unwrap();
            Self(path)
        }
    }
    impl Drop for Profile {
        fn drop(&mut self) { let _ = std::fs::remove_dir_all(&self.0); }
    }

    fn app(label: &str) -> IndexedApp {
        IndexedApp { label: label.into(), path: label.into(), search: SearchKey::new(label) }
    }

    fn labels<T>(output: &Plan<T>) -> Vec<&str> {
        output.rows.iter().map(|(label, _)| label.as_str()).collect()
    }

    #[test]
    fn home_shortcut_usage_follows_winning_rule_and_input_policy() {
        let profile = Profile::create();
        let settings = Settings::parse(r#"{"Shortcuts":[
            {"Name":"回显","Keyword":"echo","Path":"private-program.ps1","UseInput":true},
            {"Name":"票据","Keyword":"ticket","Path":"private-program.ps1","Args":["private-argument"],
             "UseInput":true,"Confirm":false,"Match":[
              {"Kind":"Regex","Value":"^票据：(前缀)/(.+)$","Capture":2},
              {"Kind":"Regex","Value":"ID=[0-9]+"},
              {"Kind":"Regex","Value":"^ticket (?:.+)(!)$","Capture":1},
              {"Kind":"Keyword","Value":"tk"},
              {"Kind":"Url"}]},
            {"Name":"固定命令","Keyword":"fixed","Path":"private-program.ps1","Args":["private-argument"]}
        ]}"#).unwrap();
        let registry = Registry::load(&settings, &profile.0, &profile.0);
        let pins = Pins::default();
        let history = AppHistory::default();
        let none = HostInput::None;
        let make = |registry: &Registry, input| plan::<()>(&SurfaceQuery::new(input),
            Catalog { registry, pins: &pins, apps: &[], packaged: &[], history: &history,
                settings: &settings, terminal_quick_output: None, terminal_pick_translation: None }, []);
        const EMPTY: &str = "本次无文字，可输入关键字＋空格＋文字";
        const CONFIRM: &str = "执行前确认";
        const DIRECT: &str = "不经确认直接执行";
        for (query, keyword, alias, payload, effect, confirmation) in [
            (">", "echo", None, "", EMPTY, CONFIRM),
            (">", "ticket", None, "", EMPTY, DIRECT),
            ("ec", "echo", None, "", EMPTY, CONFIRM),
            ("echo", "echo", None, "", EMPTY, CONFIRM),
            ("echo 轻坞", "echo", None, "轻坞", "传入关键字后的文字", CONFIRM),
            ("票据：前缀/合成示例", "ticket", None, "合成示例", "传入正则捕获的第 2 组", DIRECT),
            ("前缀 ID=2048 尾部", "ticket", None, "前缀 ID=2048 尾部", "传入整段输入，不限于正则命中部分", DIRECT),
            (RAW_URL, "ticket", None, RAW_URL, "传入完整网址", DIRECT),
            ("ticket 合成示例!", "ticket", None, "合成示例!", "传入关键字后的文字", DIRECT),
            ("tk", "ticket", Some("tk"), "", EMPTY, DIRECT),
            ("TK 别名输入", "ticket", Some("tk"), "别名输入", "传入关键字后的文字", DIRECT),
            ("fixed 合成示例", "fixed", None, "合成示例", "不传入搜索文字（已关闭）", CONFIRM),
        ] {
            let rows = make(&registry, SurfaceInput::Home { raw: query, object: &none });
            let hit = rows.rows.iter().find_map(|(_, row)| match row {
                Target::Registered(hit) if matches!(&hit.run, Run::Shortcut(s) if s.keyword == keyword) => Some(hit),
                _ => None,
            }).unwrap_or_else(|| panic!("missing {keyword} for {query}"));
            assert_eq!(hit.input, payload);
            let label = alias.map_or_else(|| format!("关键字：{keyword}"), |key| format!("附加关键字：{key}"));
            assert_eq!(hit.home_shortcut_usage(), Some(format!("{label}\r\n{effect}\r\n{confirmation}")));
        }

        let pick = || SurfaceInput::Pick { raw: "票据：前缀/合成示例", object: &none, kinds: &[], unavailable: false };
        assert!(make(&registry, pick()).rows.iter().any(|(_, row)| matches!(row, Target::Registered(hit)
            if hit.id == "qingdock.shortcuts/ticket" && hit.input == "合成示例" && hit.home_shortcut_usage().is_none())));
        std::fs::write(profile.0.join(plugins::VISIBILITY_FILE),
            r#"{"qingdock.shortcuts":{"HideLauncher":true}}"#).unwrap();
        let hidden = Registry::load(&settings, &profile.0, &profile.0);
        assert!(!make(&hidden, SurfaceInput::Home { raw: ">", object: &none }).rows.iter().any(|(_, row)|
            matches!(row, Target::Registered(hit) if hit.plugin == plugins::SHORTCUTS)));
        assert!(make(&hidden, pick()).rows.iter().any(|(_, row)|
            matches!(row, Target::Registered(hit) if hit.id == "qingdock.shortcuts/ticket")));
    }

    #[test]
    fn same_v1_action_id_and_exact_url_are_planned_for_home_and_pick() {
        let profile = Profile::create();
        let sample = profile.0.join("plugins/sample");
        let other = profile.0.join("plugins/other");
        std::fs::create_dir_all(&sample).unwrap();
        std::fs::create_dir_all(&other).unwrap();
        std::fs::write(sample.join("plugin.json"), include_str!("../assets/sample/url-inspect/plugin.json")).unwrap();
        std::fs::write(other.join("plugin.json"), r#"{
            "ApiVersion":1,"Id":"fixture.other-url","Name":"网址拆解（示例）","Version":"1",
            "Actions":[{"Id":"inspect","Title":"拆解网址","Surfaces":["Launcher","Selection"],
              "Match":[{"Kind":"Url"}],"Run":{"Kind":"Process","Path":"owned-placeholder.exe"}}]
        }"#).unwrap();
        std::fs::write(profile.0.join("plugins-enabled.json"),
            r#"{"example.url-inspect":true,"fixture.other-url":true}"#).unwrap();
        let settings = Settings::default();
        let registry = Registry::load(&settings, &profile.0, &profile.0);
        let pins = Pins::default();
        let history = AppHistory::default();
        let none = HostInput::None;
        let make = |registry: &Registry, input: SurfaceInput<'_>| plan(&SurfaceQuery::new(input),
            Catalog { registry, pins: &pins, apps: &[], packaged: &[], history: &history,
                settings: &settings, terminal_quick_output: None, terminal_pick_translation: None },
            std::iter::empty::<(i32, (String, ()))>());
        let is_target = |action: &Target<()>, id: &str| matches!(action, Target::Registered(hit) if hit.id == id);
        for (surface, input) in [
            (Surface::Launcher, SurfaceInput::Home { raw: RAW_URL, object: &none }),
            (Surface::Selection, SurfaceInput::Pick { raw: RAW_URL, object: &none, kinds: &[], unavailable: false }),
        ] {
            let p = make(&registry, input);
            let mut labels = Vec::new();
            for id in [plugins::URL_INSPECT, "fixture.other-url/inspect"] {
                let Some((label, Target::Registered(hit))) = p.rows.iter().find(|(_, action)| is_target(action, id))
                    else { panic!("each external package must be eligible on both real surfaces"); };
                labels.push(label);
                assert_eq!((hit.surface, hit.input.as_str()), (surface, RAW_URL));
                assert!(matches!(&hit.run, Run::External { action, .. } if action == "inspect"));
            }
            assert_eq!(labels[0], labels[1]); // Display text must not become the action identity.
        }

        for prefix in ["url ", ">url "] {
            let raw = format!("{prefix}{RAW_URL}");
            let p = make(&registry, SurfaceInput::Home { raw: &raw, object: &none });
            assert!(p.rows.iter().any(|(_, action)| matches!(action, Target::Registered(hit)
                if hit.id == plugins::URL_INSPECT && hit.input == RAW_URL)));
            assert!(!p.rows.iter().any(|(_, action)| is_target(action, "fixture.other-url/inspect")));
        }

        std::fs::write(profile.0.join("plugins-enabled.json"),
            format!(r#"{{"example.url-inspect":true,"{OTHER}":false}}"#)).unwrap();
        let disabled = Registry::load(&settings, &profile.0, &profile.0);
        for input in [
            SurfaceInput::Home { raw: RAW_URL, object: &none },
            SurfaceInput::Pick { raw: RAW_URL, object: &none, kinds: &[], unavailable: false },
        ] {
            let p = make(&disabled, input);
            assert!(p.rows.iter().any(|(_, action)| is_target(action, plugins::URL_INSPECT)));
            assert!(!p.rows.iter().any(|(_, action)| is_target(action, "fixture.other-url/inspect")));
        }
    }

    #[test]
    fn home_and_pick_keep_distinct_empty_and_unavailable_behavior() {
        let profile = Profile::create();
        let mut settings = Settings::default();
        settings.shortcuts.clear();
        settings.presets.clear();
        let registry = Registry::load(&settings, &profile.0, &profile.0);
        let mut pins = Pins::default();
        let none = HostInput::None;
        let apps: Vec<_> = ["sys recent", "sys first", "sys second", "sys last used", "unmatched recent"]
            .into_iter().map(app).chain((0..13).map(|i| app(&format!("Other-{i}")))).collect();
        let path = |label: &str| PathBuf::from(label);
        let mut history = AppHistory::default();
        history.touch(&path("sys recent"));
        history.complete_action(Some((String::new(), plugins::SYSTEM_RESOURCE.into())), true);
        history.touch(&path("sys last used"));
        history.touch(&path("unmatched recent"));
        for index in 0..13 { history.touch(&path(&format!("Other-{index}"))); }
        history.panel.push(path("sys first"));
        assert!(pins.toggle(Surface::Selection, plugins::SYSTEM_RESOURCE));
        let catalog = || Catalog { registry: &registry, pins: &pins, apps: &apps, packaged: &[], history: &history,
            settings: &settings, terminal_quick_output: None, terminal_pick_translation: None };
        let make = |input| plan(&SurfaceQuery::new(input), catalog(), Vec::<(i32, (String, ()))>::new());
        let home = make(SurfaceInput::Home { raw: "sys", object: &none });
        let names = labels(&home);
        let position = |s| names.iter().position(|&name| name == s).unwrap();
        assert!(position("sys last used") < position("工具  ·  系统资源速览"));
        assert!(position("工具  ·  系统资源速览") < position("sys recent"));
        assert!(position("sys first") < position("sys second"));
        assert!(!names.contains(&"unmatched recent"));
        let blank = make(SurfaceInput::Home { raw: " \t", object: &none });
        assert!(blank.blank_home);
        assert_eq!(blank.rows.len(), 12);
        assert_eq!(labels(&blank)[0], "Other-12");
        assert!(blank.rows.iter().all(|(_, action)| matches!(action, Target::App(_))));

        let command = make(SurfaceInput::Home { raw: ">sys", object: &none });
        assert!(!command.blank_home && command.rows.is_empty());
        let pick = make(SurfaceInput::Pick { raw: "", object: &none, kinds: &[], unavailable: false });
        let names = labels(&pick);
        assert!(names.contains(&"★  sys first") && !names.contains(&"sys last used"));
        assert!(names.contains(&"★  工具  ·  系统资源速览"));
        let unavailable = SurfaceInput::Pick { raw: "", object: &none, kinds: &[], unavailable: true };
        assert!(make(unavailable).rows.is_empty());
        let recovery = plan(&SurfaceQuery::new(SurfaceInput::Pick { raw: "", object: &none, kinds: &[], unavailable: true }),
            catalog(), [(100, ("用已复制的文字提问…".into(), 37))]);
        assert!(matches!(recovery.rows.as_slice(), [(_, Target::Extra(37))]));
    }

    #[test]
    fn packaged_open_waits_for_both_queued_and_in_flight_paste() {
        assert!(packaged_activation_input(InputKind::None, false, false).is_ok());
        for (queued, reading) in [(true, false), (false, true), (true, true)] {
            assert!(packaged_activation_input(InputKind::None, queued, reading).is_err());
        }
        for kind in [InputKind::Text, InputKind::Image, InputKind::FileList] {
            assert!(packaged_activation_input(kind, false, false).is_err());
        }
    }

    #[test]
    fn packaged_candidates_keep_paths_distinct_and_never_revive_a_stale_native_row() {
        let profile = Profile::create();
        let settings = Settings { shortcuts: vec![], presets: vec![], ..Default::default() };
        let registry = Registry::load(&settings, &profile.0, &profile.0);
        let pins = Pins::default();
        let none = HostInput::None;
        let mut history = AppHistory::default();
        let a = "synthetic.alpha_123!app";
        let b = "synthetic.beta_456!app";
        let apps = [IndexedApp { label: "Visual App".into(), path: "Visual App.lnk".into(),
            search: SearchKey::new("Visual App") }];
        history.touch(&apps[0].path);
        assert!(!history.complete_packaged(b, false));
        assert!(history.complete_packaged(a, true));
        let entries = |version| PackagedIndex::from_catalog(version,
            [("Visual App".into(), a.into(), 23), ("Visual App".into(), b.into(), 42)]);
        let original = entries(7);
        let project = |text, object, package: &PackagedIndex<i32>| plan::<()>(
            &SurfaceQuery::new(SurfaceInput::Home { raw: text, object }),
            Catalog { registry: &registry, pins: &pins, apps: &apps, packaged: package.apps(),
                history: &history, settings: &settings, terminal_quick_output: None, terminal_pick_translation: None }, []);
        let query = project("va", &none, &original);
        assert!(matches!(query.rows.as_slice(), [(label_a, Target::Packaged(first)),
            (path_label, Target::App(path)), (label_b, Target::Packaged(second))]
            if label_a.contains("synthetic.alpha / app") && label_b.contains("synthetic.beta / app")
                && label_a != label_b && path_label == "Visual App"
                && original.resolve(first) == Some((a, &23)) && original.resolve(second) == Some((b, &42))
                && path == &apps[0].path));
        let Target::Packaged(stale_row) = &query.rows[0].1 else { panic!("expected package") };
        assert!(project("", &none, &original).rows.iter().all(|(_, target)|
            !matches!(target, Target::Packaged(row) if original.resolve(row) == Some((b, &42)))));
        assert_eq!(project("", &none, &original).home_recent_count, 2);
        let object = HostInput::text("separate object").unwrap();
        for denied in [project(">va", &none, &original), project("va", &object, &original)] {
            assert!(denied.rows.iter().all(|(_, target)| !matches!(target, Target::Packaged(_))));
        }
        let replacement = PackagedIndex::from_catalog(8, [("Visual App".into(), b.into(), 42)]);
        // Same numeric slot + same title is insufficient, even if the uninstalled
        // package's old history credit still exists on disk.
        assert_eq!(replacement.resolve(stale_row), None);
        assert!(replacement.restore_row(&original, stale_row).is_none());
        let reordered = PackagedIndex::from_catalog(9, [
            ("Visual App".into(), b.into(), 42), ("Visual App".into(), a.into(), 23),
        ]);
        let fresh = reordered.restore_row(&original, stale_row).unwrap();
        assert!(&fresh != stale_row && fresh.same_bookmark(stale_row) && reordered.resolve(&fresh) == Some((a, &23)));
        let sibling = &replacement.apps()[0].row;
        assert!(!sibling.same_bookmark(stale_row));
        assert_eq!(project("", &none, &replacement).home_recent_count, 1);
        assert!(matches!(project("va", &none, &replacement).rows.as_slice(),
            [(_, Target::App(_)), (label, Target::Packaged(row))]
                if label == "Visual App  ·  Windows 应用" && replacement.resolve(row) == Some((b, &42))));
        let twin = PackagedIndex::from_catalog(10, [
            ("Visual App".into(), "synthetic.alpha_999!app".into(), 2),
            ("Visual App".into(), a.into(), 3),
        ]);
        let labels = twin.apps().iter().map(IndexedPackagedApp::label).collect::<Vec<_>>();
        assert!(labels[0].contains("synthetic.alpha_999!app") && labels[1].contains(a));
    }

    #[test]
    fn pick_requires_the_whole_file_receipt_but_keeps_mixed_generic_actions() {
        let profile = Profile::create();
        let sample = profile.0.join("plugins/whole-files");
        std::fs::create_dir_all(&sample).unwrap();
        std::fs::write(sample.join("plugin.json"), r#"{
            "ApiVersion":1,"Id":"fixture.whole-files","Name":"Files","Version":"1",
            "Actions":[{"Id":"inspect","Title":"Inspect files","Surfaces":["Selection"],
              "Match":[{"Kind":"Files"}],"Run":{"Kind":"Process","Path":"owned-placeholder.exe"}}]
        }"#).unwrap();
        std::fs::write(profile.0.join("plugins-enabled.json"),
            r#"{"fixture.whole-files":true}"#).unwrap();
        let settings = Settings::default();
        let registry = Registry::load(&settings, &profile.0, &profile.0);
        let pins = Pins::default();
        let history = AppHistory::default();
        let files = HostInput::files(["one.jpg", "folder.jpg", "browsable.zip"]
            .map(|name| profile.0.join(name)).into()).unwrap();
        fn query<'a>(files: &'a HostInput, kinds: &'a [ShellItemKind]) -> SurfaceQuery<'a> {
            SurfaceQuery::new(SurfaceInput::Pick { raw: "", object: files, kinds, unavailable: false })
        }
        let plan_for = |q: &SurfaceQuery<'_>| plan(q,
            Catalog { registry: &registry, pins: &pins, apps: &[], packaged: &[], history: &history,
                settings: &settings, terminal_quick_output: None, terminal_pick_translation: None },
            std::iter::empty::<(i32, (String, ()))>());

        for wrong_count in [&[][..], &[ShellItemKind::File][..], &[ShellItemKind::File; 4][..]] {
            let incomplete = query(&files, wrong_count);
            assert!(incomplete.pick_files().is_none());
            assert!(plan_for(&incomplete).rows.is_empty());
        }
        let kinds = [ShellItemKind::File, ShellItemKind::Folder, ShellItemKind::Unknown];
        let complete = query(&files, &kinds);
        assert_eq!(complete.pick_files().and_then(HostInput::as_files), files.as_files());
        assert!(plan_for(&complete).rows.iter().any(|(_, row)| matches!(
            row, Target::Registered(hit) if hit.id == "fixture.whole-files/inspect"
                && hit.input_kind == InputKind::FileList && hit.input.is_empty()
        )));
    }

    #[test]
    fn external_no_input_requires_confirmed_pick_before_rank_or_cap() {
        let profile = Profile::create();
        let folder = profile.0.join("plugins/empty");
        std::fs::create_dir_all(&folder).unwrap();
        std::fs::write(folder.join("plugin.json"), r#"{
            "ApiVersion":1,"Id":"fixture.empty","Name":"NoInput fixture","Version":"1",
            "Actions":[
                {"Id":"process","Title":"Process","Surfaces":["Launcher","Selection"],
                 "Match":[{"Kind":"NoInput"},{"Kind":"AnyText"}],
                 "Run":{"Kind":"Process","Path":"not-executed.exe"}},
                {"Id":"window","Title":"Window","Surfaces":["Launcher","Selection"],
                 "Match":[{"Kind":"NoInput"}],
                 "Run":{"Kind":"Window","Path":"not-executed.exe"}}
            ]
        }"#).unwrap();
        std::fs::write(profile.0.join("plugins-enabled.json"), r#"{"fixture.empty":true}"#).unwrap();
        let settings = Settings::default();
        let registry = Registry::load(&settings, &profile.0, &profile.0);
        let mut pins = Pins::default();
        assert!(pins.toggle(Surface::Selection, "fixture.empty/process"));
        assert!(pins.toggle(Surface::Selection, "fixture.empty/window"));
        let history = AppHistory::default();
        let none = HostInput::None;
        let render = |input, proof, fill| plan(&SurfaceQuery::new(input).with_confirmed_pick_empty(proof),
            Catalog { registry: &registry, pins: &pins, apps: &[], packaged: &[], history: &history,
                settings: &settings, terminal_quick_output: None, terminal_pick_translation: None },
            (0..fill).map(|i| (0, (format!("safe row {i}"), i))));
        let pick = |raw, unavailable| SurfaceInput::Pick { raw, object: &none, kinds: &[], unavailable };
        let has = |plan: &Plan<i32>, id: &str| plan.rows.iter().any(|(_, row)| matches!(row,
            Target::Registered(hit) if hit.id == id));
        let extra_count = |plan: &Plan<i32>| plan.rows.iter().filter(|(_, row)| matches!(row, Target::Extra(_))).count();
        let unproven = render(pick("", false), false, 80);
        let confirmed = render(pick("", false), true, 80);
        for id in ["fixture.empty/process", "fixture.empty/window"] {
            assert!(!has(&unproven, id), "even a pinned external action needs complete empty proof");
            assert!(has(&confirmed, id));
        }
        assert!(has(&unproven, plugins::PICK_QUICK_WORKBENCH) && has(&confirmed, plugins::PICK_QUICK_WORKBENCH));
        assert_eq!(unproven.rows.len(), 80);
        assert_eq!(confirmed.rows.len(), 80);
        assert_eq!(extra_count(&unproven), extra_count(&confirmed) + 2);
        assert!(render(pick("", true), true, 0).rows.is_empty());
        assert!(has(&render(pick("fixture text", false), false, 0), "fixture.empty/process"));
        let home = render(SurfaceInput::Home { raw: ">", object: &none }, false, 0);
        assert!(has(&home, "fixture.empty/process") && has(&home, "fixture.empty/window"));
    }

    #[test]
    fn reopen_chooses_exact_terminal_receipt_only_in_empty_pick() {
        use ReopenOutput::{Quick, Translation};
        assert_eq!(reopen_output(Some(4), Some(5), false), Some(Quick(4)));
        assert_eq!(reopen_output(None, Some(5), false), None);
        assert_eq!(reopen_output(Some(4), Some(5), true), Some(Translation(5)));
        assert_eq!(reopen_output(Some(6), Some(5), true), Some(Quick(6)));
        let profile = Profile::create();
        let history = AppHistory::default();
        let settings = Settings::default();
        let registry = Registry::load(&settings, &profile.0, &profile.0);
        let mut pins = Pins::default();
        assert!(pins.toggle(Surface::Selection, "core/panel/process-output"));
        let none = HostInput::None;
        let receipts = |input, proof| {
            let plan = plan::<()>(&SurfaceQuery::new(input).with_confirmed_pick_empty(proof), Catalog {
                registry: &registry, pins: &pins, apps: &[], packaged: &[], history: &history, settings: &settings,
                terminal_quick_output: Some(4), terminal_pick_translation: Some(5),
            }, []);
            plan.rows.into_iter().filter_map(|(label, target)| match target {
                Target::Registered(hit) if hit.id == "core/panel/process-output" => match hit.run {
                    Run::ReopenProcessOutput { receipt } => Some((label, receipt)),
                    _ => panic!("unexpected output action"),
                },
                _ => None,
            }).collect::<Vec<_>>()
        };
        let pick = |raw, unavailable| SurfaceInput::Pick { raw, object: &none, kinds: &[], unavailable };
        let confirmed = receipts(pick("", false), true);
        assert_eq!(confirmed.len(), 1);
        assert!(confirmed[0].0.ends_with("重开上次输出（翻译）"));
        assert_eq!(confirmed[0].1, Some(Translation(5)));
        let unconfirmed = receipts(pick("", false), false);
        assert_eq!(unconfirmed.len(), 1);
        assert!(unconfirmed[0].0.ends_with("重开快捷指令输出"));
        assert_eq!(unconfirmed[0].1, Some(Quick(4)));
        assert!(receipts(pick("", true), true).is_empty());
        assert!(receipts(pick("合成文字", false), true).is_empty());
        assert!(receipts(SurfaceInput::Home { raw: "", object: &none }, true).is_empty());
    }

    #[test]
    fn typed_external_process_recency_is_dual_surface_and_keeps_original_default_at_cap() {
        const PACKAGE: &str = "fixture.whole-recency";
        let profile = Profile::create();
        let bundle = profile.0.join("plugins/whole-recency");
        std::fs::create_dir_all(&bundle).unwrap();
        let mut actions: Vec<_> = (0..14).map(|i| serde_json::json!({
            "Id":format!("file-{i:02}"), "Title":format!("Fixture action {i:02}"),
            "Surfaces":["Launcher", "Selection"],
            "Match":[{"Kind":"Files"}, {"Kind":"Keyword","Value":"dual"}],
            "Run":{"Kind":"Process","Path":"not-executed.exe"}
        })).collect();
        actions.push(serde_json::json!({
            "Id":"image","Title":"Fixture image only","Surfaces":["Launcher", "Selection"],
            "Match":[{"Kind":"Image"}], "Run":{"Kind":"Process","Path":"not-executed.exe"}
        }));
        std::fs::write(bundle.join("plugin.json"), serde_json::json!({
            "ApiVersion":1,"Id":PACKAGE,"Name":"Typed process fixture","Version":"1","Actions":actions
        }).to_string()).unwrap();
        std::fs::write(profile.0.join("plugins-enabled.json"), serde_json::json!({(PACKAGE):true}).to_string()).unwrap();
        let settings = Settings::default();
        let registry = Registry::load(&settings, &profile.0, &profile.0);
        let pins = Pins::default();
        let files = HostInput::files(["one.jpg","directory.txt"].map(|n| profile.0.join(n)).into()).unwrap();
        let kinds = [ShellItemKind::File, ShellItemKind::Folder];
        let home = registry.query_input(Surface::Launcher, &files, false);
        let pick = registry.query_pick(&files, &kinds);
        let mut history = AppHistory::default();
        for i in 0..14 {
            let id = format!("{PACKAGE}/file-{i:02}");
            let home_key = home.iter().find(|hit| hit.id == id).and_then(launcher_history::file_process_key).unwrap();
            let pick_key = pick.iter().find(|hit| hit.id == id).and_then(launcher_history::file_process_key).unwrap();
            assert_eq!(home_key, pick_key);
            assert!(history.complete_action(Some(home_key), true));
        }
        // Neither a typed entry of another kind nor a text receipt for the
        // exact same plugin/action can displace these FileList rows.
        history.complete_action(Some((format!("file-list/{PACKAGE}"), "image".into())), true);
        history.complete_action(Some((PACKAGE.into(), "file-01".into())), true);
        let serialized = history.json().unwrap();
        assert!(!serialized.contains("directory.txt") && !serialized.contains("one.jpg"));
        let history = AppHistory::read(serialized.as_bytes()).unwrap();
        let plan_for = |input| plan(&SurfaceQuery::new(input),
            Catalog { registry: &registry, pins: &pins, apps: &[], packaged: &[], history: &history,
                settings: &settings, terminal_quick_output: None, terminal_pick_translation: None },
            std::iter::empty::<(i32, (String, ()))>());
        let id = |p: &Plan<()>, row: usize| -> String {
            let Target::Registered(hit) = &p.rows[row].1 else { panic!("fixture row was not registered") };
            hit.id.clone()
        };

        let home = plan_for(SurfaceInput::Home { raw: "", object: &files });
        assert_eq!(home.rows.len(), 12);
        assert_eq!(id(&home, 0), format!("{PACKAGE}/file-13"));
        assert_eq!(id(&home, 10), format!("{PACKAGE}/file-03"));
        assert_eq!(home.default_row, 11);
        assert_eq!(id(&home, home.default_row), "core/object/files");
        let narrowed = plan_for(SurfaceInput::Home { raw: "action 04", object: &files });
        assert_eq!(narrowed.rows.len(), 1);
        assert_eq!(id(&narrowed, 0), format!("{PACKAGE}/file-04"));
        let pick = plan_for(SurfaceInput::Pick { raw: "", object: &files, kinds: &kinds, unavailable: false });
        assert_eq!(id(&pick, 0), format!("{PACKAGE}/file-13"));
        assert_eq!(id(&pick, pick.default_row), "core/object/files");
        assert!(!pick.rows.iter().any(|(_, row)| matches!(row, Target::Registered(hit) if hit.id.ends_with("/image"))));
        assert!(plan_for(SurfaceInput::Pick { raw: "", object: &files, kinds: &kinds[..1], unavailable: false }).rows.is_empty());
        let empty = HostInput::None;
        let text = plan_for(SurfaceInput::Home { raw: "dual a fixture", object: &empty });
        assert_eq!(id(&text, 0), format!("{PACKAGE}/file-01"));
        assert!(registry.query_launcher_input(&HostInput::text("dual a fixture").unwrap(), false, "dual a fixture")
            .iter().all(|hit| launcher_history::file_process_key(hit).is_none()));
    }

    #[test]
    fn file_shortcuts_share_file_order_only_after_matching_the_whole_group() {
        const FIRST: &str = "11111111111111111111111111111111";
        const SECOND: &str = "22222222222222222222222222222222";
        let profile = Profile::create();
        let settings = Settings::parse(&format!(r#"{{"Shortcuts":[
            {{"Name":"Same name","Keyword":"first","Path":"do-not-run.ps1","HistoryId":"{FIRST}","FileExtensions":["png"]}},
            {{"Name":"Same name","Keyword":"second","Path":"do-not-run.ps1","HistoryId":"{SECOND}","FileExtensions":["png","jpg"]}},
            {{"Name":"Old command","Keyword":"legacy","Path":"do-not-run.ps1","FileExtensions":["png"]}}
        ]}}"#)).unwrap();
        let registry = Registry::load(&settings, &profile.0, &profile.0);
        let pins = Pins::default();
        let local = Path::new(if cfg!(windows) { r"C:\QingDock-Fixture" } else { "/qingdock-fixture" });
        let files = HostInput::files(["private-one.png", "private-two.png"].map(|name| local.join(name)).into()).unwrap();
        let mixed_extensions = HostInput::files(["private-one.png", "private-two.jpg"].map(|name| local.join(name)).into()).unwrap();
        let both_files = [ShellItemKind::File; 2];
        let first = format!("{}/first", plugins::SHORTCUTS);
        let second = format!("{}/second", plugins::SHORTCUTS);
        let legacy = format!("{}/legacy", plugins::SHORTCUTS);
        let hits = registry.query_pick(&files, &both_files);
        let key_for = |action: &str| hits.iter().find(|hit| hit.id == action)
            .and_then(launcher_history::file_shortcut_key);
        let key = key_for(&first).unwrap();
        let other = key_for(&second).unwrap();
        assert_eq!((key.1, other.1), (FIRST, SECOND));
        assert_ne!(key.0, plugins::SHORTCUTS);
        assert!(hits.iter().any(|hit| hit.id == legacy));
        assert_eq!(key_for(&legacy), None);
        let own = |(group, id): (&str, &str)| (group.to_owned(), id.to_owned());
        let render = |registry: &Registry, input: SurfaceInput<'_>, history: &AppHistory| plan(&SurfaceQuery::new(input),
            Catalog { registry, pins: &pins, apps: &[], packaged: &[], history, settings: &settings,
                terminal_quick_output: None, terminal_pick_translation: None },
            std::iter::empty::<(i32, (String, ()))>());
        let pick = |object, kinds| SurfaceInput::Pick { raw: "", object, kinds, unavailable: false };
        let row_ids = |plan: &Plan<()>| plan.rows.iter().filter_map(|(_, row)| match row {
            Target::Registered(hit) => Some(hit.id.clone()),
            _ => None,
        }).collect::<Vec<_>>();

        let mut history = AppHistory::default();
        let input = || pick(&files, &both_files);
        let baseline = render(&registry, input(), &history);
        assert!(history.complete_action(Some(own((plugins::SHORTCUTS, SECOND))), true));
        assert_eq!(row_ids(&render(&registry, input(), &history)), row_ids(&baseline));
        assert!(history.complete_action(Some(own((launcher_history::FILE_COPY_HISTORY, plugins::COPY_FILE_NAMES))), true));
        assert!(history.complete_action(Some(own(other)), true));
        assert!(history.complete_action(Some(own(key)), true));
        assert!(!history.complete_action(Some(own(other)), false));
        let serialized = history.json().unwrap();
        for sensitive in ["private-one", "private-two", "Same name", "do-not-run"] {
            assert!(!serialized.contains(sensitive));
        }
        let history = AppHistory::read(serialized.as_bytes()).unwrap();
        let ranked = render(&registry, input(), &history);
        let ranked_ids = row_ids(&ranked);
        assert_eq!(&ranked_ids[..3], &[first.as_str(), second.as_str(), plugins::COPY_FILE_NAMES]);
        assert_eq!(ranked_ids[ranked.default_row], row_ids(&baseline)[baseline.default_row]);
        let mixed = row_ids(&render(&registry, pick(&mixed_extensions, &both_files), &history));
        assert_eq!(mixed[0], second);
        assert!(!mixed.contains(&first));
        let folder = row_ids(&render(&registry, pick(&files, &[ShellItemKind::File, ShellItemKind::Folder]), &history));
        assert!(!folder.contains(&first) && !folder.contains(&second));
        let home = row_ids(&render(&registry, SurfaceInput::Home { raw: "", object: &files }, &history));
        assert!(!home.contains(&first) && !home.contains(&second));
        let text = HostInput::text("selected text").unwrap();
        assert!(registry.query_pick(&text, &[]).iter().all(|hit| launcher_history::file_shortcut_key(hit).is_none()));

        let visibility = profile.0.join(plugins::SHORTCUT_VISIBILITY_FILE);
        assert!(registry.file_shortcut_history_eligible(&profile.0, FIRST));
        std::fs::write(&visibility, format!(r#"{{"{FIRST}":{{"HideSelection":true}}}}"#)).unwrap();
        assert!(!registry.file_shortcut_history_eligible(&profile.0, FIRST));
        assert!(registry.file_shortcut_history_eligible(&profile.0, SECOND));
        let hidden = Registry::load(&settings, &profile.0, &profile.0);
        assert!(!row_ids(&render(&hidden, input(), &history)).contains(&first));
        std::fs::write(profile.0.join("plugins-enabled.json"), r#"{"qingdock.shortcuts":false}"#).unwrap();
        assert!(!registry.file_shortcut_history_eligible(&profile.0, SECOND));
    }

    #[test]
    fn file_copy_recency_joins_exact_actions_only_after_whole_selection_eligibility() {
        let profile = Profile::create();
        let settings = Settings::default();
        let registry = Registry::load(&settings, &profile.0, &profile.0);
        let pins = Pins::default();
        let input = HostInput::files(["one.jpg", "second.txt"].map(|n| profile.0.join(n)).into()).unwrap();
        let mut history = AppHistory::default();
        let group = launcher_history::FILE_COPY_HISTORY;
        for (id, success) in [
            (plugins::COPY_FILE_NAMES, true), (plugins::COPY_FILE_PATHS, true),
            (plugins::COPY_FILE_STEMS, true), (plugins::COPY_FILE_NAMES, false),
        ] {
            assert_eq!(history.complete_action(Some((group.into(), id.into())), success), success);
        }
        let serialized = history.json().unwrap();
        assert!(!serialized.contains("one.jpg"));
        let reloaded = AppHistory::read(serialized.as_bytes()).unwrap();
        let mixed = [ShellItemKind::File, ShellItemKind::Folder];
        let file_pair = [ShellItemKind::File; 2];
        let plan_for = |surface, history: &AppHistory| plan(&SurfaceQuery::new(surface),
            Catalog { registry: &registry, pins: &pins, apps: &[], packaged: &[], history,
                settings: &settings, terminal_quick_output: None, terminal_pick_translation: None },
            std::iter::empty::<(i32, (String, ()))>());
        let ids = |p: Plan<()>| p.rows.into_iter().filter_map(|(_, row)| match row {
            Target::Registered(hit) => Some(hit.id),
            _ => None,
        }).collect::<Vec<_>>();
        for history in [&history, &reloaded] {
            let home = |raw| SurfaceInput::Home { raw, object: &input };
            let pick = |kinds| SurfaceInput::Pick { raw: "", object: &input, kinds, unavailable: false };
            let home_plan = plan_for(home(""), history);
            let home_default = home_plan.default_row;
            let home_ids = ids(home_plan);
            let home_without_recency = ids(plan_for(home(""), &AppHistory::default()));
            assert_eq!(home_ids[home_default], home_without_recency[0]);
            assert_eq!(&home_ids[..2], &[plugins::COPY_FILE_PATHS, plugins::COPY_FILE_NAMES]);
            assert!(!home_ids.iter().any(|id| id == plugins::COPY_FILE_STEMS));
            assert_eq!(ids(plan_for(home("文件名"), history)), [plugins::COPY_FILE_NAMES]);
            assert!(ids(plan_for(home("无匹配项"), history)).is_empty());
            let mixed_ids = ids(plan_for(pick(&mixed), history));
            assert_eq!(&mixed_ids[..2], &[plugins::COPY_FILE_PATHS, plugins::COPY_FILE_NAMES]);
            assert!(!mixed_ids.iter().any(|id| id == plugins::COPY_FILE_STEMS));
            let files_plan = plan_for(pick(&file_pair), history);
            let file_default = files_plan.default_row;
            let files = ids(files_plan);
            assert_eq!(&files[..3], &[plugins::COPY_FILE_STEMS, plugins::COPY_FILE_PATHS, plugins::COPY_FILE_NAMES]);
            assert!(ids(plan_for(pick(&file_pair[..1]), history)).is_empty());
            let baseline = ids(plan_for(pick(&file_pair), &AppHistory::default()));
            assert_eq!(files[file_default], baseline[0]);
            assert_eq!(&files[3..], baseline.iter().filter(|id|
                !launcher_history::valid_file_copy_id(id)).cloned().collect::<Vec<_>>());
        }
    }

    #[test]
    fn blank_home_recents_expand_eligible_mru_without_changing_other_queries() {
        let profile = Profile::create();
        let settings = Settings::default();
        let registry = Registry::load(&settings, &profile.0, &profile.0);
        let pins = Pins::default();
        let mut history = AppHistory::default();
        let mut apps: Vec<_> = (1..=18).rev().map(|n| app(&format!("Fixture App {n:02}"))).collect();
        for item in &apps { history.touch(&item.path); }
        history.touch(Path::new("Fixture App 19 removed from index"));
        history.launcher.push(apps[17].path.clone());
        history.panel.push(apps[17].path.clone());
        apps.push(app("Fixture App unlaunched"));
        let before = history.json().unwrap();
        let none = HostInput::None;
        let files = HostInput::files(vec![profile.0.join("fixture.txt")]).unwrap();
        let text_object = HostInput::text("explicit text object").unwrap();
        let make = |input, expanded| plan(&SurfaceQuery::new(input).with_expanded_home_recents(expanded),
            Catalog { registry: &registry, pins: &pins, apps: &apps, packaged: &[], history: &history,
                settings: &settings, terminal_quick_output: None, terminal_pick_translation: None },
            [(300, ("fixture projected action".into(), ()))]);
        let home = |raw, object| SurfaceInput::Home { raw, object };
        let folded = make(home("", &none), false);
        let expanded = make(home("", &none), true);
        assert!(folded.blank_home && expanded.blank_home);
        assert_eq!(folded.home_recent_count, 18);
        assert_eq!(expanded.home_recent_count, 18);
        let expected = apps[..18].iter().rev().map(|item| &item.path).collect::<Vec<_>>();
        let assert_rows = |plan: &Plan<()>, count: usize| {
            assert_eq!(plan.rows.len(), count);
            for ((_, target), &path) in plan.rows.iter().zip(&expected) {
                assert!(matches!(target, Target::App(found) if found == path));
            }
            assert_eq!(plan.rows[0].0, "★  Fixture App 01");
        };
        assert_rows(&folded, HOME_RECENT_FOLDED);
        assert_rows(&expanded, 18);
        let kinds = [ShellItemKind::File];
        for input in [home("Fixture App", &none), home(">", &none), home("", &files),
            home("", &text_object),
            SurfaceInput::Pick { raw: "", object: &none, kinds: &kinds[..0], unavailable: false }]
        {
            let query = SurfaceQuery::new(input);
            let catalog = || Catalog { registry: &registry, pins: &pins, apps: &apps, packaged: &[], history: &history,
                settings: &settings, terminal_quick_output: None, terminal_pick_translation: None };
            let closed = plan(&query, catalog(), [(300, ("fixture projected action".into(), ()))]);
            let open = plan(&query.with_expanded_home_recents(true), catalog(),
                [(300, ("fixture projected action".into(), ()))]);
            assert_eq!(labels(&open), labels(&closed));
            assert_eq!(open.default_row, closed.default_row);
            assert!(!open.blank_home && open.home_recent_count == 0);
        }
        assert_eq!(history.json().unwrap(), before);
    }

    #[test]
    fn typed_object_labels_filter_only_compatible_rows_and_keep_the_home_limit() {
        let profile = Profile::create();
        let settings = Settings::default();
        let registry = Registry::load(&settings, &profile.0, &profile.0);
        let pins = Pins::default();
        let history = AppHistory::default();
        let files = HostInput::files(vec![profile.0.join("owned.txt")]).unwrap();
        let catalog = || Catalog { registry: &registry, pins: &pins, apps: &[], packaged: &[], history: &history,
            settings: &settings, terminal_quick_output: None, terminal_pick_translation: None };
        let q = SurfaceQuery::new(SurfaceInput::Home { raw: "no-action-matches-this", object: &files });
        let empty = plan(&q, catalog(), Vec::<(i32, (String, ()))>::new());
        assert!(empty.filtered_out && empty.rows.is_empty() && !empty.blank_home);
        let q = SurfaceQuery::new(SurfaceInput::Home { raw: "", object: &files });
        let p = plan(&q, catalog(), (0usize..85).map(|n| (2, (n.to_string(), n))));
        assert_eq!(p.rows.len(), 12);
        assert!(!p.filtered_out && !p.blank_home);
        let pick = SurfaceQuery::new(SurfaceInput::Pick { raw: "", object: &files,
            kinds: &[ShellItemKind::File], unavailable: false });
        assert!(pick.pick_files() == Some(&files));
        let p = plan(&pick, catalog(), (0usize..85).map(|n| (2, (n.to_string(), n))));
        assert_eq!(p.rows.len(), 80);
        let specials: Vec<_> = p.rows.into_iter().filter_map(|(_, row)| match row { Target::Extra(n) => Some(n), _ => None }).collect();
        assert_eq!(specials, (0..specials.len()).collect::<Vec<_>>());
    }
}
