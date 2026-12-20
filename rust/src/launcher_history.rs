use crate::{core::{Preset, Res, TextDispatchMode}, host_input::InputKind, plugins::{self, Match, ObjectCopy, Run, SYSTEM_RESOURCE}};
use serde::{Deserialize, Serialize};
use std::{
    cmp::Reverse,
    collections::HashMap,
    io::Read,
    path::{Path, PathBuf},
};

const APP_LIMIT: usize = 24;
const USE_LIMIT: usize = 64;
const BYTE_LIMIT: usize = 1024 * 1024;

pub(crate) type RegisteredId = (String, String);
// Persist in the existing tagged Registered shape, so even older builds
// keep reading all path recents and pins. '/' cannot occur in any plugin ID.
const PACKAGED_APP_HISTORY: &str = "host/packaged-app";

pub(crate) fn valid_packaged_key(key: &str) -> bool {
    !key.is_empty() && key.len() <= 130
        && key.bytes().all(|byte| byte.is_ascii_graphic() && !byte.is_ascii_uppercase())
        && !key.contains(['/', '\\', ':'])
}

const FILE_PROCESS_PREFIX: &str = "file-list/";
pub(crate) const FILE_COPY_HISTORY: &str = "qingdock.host.file-copy";
const FILE_SHORTCUT_HISTORY: &str = "host/file-shortcut";
pub(crate) const PRESET_HISTORY: &str = "qingdock.anywhere.history";
pub(crate) const HOME_VISION_HISTORY: &str = "qingdock.anywhere.home-vision-direct";

pub(crate) fn home_vision_key<'a>(preset: &'a Preset, eligible: &std::collections::HashSet<&str>) -> Option<(&'static str, &'a str)> {
    let id = preset.history_id.as_deref()?;
    (preset.text_dispatch.is_some_and(|p| p.mode == TextDispatchMode::Direct && p.question_image)
        && eligible.contains(id)).then_some((HOME_VISION_HISTORY, id))
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
enum UsedTarget {
    App(PathBuf),
    Registered(RegisteredId),
}

#[derive(Default, Clone, Serialize, Deserialize)]
#[serde(default)]
pub(crate) struct AppHistory {
    pub(crate) recent: Vec<PathBuf>,
    pub(crate) launcher: Vec<PathBuf>,
    pub(crate) panel: Vec<PathBuf>,
    #[serde(skip_serializing_if = "Vec::is_empty")]
    used: Vec<UsedTarget>,
}

pub(crate) fn file_copy_action_id(hit: &Match) -> Option<&'static str> {
    if !hit.plugin.is_empty() || hit.input_kind != InputKind::FileList { return None; }
    let id = match hit.run {
        Run::CopyObject(ObjectCopy::FilePaths) => plugins::COPY_FILE_PATHS,
        Run::CopyObject(ObjectCopy::FileNames) => plugins::COPY_FILE_NAMES,
        Run::CopyObject(ObjectCopy::FileStems) if hit.surface == plugins::Surface::Selection => plugins::COPY_FILE_STEMS,
        _ => return None,
    };
    (hit.id == id).then_some(id)
}

pub(crate) fn valid_file_copy_id(id: &str) -> bool {
    matches!(id, plugins::COPY_FILE_PATHS | plugins::COPY_FILE_NAMES | plugins::COPY_FILE_STEMS)
}

// The slash cannot appear in an external package ID. Store only IDs, not
// the surface, request, or the spelling of any member of the FileList.
pub(crate) fn file_process_key(hit: &Match) -> Option<RegisteredId> {
    let Run::External { plugin, action, .. } = &hit.run else { return None; };
    (hit.input_kind == InputKind::FileList && hit.plugin == *plugin)
        .then(|| (format!("{FILE_PROCESS_PREFIX}{plugin}"), action.clone()))
}

pub(crate) fn file_shortcut_key(hit: &Match) -> Option<(&'static str, &str)> {
    hit.file_shortcut_history_id().map(|id| (FILE_SHORTCUT_HISTORY, id))
}

