//! Safe local external plugin folder import for Settings -> Plugin Management.
//!
//! Security model & explicit threat boundary (public Win32 only; no NT kernel APIs):
//! - Scope: only accepts a user-chosen local directory directly containing
//!   `plugin.json`. Rejects archives, network/UNC/device paths, mapped network
//!   drives, reparse points (symlinks/junctions/mount points), offline/cloud
//!   placeholders, multi-link regular files (hard links, `nNumberOfLinks > 1`),
//!   and self/nested recursion.
//! - Controlled staging & publish: copies bounded files into a sibling staging
//!   directory on the same volume (`<user_dir>/.plugin-import-staging/<stage>`),
//!   invisible to `Registry::load()`, validates the v1 manifest and declared
//!   action paths against the *frozen staged copy* (zero execution), and
//!   publishes without overwrite (`MoveFileExW(stage, dest, 0)` without
//!   `MOVEFILE_REPLACE_EXISTING` or `MOVEFILE_COPY_ALLOWED`).
//! - Provenance preservation: on Windows, copies only the bounded Mark of the Web
//!   stream (`:Zone.Identifier`, <= 4 KiB) verbatim on each regular file and fails
//!   closed (rolling back the entire import) if an existing `Zone.Identifier`
//!   cannot be safely read, exceeds the limit, or cannot be written verbatim.
//!   Never copies arbitrary other ADS streams and never changes PowerShell or
//!   Windows execution policies.
//! - State protection: never modifies `plugins-enabled.json` or
//!   `plugin-visibility.json`; imported plugins start disabled and are rejected if
//!   `plugins-enabled.json` is corrupt or already contains `"<id>": true`.
//! - Out of scope by design: an already-running arbitrary process with the same
//!   user privilege can already modify `user_dir/plugins`, `plugins-enabled.json`,
//!   or the QingDock process directly. Concurrent same-user ancestor-swap races
//!   against path-taking Win32 syscalls (`CreateDirectoryW`/`CreateFileW`/`MoveFileExW`)
//!   are therefore outside this importer's threat model and NT native APIs are
//!   intentionally not introduced. Ancestor directories carrying
//!   `FILE_ATTRIBUTE_REPARSE_POINT` (such as OneDrive-synced folders) are rejected
//!   consistently with `local_reveal.rs`; move the folder to a plain local path first.

use crate::{
    core::Res,
    plugins::{
        extract_manifest_id_for_conflict, parse_enabled_state_json, validate_package_manifest,
        Package, ValidatedPackage,
    },
};
use std::{
    collections::{BTreeMap, HashSet},
    fs::File,
    io::{Read, Write},
    path::{Path, PathBuf},
    sync::atomic::{AtomicBool, AtomicU64, Ordering},
};

pub(crate) const STAGING_DIR_NAME: &str = ".plugin-import-staging";
const MAX_IMPORT_DEPTH: usize = 8;
const MAX_IMPORT_FILES: usize = 256;
const MAX_IMPORT_DIRS: usize = 64;
const MAX_IMPORT_FILE_BYTES: u64 = 16 * 1024 * 1024;
const MAX_IMPORT_TOTAL_BYTES: u64 = 32 * 1024 * 1024;
const MAX_INSTALLED_PACKAGES: usize = 128;

const MAX_SOURCE_PATH_BYTES: usize = 1024;
const MAX_FOLDER_NAME_LEN: usize = 80;
const MAX_ENTRY_NAME_LEN: usize = 120;
const MAX_TARGET_PATH_LEN: usize = 240;
const MANIFEST_MAX_BYTES: u64 = 128 * 1024;
const COPY_BUF_BYTES: usize = 64 * 1024;
#[cfg_attr(not(windows), allow(dead_code))]
const ZONE_IDENTIFIER_STREAM: &str = ":Zone.Identifier";
#[cfg_attr(not(windows), allow(dead_code))]
const MAX_ZONE_IDENTIFIER_BYTES: u64 = 4 * 1024;

static STAGE_SEQ: AtomicU64 = AtomicU64::new(1);

#[derive(Clone, Copy, Debug)]
pub(crate) struct CopyLimits {
    pub max_depth: usize,
    pub max_files: usize,
    pub max_dirs: usize,
    pub max_file_bytes: u64,
    pub max_total_bytes: u64,
}

impl CopyLimits {
    pub const DEFAULT: Self = Self {
        max_depth: MAX_IMPORT_DEPTH,
        max_files: MAX_IMPORT_FILES,
        max_dirs: MAX_IMPORT_DIRS,
        max_file_bytes: MAX_IMPORT_FILE_BYTES,
        max_total_bytes: MAX_IMPORT_TOTAL_BYTES,
    };
}