// Manifest actions and shortcuts each have their own persistent identity.
pub(crate) fn registered_key(hit: &Match) -> Option<(&str, &str)> {
    match &hit.run {
        Run::System => Some(("", SYSTEM_RESOURCE)),
        Run::External { action, .. } => Some((&hit.plugin, action)),
        Run::Shortcut(shortcut) => shortcut.history_id.as_deref().map(|id| (crate::plugins::SHORTCUTS, id)),
        Run::Preset(preset) | Run::TextPreset(preset) if preset.web_url.is_none() =>
            preset.history_id.as_deref().map(|id| (PRESET_HISTORY, id)),
        _ => None,
    }
}

pub(crate) struct Recency<'a> {
    apps: HashMap<&'a Path, usize>,
    actions: HashMap<(&'a str, &'a str), usize>,
    packaged: HashMap<&'a str, usize>,
}

impl Recency<'_> {
    pub(crate) fn app(&self, path: &Path) -> Option<usize> {
        self.apps.get(path).copied()
    }

    pub(crate) fn packaged(&self, key: &str) -> Option<usize> {
        self.packaged.get(key).copied()
    }

    pub(crate) fn action(&self, key: (&str, &str)) -> Option<usize> {
        self.actions.get(&key).copied()
    }
}

// Call only after the existing match and eligibility checks. Stable sorting
// keeps the original insertion order on equal scores among unused candidates.
pub(crate) fn sort_key(rank: Option<usize>, score: i32) -> Reverse<(Option<Reverse<usize>>, i32)> {
    Reverse((rank.map(Reverse), score))
}

impl AppHistory {
    pub(crate) fn read(source: impl Read) -> Option<Self> {
        let mut data = Vec::new();
        source.take(BYTE_LIMIT as u64).read_to_end(&mut data).ok()?;
        if data.len() == BYTE_LIMIT {
            return None;
        }
        let mut history: Self = serde_json::from_slice(&data).ok()?;
        for list in [&mut history.recent, &mut history.launcher, &mut history.panel] {
            list.truncate(APP_LIMIT);
        }
        history.used.retain(|target| match target {
            UsedTarget::Registered((group, key)) if group == PACKAGED_APP_HISTORY => valid_packaged_key(key),
            UsedTarget::Registered((plugin, action)) if plugin == FILE_COPY_HISTORY => valid_file_copy_id(action),
            UsedTarget::Registered((group, action)) if group.starts_with(FILE_PROCESS_PREFIX) =>
                group.strip_prefix(FILE_PROCESS_PREFIX).is_some_and(plugins::ident) && plugins::ident(action),
            UsedTarget::App(path) => history.recent.contains(path),
            UsedTarget::Registered((plugin, action)) if plugin == crate::plugins::SHORTCUTS
                || plugin == FILE_SHORTCUT_HISTORY || plugin == PRESET_HISTORY || plugin == HOME_VISION_HISTORY => {
                crate::core::valid_shortcut_history_id(action)
            }
            UsedTarget::Registered((plugin, action)) => {
                (plugin.is_empty() && action == SYSTEM_RESOURCE)
                    || (!plugin.is_empty() && plugin.len() <= 80 && !action.is_empty() && action.len() <= 80)
            }
        });
        history.used.truncate(USE_LIMIT);
        Some(history)
    }

    pub(crate) fn json(&self) -> Res<String> {
        let json = serde_json::to_string(self).map_err(|e| e.to_string())?;
        if json.len() >= BYTE_LIMIT {
            return Err("最近使用记录超出大小上限。".into());
        }
        Ok(json)
    }

    pub(crate) fn touch(&mut self, path: &Path) {
        self.recent.retain(|old| old != path);
        self.recent.insert(0, path.to_path_buf());
        if self.recent.len() > APP_LIMIT {
            if let Some(old) = self.recent.pop() {
                self.used.retain(|target| !matches!(target, UsedTarget::App(path) if path == &old));
            }
        }
        self.note_use(UsedTarget::App(path.to_path_buf()));
    }

    pub(crate) fn forget_app(&mut self, path: &Path) {
        self.recent.retain(|old| old != path);
        self.used.retain(|target| !matches!(target, UsedTarget::App(old) if old == path));
    }

    pub(crate) fn complete_packaged(&mut self, key: &str, succeeded: bool) -> bool {
        if !succeeded || !valid_packaged_key(key) { return false; }
        self.note_use(UsedTarget::Registered((PACKAGED_APP_HISTORY.into(), key.into())));
        true
    }

    pub(crate) fn forget_packaged(&mut self, key: &str) {
        self.used.retain(|target| !matches!(target, UsedTarget::Registered((group, id))
            if group == PACKAGED_APP_HISTORY && id == key));
    }

    pub(crate) fn has_packaged(&self, key: &str) -> bool {
        self.used.iter().any(|target| matches!(target, UsedTarget::Registered((group, id))
            if group == PACKAGED_APP_HISTORY && id == key))
    }

    pub(crate) fn complete_action(&mut self, id: Option<RegisteredId>, succeeded: bool) -> bool {
        let Some(id) = id.filter(|_| succeeded) else { return false; };
        self.note_use(UsedTarget::Registered(id));
        true
    }

    fn note_use(&mut self, target: UsedTarget) {
        self.used.retain(|previous| previous != &target);
        self.used.insert(0, target);
        self.used.truncate(USE_LIMIT);
    }

    pub(crate) fn order(&self) -> Recency<'_> {
        let mut apps: HashMap<&Path, usize> = HashMap::with_capacity(self.recent.len());
        let mut actions = HashMap::new();
        let mut packaged = HashMap::new();
        // Legacy app order is older than activity recorded with this format.
        for (index, path) in self.recent.iter().enumerate().rev() {
            apps.insert(path, self.used.len() + index);
        }
        for (index, target) in self.used.iter().enumerate().rev() {
            match target {
                UsedTarget::App(path) => { apps.insert(path, index); }
                UsedTarget::Registered((plugin, action)) if plugin == PACKAGED_APP_HISTORY => {
                    packaged.insert(action.as_str(), index);
                }
                UsedTarget::Registered((plugin, action)) => {
                    actions.insert((plugin.as_str(), action.as_str()), index);
                }
            }
        }
        Recency { apps, actions, packaged }
    }

    pub(crate) fn toggle(list: &mut Vec<PathBuf>, path: PathBuf) {
        if let Some(i) = list.iter().position(|x| x == &path) {
            list.remove(i);
        } else {
            list.insert(0, path);
            list.truncate(APP_LIMIT);
        }
    }
}

#[cfg(test)]
mod tests {