pub(crate) struct ImportRequest<'a> {
    pub source: &'a Path,
    pub user_dir: &'a Path,
    pub app_dir: &'a Path,
    pub loaded_packages: &'a [Package],
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct ImportedPlugin {
    pub id: String,
    pub name: String,
    pub folder_name: String,
    pub installed_dir: PathBuf,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
struct FileId {
    volume: u64,
    index: u64,
}

#[derive(Clone, Debug)]
struct HandleInfo {
    id: FileId,
    is_dir: bool,
    size: u64,
    final_path: String,
}

struct CopyBudget {
    limits: CopyLimits,
    files: usize,
    dirs: usize,
    total_bytes: u64,
}

struct StageGuard {
    stage_dir: PathBuf,
    staging_root: PathBuf,
    active: bool,
}

impl StageGuard {
    fn new(stage_dir: PathBuf, staging_root: PathBuf) -> Self {
        Self {
            stage_dir,
            staging_root,
            active: true,
        }
    }

    fn disarm(&mut self) {
        self.active = false;
    }
}

impl Drop for StageGuard {
    fn drop(&mut self) {
        if self.active {
            let _ = std::fs::remove_dir_all(&self.stage_dir);
            let _ = std::fs::remove_dir(&self.staging_root);
        }
    }
}

fn check_cancelled(cancel: Option<&AtomicBool>) -> Res<()> {
    if cancel.is_some_and(|flag| flag.load(Ordering::Relaxed)) {
        return Err("导入已取消。".into());
    }
    Ok(())
}

#[cfg_attr(not(test), allow(dead_code))]
pub(crate) fn import_plugin_package(req: &ImportRequest<'_>) -> Res<ImportedPlugin> {
    import_plugin_package_cancellable(req, None)
}

#[cfg_attr(not(windows), allow(dead_code))]
pub(crate) fn import_plugin_package_cancellable(
    req: &ImportRequest<'_>,
    cancel: Option<&AtomicBool>,
) -> Res<ImportedPlugin> {
    import_plugin_package_with_cancel(
        req,
        CopyLimits::DEFAULT,
        cancel,
        validate_package_manifest,
        extract_manifest_id_for_conflict,
        parse_enabled_state_json,
    )
}

#[cfg_attr(not(test), allow(dead_code))]
pub(crate) fn import_plugin_package_with<V, E, S>(
    req: &ImportRequest<'_>,
    limits: CopyLimits,
    validate_manifest: V,
    extract_conflict_id: E,
    parse_enabled_state: S,
) -> Res<ImportedPlugin>
where
    V: Fn(&str, &Path) -> Res<ValidatedPackage>,
    E: Fn(&str) -> Option<String>,
    S: Fn(&str) -> Res<BTreeMap<String, bool>>,
{
    import_plugin_package_with_cancel(
        req,
        limits,
        None,
        validate_manifest,
        extract_conflict_id,
        parse_enabled_state,
    )
}

pub(crate) fn import_plugin_package_with_cancel<V, E, S>(
    req: &ImportRequest<'_>,
    limits: CopyLimits,
    cancel: Option<&AtomicBool>,
    validate_manifest: V,
    extract_conflict_id: E,
    parse_enabled_state: S,
) -> Res<ImportedPlugin>
where
    V: Fn(&str, &Path) -> Res<ValidatedPackage>,
    E: Fn(&str) -> Option<String>,
    S: Fn(&str) -> Res<BTreeMap<String, bool>>,
{
    check_cancelled(cancel)?;
    let folder_name = validate_source_lexical(req.source)?;
    let plugins_root = req.user_dir.join("plugins");
    let staging_root = req.user_dir.join(STAGING_DIR_NAME);
    let bundled_root = req.app_dir.join("bundled-plugins");

    // Lexical self/nested recursion rejection before touching disk.
    reject_overlapping_paths(
        req.source,
        req.user_dir,
        &plugins_root,
        &staging_root,
        &bundled_root,
    )?;

    // Check local fixed/removable drive types on Windows before probing filesystem.
    sys::ensure_local_drive(req.source)?;
    sys::ensure_local_drive(req.user_dir)?;

    // Protect existing enabled/broken state before creating any staging directory.
    let initial_enabled_state = read_enabled_state_checked(req.user_dir, &parse_enabled_state)?;

    // Verify source ancestors and root without following reparse points / symlinks.
    sys::verify_ancestors_no_reparse(req.source)?;
    let source_info = sys::inspect_source_root(req.source)?;

    // Quick pre-check: source must directly contain a regular non-reparse plugin.json.
    // The authoritative v1 validation still runs on the frozen staging copy below.
    let precheck_manifest = req.source.join("plugin.json");
    match sys::open_checked_regular_file(
        &precheck_manifest,
        Some(source_info.id.volume),
        Some(&source_info.final_path),
    ) {
        Ok((file, size)) => {
            if size > MANIFEST_MAX_BYTES {
                return Err("plugin.json 超过 128 KiB。".into());
            }
            drop(file);
        }
        Err(err) if err == "NOT_FOUND" => {
            return Err(
                "所选文件夹根目录缺少 plugin.json。请选择直接包含 plugin.json 的本地插件包文件夹。"
                    .into(),
            );
        }
        Err(err) => return Err(format!("无法读取所选文件夹中的 plugin.json：{err}")),
    }

    // Early duplicate-folder and package-count check (zero disk mutation on conflict).
    if plugins_root.symlink_metadata().is_ok() {
        check_plugins_dir_slots(&plugins_root, &folder_name, req.loaded_packages)?;
    }

    // Ensure user_dir, plugins_root, and sibling staging_root exist without reparse points
    // and live on the exact same volume.
    let (user_info, plugins_info, staging_info) =
        ensure_controlled_roots(req.user_dir, &plugins_root, &staging_root)?;

    // Re-check self/nested recursion using kernel final paths and file IDs.
    reject_final_path_overlap(
        &source_info,
        &user_info,
        &plugins_info,
        &staging_info,
        &bundled_root,
    )?;

    // Check target path length bound for Windows MAX_PATH compatibility.
    let dest_dir = plugins_root.join(&folder_name);
    if dest_dir.to_string_lossy().chars().count() > MAX_TARGET_PATH_LEN {
        return Err("目标插件路径过长，已拒绝导入。".into());
    }

    // Create an isolated unique staging directory inside sibling staging_root.
    let (stage_dir, stage_info) = create_unique_stage_dir(&staging_root, &staging_info)?;
    let mut guard = StageGuard::new(stage_dir.clone(), staging_root.clone());

    // Bounded handle-verified recursive copy into the frozen staging directory.
    let mut budget = CopyBudget {
        limits,
        files: 0,
        dirs: 1,
        total_bytes: 0,
    };
    let mut visited_dirs = HashSet::new();
    visited_dirs.insert(source_info.id);
    copy_dir_tree(
        req.source,
        &stage_dir,
        0,
        &source_info,
        &stage_info,
        &mut budget,
        &mut visited_dirs,
        cancel,
    )?;

    check_cancelled(cancel)?;
    // Validate the frozen staged copy (never the live source directory, never executing anything).
    let staged_manifest_path = stage_dir.join("plugin.json");
    let manifest_raw = read_bounded_utf8_checked(
        &staged_manifest_path,
        MANIFEST_MAX_BYTES,
        Some(stage_info.id.volume),
        Some(&stage_info.final_path),
    )
    .map_err(|e| format!("暂存区 plugin.json 无效：{e}"))?;

    let validated = validate_manifest(&manifest_raw, &stage_dir)?;
    for rel in &validated.action_paths {
        let target = stage_dir.join(rel);
        match sys::open_checked_regular_file(
            &target,
            Some(stage_info.id.volume),
            Some(&stage_info.final_path),
        ) {
            Ok((file, _)) => drop(file),
            Err(_) => {
                return Err(format!(
                    "插件清单声明的程序文件不存在或不是普通文件：{}",
                    rel.display()
                ));
            }
        }
    }

    // Re-verify plugins-enabled.json right before publish so stale `"<id>": true`
    // or a corrupt state file can never cause silent auto-enable.
    let enabled_state = read_enabled_state_checked(req.user_dir, &parse_enabled_state)?;
    if initial_enabled_state.get(&validated.id) == Some(&true)
        || enabled_state.get(&validated.id) == Some(&true)
    {
        return Err(
            "插件启停配置中已存在该插件的启用记录，为避免导入后自动启用已拒绝导入。".into(),
        );
    }

    // Protect duplicate folder names and duplicate plugin IDs across loaded packages,
    // user plugins/ (including disabled or broken packages), and bundled-plugins/.
    check_plugins_dir_slots(&plugins_root, &folder_name, req.loaded_packages)?;
    check_duplicate_plugin_id(
        &validated.id,
        req.loaded_packages,
        &plugins_root,
        &bundled_root,
        &extract_conflict_id,
    )?;

    // Re-verify controlled destination and stage handles immediately before publish.
    // Note: MoveFileExW still takes path strings; see module-level TOCTOU disclosure.
    let fresh_plugins = sys::inspect_existing_dir(&plugins_root)?;
    let fresh_stage = sys::inspect_existing_dir(&stage_dir)?;
    if fresh_plugins.id != plugins_info.id
        || fresh_stage.id != stage_info.id
        || fresh_stage.id.volume != fresh_plugins.id.volume
        || !same_path_key(&fresh_plugins.final_path, &plugins_info.final_path)
        || !same_path_key(&fresh_stage.final_path, &stage_info.final_path)
    {
        return Err("发布前检测到插件目录或暂存目录发生变化，已取消导入。".into());
    }

    check_cancelled(cancel)?;
    // Publish atomically on the same volume without overwriting any existing entry.
    sys::publish_stage_no_overwrite(&stage_dir, &dest_dir)?;
    guard.disarm();
    let _ = std::fs::remove_dir(&staging_root);

    Ok(ImportedPlugin {
        id: validated.id,
        name: validated.name,
        folder_name,
        installed_dir: dest_dir,
    })
}

/// Narrow, read-only author check. It does not stage, scan the package tree,
/// inspect installed state, or read contents other than the root manifest.
#[cfg(windows)]
pub(crate) fn preflight_plugin_manifest(
    source: &Path,
) -> Result<ValidatedPackage, (&'static str, String)> {
    preflight_plugin_manifest_inner(source, None)
}

#[cfg(windows)]
pub(crate) fn preflight_plugin_manifest_for_revision(
    source: &Path,
    expected: &crate::plugins::ExternalManifestRevision,
) -> Result<ValidatedPackage, (&'static str, String)> {
    preflight_plugin_manifest_inner(source, Some(expected))
}

/// Management declarations use the same protected local manifest read as
/// the author check, but never even open the declared program paths.
#[cfg(windows)]
pub(crate) fn read_preflight_declaration_manifest(source: &Path) -> Res<String> {
    open_preflight_manifest(source)
        .map(|snapshot| snapshot.raw)
        .map_err(|(_, error)| error)
}

#[cfg(windows)]
struct PreflightManifest {
    source: String,
    _held_root: File,
    root: HandleInfo,
    manifest: File,
    raw: String,
}

#[cfg(windows)]
fn open_preflight_manifest(source: &Path) -> Result<PreflightManifest, (&'static str, String)> {
    let fail_source = |e: String| ("source", e);
    let raw = source
        .to_str()
        .ok_or_else(|| fail_source("插件包路径必须是可识别的本地绝对路径。".into()))?;
    let (normalized, _) = validate_windows_lexical_source(raw).map_err(fail_source)?;
    let source = Path::new(&normalized);
    let (_held_root, root) = sys::open_preflight_root(source).map_err(fail_source)?;

    let manifest_path = source.join("plugin.json");
    let manifest_failure = |e: String| {
        (
            "manifest_read",
            format!("无法读取插件包根目录中的 plugin.json：{e}"),
        )
    };
    let (file, info) =
        sys::open_preflight_file(&manifest_path, &root, true).map_err(manifest_failure)?;
    let raw =
        read_bounded_utf8_file(&file, info.size, MANIFEST_MAX_BYTES).map_err(manifest_failure)?;
    Ok(PreflightManifest {
        source: normalized,
        _held_root,
        root,
        manifest: file,
        raw,
    })
}

#[cfg(windows)]
fn preflight_plugin_manifest_inner(
    source: &Path,
    expected: Option<&crate::plugins::ExternalManifestRevision>,
) -> Result<ValidatedPackage, (&'static str, String)> {
    let PreflightManifest {
        source,
        _held_root,
        root,
        manifest,
        raw,
    } = open_preflight_manifest(source)?;
    let source = Path::new(&source);
    let fail_source = |e: String| ("source", e);
    if expected.is_some_and(|revision| !revision.matches(&raw)) {
        return Err((
            "manifest_changed",
            "清单已变化，请刷新插件后再检查。".into(),
        ));
    }
    // The management check keeps the same protected manifest handle open
    // through the path-only checks; the original author CLI scope is unchanged.
    let _held_manifest = expected.map(|_| manifest);
    let validated = validate_package_manifest(&raw, source).map_err(|e| ("manifest", e))?;

    for rel in &validated.action_paths {
        let fail_program = |e: String| {
            (
                "program_path",
                format!("无法检查所声明的程序路径 {}：{e}", rel.display()),
            )
        };
        // The shared v1 parser already enforces path shape and extension.
        // Import also checks all tree entries' Windows leaf names.
        for component in rel.components() {
            let std::path::Component::Normal(name) = component else {
                return Err(fail_program("不是包内相对路径。".into()));
            };
            let name = name
                .to_str()
                .ok_or_else(|| fail_program("包含无法识别的字符。".into()))?;
            validate_entry_name(name, MAX_ENTRY_NAME_LEN, true).map_err(fail_program)?;
        }
        // Attribute-only open; never read an EXE/PS1 stream.
        sys::open_preflight_file(&source.join(rel), &root, false).map_err(fail_program)?;
    }
    let (_, fresh) = sys::open_preflight_root(source).map_err(fail_source)?;
    if fresh.id != root.id {
        return Err(fail_source("检查期间插件包目录发生变化，请重试。".into()));
    }
    Ok(validated)
}

pub(crate) fn is_archive_name(name: &str) -> bool {
    let lower = name.to_ascii_lowercase();
    [
        ".zip", ".7z", ".rar", ".tar", ".gz", ".tgz", ".xz", ".bz2", ".cab", ".upx", ".upxs",
    ]
    .iter()
    .any(|ext| lower.ends_with(ext))
}

pub(crate) fn reserved_windows_name(component: &str) -> bool {
    let base = component
        .split('.')
        .next()
        .unwrap_or("")
        .trim_end_matches(' ')
        .to_ascii_uppercase();
    matches!(
        base.as_str(),
        "CON" | "PRN" | "AUX" | "NUL" | "CONIN$" | "CONOUT$" | "CLOCK$"
    ) || base
        .strip_prefix("COM")
        .or_else(|| base.strip_prefix("LPT"))
        .is_some_and(|suffix| {
            matches!(
                suffix,
                "1" | "2" | "3" | "4" | "5" | "6" | "7" | "8" | "9" | "¹" | "²" | "³"
            )
        })
}

pub(crate) fn validate_entry_name(name: &str, max_len: usize, allow_leading_dot: bool) -> Res<()> {
    if name.is_empty()
        || name == "."
        || name == ".."
        || name.len() > max_len
        || name.chars().count() > max_len
        || (!allow_leading_dot && name.starts_with('.'))
        || name.ends_with(['.', ' '])
        || reserved_windows_name(name)
        || name.chars().any(|c| {
            c.is_control()
                || matches!(
                    c,
                    '<' | '>' | ':' | '"' | '/' | '\\' | '|' | '?' | '*' | '\0'
                )
        })
    {
        return Err("文件夹或文件名称包含不支持的字符或保留名称。".into());
    }
    Ok(())
}

/// Pure lexical validation for Windows drive-absolute local plugin folder paths.
/// Rejects relative paths, UNC (`\\server\share`), device/verbatim (`\\.\`, `\\?\`),
/// bare drive roots (`C:\`), `.`/`..`, ADS (`:`), reserved names, and archives.
#[cfg_attr(not(windows), allow(dead_code))]
pub(crate) fn validate_windows_lexical_source(raw: &str) -> Res<(String, String)> {
    if raw.is_empty() || raw.len() > MAX_SOURCE_PATH_BYTES || raw.contains('\0') {
        return Err("所选文件夹路径为空、过长或包含非法字符。".into());
    }
    if raw.starts_with("\\\\") || raw.starts_with("//") {
        return Err("不支持从网络、UNC 或设备路径导入插件。".into());
    }
    let bytes = raw.as_bytes();
    if bytes.len() < 3
        || !bytes[0].is_ascii_alphabetic()
        || bytes[1] != b':'
        || !matches!(bytes[2], b'\\' | b'/')
    {
        return Err("请选择本地磁盘上的绝对文件夹路径。".into());
    }
    let mut normalized = String::with_capacity(raw.len());
    normalized.push(bytes[0].to_ascii_uppercase() as char);
    normalized.push_str(":\\");
    let mut last = None;
    for part in raw[3..].split(['\\', '/']) {
        if part.is_empty() {
            continue;
        }
        if part == "." || part == ".." {
            return Err("不支持包含相对导航（. 或 ..）的路径。".into());
        }
        validate_entry_name(part, MAX_ENTRY_NAME_LEN, true)?;
        if normalized.len() > 3 {
            normalized.push('\\');
        }
        normalized.push_str(part);
        last = Some(part.to_string());
    }
    let folder =
        last.ok_or_else(|| "不能导入整个磁盘根目录，请选择具体插件包文件夹。".to_string())?;
    if is_archive_name(&folder) {
        return Err("暂不支持压缩包导入，请先解压后再选择包含 plugin.json 的本地文件夹。".into());
    }
    validate_entry_name(&folder, MAX_FOLDER_NAME_LEN, false).map_err(|_| {
        "插件文件夹名称不合法（不能以点开头、包含非法字符或使用保留名称）。".to_string()
    })?;
    Ok((normalized, folder))
}

fn validate_source_lexical(source: &Path) -> Res<String> {
    let raw = source
        .to_str()
        .ok_or_else(|| "所选路径包含无法识别的字符。".to_string())?;
    #[cfg(windows)]
    {
        validate_windows_lexical_source(raw).map(|(_, folder)| folder)
    }
    #[cfg(not(windows))]
    {
        use std::path::Component;
        if raw.is_empty() || raw.len() > MAX_SOURCE_PATH_BYTES || raw.contains('\0') {
            return Err("所选文件夹路径为空、过长或包含非法字符。".into());
        }
        if raw.starts_with("\\\\") || raw.starts_with("//") {
            return Err("不支持从网络、UNC 或设备路径导入插件。".into());
        }
        if !source.is_absolute() {
            return Err("请选择本地绝对文件夹路径。".into());
        }
        let mut last = None;
        for comp in source.components() {
            match comp {
                Component::RootDir => {}
                Component::Normal(seg) => {
                    let s = seg
                        .to_str()
                        .ok_or_else(|| "所选路径包含无法识别的字符。".to_string())?;
                    validate_entry_name(s, MAX_ENTRY_NAME_LEN, true)?;
                    last = Some(s.to_string());
                }
                _ => return Err("不支持包含相对导航（. 或 ..）的路径。".into()),
            }
        }
        let folder = last.ok_or_else(|| "不能导入根目录，请选择具体插件包文件夹。".to_string())?;
        if is_archive_name(&folder) {
            return Err(
                "暂不支持压缩包导入，请先解压后再选择包含 plugin.json 的本地文件夹。".into(),
            );
        }
        validate_entry_name(&folder, MAX_FOLDER_NAME_LEN, false).map_err(|_| {
            "插件文件夹名称不合法（不能以点开头、包含非法字符或使用保留名称）。".to_string()
        })?;
        Ok(folder)
    }
}

#[cfg_attr(not(windows), allow(dead_code))]
pub(crate) fn strip_dos_verbatim_prefix(final_path: &str) -> Option<String> {
    let rest = final_path.strip_prefix("\\\\?\\")?;
    let bytes = rest.as_bytes();
    if bytes.len() < 3 || !bytes[0].is_ascii_alphabetic() || bytes[1] != b':' || bytes[2] != b'\\' {
        return None;
    }
    let mut out = String::with_capacity(rest.len());
    out.push(bytes[0].to_ascii_uppercase() as char);
    out.push_str(":\\");
    let tail = rest[3..].trim_end_matches('\\');
    out.push_str(tail);
    Some(out)
}

pub(crate) fn normalize_compare_path(raw: &str, case_insensitive: bool) -> String {
    let replaced = raw.replace('/', "\\");
    let trimmed = if replaced.len() > 3 {
        replaced.trim_end_matches('\\')
    } else if replaced.len() > 1 && replaced.starts_with('\\') {
        replaced.trim_end_matches('\\')
    } else {
        replaced.as_str()
    };
    if case_insensitive {
        trimmed.to_lowercase()
    } else {
        trimmed.to_string()
    }
}

pub(crate) fn is_same_or_descendant(parent: &str, child: &str, case_insensitive: bool) -> bool {
    let p = normalize_compare_path(parent, case_insensitive);
    let c = normalize_compare_path(child, case_insensitive);
    if p == c {
        return true;
    }
    if p.ends_with('\\') {
        c.starts_with(&p)
    } else {
        c.starts_with(&p) && c.as_bytes().get(p.len()) == Some(&b'\\')
    }
}

pub(crate) fn paths_overlap(a: &str, b: &str, case_insensitive: bool) -> bool {
    is_same_or_descendant(a, b, case_insensitive) || is_same_or_descendant(b, a, case_insensitive)
}

fn same_path_key(a: &str, b: &str) -> bool {
    let ci = cfg!(windows);
    normalize_compare_path(a, ci) == normalize_compare_path(b, ci)
}

fn reject_overlapping_paths(
    source: &Path,
    user_dir: &Path,
    plugins_root: &Path,
    staging_root: &Path,
    bundled_root: &Path,
) -> Res<()> {
    let ci = cfg!(windows);
    let src = source.to_string_lossy();
    let user = user_dir.to_string_lossy();
    let plugins = plugins_root.to_string_lossy();
    let staging = staging_root.to_string_lossy();
    let bundled = bundled_root.to_string_lossy();

    // Source cannot be user_dir or an ancestor of user_dir (would recurse into staging/plugins),
    // nor overlap plugins/, .plugin-import-staging/, or bundled-plugins/.
    if is_same_or_descendant(&src, &user, ci)
        || paths_overlap(&src, &plugins, ci)
        || paths_overlap(&src, &staging, ci)
        || paths_overlap(&src, &bundled, ci)
    {
        return Err(
            "不能从轻坞配置目录、插件目录或包含目标目录的上级目录导入，避免递归或自覆盖。".into(),
        );
    }
    Ok(())
}

fn reject_final_path_overlap(
    source: &HandleInfo,
    user: &HandleInfo,
    plugins: &HandleInfo,
    staging: &HandleInfo,
    bundled_root: &Path,
) -> Res<()> {
    let ci = cfg!(windows);
    if source.id == user.id
        || source.id == plugins.id
        || source.id == staging.id
        || is_same_or_descendant(&source.final_path, &user.final_path, ci)
        || paths_overlap(&source.final_path, &plugins.final_path, ci)
        || paths_overlap(&source.final_path, &staging.final_path, ci)
    {
        return Err("检测到源目录与轻坞插件目录或暂存目录重叠，已拒绝导入。".into());
    }
    if let Ok(bundled_info) = sys::inspect_existing_dir(bundled_root) {
        if source.id == bundled_info.id
            || paths_overlap(&source.final_path, &bundled_info.final_path, ci)
        {
            return Err("不能直接导入内置插件目录。".into());
        }
    }
    Ok(())
}

fn ensure_controlled_roots(
    user_dir: &Path,
    plugins_root: &Path,
    staging_root: &Path,
) -> Res<(HandleInfo, HandleInfo, HandleInfo)> {
    if user_dir.symlink_metadata().is_err() {
        std::fs::create_dir_all(user_dir).map_err(|e| format!("无法创建配置目录：{e}"))?;
    }
    sys::verify_ancestors_no_reparse(user_dir)?;
    let user_info = sys::inspect_existing_dir(user_dir)?;

    let ensure_child = |child: &Path, leaf: &str, label: &str| -> Res<HandleInfo> {
        match child.symlink_metadata() {
            Ok(_) => {}
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => {
                std::fs::create_dir(child).map_err(|err| format!("无法创建{label}：{err}"))?;
            }
            Err(e) => return Err(format!("无法访问{label}：{e}")),
        }
        let info = sys::inspect_existing_dir(child)?;
        let expected = join_final_child(&user_info.final_path, leaf);
        if !same_path_key(&info.final_path, &expected) || info.id.volume != user_info.id.volume {
            return Err(format!("{label}不是配置目录下的同卷普通目录，已拒绝导入。"));
        }
        Ok(info)
    };

    let plugins_info = ensure_child(plugins_root, "plugins", "插件目录")?;
    let staging_info = ensure_child(staging_root, STAGING_DIR_NAME, "导入暂存目录")?;
    if staging_info.id.volume != plugins_info.id.volume {
        return Err("暂存目录与插件目录不在同一卷，无法安全发布。".into());
    }
    Ok((user_info, plugins_info, staging_info))
}

fn join_final_child(parent_final: &str, leaf: &str) -> String {
    let sep = if cfg!(windows) { '\\' } else { '/' };
    let trimmed = parent_final.trim_end_matches(['\\', '/']);
    format!("{trimmed}{sep}{leaf}")
}

fn create_unique_stage_dir(
    staging_root: &Path,
    staging_info: &HandleInfo,
) -> Res<(PathBuf, HandleInfo)> {
    let pid = std::process::id();
    for _ in 0..16 {
        let seq = STAGE_SEQ.fetch_add(1, Ordering::Relaxed);
        let name = format!("stage-{pid}-{seq}");
        let candidate = staging_root.join(&name);
        match std::fs::create_dir(&candidate) {
            Ok(()) => {
                let info = sys::inspect_existing_dir(&candidate)?;
                let expected = join_final_child(&staging_info.final_path, &name);
                if !same_path_key(&info.final_path, &expected)
                    || info.id.volume != staging_info.id.volume
                {
                    let _ = std::fs::remove_dir(&candidate);
                    return Err("暂存目录校验失败，已取消导入。".into());
                }
                return Ok((candidate, info));
            }
            Err(e) if e.kind() == std::io::ErrorKind::AlreadyExists => continue,
            Err(e) => return Err(format!("无法创建导入暂存目录：{e}")),
        }
    }
    Err("无法分配唯一的导入暂存目录。".into())
}

fn copy_dir_tree(
    src_dir: &Path,
    dst_dir: &Path,
    depth: usize,
    source_root: &HandleInfo,
    stage_root: &HandleInfo,
    budget: &mut CopyBudget,
    visited_dirs: &mut HashSet<FileId>,
    cancel: Option<&AtomicBool>,
) -> Res<()> {
    check_cancelled(cancel)?;
    let ci = cfg!(windows);
    let read = std::fs::read_dir(src_dir).map_err(|e| format!("无法读取插件源目录：{e}"))?;
    let mut entries = Vec::new();
    for item in read {
        let entry = item.map_err(|e| format!("读取插件源目录项失败：{e}"))?;
        let name_os = entry.file_name();
        let name = name_os
            .to_str()
            .ok_or_else(|| "插件目录包含无法识别的条目名称。".to_string())?
            .to_string();
        validate_entry_name(&name, MAX_ENTRY_NAME_LEN, true)
            .map_err(|_| format!("插件目录包含不合法的文件或目录名：{name}"))?;
        entries.push((name, entry));
    }
    entries.sort_by(|a, b| a.0.cmp(&b.0));

    let mut seen_names = HashSet::new();
    for (name, entry) in entries {
        check_cancelled(cancel)?;
        if !seen_names.insert(name.to_lowercase()) {
            return Err("插件目录中存在仅大小写不同的重名条目，已拒绝导入。".into());
        }
        let ftype = entry
            .file_type()
            .map_err(|e| format!("无法读取条目类型（{name}）：{e}"))?;
        if ftype.is_symlink() {
            return Err(format!(
                "插件目录包含符号链接或重解析点（{name}），已拒绝导入。"
            ));
        }

        let src_child = entry.path();
        let dst_child = dst_dir.join(&name);
        if dst_child.to_string_lossy().chars().count() > MAX_TARGET_PATH_LEN {
            return Err(format!("插件内部路径过长（{name}），已拒绝导入。"));
        }

        if ftype.is_dir() {
            let next_depth = depth + 1;
            if next_depth > budget.limits.max_depth {
                return Err(format!(
                    "插件目录嵌套层级超过上限（最多 {} 层）。",
                    budget.limits.max_depth
                ));
            }
            if budget.dirs >= budget.limits.max_dirs {
                return Err(format!(
                    "插件子目录数量超过上限（最多 {} 个）。",
                    budget.limits.max_dirs
                ));
            }
            let dir_info = sys::inspect_source_child_dir(
                &src_child,
                source_root.id.volume,
                &source_root.final_path,
            )?;
            if !visited_dirs.insert(dir_info.id) {
                return Err("检测到目录循环或重复引用，已拒绝导入。".into());
            }
            budget.dirs += 1;

            std::fs::create_dir(&dst_child)
                .map_err(|e| format!("无法创建暂存子目录（{name}）：{e}"))?;
            let dst_info = sys::inspect_existing_dir(&dst_child)?;
            if dst_info.id.volume != stage_root.id.volume
                || !is_same_or_descendant(&stage_root.final_path, &dst_info.final_path, ci)
            {
                return Err("暂存子目录脱离受控目录，已中止导入。".into());
            }

            copy_dir_tree(
                &src_child,
                &dst_child,
                next_depth,
                source_root,
                stage_root,
                budget,
                visited_dirs,
                cancel,
            )?;
        } else if ftype.is_file() {
            if budget.files >= budget.limits.max_files {
                return Err(format!(
                    "插件文件数量超过上限（最多 {} 个）。",
                    budget.limits.max_files
                ));
            }
            let (mut src_file, file_info) = sys::open_source_child_file(
                &src_child,
                source_root.id.volume,
                &source_root.final_path,
            )?;
            if file_info.is_dir {
                return Err(format!(
                    "条目类型在复制期间发生变化（{name}），已拒绝导入。"
                ));
            }
            if file_info.size > budget.limits.max_file_bytes {
                return Err(format!(
                    "单个文件超过大小上限（{name}，上限 {} MiB）。",
                    budget.limits.max_file_bytes / (1024 * 1024)
                ));
            }
            if budget.total_bytes.saturating_add(file_info.size) > budget.limits.max_total_bytes {
                return Err(format!(
                    "插件总大小超过上限（上限 {} MiB）。",
                    budget.limits.max_total_bytes / (1024 * 1024)
                ));
            }

            let (mut dst_file, dst_info) =
                sys::create_stage_file(&dst_child, stage_root.id.volume, &stage_root.final_path)?;
            let copied = stream_copy_bounded(
                &mut src_file,
                &mut dst_file,
                budget.limits.max_file_bytes,
                budget
                    .limits
                    .max_total_bytes
                    .saturating_sub(budget.total_bytes),
                &name,
                cancel,
            )?;
            drop(src_file);
            drop(dst_file);
            budget.files += 1;
            budget.total_bytes = budget.total_bytes.saturating_add(copied);
            let motw_bytes = sys::preserve_zone_identifier(
                &src_child,
                &dst_child,
                file_info.id,
                dst_info.id,
                budget
                    .limits
                    .max_total_bytes
                    .saturating_sub(budget.total_bytes),
                &name,
            )?;
            budget.total_bytes = budget.total_bytes.saturating_add(motw_bytes);
        } else {
            return Err(format!(
                "插件目录包含不受支持的特殊文件（{name}），已拒绝导入。"
            ));
        }
    }
    Ok(())
}

#[cfg_attr(not(windows), allow(dead_code))]
fn zone_identifier_path(base: &Path) -> PathBuf {
    let mut os = base.as_os_str().to_os_string();
    os.push(ZONE_IDENTIFIER_STREAM);
    PathBuf::from(os)
}

#[cfg_attr(not(windows), allow(dead_code))]
fn read_bounded_zone_bytes<R: Read>(reader: R, limit: u64, name: &str) -> Res<Vec<u8>> {
    let mut raw = Vec::new();
    reader
        .take(limit + 1)
        .read_to_end(&mut raw)
        .map_err(|e| format!("读取文件来源标记失败（Zone.Identifier，{name}）：{e}"))?;
    if raw.len() as u64 > limit {
        return Err(format!(
            "文件来源标记（Zone.Identifier，{name}）超过 {} KiB 上限，已拒绝导入。",
            limit / 1024
        ));
    }
    Ok(raw)
}

fn stream_copy_bounded(
    src: &mut File,
    dst: &mut File,
    max_file_bytes: u64,
    remaining_total: u64,
    name: &str,
    cancel: Option<&AtomicBool>,
) -> Res<u64> {
    let mut buf = vec![0u8; COPY_BUF_BYTES];
    let mut written: u64 = 0;
    loop {
        check_cancelled(cancel)?;
        let n = src
            .read(&mut buf)
            .map_err(|e| format!("读取插件文件失败（{name}）：{e}"))?;
        if n == 0 {
            break;
        }
        written = written.saturating_add(n as u64);
        if written > max_file_bytes {
            return Err(format!("单个文件超过大小上限（{name}）。"));
        }
        if written > remaining_total {
            return Err("插件总大小超过上限。".into());
        }
        dst.write_all(&buf[..n])
            .map_err(|e| format!("写入暂存文件失败（{name}）：{e}"))?;
    }
    Ok(written)
}

fn read_bounded_utf8_checked(
    path: &Path,
    limit: u64,
    expected_volume: Option<u64>,
    expected_parent_final: Option<&str>,
) -> Res<String> {
    let (file, size) =
        sys::open_checked_regular_file(path, expected_volume, expected_parent_final)?;
    read_bounded_utf8_file(file, size, limit)
}

fn read_bounded_utf8_file(file: impl Read, size: u64, limit: u64) -> Res<String> {
    if size > limit {
        return Err(format!("文件超过 {} KiB 上限。", limit / 1024));
    }
    let mut raw = Vec::new();
    file.take(limit + 1)
        .read_to_end(&mut raw)
        .map_err(|e| e.to_string())?;
    if raw.len() as u64 > limit {
        return Err(format!("文件超过 {} KiB 上限。", limit / 1024));
    }
    String::from_utf8(raw).map_err(|_| "文件必须是 UTF-8 编码。".into())
}

fn read_enabled_state_checked<S>(
    user_dir: &Path,
    parse_enabled_state: &S,
) -> Res<BTreeMap<String, bool>>
where
    S: Fn(&str) -> Res<BTreeMap<String, bool>>,
{
    let path = user_dir.join("plugins-enabled.json");
    match sys::open_checked_regular_file(&path, None, None) {
        Ok((file, size)) => {
            if size > MANIFEST_MAX_BYTES {
                return Err("插件启停配置超过 128 KiB，请先修正后再导入插件。".into());
            }
            let mut raw = Vec::new();
            file.take(MANIFEST_MAX_BYTES + 1)
                .read_to_end(&mut raw)
                .map_err(|e| format!("无法读取插件启停配置：{e}"))?;
            if raw.len() as u64 > MANIFEST_MAX_BYTES {
                return Err("插件启停配置超过 128 KiB，请先修正后再导入插件。".into());
            }
            let text = String::from_utf8(raw).map_err(|_| {
                "插件启停配置已损坏（非 UTF-8），请先修正后再导入插件。".to_string()
            })?;
            parse_enabled_state(&text)
                .map_err(|_| "插件启停配置已损坏，请先修正后再导入插件。".to_string())
        }
        Err(err) if err == "NOT_FOUND" => Ok(BTreeMap::new()),
        Err(err) => Err(format!("插件启停配置不可用，已拒绝导入：{err}")),
    }
}

fn check_plugins_dir_slots(
    plugins_root: &Path,
    folder_name: &str,
    loaded_packages: &[Package],
) -> Res<()> {
    let want = folder_name.to_lowercase();
    let read = match std::fs::read_dir(plugins_root) {
        Ok(read) => read,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(()),
        Err(e) => return Err(format!("无法读取插件目录：{e}")),
    };
    let mut dir_count = 0usize;
    for item in read {
        let entry = item.map_err(|e| format!("读取插件目录失败：{e}"))?;
        let existing_name = entry.file_name().to_string_lossy().to_lowercase();
        if existing_name == want {
            return Err(format!(
                "插件目录中已存在同名条目「{folder_name}」，为避免覆盖已拒绝导入。"
            ));
        }
        dir_count += 1;
    }
    let builtin_count = loaded_packages.iter().filter(|p| p.root.is_none()).count();
    if dir_count.saturating_add(builtin_count) >= MAX_INSTALLED_PACKAGES {
        return Err(format!(
            "已安装插件数量达到上限（{MAX_INSTALLED_PACKAGES}），已拒绝导入。"
        ));
    }
    Ok(())
}

fn check_duplicate_plugin_id<E>(
    candidate_id: &str,
    loaded_packages: &[Package],
    plugins_root: &Path,
    bundled_root: &Path,
    extract_conflict_id: &E,
) -> Res<()>
where
    E: Fn(&str) -> Option<String>,
{
    if loaded_packages.iter().any(|p| p.id == candidate_id) {
        return Err(format!(
            "已存在相同插件 ID（{candidate_id}），为避免冲突或覆盖已拒绝导入。"
        ));
    }
    for root in [plugins_root, bundled_root] {
        let read = match std::fs::read_dir(root) {
            Ok(read) => read,
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => continue,
            Err(e) => return Err(format!("无法检查现有插件目录：{e}")),
        };
        for item in read.flatten() {
            if !item
                .file_type()
                .is_ok_and(|t| t.is_dir() && !t.is_symlink())
            {
                continue;
            }
            let manifest_path = item.path().join("plugin.json");
            if let Ok(raw) =
                read_bounded_utf8_checked(&manifest_path, MANIFEST_MAX_BYTES, None, None)
            {
                if extract_conflict_id(&raw).as_deref() == Some(candidate_id) {
                    return Err(format!(
                        "磁盘上已存在相同插件 ID（{candidate_id}），为避免冲突或覆盖已拒绝导入。"
                    ));
                }
            }
        }
    }
    Ok(())
}

#[cfg(windows)]
pub(crate) fn pick_plugin_folder(
    owner: windows_sys::Win32::Foundation::HWND,
) -> Res<Option<PathBuf>> {
    use crate::native::wide;
    use std::{ffi::OsString, os::windows::ffi::OsStringExt};
    use windows::{
        core::{HRESULT, PCWSTR},
        Win32::{
            Foundation::HWND as ComHwnd,
            System::Com::{
                CoCreateInstance, CoInitializeEx, CoTaskMemFree, CoUninitialize,
                CLSCTX_INPROC_SERVER, COINIT_APARTMENTTHREADED,
            },
            UI::Shell::{
                FileOpenDialog, IFileOpenDialog, FOS_FORCEFILESYSTEM, FOS_NOCHANGEDIR,
                FOS_PATHMUSTEXIST, FOS_PICKFOLDERS, SIGDN_FILESYSPATH,
            },
        },
    };

    const ERROR_CANCELLED_HR: HRESULT = HRESULT::from_win32(1223);

    struct ComGuard;
    impl Drop for ComGuard {
        fn drop(&mut self) {
            unsafe { CoUninitialize() };
        }
    }

    unsafe {
        let init = CoInitializeEx(None, COINIT_APARTMENTTHREADED);
        if init.is_err() {
            return Err("无法初始化系统文件夹选择器。".into());
        }
        let _guard = ComGuard;

        let dialog: IFileOpenDialog = CoCreateInstance(&FileOpenDialog, None, CLSCTX_INPROC_SERVER)
            .map_err(|_| "无法创建系统文件夹选择对话框。".to_string())?;
        let options = dialog
            .GetOptions()
            .map_err(|_| "无法读取文件夹选择器选项。".to_string())?;
        dialog
            .SetOptions(
                options
                    | FOS_PICKFOLDERS
                    | FOS_FORCEFILESYSTEM
                    | FOS_PATHMUSTEXIST
                    | FOS_NOCHANGEDIR,
            )
            .map_err(|_| "无法配置文件夹选择器选项。".to_string())?;
        let title = wide("选择本地插件包文件夹（需直接包含 plugin.json）");
        let _ = dialog.SetTitle(PCWSTR(title.as_ptr()));

        match dialog.Show((!owner.is_null()).then_some(ComHwnd(owner))) {
            Ok(()) => {}
            Err(err) if err.code() == ERROR_CANCELLED_HR => return Ok(None),
            Err(_) => return Err("文件夹选择对话框未能正常完成。".into()),
        }

        let item = dialog
            .GetResult()
            .map_err(|_| "无法获取所选文件夹。".to_string())?;
        let display = item
            .GetDisplayName(SIGDN_FILESYSPATH)
            .map_err(|_| "无法读取所选文件夹路径（仅支持本地文件系统文件夹）。".to_string())?;
        if display.is_null() {
            return Err("无法读取所选文件夹路径。".into());
        }
        let path = OsString::from_wide(PCWSTR(display.0).as_wide());
        CoTaskMemFree(Some(display.0.cast()));
        Ok(Some(PathBuf::from(path)))
    }
}

#[cfg(windows)]
mod sys {
    use super::{
        is_archive_name, is_same_or_descendant, read_bounded_zone_bytes, strip_dos_verbatim_prefix,
        zone_identifier_path, FileId, HandleInfo, MAX_ZONE_IDENTIFIER_BYTES,
    };
    use crate::{
        core::Res,
        native::{wide, wide_os},
    };
    use std::{
        ffi::OsString,
        fs::{File, OpenOptions},
        io::{self, Write},
        os::windows::{ffi::OsStringExt, fs::OpenOptionsExt, io::AsRawHandle},
        path::{Component, Path, PathBuf, Prefix},
    };
    use windows_sys::Win32::Storage::FileSystem::{
        GetDriveTypeW, GetFileInformationByHandle, GetFileType, GetFinalPathNameByHandleW,
        MoveFileExW, BY_HANDLE_FILE_INFORMATION, FILE_ATTRIBUTE_DEVICE, FILE_ATTRIBUTE_DIRECTORY,
        FILE_ATTRIBUTE_OFFLINE, FILE_ATTRIBUTE_REPARSE_POINT, FILE_FLAG_BACKUP_SEMANTICS,
        FILE_FLAG_OPEN_REPARSE_POINT, FILE_READ_ATTRIBUTES, FILE_SHARE_DELETE, FILE_SHARE_READ,
        FILE_SHARE_WRITE, FILE_TYPE_DISK,
    };

    const DRIVE_REMOVABLE: u32 = 2;
    const DRIVE_FIXED: u32 = 3;
    const FILE_ATTRIBUTE_RECALL_ON_OPEN: u32 = 0x0004_0000;
    const FILE_ATTRIBUTE_RECALL_ON_DATA_ACCESS: u32 = 0x0040_0000;
    const ERROR_FILE_EXISTS: i32 = 80;
    const ERROR_ALREADY_EXISTS: i32 = 183;
    const ERROR_NOT_SAME_DEVICE: i32 = 17;

    fn drive_letter(path: &Path) -> Res<u8> {
        match path.components().next() {
            Some(Component::Prefix(prefix)) => match prefix.kind() {
                Prefix::Disk(letter) | Prefix::VerbatimDisk(letter) => {
                    Ok(letter.to_ascii_uppercase())
                }
                _ => Err("不支持从网络、UNC 或设备路径导入插件。".into()),
            },
            _ => Err("请选择本地磁盘路径。".into()),
        }
    }

    fn check_drive_letter_local(letter: u8) -> Res<()> {
        let root = format!("{}:\\", letter as char);
        let dtype = unsafe { GetDriveTypeW(wide(&root).as_ptr()) };
        if !matches!(dtype, DRIVE_REMOVABLE | DRIVE_FIXED) {
            return Err("不支持从网络映射盘、虚拟或不可用磁盘导入插件。".into());
        }
        Ok(())
    }

    pub(super) fn ensure_local_drive(path: &Path) -> Res<()> {
        check_drive_letter_local(drive_letter(path)?)
    }

    fn check_attributes(attrs: u32) -> Res<()> {
        if attrs & FILE_ATTRIBUTE_REPARSE_POINT != 0 {
            return Err("不支持符号链接、联接点、挂载点或重解析点。".into());
        }
        if attrs
            & (FILE_ATTRIBUTE_OFFLINE
                | FILE_ATTRIBUTE_RECALL_ON_OPEN
                | FILE_ATTRIBUTE_RECALL_ON_DATA_ACCESS)
            != 0
        {
            return Err("不支持云端占位或脱机文件，请先完整下载到本地磁盘。".into());
        }
        if attrs & FILE_ATTRIBUTE_DEVICE != 0 {
            return Err("不支持设备路径。".into());
        }
        Ok(())
    }

    fn handle_info(file: &File) -> Res<HandleInfo> {
        let mut info: BY_HANDLE_FILE_INFORMATION = unsafe { std::mem::zeroed() };
        let handle = file.as_raw_handle().cast();
        if unsafe { GetFileInformationByHandle(handle, &mut info) } == 0 {
            return Err(format!(
                "无法验证文件句柄信息：{}",
                io::Error::last_os_error()
            ));
        }
        check_attributes(info.dwFileAttributes)?;
        let is_dir = info.dwFileAttributes & FILE_ATTRIBUTE_DIRECTORY != 0;
        if !is_dir && info.nNumberOfLinks > 1 {
            return Err("不支持多硬链接普通文件，已拒绝导入。".into());
        }

        let mut buf = vec![0u16; 512];
        let mut len =
            unsafe { GetFinalPathNameByHandleW(handle, buf.as_mut_ptr(), buf.len() as u32, 0) };
        if len == 0 {
            return Err(format!(
                "无法解析文件句柄真实路径：{}",
                io::Error::last_os_error()
            ));
        }
        if len as usize >= buf.len() {
            if len > 4096 {
                return Err("真实路径过长，已拒绝导入。".into());
            }
            buf.resize(len as usize, 0);
            len =
                unsafe { GetFinalPathNameByHandleW(handle, buf.as_mut_ptr(), buf.len() as u32, 0) };
            if len == 0 || len as usize >= buf.len() {
                return Err("无法解析文件句柄真实路径。".into());
            }
        }
        let raw_final = OsString::from_wide(&buf[..len as usize])
            .into_string()
            .map_err(|_| "真实路径包含无效 UTF-16 字符。".to_string())?;
        let final_path = strip_dos_verbatim_prefix(&raw_final)
            .ok_or_else(|| "不支持网络、UNC 或非本地磁盘路径。".to_string())?;
        if let Some(&letter) = final_path.as_bytes().first() {
            check_drive_letter_local(letter)?;
        }

        let size = (u64::from(info.nFileSizeHigh) << 32) | u64::from(info.nFileSizeLow);
        let id = FileId {
            volume: u64::from(info.dwVolumeSerialNumber),
            index: (u64::from(info.nFileIndexHigh) << 32) | u64::from(info.nFileIndexLow),
        };
        Ok(HandleInfo {
            id,
            is_dir,
            size,
            final_path,
        })
    }

    /// Reject aliases (including case/spelling differences) instead of guessing
    /// what the user meant. Anything opened after a mutable parent traversal
    /// must pass this final-path check before any byte is read.
    fn exact_preflight_path(path: &Path, info: &HandleInfo) -> bool {
        path.to_str().is_some_and(|requested| {
            super::normalize_compare_path(requested, false)
                == super::normalize_compare_path(&info.final_path, false)
        })
    }

    pub(super) fn open_preflight_root(path: &Path) -> Res<(File, HandleInfo)> {
        ensure_local_drive(path)?;
        verify_ancestors_no_reparse(path)?;
        let file = OpenOptions::new()
            .read(true)
            .share_mode(FILE_SHARE_READ)
            .custom_flags(FILE_FLAG_BACKUP_SEMANTICS | FILE_FLAG_OPEN_REPARSE_POINT)
            .open(path)
            .map_err(|e| format!("无法打开插件包文件夹：{e}"))?;
        let info = handle_info(&file)?;
        if !info.is_dir || !exact_preflight_path(path, &info) {
            return Err("请选择普通本地文件夹，并使用磁盘上的完整路径和实际名称。".into());
        }
        Ok((file, info))
    }

    pub(super) fn open_preflight_file(
        path: &Path,
        root: &HandleInfo,
        read_contents: bool,
    ) -> Res<(File, HandleInfo)> {
        verify_ancestors_no_reparse(path.parent().ok_or("缺少文件上级目录。")?)?;
        let mut opts = OpenOptions::new();
        if read_contents {
            opts.read(true);
        } else {
            opts.access_mode(FILE_READ_ATTRIBUTES);
        }
        let file = opts
            .share_mode(FILE_SHARE_READ)
            .custom_flags(FILE_FLAG_OPEN_REPARSE_POINT)
            .open(path)
            .map_err(|e| e.to_string())?;
        let info = handle_info(&file)?;
        if info.is_dir
            || unsafe { GetFileType(file.as_raw_handle().cast()) } != FILE_TYPE_DISK
            || info.id.volume != root.id.volume
            || !is_same_or_descendant(&root.final_path, &info.final_path, false)
            || !exact_preflight_path(path, &info)
        {
            return Err("文件不是包内的普通本地文件，或路径名称与磁盘不一致。".into());
        }
        Ok((file, info))
    }

    fn open_no_reparse_attrs(path: &Path) -> io::Result<File> {
        OpenOptions::new()
            .access_mode(FILE_READ_ATTRIBUTES)
            .share_mode(FILE_SHARE_READ | FILE_SHARE_WRITE | FILE_SHARE_DELETE)
            .custom_flags(FILE_FLAG_BACKUP_SEMANTICS | FILE_FLAG_OPEN_REPARSE_POINT)
            .open(path)
    }

    pub(super) fn verify_ancestors_no_reparse(path: &Path) -> Res<()> {
        let letter = drive_letter(path)?;
        let mut current = PathBuf::from(format!("{}:\\", letter as char));
        let mut depth = 0usize;
        for comp in path.components() {
            if let Component::Normal(seg) = comp {
                depth += 1;
                if depth > 96 {
                    return Err("目录层数过多，已拒绝导入。".into());
                }
                current.push(seg);
                let file = open_no_reparse_attrs(&current)
                    .map_err(|_| "找不到路径或其上级目录无法访问。".to_string())?;
                let mut info: BY_HANDLE_FILE_INFORMATION = unsafe { std::mem::zeroed() };
                if unsafe { GetFileInformationByHandle(file.as_raw_handle().cast(), &mut info) }
                    == 0
                {
                    return Err("无法验证上级目录属性。".into());
                }
                check_attributes(info.dwFileAttributes)?;
            }
        }
        Ok(())
    }

    pub(super) fn inspect_existing_dir(path: &Path) -> Res<HandleInfo> {
        let file = open_no_reparse_attrs(path).map_err(|e| format!("无法打开目录：{e}"))?;
        let info = handle_info(&file)?;
        if !info.is_dir {
            return Err("目标路径不是普通文件夹。".into());
        }
        Ok(info)
    }

    pub(super) fn inspect_source_root(path: &Path) -> Res<HandleInfo> {
        let file = open_no_reparse_attrs(path).map_err(|e| {
            if e.kind() == io::ErrorKind::NotFound {
                "找不到所选插件文件夹。".into()
            } else {
                format!("无法访问所选文件夹：{e}")
            }
        })?;
        let info = handle_info(&file)?;
        if !info.is_dir {
            let name = path.file_name().and_then(|n| n.to_str()).unwrap_or("");
            if is_archive_name(name) {
                return Err(
                    "暂不支持压缩包导入，请先解压后再选择包含 plugin.json 的本地文件夹。".into(),
                );
            }
            return Err("请选择插件包文件夹，而不是单个文件。".into());
        }
        Ok(info)
    }

    pub(super) fn inspect_source_child_dir(
        path: &Path,
        root_volume: u64,
        root_final: &str,
    ) -> Res<HandleInfo> {
        let info = inspect_existing_dir(path)?;
        if info.id.volume != root_volume
            || !is_same_or_descendant(root_final, &info.final_path, true)
        {
            return Err("检测到源目录子项跨越卷或脱离源文件夹，已拒绝导入。".into());
        }
        Ok(info)
    }

    pub(super) fn open_source_child_file(
        path: &Path,
        root_volume: u64,
        root_final: &str,
    ) -> Res<(File, HandleInfo)> {
        let file = OpenOptions::new()
            .read(true)
            .share_mode(FILE_SHARE_READ | FILE_SHARE_DELETE)
            .custom_flags(FILE_FLAG_OPEN_REPARSE_POINT)
            .open(path)
            .map_err(|e| format!("无法打开源插件文件：{e}"))?;
        let info = handle_info(&file)?;
        if info.is_dir {
            return Err("期望普通文件但遇到目录，已拒绝导入。".into());
        }
        if info.id.volume != root_volume
            || !is_same_or_descendant(root_final, &info.final_path, true)
        {
            return Err("检测到源文件脱离所选插件文件夹或跨越磁盘卷，已拒绝导入。".into());
        }
        Ok((file, info))
    }

    pub(super) fn create_stage_file(
        path: &Path,
        stage_volume: u64,
        stage_final: &str,
    ) -> Res<(File, HandleInfo)> {
        let file = OpenOptions::new()
            .read(true)
            .write(true)
            .create_new(true)
            .share_mode(0)
            .custom_flags(FILE_FLAG_OPEN_REPARSE_POINT)
            .open(path)
            .map_err(|e| format!("无法创建暂存文件：{e}"))?;
        let info = handle_info(&file)?;
        if info.is_dir
            || info.id.volume != stage_volume
            || !is_same_or_descendant(stage_final, &info.final_path, true)
        {
            return Err("暂存文件校验脱离受控目录，已中止导入。".into());
        }
        Ok((file, info))
    }

    fn verify_zone_stream_handle(file: &File, expected_id: FileId, name: &str) -> Res<u64> {
        let mut info: BY_HANDLE_FILE_INFORMATION = unsafe { std::mem::zeroed() };
        if unsafe { GetFileInformationByHandle(file.as_raw_handle().cast(), &mut info) } == 0 {
            return Err(format!(
                "无法验证文件来源标记句柄（Zone.Identifier，{name}）：{}",
                io::Error::last_os_error()
            ));
        }
        check_attributes(info.dwFileAttributes)?;
        if info.dwFileAttributes & FILE_ATTRIBUTE_DIRECTORY != 0 {
            return Err(format!(
                "文件来源标记目标不是普通文件（Zone.Identifier，{name}），已中止导入。"
            ));
        }
        if info.nNumberOfLinks > 1 {
            return Err("不支持多硬链接普通文件，已拒绝导入。".into());
        }
        let id = FileId {
            volume: u64::from(info.dwVolumeSerialNumber),
            index: (u64::from(info.nFileIndexHigh) << 32) | u64::from(info.nFileIndexLow),
        };
        if id != expected_id {
            return Err(format!(
                "文件来源标记句柄与已校验文件不一致（Zone.Identifier，{name}），已中止导入。"
            ));
        }
        Ok((u64::from(info.nFileSizeHigh) << 32) | u64::from(info.nFileSizeLow))
    }

    /// Preserve only the Windows Mark of the Web (`:Zone.Identifier`) stream on
    /// regular files. Never copies arbitrary other ADS streams and fails closed
    /// (aborting & rolling back the entire import) if an existing `Zone.Identifier`
    /// cannot be safely read, exceeds 4 KiB, or cannot be written verbatim.
    pub(super) fn preserve_zone_identifier(
        src_path: &Path,
        dst_path: &Path,
        src_id: FileId,
        dst_id: FileId,
        remaining_total: u64,
        name: &str,
    ) -> Res<u64> {
        let src_zone = zone_identifier_path(src_path);
        let zone_src = match OpenOptions::new()
            .read(true)
            .share_mode(FILE_SHARE_READ | FILE_SHARE_DELETE)
            .custom_flags(FILE_FLAG_OPEN_REPARSE_POINT)
            .open(&src_zone)
        {
            Ok(file) => file,
            Err(e) if e.kind() == io::ErrorKind::NotFound => return Ok(0),
            Err(e) => {
                return Err(format!(
                    "无法安全读取文件来源标记（Zone.Identifier，{name}）：{e}"
                ));
            }
        };

        let declared_size = verify_zone_stream_handle(&zone_src, src_id, name)?;
        if declared_size > MAX_ZONE_IDENTIFIER_BYTES {
            return Err(format!(
                "文件来源标记（Zone.Identifier，{name}）超过 {} KiB 上限，已拒绝导入。",
                MAX_ZONE_IDENTIFIER_BYTES / 1024
            ));
        }
        let bytes = read_bounded_zone_bytes(zone_src, MAX_ZONE_IDENTIFIER_BYTES, name)?;
        if bytes.len() as u64 > remaining_total {
            return Err("保留文件来源标记后插件总大小超过上限，已中止导入。".into());
        }

        let dst_zone = zone_identifier_path(dst_path);
        let mut zone_dst = OpenOptions::new()
            .read(true)
            .write(true)
            .create_new(true)
            .share_mode(0)
            .custom_flags(FILE_FLAG_OPEN_REPARSE_POINT)
            .open(&dst_zone)
            .map_err(|e| format!("无法写入文件来源标记（Zone.Identifier，{name}）：{e}"))?;
        let _ = verify_zone_stream_handle(&zone_dst, dst_id, name)?;
        zone_dst
            .write_all(&bytes)
            .and_then(|_| zone_dst.flush())
            .map_err(|e| format!("无法完整写入文件来源标记（Zone.Identifier，{name}）：{e}"))?;
        Ok(bytes.len() as u64)
    }

    pub(super) fn open_checked_regular_file(
        path: &Path,
        expected_volume: Option<u64>,
        expected_parent_final: Option<&str>,
    ) -> Res<(File, u64)> {
        let file = OpenOptions::new()
            .read(true)
            .share_mode(FILE_SHARE_READ | FILE_SHARE_DELETE)
            .custom_flags(FILE_FLAG_OPEN_REPARSE_POINT)
            .open(path)
            .map_err(|e| {
                if e.kind() == io::ErrorKind::NotFound {
                    "NOT_FOUND".to_string()
                } else {
                    e.to_string()
                }
            })?;
        let info = handle_info(&file)?;
        if info.is_dir {
            return Err("目标是目录而不是普通文件。".into());
        }
        if let Some(vol) = expected_volume {
            if info.id.volume != vol {
                return Err("文件不在预期磁盘卷上。".into());
            }
        }
        if let Some(parent) = expected_parent_final {
            if !is_same_or_descendant(parent, &info.final_path, true) {
                return Err("文件真实路径脱离受控目录。".into());
            }
        }
        Ok((file, info.size))
    }

    pub(super) fn publish_stage_no_overwrite(stage_dir: &Path, dest_dir: &Path) -> Res<()> {
        let src = wide_os(stage_dir.as_os_str())?;
        let dst = wide_os(dest_dir.as_os_str())?;
        // Flags = 0: explicitly omit MOVEFILE_REPLACE_EXISTING and MOVEFILE_COPY_ALLOWED.
        let ok = unsafe { MoveFileExW(src.as_ptr(), dst.as_ptr(), 0) };
        if ok != 0 {
            return Ok(());
        }
        let err = io::Error::last_os_error();
        match err.raw_os_error() {
            Some(ERROR_ALREADY_EXISTS | ERROR_FILE_EXISTS) => {
                Err("目标插件目录已存在，为避免覆盖已取消导入。".into())
            }
            Some(ERROR_NOT_SAME_DEVICE) => Err("暂存目录与插件目录不在同一卷，已拒绝导入。".into()),
            _ if dest_dir.symlink_metadata().is_ok() => {
                Err("目标插件目录已存在，为避免覆盖已取消导入。".into())
            }
            _ => Err(format!("发布插件目录失败：{err}")),
        }
    }
}

#[cfg(not(windows))]
mod sys {
    use super::{is_archive_name, is_same_or_descendant, FileId, HandleInfo};
    use crate::core::Res;
    use std::{
        fs::{File, Metadata, OpenOptions},
        io,
        path::{Component, Path, PathBuf},
    };

    #[cfg(unix)]
    use std::os::unix::fs::{MetadataExt, OpenOptionsExt};

    #[cfg(target_os = "linux")]
    const O_NOFOLLOW: i32 = 0x20000;
    #[cfg(target_os = "macos")]
    const O_NOFOLLOW: i32 = 0x0100;
    #[cfg(all(unix, not(any(target_os = "linux", target_os = "macos"))))]
    const O_NOFOLLOW: i32 = 0;

    pub(super) fn ensure_local_drive(_path: &Path) -> Res<()> {
        Ok(())
    }

    fn meta_id(meta: &Metadata) -> FileId {
        #[cfg(unix)]
        {
            FileId {
                volume: meta.dev(),
                index: meta.ino(),
            }
        }
        #[cfg(not(unix))]
        {
            let _ = meta;
            FileId {
                volume: 0,
                index: 0,
            }
        }
    }

    fn meta_info(path: &Path, meta: &Metadata) -> Res<HandleInfo> {
        if meta.file_type().is_symlink() {
            return Err("不支持符号链接、联接点或重解析点。".into());
        }
        #[cfg(unix)]
        if meta.is_file() && meta.nlink() > 1 {
            return Err("不支持多硬链接普通文件，已拒绝导入。".into());
        }
        Ok(HandleInfo {
            id: meta_id(meta),
            is_dir: meta.is_dir(),
            size: meta.len(),
            final_path: path.to_string_lossy().into_owned(),
        })
    }

    pub(super) fn verify_ancestors_no_reparse(path: &Path) -> Res<()> {
        let mut current = PathBuf::new();
        for comp in path.components() {
            match comp {
                Component::RootDir => current.push(Path::new("/")),
                Component::Normal(seg) => {
                    current.push(seg);
                    let meta = std::fs::symlink_metadata(&current)
                        .map_err(|_| "找不到路径或其上级目录无法访问。".to_string())?;
                    if meta.file_type().is_symlink() {
                        return Err("不支持路径包含符号链接或重解析点。".into());
                    }
                }
                _ => return Err("不支持包含相对导航的路径。".into()),
            }
        }
        Ok(())
    }

    pub(super) fn inspect_existing_dir(path: &Path) -> Res<HandleInfo> {
        let meta = std::fs::symlink_metadata(path).map_err(|e| format!("无法访问目录：{e}"))?;
        let info = meta_info(path, &meta)?;
        if !info.is_dir {
            return Err("目标路径不是普通文件夹。".into());
        }
        Ok(info)
    }

    pub(super) fn inspect_source_root(path: &Path) -> Res<HandleInfo> {
        let meta = std::fs::symlink_metadata(path).map_err(|e| {
            if e.kind() == io::ErrorKind::NotFound {
                "找不到所选插件文件夹。".into()
            } else {
                format!("无法访问所选文件夹：{e}")
            }
        })?;
        let info = meta_info(path, &meta)?;
        if !info.is_dir {
            let name = path.file_name().and_then(|n| n.to_str()).unwrap_or("");
            if is_archive_name(name) {
                return Err(
                    "暂不支持压缩包导入，请先解压后再选择包含 plugin.json 的本地文件夹。".into(),
                );
            }
            return Err("请选择插件包文件夹，而不是单个文件。".into());
        }
        Ok(info)
    }

    pub(super) fn inspect_source_child_dir(
        path: &Path,
        root_volume: u64,
        root_final: &str,
    ) -> Res<HandleInfo> {
        let info = inspect_existing_dir(path)?;
        if info.id.volume != root_volume
            || !is_same_or_descendant(root_final, &info.final_path, false)
        {
            return Err("检测到源目录子项跨越卷或脱离源文件夹，已拒绝导入。".into());
        }
        Ok(info)
    }

    pub(super) fn open_source_child_file(
        path: &Path,
        _root_volume: u64,
        root_final: &str,
    ) -> Res<(File, HandleInfo)> {
        let mut opts = OpenOptions::new();
        opts.read(true);
        #[cfg(unix)]
        if O_NOFOLLOW != 0 {
            opts.custom_flags(O_NOFOLLOW);
        }
        let file = opts
            .open(path)
            .map_err(|e| format!("无法打开源插件文件（可能为符号链接）：{e}"))?;
        let meta = file
            .metadata()
            .map_err(|e| format!("无法读取文件元数据：{e}"))?;
        let info = meta_info(path, &meta)?;
        if !meta.is_file() {
            return Err("插件目录包含非普通文件，已拒绝导入。".into());
        }
        if !is_same_or_descendant(root_final, &info.final_path, false) {
            return Err("检测到源文件脱离所选插件文件夹，已拒绝导入。".into());
        }
        Ok((file, info))
    }

    pub(super) fn create_stage_file(
        path: &Path,
        _stage_volume: u64,
        stage_final: &str,
    ) -> Res<(File, HandleInfo)> {
        let mut opts = OpenOptions::new();
        opts.write(true).create_new(true);
        #[cfg(unix)]
        if O_NOFOLLOW != 0 {
            opts.custom_flags(O_NOFOLLOW);
        }
        let file = opts
            .open(path)
            .map_err(|e| format!("无法创建暂存文件：{e}"))?;
        let meta = file
            .metadata()
            .map_err(|e| format!("无法读取暂存文件元数据：{e}"))?;
        let info = meta_info(path, &meta)?;
        if !meta.is_file() || !is_same_or_descendant(stage_final, &info.final_path, false) {
            return Err("暂存文件校验脱离受控目录，已中止导入。".into());
        }
        Ok((file, info))
    }

    pub(super) fn preserve_zone_identifier(
        _src_path: &Path,
        _dst_path: &Path,
        _src_id: FileId,
        _dst_id: FileId,
        _remaining_total: u64,
        _name: &str,
    ) -> Res<u64> {
        Ok(0)
    }

    pub(super) fn open_checked_regular_file(
        path: &Path,
        _expected_volume: Option<u64>,
        expected_parent_final: Option<&str>,
    ) -> Res<(File, u64)> {
        let sym = std::fs::symlink_metadata(path).map_err(|e| {
            if e.kind() == io::ErrorKind::NotFound {
                "NOT_FOUND".to_string()
            } else {
                e.to_string()
            }
        })?;
        if sym.file_type().is_symlink() {
            return Err("不支持符号链接文件。".into());
        }
        let mut opts = OpenOptions::new();
        opts.read(true);
        #[cfg(unix)]
        if O_NOFOLLOW != 0 {
            opts.custom_flags(O_NOFOLLOW);
        }
        let file = opts.open(path).map_err(|e| e.to_string())?;
        let meta = file.metadata().map_err(|e| e.to_string())?;
        let info = meta_info(path, &meta)?;
        if !meta.is_file() {
            return Err("目标不是普通文件。".into());
        }
        if let Some(parent) = expected_parent_final {
            if !is_same_or_descendant(parent, &info.final_path, false) {
                return Err("文件路径脱离受控目录。".into());
            }
        }
        Ok((file, info.size))
    }

    pub(super) fn publish_stage_no_overwrite(stage_dir: &Path, dest_dir: &Path) -> Res<()> {
        if dest_dir.symlink_metadata().is_ok() {
            return Err("目标插件目录已存在，为避免覆盖已取消导入。".into());
        }
        std::fs::rename(stage_dir, dest_dir).map_err(|e| {
            if matches!(
                e.kind(),
                io::ErrorKind::AlreadyExists | io::ErrorKind::DirectoryNotEmpty
            ) || dest_dir.symlink_metadata().is_ok()
            {
                "目标插件目录已存在，为避免覆盖已取消导入。".into()
            } else {
                format!("发布插件目录失败：{e}")
            }
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{
        core::Settings,
        host_input::HostInput,
        plugins::{Registry, Surface},
    };
    use std::sync::atomic::AtomicUsize;

    static TEST_SEQ: AtomicUsize = AtomicUsize::new(1);

    struct TempRoot(PathBuf);

    impl TempRoot {
        fn new(label: &str) -> Self {
            let n = TEST_SEQ.fetch_add(1, Ordering::Relaxed);
            let dir = std::env::temp_dir().join(format!(
                "QingDock-ImportTest-{}-{label}-{n}",
                std::process::id()
            ));
            let _ = std::fs::remove_dir_all(&dir);
            std::fs::create_dir_all(&dir).expect("create temp test root");
            Self(dir)
        }

        fn path(&self) -> &Path {
            &self.0
        }
    }

    impl Drop for TempRoot {
        fn drop(&mut self) {
            let _ = std::fs::remove_dir_all(&self.0);
        }
    }

    fn valid_manifest(id: &str, name: &str, rel_path: &str) -> String {
        format!(
            r#"{{
  "ApiVersion": 1,
  "Id": "{id}",
  "Name": "{name}",
  "Version": "1.0.0",
  "Description": "Synthetic import test package.",
  "Actions": [
    {{
      "Id": "inspect",
      "Title": "检查链接",
      "Surfaces": ["Launcher", "Selection"],
      "Match": [
        {{"Kind": "Keyword", "Value": "demo", "Surfaces": ["Launcher"]}},
        {{"Kind": "Url"}}
      ],
      "Run": {{"Kind": "Process", "Path": "{rel_path}"}}
    }}
  ]
}}"#
        )
    }

    fn write_sample_pkg(root: &Path, folder: &str, id: &str, name: &str) -> PathBuf {
        let dir = root.join(folder);
        std::fs::create_dir_all(dir.join("bin")).unwrap();
        std::fs::write(
            dir.join("plugin.json"),
            valid_manifest(id, name, "bin/run.ps1"),
        )
        .unwrap();
        // Sentinel payload: would write a marker if anything ever executed it.
        std::fs::write(
            dir.join("bin/run.ps1"),
            "Set-Content -Path 'SHOULD_NEVER_EXECUTE.txt' -Value 'executed'\n",
        )
        .unwrap();
        dir
    }

    #[cfg(windows)]
    #[test]
    fn preflight_checks_only_the_real_manifest_and_declared_program_paths() {
        let temp = TempRoot::new("author-check");
        let source = write_sample_pkg(temp.path(), "example", "test.author-check", "作者测试");
        let canonical = source.canonicalize().unwrap();
        let path = strip_dos_verbatim_prefix(canonical.to_str().unwrap()).unwrap();
        let source = Path::new(&path);
        let program = source.join("bin").join("run.ps1");
        let bytes = std::fs::read(&program).unwrap();

        // Unreferenced content does not belong to this narrow author check.
        std::fs::write(source.join("unused.txt"), b"unreferenced").unwrap();
        let result = preflight_plugin_manifest(source).unwrap();
        assert_eq!(result.id, "test.author-check");
        assert_eq!(result.action_paths, [PathBuf::from("bin/run.ps1")]);
        assert_eq!(std::fs::read(&program).unwrap(), bytes);
        assert_eq!(std::fs::read_dir(source).unwrap().count(), 3);

        std::fs::write(source.join("plugin.json"), [0xff_u8]).unwrap();
        assert_eq!(
            preflight_plugin_manifest(source).unwrap_err().0,
            "manifest_read"
        );
        std::fs::write(source.join("plugin.json"), "{").unwrap();
        assert_eq!(preflight_plugin_manifest(source).unwrap_err().0, "manifest");
        std::fs::write(
            source.join("plugin.json"),
            valid_manifest("test.author-check", "作者测试", "../bad.ps1"),
        )
        .unwrap();
        assert_eq!(preflight_plugin_manifest(source).unwrap_err().0, "manifest");
        std::fs::write(
            source.join("plugin.json"),
            valid_manifest("test.author-check", "作者测试", "bin/run.ps1"),
        )
        .unwrap();

        std::fs::hard_link(&program, source.join("another.ps1")).unwrap();
        assert_eq!(
            preflight_plugin_manifest(source).unwrap_err().0,
            "program_path"
        );
        std::fs::remove_file(source.join("another.ps1")).unwrap();
        std::fs::remove_file(program).unwrap();
        assert_eq!(
            preflight_plugin_manifest(source).unwrap_err().0,
            "program_path"
        );
    }

    #[cfg(windows)]
    #[test]
    fn installed_preflight_checks_revision_before_program_paths() {
        let temp = TempRoot::new("author-check-revision");
        let canonical = temp.path().canonicalize().unwrap();
        let path = strip_dos_verbatim_prefix(canonical.to_str().unwrap()).unwrap();
        let root = Path::new(&path);
        let plugin_dir = root.join("plugins");
        std::fs::create_dir(&plugin_dir).unwrap();
        let source = write_sample_pkg(&plugin_dir, "example", "test.revision", "作者测试");
        let registry =
            crate::plugins::Registry::load(&crate::core::Settings::default(), root, root);
        let revision = registry
            .external_manifest_revision("test.revision")
            .unwrap();
        assert_eq!(
            preflight_plugin_manifest_for_revision(&source, &revision)
                .unwrap()
                .id,
            "test.revision"
        );

        let manifest = source.join("plugin.json");
        let raw = std::fs::read_to_string(&manifest).unwrap();
        std::fs::write(&manifest, format!("{raw} ")).unwrap();
        std::fs::remove_file(source.join("bin/run.ps1")).unwrap();
        assert_eq!(
            preflight_plugin_manifest_for_revision(&source, &revision)
                .unwrap_err()
                .0,
            "manifest_changed"
        );
        assert_eq!(
            preflight_plugin_manifest(&source).unwrap_err().0,
            "program_path"
        );
        assert_eq!(
            read_preflight_declaration_manifest(&source).unwrap(),
            format!("{raw} ")
        );
        let refreshed =
            crate::plugins::Registry::load(&crate::core::Settings::default(), root, root);
        let declared = refreshed
            .external_declaration_snapshot("test.revision")
            .unwrap()
            .load()
            .unwrap();
        assert_eq!(declared.len(), 1); // Still available with the declared program absent.
    }

    #[test]
    fn windows_lexical_rules_reject_network_device_archive_relative_and_reserved() {
        assert_eq!(
            validate_windows_lexical_source(r"C:\Users\alice\Downloads\my-plugin").unwrap(),
            (
                r"C:\Users\alice\Downloads\my-plugin".to_string(),
                "my-plugin".to_string()
            )
        );
        for bad in [
            "",
            "relative\\pkg",
            r"\\server\share\pkg",
            "//server/share/pkg",
            r"\\.\C:\pkg",
            r"\\?\C:\pkg",
            r"C:\",
            r"C:\a\..\pkg",
            r"C:\a\.\pkg",
            r"C:\a\pkg:stream",
            r"C:\a\CON",
            r"C:\a\nul.txt",
            r"C:\a\.hidden-pkg",
            r"C:\a\pkg.",
            r"C:\a\pkg ",
            r"C:\a\bundle.zip",
            r"C:\a\bundle.7z",
            r"C:\a\bundle.upx",
        ] {
            assert!(
                validate_windows_lexical_source(bad).is_err(),
                "expected lexical rejection for {bad:?}"
            );
        }
        assert!(validate_windows_lexical_source(r"C:\a\bundle.zip")
            .unwrap_err()
            .contains("压缩包"));
        assert_eq!(
            strip_dos_verbatim_prefix(r"\\?\C:\Users\Alice\pkg\"),
            Some(r"C:\Users\Alice\pkg".to_string())
        );
        assert_eq!(strip_dos_verbatim_prefix(r"\\?\UNC\server\share\pkg"), None);
        assert!(is_same_or_descendant(r"C:\A\B", r"c:\a\b\c", true));
        assert!(!is_same_or_descendant(r"C:\A\B", r"C:\A\B2\c", true));
    }

    #[test]
    fn import_valid_package_is_disabled_by_default_and_never_executes() {
        let tmp = TempRoot::new("ok");
        let user = tmp.path().join("user");
        let app = tmp.path().join("app");
        std::fs::create_dir_all(&user).unwrap();
        std::fs::create_dir_all(&app).unwrap();
        let src = write_sample_pkg(tmp.path(), "demo-pkg", "example.demo-import", "导入演示");

        let imported = import_plugin_package(&ImportRequest {
            source: &src,
            user_dir: &user,
            app_dir: &app,
            loaded_packages: &[],
        })
        .expect("import should succeed");

        assert_eq!(imported.id, "example.demo-import");
        assert_eq!(imported.folder_name, "demo-pkg");
        assert_eq!(imported.installed_dir, user.join("plugins/demo-pkg"));
        assert!(imported.installed_dir.join("plugin.json").is_file());
        assert!(imported.installed_dir.join("bin/run.ps1").is_file());
        assert!(!user.join("plugins-enabled.json").exists());
        assert!(!user.join(STAGING_DIR_NAME).exists());
        assert!(!imported
            .installed_dir
            .join("SHOULD_NEVER_EXECUTE.txt")
            .exists());
        assert!(!src.join("SHOULD_NEVER_EXECUTE.txt").exists());

        let registry = Registry::load(&Settings::default(), &app, &user);
        assert!(registry.errors.is_empty(), "errors: {:?}", registry.errors);
        let pkg = registry
            .packages
            .iter()
            .find(|p| p.id == "example.demo-import")
            .expect("imported package visible in registry");
        assert!(
            !pkg.enabled,
            "imported package must stay disabled by default"
        );
        let url = HostInput::text("https://example.invalid/test").unwrap();
        assert!(registry
            .query_input(Surface::Launcher, &url, false)
            .iter()
            .all(|h| h.plugin != "example.demo-import"));
        assert!(registry
            .query_pick(&url, &[])
            .iter()
            .all(|h| h.plugin != "example.demo-import"));
    }

    #[test]
    fn import_rejects_invalid_manifests_missing_files_and_archives_without_leaving_staging() {
        let tmp = TempRoot::new("invalid");
        let user = tmp.path().join("user");
        let app = tmp.path().join("app");
        std::fs::create_dir_all(&user).unwrap();

        // Missing plugin.json
        let no_manifest = tmp.path().join("no-manifest");
        std::fs::create_dir_all(&no_manifest).unwrap();
        assert!(import_plugin_package(&ImportRequest {
            source: &no_manifest,
            user_dir: &user,
            app_dir: &app,
            loaded_packages: &[],
        })
        .unwrap_err()
        .contains("plugin.json"));

        // Archive file path
        let zip = tmp.path().join("plugin.zip");
        std::fs::write(&zip, b"PK\x03\x04").unwrap();
        assert!(import_plugin_package(&ImportRequest {
            source: &zip,
            user_dir: &user,
            app_dir: &app,
            loaded_packages: &[],
        })
        .unwrap_err()
        .contains("压缩包"));

        // Invalid v1 manifest (unknown field)
        let bad_field = tmp.path().join("bad-field");
        std::fs::create_dir_all(&bad_field).unwrap();
        std::fs::write(
            bad_field.join("plugin.json"),
            r#"{"ApiVersion":1,"Id":"example.bad","Name":"Bad","Version":"1.0","Extra":true,"Actions":[]}"#,
        )
        .unwrap();
        assert!(import_plugin_package(&ImportRequest {
            source: &bad_field,
            user_dir: &user,
            app_dir: &app,
            loaded_packages: &[],
        })
        .is_err());

        // Reserved qingdock. prefix
        let reserved = tmp.path().join("reserved-id");
        std::fs::create_dir_all(&reserved).unwrap();
        std::fs::write(
            reserved.join("plugin.json"),
            valid_manifest("qingdock.fake", "Fake", "run.ps1"),
        )
        .unwrap();
        std::fs::write(reserved.join("run.ps1"), "ok").unwrap();
        assert!(import_plugin_package(&ImportRequest {
            source: &reserved,
            user_dir: &user,
            app_dir: &app,
            loaded_packages: &[],
        })
        .unwrap_err()
        .contains("保留前缀"));

        // Escaping relative path in manifest
        let escape = tmp.path().join("escape-path");
        std::fs::create_dir_all(&escape).unwrap();
        std::fs::write(
            escape.join("plugin.json"),
            valid_manifest("example.escape", "Escape", "../outside.exe"),
        )
        .unwrap();
        assert!(import_plugin_package(&ImportRequest {
            source: &escape,
            user_dir: &user,
            app_dir: &app,
            loaded_packages: &[],
        })
        .is_err());

        // Declared Run.Path missing on disk
        let missing_bin = tmp.path().join("missing-bin");
        std::fs::create_dir_all(&missing_bin).unwrap();
        std::fs::write(
            missing_bin.join("plugin.json"),
            valid_manifest("example.missing-bin", "Missing", "bin/missing.exe"),
        )
        .unwrap();
        assert!(import_plugin_package(&ImportRequest {
            source: &missing_bin,
            user_dir: &user,
            app_dir: &app,
            loaded_packages: &[],
        })
        .unwrap_err()
        .contains("不存在"));

        assert!(
            !user.join("plugins").exists()
                || std::fs::read_dir(user.join("plugins"))
                    .unwrap()
                    .next()
                    .is_none()
        );
        assert!(!user.join(STAGING_DIR_NAME).exists());
    }

    #[test]
    fn import_protects_duplicates_broken_packages_and_enabled_state() {
        let tmp = TempRoot::new("dups");
        let user = tmp.path().join("user");
        let app = tmp.path().join("app");
        std::fs::create_dir_all(user.join("plugins")).unwrap();

        // 1. Existing folder with sentinel file must never be overwritten (case-insensitive too).
        let existing_dir = user.join("plugins/Same-Folder");
        std::fs::create_dir_all(&existing_dir).unwrap();
        std::fs::write(existing_dir.join("keep.txt"), "original-content").unwrap();
        let src_same_folder =
            write_sample_pkg(tmp.path(), "same-folder", "example.unique-id", "重名测试");
        assert!(import_plugin_package(&ImportRequest {
            source: &src_same_folder,
            user_dir: &user,
            app_dir: &app,
            loaded_packages: &[],
        })
        .unwrap_err()
        .contains("同名"));
        assert_eq!(
            std::fs::read_to_string(existing_dir.join("keep.txt")).unwrap(),
            "original-content"
        );

        // 2. Existing broken package on disk with same plugin ID must block import.
        let broken_dir = user.join("plugins/broken-pkg");
        std::fs::create_dir_all(&broken_dir).unwrap();
        std::fs::write(
            broken_dir.join("plugin.json"),
            r#"{"ApiVersion":99,"Id":"example.broken-dup","Name":"Broken"}"#,
        )
        .unwrap();
        let src_dup_broken =
            write_sample_pkg(tmp.path(), "fresh-folder-1", "example.broken-dup", "重复ID");
        assert!(import_plugin_package(&ImportRequest {
            source: &src_dup_broken,
            user_dir: &user,
            app_dir: &app,
            loaded_packages: &[],
        })
        .unwrap_err()
        .contains("相同插件 ID"));
        assert!(!user.join("plugins/fresh-folder-1").exists());

        // 3. Stale `"id": true` in plugins-enabled.json blocks import to avoid silent auto-enable.
        let state_file = user.join("plugins-enabled.json");
        std::fs::write(&state_file, r#"{"example.pre-enabled": true}"#).unwrap();
        let src_pre_enabled = write_sample_pkg(
            tmp.path(),
            "fresh-folder-2",
            "example.pre-enabled",
            "曾启用",
        );
        assert!(import_plugin_package(&ImportRequest {
            source: &src_pre_enabled,
            user_dir: &user,
            app_dir: &app,
            loaded_packages: &[],
        })
        .unwrap_err()
        .contains("自动启用"));
        assert_eq!(
            std::fs::read_to_string(&state_file).unwrap(),
            r#"{"example.pre-enabled": true}"#
        );

        // 4. Corrupt plugins-enabled.json blocks import without overwriting it.
        std::fs::write(&state_file, "{not valid json").unwrap();
        let src_clean = write_sample_pkg(tmp.path(), "fresh-folder-3", "example.clean-id", "正常");
        assert!(import_plugin_package(&ImportRequest {
            source: &src_clean,
            user_dir: &user,
            app_dir: &app,
            loaded_packages: &[],
        })
        .unwrap_err()
        .contains("已损坏"));
        assert_eq!(
            std::fs::read_to_string(&state_file).unwrap(),
            "{not valid json"
        );
    }

    #[test]
    fn import_rejects_self_and_nested_recursion_and_enforces_bounds() {
        let tmp = TempRoot::new("bounds");
        let user = tmp.path().join("user");
        let app = tmp.path().join("app");
        std::fs::create_dir_all(user.join("plugins/installed")).unwrap();
        std::fs::write(
            user.join("plugins/installed/plugin.json"),
            valid_manifest("example.installed", "Installed", "run.ps1"),
        )
        .unwrap();
        std::fs::write(user.join("plugins/installed/run.ps1"), "ok").unwrap();

        // Source inside plugins/
        assert!(import_plugin_package(&ImportRequest {
            source: &user.join("plugins/installed"),
            user_dir: &user,
            app_dir: &app,
            loaded_packages: &[],
        })
        .unwrap_err()
        .contains("递归"));

        // Source is ancestor of user_dir
        assert!(import_plugin_package(&ImportRequest {
            source: tmp.path(),
            user_dir: &user,
            app_dir: &app,
            loaded_packages: &[],
        })
        .unwrap_err()
        .contains("递归"));

        // Depth, file count, and size bounds
        let src = write_sample_pkg(tmp.path(), "limited-pkg", "example.limited", "限额测试");
        std::fs::write(src.join("bin/payload.bin"), vec![b'x'; 512]).unwrap();
        let req = ImportRequest {
            source: &src,
            user_dir: &user,
            app_dir: &app,
            loaded_packages: &[],
        };

        // Single file limit
        assert!(import_plugin_package_with(
            &req,
            CopyLimits {
                max_file_bytes: 256,
                ..CopyLimits::DEFAULT
            },
            validate_package_manifest,
            extract_manifest_id_for_conflict,
            parse_enabled_state_json,
        )
        .is_err());

        // Total size limit
        assert!(import_plugin_package_with(
            &req,
            CopyLimits {
                max_total_bytes: 500,
                ..CopyLimits::DEFAULT
            },
            validate_package_manifest,
            extract_manifest_id_for_conflict,
            parse_enabled_state_json,
        )
        .is_err());

        // File count limit (pkg has plugin.json + run.ps1 + payload.bin = 3 files)
        assert!(import_plugin_package_with(
            &req,
            CopyLimits {
                max_files: 2,
                ..CopyLimits::DEFAULT
            },
            validate_package_manifest,
            extract_manifest_id_for_conflict,
            parse_enabled_state_json,
        )
        .is_err());

        // Depth limit (bin/ is depth 1)
        assert!(import_plugin_package_with(
            &req,
            CopyLimits {
                max_depth: 0,
                ..CopyLimits::DEFAULT
            },
            validate_package_manifest,
            extract_manifest_id_for_conflict,
            parse_enabled_state_json,
        )
        .is_err());

        // Directory count limit (root + bin = 2 dirs)
        assert!(import_plugin_package_with(
            &req,
            CopyLimits {
                max_dirs: 1,
                ..CopyLimits::DEFAULT
            },
            validate_package_manifest,
            extract_manifest_id_for_conflict,
            parse_enabled_state_json,
        )
        .is_err());

        assert!(!user.join("plugins/limited-pkg").exists());
        assert!(!user.join(STAGING_DIR_NAME).exists());
    }

    #[test]
    fn import_rejects_duplicate_id_against_bundled_and_loaded_enabled_packages() {
        let tmp = TempRoot::new("bundled-loaded");
        let user = tmp.path().join("user");
        let app = tmp.path().join("app");
        std::fs::create_dir_all(&user).unwrap();
        let bundled = app.join("bundled-plugins");
        std::fs::create_dir_all(&bundled).unwrap();
        write_sample_pkg(&bundled, "bundled-one", "example.bundled-id", "内置示例");

        let src_bundled_dup = write_sample_pkg(
            tmp.path(),
            "incoming-bundled",
            "example.bundled-id",
            "重复内置",
        );
        assert!(import_plugin_package(&ImportRequest {
            source: &src_bundled_dup,
            user_dir: &user,
            app_dir: &app,
            loaded_packages: &[],
        })
        .unwrap_err()
        .contains("相同插件 ID"));

        let loaded = vec![Package {
            id: "example.loaded-on".into(),
            name: "已加载".into(),
            version: "1.0.0".into(),
            description: String::new(),
            default_on: false,
            enabled: true,
            problem: None,
            root: Some(user.join("plugins/already-there")),
        }];
        let src_loaded_dup = write_sample_pkg(
            tmp.path(),
            "incoming-loaded",
            "example.loaded-on",
            "重复加载",
        );
        assert!(import_plugin_package(&ImportRequest {
            source: &src_loaded_dup,
            user_dir: &user,
            app_dir: &app,
            loaded_packages: &loaded,
        })
        .unwrap_err()
        .contains("相同插件 ID"));

        assert!(!user.join("plugins/incoming-bundled").exists());
        assert!(!user.join("plugins/incoming-loaded").exists());
        assert!(!user.join(STAGING_DIR_NAME).exists());
    }

    #[cfg(windows)]
    #[test]
    fn import_rejects_windows_directory_junctions() {
        let tmp = TempRoot::new("junction");
        let user = tmp.path().join("user");
        let app = tmp.path().join("app");
        std::fs::create_dir_all(&user).unwrap();
        let parent_dir = tmp.path().join("real-parent");
        std::fs::create_dir_all(&parent_dir).unwrap();
        let real_pkg = write_sample_pkg(&parent_dir, "real-pkg", "example.junction", "联接测试");
        let junction_root = tmp.path().join("linked-pkg");

        let mk_junction = |link: &Path, target: &Path| {
            let status = std::process::Command::new("cmd")
                .args([
                    "/C",
                    "mklink",
                    "/J",
                    link.to_str().unwrap(),
                    target.to_str().unwrap(),
                ])
                .status()
                .expect("invoke mklink /J");
            assert!(
                status.success(),
                "mklink /J should create a junction without admin"
            );
        };

        // 1. Source root is a junction.
        mk_junction(&junction_root, &real_pkg);
        let err = import_plugin_package(&ImportRequest {
            source: &junction_root,
            user_dir: &user,
            app_dir: &app,
            loaded_packages: &[],
        })
        .unwrap_err();
        assert!(
            err.contains("重解析") || err.contains("联接") || err.contains("符号链接"),
            "unexpected error: {err}"
        );
        let _ = std::fs::remove_dir(&junction_root);

        // 2. Source ancestor is a junction.
        let linked_parent = tmp.path().join("linked-parent");
        mk_junction(&linked_parent, &parent_dir);
        assert!(import_plugin_package(&ImportRequest {
            source: &linked_parent.join("real-pkg"),
            user_dir: &user,
            app_dir: &app,
            loaded_packages: &[],
        })
        .is_err());
        let _ = std::fs::remove_dir(&linked_parent);

        // 3. Target plugins directory is a junction.
        let redirected = tmp.path().join("redirected-plugins");
        std::fs::create_dir_all(&redirected).unwrap();
        let plugins_junction = user.join("plugins");
        mk_junction(&plugins_junction, &redirected);
        assert!(import_plugin_package(&ImportRequest {
            source: &real_pkg,
            user_dir: &user,
            app_dir: &app,
            loaded_packages: &[],
        })
        .is_err());
        let _ = std::fs::remove_dir(&plugins_junction);

        // 4. Nested directory junction inside source package.
        let target_dir = tmp.path().join("outside-dir");
        std::fs::create_dir_all(&target_dir).unwrap();
        std::fs::write(target_dir.join("secret.txt"), "nope").unwrap();
        let nested_link = real_pkg.join("linked-sub");
        mk_junction(&nested_link, &target_dir);

        assert!(import_plugin_package(&ImportRequest {
            source: &real_pkg,
            user_dir: &user,
            app_dir: &app,
            loaded_packages: &[],
        })
        .is_err());
        let _ = std::fs::remove_dir(&nested_link);
        assert!(!user.join("plugins/real-pkg").exists());
        assert!(!user.join(STAGING_DIR_NAME).exists());
    }

    #[cfg(unix)]
    #[test]
    fn import_rejects_unix_symlinks() {
        use std::os::unix::fs::symlink;

        let tmp = TempRoot::new("symlink");
        let user = tmp.path().join("user");
        let app = tmp.path().join("app");
        std::fs::create_dir_all(&user).unwrap();
        let parent_dir = tmp.path().join("real-parent");
        std::fs::create_dir_all(&parent_dir).unwrap();
        let real_pkg = write_sample_pkg(&parent_dir, "real-pkg", "example.symlink", "链接测试");

        // 1. Source root symlink
        let link_root = tmp.path().join("link-root");
        symlink(&real_pkg, &link_root).unwrap();
        assert!(import_plugin_package(&ImportRequest {
            source: &link_root,
            user_dir: &user,
            app_dir: &app,
            loaded_packages: &[],
        })
        .is_err());

        // 2. Source ancestor symlink
        let linked_parent = tmp.path().join("linked-parent");
        symlink(&parent_dir, &linked_parent).unwrap();
        assert!(import_plugin_package(&ImportRequest {
            source: &linked_parent.join("real-pkg"),
            user_dir: &user,
            app_dir: &app,
            loaded_packages: &[],
        })
        .is_err());

        // 3. Target plugins_root symlink
        let redirected = tmp.path().join("redirected-plugins");
        std::fs::create_dir_all(&redirected).unwrap();
        symlink(&redirected, user.join("plugins")).unwrap();
        assert!(import_plugin_package(&ImportRequest {
            source: &real_pkg,
            user_dir: &user,
            app_dir: &app,
            loaded_packages: &[],
        })
        .is_err());
        std::fs::remove_file(user.join("plugins")).unwrap();

        // 4. plugins-enabled.json symlink
        let fake_state = tmp.path().join("fake-state.json");
        std::fs::write(&fake_state, "{}").unwrap();
        symlink(&fake_state, user.join("plugins-enabled.json")).unwrap();
        assert!(import_plugin_package(&ImportRequest {
            source: &real_pkg,
            user_dir: &user,
            app_dir: &app,
            loaded_packages: &[],
        })
        .is_err());
        std::fs::remove_file(user.join("plugins-enabled.json")).unwrap();

        // 5. Nested file symlink
        let outside = tmp.path().join("outside.txt");
        std::fs::write(&outside, "secret").unwrap();
        symlink(&outside, real_pkg.join("escape.txt")).unwrap();
        assert!(import_plugin_package(&ImportRequest {
            source: &real_pkg,
            user_dir: &user,
            app_dir: &app,
            loaded_packages: &[],
        })
        .is_err());
        assert!(!user.join("plugins/real-pkg").exists());
        assert!(!user.join(STAGING_DIR_NAME).exists());
    }

    #[test]
    fn zone_identifier_path_and_bounded_reader_enforce_limit() {
        let p = zone_identifier_path(Path::new(r"C:\pkg\bin\run.ps1"));
        assert_eq!(p.to_str().unwrap(), r"C:\pkg\bin\run.ps1:Zone.Identifier");

        let exact = vec![b'a'; MAX_ZONE_IDENTIFIER_BYTES as usize];
        let got = read_bounded_zone_bytes(
            std::io::Cursor::new(&exact),
            MAX_ZONE_IDENTIFIER_BYTES,
            "run.ps1",
        )
        .expect("exact 4 KiB Zone.Identifier should be allowed");
        assert_eq!(got, exact);

        let over = vec![b'a'; (MAX_ZONE_IDENTIFIER_BYTES + 1) as usize];
        assert!(read_bounded_zone_bytes(
            std::io::Cursor::new(&over),
            MAX_ZONE_IDENTIFIER_BYTES,
            "run.ps1"
        )
        .unwrap_err()
        .contains("上限"));
    }

    #[cfg(unix)]
    #[test]
    fn import_rejects_unix_hard_links_and_rolls_back() {
        let tmp = TempRoot::new("hardlink");
        let user = tmp.path().join("user");
        let app = tmp.path().join("app");
        std::fs::create_dir_all(&user).unwrap();
        let src = write_sample_pkg(tmp.path(), "hl-pkg", "example.hardlink", "硬链接测试");
        let original_manifest = std::fs::read_to_string(src.join("plugin.json")).unwrap();
        let original_script = std::fs::read_to_string(src.join("bin/run.ps1")).unwrap();

        let outside = tmp.path().join("outside-secret.txt");
        std::fs::write(&outside, "secret-data").unwrap();
        std::fs::hard_link(&outside, src.join("linked.txt")).unwrap();

        let err = import_plugin_package(&ImportRequest {
            source: &src,
            user_dir: &user,
            app_dir: &app,
            loaded_packages: &[],
        })
        .unwrap_err();
        assert!(err.contains("硬链接"), "unexpected error: {err}");
        assert!(!user.join("plugins/hl-pkg").exists());
        assert!(!user.join(STAGING_DIR_NAME).exists());
        assert_eq!(std::fs::read_to_string(&outside).unwrap(), "secret-data");
        assert_eq!(
            std::fs::read_to_string(src.join("plugin.json")).unwrap(),
            original_manifest
        );
        assert_eq!(
            std::fs::read_to_string(src.join("bin/run.ps1")).unwrap(),
            original_script
        );
    }

    #[cfg(windows)]
    #[test]
    fn import_rejects_windows_hard_links_and_preserves_zone_identifier() {
        use std::os::windows::fs::OpenOptionsExt;

        let tmp = TempRoot::new("win-hl-motw");
        let user = tmp.path().join("user");
        let app = tmp.path().join("app");
        std::fs::create_dir_all(&user).unwrap();

        // 1. Multi-link regular file (hard link) must be rejected with full rollback and intact source.
        let hl_src = write_sample_pkg(tmp.path(), "hl-pkg", "example.win-hl", "硬链接测试");
        let outside = tmp.path().join("outside-secret.txt");
        std::fs::write(&outside, "do-not-exfiltrate").unwrap();
        std::fs::hard_link(&outside, hl_src.join("linked.txt")).expect("create NTFS hard link");
        let err = import_plugin_package(&ImportRequest {
            source: &hl_src,
            user_dir: &user,
            app_dir: &app,
            loaded_packages: &[],
        })
        .unwrap_err();
        assert!(err.contains("硬链接"), "unexpected error: {err}");
        assert!(!user.join("plugins/hl-pkg").exists());
        assert!(!user.join(STAGING_DIR_NAME).exists());
        assert_eq!(
            std::fs::read_to_string(&outside).unwrap(),
            "do-not-exfiltrate"
        );

        // 2. Valid Zone.Identifier is preserved verbatim; arbitrary other ADS is NOT copied.
        let motw_src = write_sample_pkg(tmp.path(), "motw-pkg", "example.win-motw", "来源标记测试");
        let src_script = motw_src.join("bin/run.ps1");
        let motw_bytes =
            b"[ZoneTransfer]\r\nZoneId=3\r\nHostUrl=https://example.invalid/plugin.zip\r\n";
        std::fs::write(zone_identifier_path(&src_script), motw_bytes)
            .expect("write Zone.Identifier");
        let mut extra_ads = src_script.as_os_str().to_os_string();
        extra_ads.push(":ExtraStream");
        std::fs::write(PathBuf::from(&extra_ads), b"should-not-copy").expect("write extra ADS");

        let imported = import_plugin_package(&ImportRequest {
            source: &motw_src,
            user_dir: &user,
            app_dir: &app,
            loaded_packages: &[],
        })
        .expect("import with valid Zone.Identifier should succeed");
        let dst_script = imported.installed_dir.join("bin/run.ps1");
        assert_eq!(
            std::fs::read(zone_identifier_path(&dst_script)).expect("Zone.Identifier preserved"),
            motw_bytes
        );
        let mut dst_extra_ads = dst_script.as_os_str().to_os_string();
        dst_extra_ads.push(":ExtraStream");
        assert!(
            std::fs::read(PathBuf::from(&dst_extra_ads)).is_err(),
            "arbitrary non-Zone.Identifier ADS must not be copied"
        );
        assert_eq!(
            std::fs::read(zone_identifier_path(&src_script)).unwrap(),
            motw_bytes
        );

        // 3. Oversized Zone.Identifier (> 4 KiB) fails the entire import and rolls back cleanly.
        let over_src =
            write_sample_pkg(tmp.path(), "motw-over", "example.win-motw-over", "超限标记");
        let over_script = over_src.join("bin/run.ps1");
        let oversized = vec![b'z'; (MAX_ZONE_IDENTIFIER_BYTES + 1) as usize];
        std::fs::write(zone_identifier_path(&over_script), &oversized).unwrap();
        let over_err = import_plugin_package(&ImportRequest {
            source: &over_src,
            user_dir: &user,
            app_dir: &app,
            loaded_packages: &[],
        })
        .unwrap_err();
        assert!(
            over_err.contains("Zone.Identifier") && over_err.contains("上限"),
            "unexpected error: {over_err}"
        );
        assert!(!user.join("plugins/motw-over").exists());
        assert!(!user.join(STAGING_DIR_NAME).exists());
        assert_eq!(
            std::fs::read(zone_identifier_path(&over_script)).unwrap(),
            oversized
        );

        // 4. Existing but unreadable (exclusively locked) Zone.Identifier fails instead of silently dropping.
        let locked_src = write_sample_pkg(
            tmp.path(),
            "motw-locked",
            "example.win-motw-locked",
            "不可读标记",
        );
        let locked_script = locked_src.join("bin/run.ps1");
        let locked_zone_path = zone_identifier_path(&locked_script);
        std::fs::write(&locked_zone_path, motw_bytes).unwrap();
        let _exclusive_lock = std::fs::OpenOptions::new()
            .read(true)
            .write(true)
            .share_mode(0)
            .open(&locked_zone_path)
            .expect("hold exclusive lock on Zone.Identifier");
        let lock_err = import_plugin_package(&ImportRequest {
            source: &locked_src,
            user_dir: &user,
            app_dir: &app,
            loaded_packages: &[],
        })
        .unwrap_err();
        assert!(
            lock_err.contains("Zone.Identifier"),
            "unexpected error: {lock_err}"
        );
        assert!(!user.join("plugins/motw-locked").exists());
        assert!(!user.join(STAGING_DIR_NAME).exists());
        drop(_exclusive_lock);
        assert_eq!(std::fs::read(&locked_zone_path).unwrap(), motw_bytes);
    }

    #[test]
    fn import_cancelled_before_start_or_before_publish_rolls_back_cleanly() {
        let tmp = TempRoot::new("cancel-rollback");
        let user = tmp.path().join("user");
        let app = tmp.path().join("app");
        std::fs::create_dir_all(&user).unwrap();
        std::fs::create_dir_all(&app).unwrap();
        let src = write_sample_pkg(tmp.path(), "cancel-pkg", "example.cancel-pkg", "取消测试包");

        // 1. Pre-cancelled before entering import: zero filesystem mutation.
        let pre_cancel = AtomicBool::new(true);
        let err = import_plugin_package_cancellable(
            &ImportRequest {
                source: &src,
                user_dir: &user,
                app_dir: &app,
                loaded_packages: &[],
            },
            Some(&pre_cancel),
        )
        .unwrap_err();
        assert!(err.contains("已取消"), "unexpected error: {err}");
        assert!(!user.join("plugins/cancel-pkg").exists());
        assert!(!user.join(STAGING_DIR_NAME).exists());

        // 2. Cancelled after full staging copy and manifest validation, right before atomic publish:
        // StageGuard must roll back staging and never publish into plugins/.
        let late_cancel = AtomicBool::new(false);
        let err = import_plugin_package_with_cancel(
            &ImportRequest {
                source: &src,
                user_dir: &user,
                app_dir: &app,
                loaded_packages: &[],
            },
            CopyLimits::DEFAULT,
            Some(&late_cancel),
            |raw, root| {
                late_cancel.store(true, Ordering::Relaxed);
                validate_package_manifest(raw, root)
            },
            extract_manifest_id_for_conflict,
            parse_enabled_state_json,
        )
        .unwrap_err();
        assert!(err.contains("已取消"), "unexpected error: {err}");
        assert!(!user.join("plugins/cancel-pkg").exists());
        assert!(!user.join(STAGING_DIR_NAME).exists());
        assert!(!user.join("plugins-enabled.json").exists());
    }

    #[test]
    fn staged_import_is_invisible_to_registry_if_process_exits_before_publish() {
        let tmp = TempRoot::new("staging-invisible");
        let user = tmp.path().join("user");
        let app = tmp.path().join("app");
        std::fs::create_dir_all(&user).unwrap();
        std::fs::create_dir_all(&app).unwrap();
        let stage_dir = user.join(STAGING_DIR_NAME).join("stage-999-1");
        write_sample_pkg(
            stage_dir.parent().unwrap(),
            "stage-999-1",
            "example.staged-only",
            "未发布暂存包",
        );

        let reg = Registry::load(&crate::core::Settings::default(), &app, &user);
        assert!(reg.packages.iter().all(|p| p.id != "example.staged-only"));
        assert!(reg.errors.is_empty());
        assert!(!user.join("plugins").exists());
    }
}