    #[test]
    fn shortcut_history_reload_rejects_keyword_or_malformed_keys() {
        let raw = br#"{"used":[
            {"Registered":["qingdock.shortcuts","sys"]},
            {"Registered":["qingdock.shortcuts","AAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAA"]},
            {"Registered":["qingdock.shortcuts","11111111111111111111111111111111"]},
            {"Registered":["example.plugin","inspect"]},
            {"Registered":["host/file-shortcut","test-command"]},
            {"Registered":["host/file-shortcut","22222222222222222222222222222222"]}
        ]}"#;
        let history = AppHistory::read(raw.as_slice()).unwrap();
        let order = history.order();
        assert_eq!(order.action((crate::plugins::SHORTCUTS, "sys")), None);
        assert_eq!(order.action((crate::plugins::SHORTCUTS, "AAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAA")), None);
        assert_eq!(order.action((crate::plugins::SHORTCUTS, "11111111111111111111111111111111")), Some(0));
        assert_eq!(order.action(("example.plugin", "inspect")), Some(1));
        assert_eq!(order.action((FILE_SHORTCUT_HISTORY, "test-command")), None);
        assert_eq!(order.action((FILE_SHORTCUT_HISTORY, "22222222222222222222222222222222")), Some(2));
    }
    use super::*;
    use crate::{core::Settings, host_input::HostInput, plugins::{Registry, Surface}, search::SearchKey};

    fn id(plugin: &str, action: &str) -> RegisteredId {
        (plugin.into(), action.into())
    }

    #[test]
    fn filter_then_order_apps_and_actions_in_one_sequence() {
        let settings = Settings { presets: vec![], shortcuts: vec![], ..Default::default() };
        let root = Path::new("never-index-launcher-history-fixture");
        let registry = Registry::load(&settings, root, root);
        let system = id("", SYSTEM_RESOURCE);
        let mut history = AppHistory::default();
        history.touch(Path::new("sys helper"));
        history.complete_action(Some(system.clone()), true);
        history.touch(Path::new("older install sys"));
        history.touch(Path::new("unmatched"));

        let input = HostInput::text("sys").unwrap();
        let order = history.order();
        let mut rows: Vec<_> = registry.query_input(Surface::Launcher, &input, false)
            .into_iter().map(|hit| {
                let rank = registered_key(&hit).and_then(|key| order.action(key));
                (sort_key(rank, hit.score), hit.id)
            }).collect();
        for (label, pin) in [
            ("sys", 0), ("sys helper", 0), ("older install sys", 0), ("unmatched", 0),
            ("sys pinned", 4), ("sys first", 0), ("sys second", 0),
        ] {
            let score = SearchKey::new(label).rank("sys");
            if score >= 0 {
                rows.push((sort_key(order.app(Path::new(label)), score + pin), label.into()));
            }
        }
        rows.sort_by_key(|row| row.0);
        assert_eq!(rows.into_iter().map(|row| row.1).collect::<Vec<_>>(), [
            "older install sys", SYSTEM_RESOURCE, "sys helper", "sys", "sys pinned", "sys first", "sys second",
        ]);
    }

    #[test]
    fn format_preserves_legacy_pins_and_app_order_across_reload() {
        let mut history = AppHistory::read(br#"{"recent":["latest","older"],"launcher":["pinned"],"panel":["panel"]}"#.as_slice()).unwrap();
        assert!(history.order().app(Path::new("latest")) < history.order().app(Path::new("older")));
        history.complete_action(Some(id("core", "sys")), true);
        history.touch(Path::new("latest"));
        let mut history = AppHistory::read(history.json().unwrap().as_bytes()).unwrap();
        assert_eq!(history.launcher, [PathBuf::from("pinned")]);
        assert_eq!(history.panel, [PathBuf::from("panel")]);
        let order = history.order();
        assert_eq!(order.app(Path::new("latest")), Some(0));
        assert_eq!(order.action(("core", "sys")), Some(1));
        assert_eq!(order.action(("", SYSTEM_RESOURCE)), None);
        assert!(order.app(Path::new("older")) > Some(1));
        AppHistory::toggle(&mut history.panel, PathBuf::from("second-pin"));
        assert_eq!(history.panel, [PathBuf::from("second-pin"), PathBuf::from("panel")]);
        history.forget_app(Path::new("latest"));
        assert_eq!(history.order().app(Path::new("latest")), None);
        assert_eq!(history.order().action(("core", "sys")), Some(0));
    }

    #[cfg(windows)]
    #[test]
    fn windows_reopens_atomically_replaced_launcher_history() {
        use std::{fs, time::SystemTime};

        struct FixtureDir(PathBuf);
        impl Drop for FixtureDir {
            fn drop(&mut self) {
                let _ = fs::remove_dir_all(&self.0);
            }
        }

        let nonce = SystemTime::now().duration_since(SystemTime::UNIX_EPOCH).unwrap().as_nanos();
        let path = std::env::temp_dir().join(format!("QingDock-history-{}-{nonce}", std::process::id()));
        fs::create_dir(&path).unwrap();
        let root = FixtureDir(path);
        let name = "app-history.json";
        let file = root.0.join(name);
        let reopen = || AppHistory::read(fs::File::open(&file).unwrap()).unwrap();

        let legacy = r#"{"recent":["旧应用.lnk"],"launcher":["launcher-pin.lnk"],"panel":["panel-pin.lnk"]}"#;
        crate::native::save_json(&root.0, name, legacy).unwrap();
        let app = Path::new("新应用.lnk");
        {
            let mut history = reopen();
            assert_eq!(history.recent, [PathBuf::from("旧应用.lnk")]);
            assert!(history.complete_action(Some(id("", SYSTEM_RESOURCE)), true));
            history.touch(app);
            assert!(history.complete_action(Some(id("example.fixture", "inspect")), true));
            crate::native::save_json(&root.0, name, &history.json().unwrap()).unwrap();
        }

        // Drop the first state and open the replacement from disk, as startup does.
        let history = reopen();
        let order = history.order();
        assert_eq!(order.action(("example.fixture", "inspect")), Some(0));
        assert_eq!(order.app(app), Some(1));
        assert_eq!(order.action(("", SYSTEM_RESOURCE)), Some(2));
        assert!(order.app(Path::new("旧应用.lnk")).is_some_and(|rank| rank > 2));
        assert_eq!(history.recent, [app.to_path_buf(), PathBuf::from("旧应用.lnk")]);
        assert_eq!(history.launcher, [PathBuf::from("launcher-pin.lnk")]);
        assert_eq!(history.panel, [PathBuf::from("panel-pin.lnk")]);
        let mut files = fs::read_dir(&root.0).unwrap();
        assert_eq!(files.next().unwrap().unwrap().file_name().as_os_str(), std::ffi::OsStr::new(name));
        assert!(files.next().is_none(), "save left a staging file");
    }

    #[test]
    fn package_recency_does_not_rewrite_or_alias_path_history() {
        let legacy = r#"{"recent":["legacy.lnk"],"launcher":["one.lnk"],"panel":["two.lnk"]}"#;
        let path = Path::new("legacy.lnk");
        let key = "example.calculator_123!app";
        let mut history = AppHistory::read(legacy.as_bytes()).unwrap();
        assert!(!history.complete_packaged(key, false) && !history.has_packaged(key));
        assert!(history.complete_packaged(key, true));
        assert!(!history.complete_packaged("c:/program.lnk", true));
        let mut history = AppHistory::read(history.json().unwrap().as_bytes()).unwrap();
        let order = history.order();
        assert_eq!(order.packaged(key), Some(0));
        assert_eq!(order.action((PACKAGED_APP_HISTORY, key)), None);
        assert!(order.app(path) > order.packaged(key));
        assert_eq!(history.recent, [path.to_path_buf()]);
        assert_eq!(history.launcher, [PathBuf::from("one.lnk")]);
        assert_eq!(history.panel, [PathBuf::from("two.lnk")]);
        history.forget_packaged(key);
        assert!(!history.has_packaged(key));
        assert_eq!(history.order().app(path), Some(0));
    }

    #[test]
    fn only_successful_identified_actions_are_remembered_and_history_is_bounded() {
        let mut history = AppHistory::default();
        let url = id("example.url-inspect", "inspect");
        assert!(!history.complete_action(None, true)); // no identified completed action
        assert!(!history.complete_action(Some(url.clone()), false)); // failed or canceled
        assert!(history.used.is_empty());
        assert!(history.complete_action(Some(url.clone()), true));
        assert!(history.complete_action(Some(url), true));
        assert_eq!(history.used.len(), 1);
        for i in 0..USE_LIMIT {
            history.complete_action(Some(id("fixture", &format!("action-{i}"))), true);
            history.touch(Path::new(&format!("app-{i}")));
        }
        let history = AppHistory::read(history.json().unwrap().as_bytes()).unwrap();
        assert_eq!(history.used.len(), USE_LIMIT);
        assert_eq!(history.recent.len(), APP_LIMIT);
        assert_eq!(history.order().action(("example.url-inspect", "inspect")), None);
        assert_eq!(history.order().app(Path::new("app-0")), None);
    }
}
