//! Explicit, local launcher shortcuts. No function in this module reads,
//! validates the existence of, or opens any filesystem path. The host decides
//! when to read settings or request a launch and should revalidate at that boundary.

use serde::de::{self, SeqAccess, Visitor};
use serde::{Deserialize, Deserializer, Serialize};
use std::{
    fmt,
    path::{Path, PathBuf},
};

pub const MAX_LOCAL_ENTRIES: usize = 128;
pub const MAX_LOCAL_LABEL_BYTES: usize = 240;
pub const MAX_LOCAL_PATH_BYTES: usize = 4096;
pub const MAX_LOCAL_TOTAL_PATH_BYTES: usize = 128 * 1024;
const MAX_LOCAL_JSON_BYTES: usize = 1024 * 1024;

#[derive(Clone, PartialEq, Eq, Serialize)]
#[serde(rename_all = "PascalCase")]
pub struct LocalLaunchEntry {
    label: String,
    path: PathBuf,
}

impl LocalLaunchEntry {
    pub fn new(
        label: impl Into<String>,
        path: impl Into<PathBuf>,
    ) -> Result<Self, LocalLaunchError> {
        let label = label.into();
        let label = label.trim();
        if label.is_empty()
            || label.len() > MAX_LOCAL_LABEL_BYTES
            || label.chars().any(char::is_control)
        {
            return Err(LocalLaunchError::InvalidLabel);
        }
        let path = normalized_path(&path.into())?;
        Ok(Self {
            label: label.to_owned(),
            path,
        })
    }

    /// The Settings editor may leave the display name blank. Persisted
    /// entries still always have a valid name; this isn't a JSON fallback.
    #[cfg(any(windows, test))]
    pub(crate) fn from_editor(
        label: &str,
        path: &Path,
        is_plain_file: impl FnOnce(&Path) -> bool,
    ) -> Result<Self, LocalLaunchError> {
        if !label.trim().is_empty() {
            return Self::new(label, path);
        }
        let path = normalized_path(path)?;
        let text = path.to_str().expect("validated Unicode path");
        let leaf = text
            .rsplit('\\')
            .next()
            .filter(|s| !s.is_empty())
            .unwrap_or(text);
        // Folders can end in .exe or .lnk as well. Strip only for a
        // confirmed local file, never from an unknown or inaccessible item.
        let name = executable_stem(leaf)
            .filter(|_| is_plain_file(&path))
            .unwrap_or(leaf);
        let mut end = name.len().min(MAX_LOCAL_LABEL_BYTES);
        while !name.is_char_boundary(end) {
            end -= 1;
        }
        Self::new(&name[..end], &path)
    }

    pub fn label(&self) -> &str {
        &self.label
    }

    pub fn path(&self) -> &Path {
        &self.path
    }

    /// Alternate name for the existing app-search index. No directory name,
    /// drive letter or full path is folded into the alias.
    pub fn search_alias(&self) -> Option<&str> {
        let leaf = self
            .path_text()
            .rsplit('\\')
            .next()
            .filter(|s| !s.is_empty())?;
        Some(executable_stem(leaf).unwrap_or(leaf))
    }

    fn path_text(&self) -> &str {
        // The constructor and custom deserializer only create Unicode paths.
        self.path.to_str().expect("validated Unicode path")
    }
}

fn executable_stem(leaf: &str) -> Option<&str> {
    let (stem, ext) = leaf.rsplit_once('.')?;
    (!stem.is_empty() && (ext.eq_ignore_ascii_case("exe") || ext.eq_ignore_ascii_case("lnk")))
        .then_some(stem)
}

impl fmt::Debug for LocalLaunchEntry {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("LocalLaunchEntry")
            .field("label_bytes", &self.label.len())
            .field("path_bytes", &self.path_text().len())
            .finish()
    }
}

impl<'de> Deserialize<'de> for LocalLaunchEntry {
    fn deserialize<D>(deserializer: D) -> Result<Self, D::Error>
    where
        D: Deserializer<'de>,
    {
        #[derive(Deserialize)]
        #[serde(rename_all = "PascalCase", deny_unknown_fields)]
        struct Wire {
            label: String,
            path: PathBuf,
        }
        let Wire { label, path } = Wire::deserialize(deserializer)?;
        Self::new(label, path).map_err(de::Error::custom)
    }
}

#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize)]
#[serde(transparent)]
pub struct LocalLaunchEntries(Vec<LocalLaunchEntry>);

impl LocalLaunchEntries {
    pub fn new(entries: Vec<LocalLaunchEntry>) -> Result<Self, LocalLaunchError> {
        if entries.len() > MAX_LOCAL_ENTRIES {
            return Err(LocalLaunchError::TooManyEntries);
        }
        let mut out = Self::default();
        for entry in entries {
            out.insert_new(entry)?;
        }
        Ok(out)
    }

    pub fn as_slice(&self) -> &[LocalLaunchEntry] {
        &self.0
    }

    pub fn is_empty(&self) -> bool {
        self.0.is_empty()
    }

    pub fn len(&self) -> usize {
        self.0.len()
    }

    #[cfg(windows)]
    pub(crate) fn with_added(
        &self,
        entries: impl IntoIterator<Item = LocalLaunchEntry>,
    ) -> Result<(Self, usize), LocalLaunchError> {
        let mut next = self.clone();
        let mut skipped = 0;
        for entry in entries {
            if next.position(entry.path_text()).is_some() {
                skipped += 1;
            } else {
                next.insert_new(entry)?;
            }
        }
        Ok((next, skipped))
    }

    /// Insert, or replace the label of the same normalized Windows path in
    /// place. Validation completes before the list is changed.
    pub fn upsert(&mut self, entry: LocalLaunchEntry) -> Result<usize, LocalLaunchError> {
        if let Some(index) = self.position(entry.path_text()) {
            self.check_total(entry.path_text(), Some(index))?;
            self.0[index] = entry;
            Ok(index)
        } else {
            self.insert_new(entry)?;
            Ok(self.0.len() - 1)
        }
    }

    pub fn remove(&mut self, path: &Path) -> Result<bool, LocalLaunchError> {
        let path = normalized_path(path)?;
        let key = path.to_str().expect("validated Unicode path");
        if let Some(index) = self.position(key) {
            self.0.remove(index);
            Ok(true)
        } else {
            Ok(false)
        }
    }

    /// Stage a new value for an atomic settings save. The original remains
    /// unchanged if validation or the host's subsequent persistence fails.
    pub fn with_upserted(&self, entry: LocalLaunchEntry) -> Result<Self, LocalLaunchError> {
        let mut next = self.clone();
        next.upsert(entry)?;
        Ok(next)
    }

    /// Stage deletion; persistent storage remains the caller's responsibility.
    pub fn without(&self, path: &Path) -> Result<Self, LocalLaunchError> {
        let mut next = self.clone();
        next.remove(path)?;
        Ok(next)
    }

    pub fn parse_json(raw: &str) -> Result<Self, LocalLaunchError> {
        if raw.len() > MAX_LOCAL_JSON_BYTES {
            return Err(LocalLaunchError::JsonTooLarge);
        }
        serde_json::from_str(raw).map_err(|_| LocalLaunchError::InvalidJson)
    }

    pub fn write_json(&self) -> Result<String, LocalLaunchError> {
        serde_json::to_string_pretty(self).map_err(|_| LocalLaunchError::InvalidJson)
    }

    fn insert_new(&mut self, entry: LocalLaunchEntry) -> Result<(), LocalLaunchError> {
        if self.0.len() >= MAX_LOCAL_ENTRIES {
            return Err(LocalLaunchError::TooManyEntries);
        }
        if self.position(entry.path_text()).is_some() {
            return Err(LocalLaunchError::DuplicatePath);
        }
        self.check_total(entry.path_text(), None)?;
        self.0.push(entry);
        Ok(())
    }

    fn check_total(&self, added: &str, replacing: Option<usize>) -> Result<(), LocalLaunchError> {
        let bytes = self
            .0
            .iter()
            .enumerate()
            .filter(|(i, _)| Some(*i) != replacing)
            .map(|(_, e)| e.path_text().len())
            .sum::<usize>();
        if bytes + added.len() > MAX_LOCAL_TOTAL_PATH_BYTES {
            return Err(LocalLaunchError::TotalPathsTooLarge);
        }
        Ok(())
    }

    fn position(&self, path: &str) -> Option<usize> {
        // Preserve path spelling but deduplicate a lexical Windows path
        // case-insensitively. This does not identify symlinks, short aliases,
        // mount points or case-sensitive directories on a volume.
        let key = path.to_lowercase();
        self.0
            .iter()
            .position(|e| e.path_text().to_lowercase() == key)
    }
}

impl<'de> Deserialize<'de> for LocalLaunchEntries {
    fn deserialize<D>(deserializer: D) -> Result<Self, D::Error>
    where
        D: Deserializer<'de>,
    {
        struct EntriesVisitor;
        impl<'de> Visitor<'de> for EntriesVisitor {
            type Value = LocalLaunchEntries;
            fn expecting(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
                f.write_str("a bounded array of local launcher shortcuts")
            }
            fn visit_seq<A>(self, mut seq: A) -> Result<Self::Value, A::Error>
            where
                A: SeqAccess<'de>,
            {
                if seq.size_hint().is_some_and(|len| len > MAX_LOCAL_ENTRIES) {
                    return Err(de::Error::custom(LocalLaunchError::TooManyEntries));
                }
                let mut value = LocalLaunchEntries::default();
                while let Some(entry) = seq.next_element()? {
                    value.insert_new(entry).map_err(de::Error::custom)?;
                }
                Ok(value)
            }
        }
        deserializer.deserialize_seq(EntriesVisitor)
    }
}

/// Parse a Windows drive-absolute path lexically even in non-Windows tests.
/// No path equivalence is assumed across '.'/'..', reparse points or devices.
/// Drive letters alone do not prove whether the volume is truly local: the
/// Windows launch boundary should reject mapped network volumes if necessary.
fn normalized_path(path: &Path) -> Result<PathBuf, LocalLaunchError> {
    let raw = path.to_str().ok_or(LocalLaunchError::InvalidPath)?;
    if raw.len() > MAX_LOCAL_PATH_BYTES {
        return Err(LocalLaunchError::PathTooLong);
    }
    let bytes = raw.as_bytes();
    if bytes.len() < 3
        || !bytes[0].is_ascii_alphabetic()
        || bytes[1] != b':'
        || !matches!(bytes[2], b'\\' | b'/')
    {
        return Err(LocalLaunchError::InvalidPath);
    }
    let mut out = String::with_capacity(raw.len());
    out.push(bytes[0].to_ascii_uppercase() as char);
    out.push_str(":\\");
    for component in raw[3..].split(['\\', '/']).filter(|c| !c.is_empty()) {
        if component.ends_with(['.', ' '])
            || reserved_component(component)
            || component
                .chars()
                .any(|c| c.is_control() || matches!(c, '<' | '>' | ':' | '"' | '|' | '?' | '*'))
        {
            return Err(LocalLaunchError::InvalidPath);
        }
        if out.len() > 3 {
            out.push('\\');
        }
        out.push_str(component);
    }
    Ok(PathBuf::from(out))
}

fn reserved_component(component: &str) -> bool {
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

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum LocalLaunchError {
    InvalidLabel,
    InvalidPath,
    PathTooLong,
    TooManyEntries,
    DuplicatePath,
    TotalPathsTooLarge,
    JsonTooLarge,
    InvalidJson,
}

impl fmt::Display for LocalLaunchError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(match self {
            Self::InvalidLabel => "请输入有效名称（最多 240 UTF-8 字节）。",
            Self::InvalidPath => {
                "请输入正常的盘符绝对路径，不能使用网络路径、设备路径、上级路径或特殊字符。"
            }
            Self::PathTooLong => "自定义入口路径过长。",
            Self::TooManyEntries => "最多保存 128 个自定义入口。",
            Self::DuplicatePath => "自定义入口列表包含重复路径。",
            Self::TotalPathsTooLarge => "自定义入口路径总长度超出限制。",
            Self::JsonTooLarge => "自定义入口配置过大。",
            Self::InvalidJson => "自定义入口配置无效。",
        })
    }
}

impl std::error::Error for LocalLaunchError {}

#[cfg(test)]
mod tests {
    use super::*;

    fn entry(label: &str, target: &str) -> LocalLaunchEntry {
        LocalLaunchEntry::new(label, target).unwrap()
    }

    #[test]
    fn editor_derives_labels_for_local_files_without_overriding_folders_or_custom_names() {
        for (raw, file, expected) in [
            (r"d:/工具/编辑器.EXE", true, "编辑器"),
            (r"D:\Tools\Useful App.lnk", true, "Useful App"),
            (r"e:\Tools\Project.exe\", false, "Project.exe"),
            (r"C:\资料\手册.pdf", true, "手册.pdf"),
            (r"f:/", false, r"F:\"),
        ] {
            let candidate = LocalLaunchEntry::from_editor(" ", Path::new(raw), |_| file).unwrap();
            assert_eq!(candidate.label(), expected);
        }
        let candidate = LocalLaunchEntry::from_editor(
            " 自定义名称 ",
            Path::new(r"D:\Tools\test.exe"),
            |_| panic!("an explicit name needs no filesystem check"),
        )
        .unwrap();
        assert_eq!(candidate.label(), "自定义名称");
        let long_path = format!(r"D:\Tools\{}", "文".repeat(81));
        let candidate =
            LocalLaunchEntry::from_editor("", Path::new(&long_path), |_| false).unwrap();
        assert_eq!(candidate.label(), "文".repeat(80));
        assert_eq!(candidate.path(), Path::new(&long_path));
        assert_eq!(
            LocalLaunchEntry::from_editor(
                "",
                Path::new(r"\\test.invalid\share\test.exe"),
                |_| panic!("an invalid path must not be probed")
            ),
            Err(LocalLaunchError::InvalidPath)
        );
        assert!(
            LocalLaunchEntries::parse_json(r#"[{"Label":"","Path":"D:\\Tools\\test.exe"}]"#)
                .is_err()
        );
    }

    #[test]
    fn accepts_unicode_program_shortcut_document_folder_and_drive_root_without_reading() {
        for (path, expect) in [
            (
                r"c:/不存在/Visual Studio Code.exe",
                r"C:\不存在\Visual Studio Code.exe",
            ),
            (r"D:\新建\\项目 快捷方式.LNK", r"D:\新建\项目 快捷方式.LNK"),
            (r"E:\发票.pdf", r"E:\发票.pdf"),
            (r"f:/资料/", r"F:\资料"),
            (r"G:\", r"G:\"),
        ] {
            let value = entry(" 用户命名 ", path);
            assert_eq!(value.label(), "用户命名");
            assert_eq!(value.path(), Path::new(expect));
        }
    }

    #[test]
    fn rejects_relative_unc_devices_traversal_and_windows_unsafe_aliases() {
        for path in [
            "app.exe",
            "",
            r"C:x.exe",
            r"\x.exe",
            "/x.exe",
            r"\\host\share\app.exe",
            r"//host/share/app.exe",
            r"\\?\C:\app.exe",
            r"\\.\C:\app.exe",
            r"\??\C:\app.exe",
            r"C:\..\app.exe",
            r"C:\.\app.exe",
            r"C:\app.exe:secret",
            r"C:\dir.\app.exe",
            r"C:\dir \app.exe",
            r"C:\a?pp.exe",
            r"C:\CON.txt",
            r"C:\NUL .txt",
            r"C:\Aux",
            r"C:\LPT²",
            r"C:\COM9.exe",
            r"C:\CONIN$.exe",
            "C:\\bad\0name",
        ] {
            assert_eq!(
                LocalLaunchEntry::new("Label", path),
                Err(LocalLaunchError::InvalidPath),
                "{path:?}"
            );
        }
        assert_eq!(
            LocalLaunchEntry::new("", r"C:\test"),
            Err(LocalLaunchError::InvalidLabel)
        );
        assert_eq!(
            LocalLaunchEntry::new("bad\nname", r"C:\test"),
            Err(LocalLaunchError::InvalidLabel)
        );
        assert_eq!(
            LocalLaunchEntry::new("x".repeat(MAX_LOCAL_LABEL_BYTES + 1), r"C:\test"),
            Err(LocalLaunchError::InvalidLabel)
        );
        assert_eq!(
            LocalLaunchEntry::new("Large", format!(r"C:\{}", "x".repeat(MAX_LOCAL_PATH_BYTES))),
            Err(LocalLaunchError::PathTooLong)
        );
    }

    #[test]
    fn lexically_equivalent_upsert_replaces_in_place_and_removal_is_staged() {
        let mut values = LocalLaunchEntries::default();
        assert_eq!(values.upsert(entry("First", r"C:\Foo\App.exe")).unwrap(), 0);
        assert_eq!(
            values.upsert(entry("Second", r"C:\other app.exe")).unwrap(),
            1
        );
        let changed = values
            .with_upserted(entry("Updated", r"c:/foo/APP.EXE/"))
            .unwrap();
        assert_eq!(values.as_slice()[0].label(), "First");
        assert_eq!(changed.as_slice()[0].label(), "Updated");
        assert_eq!(changed.as_slice()[1].label(), "Second");
        assert_eq!(changed.len(), 2);
        let without = changed.without(Path::new(r"c:\FOO\app.exe")).unwrap();
        assert_eq!(without.as_slice()[0].label(), "Second");
        assert_eq!(changed.len(), 2);
        assert!(values.remove(Path::new(r"c:/foo/app.exe")).unwrap());
        assert!(!values.remove(Path::new(r"c:/foo/app.exe")).unwrap());
        assert!(!values.is_empty());
    }

    #[test]
    fn accepts_stable_wire_schema_and_rejects_invalid_or_ambiguous_items() {
        let raw = r#"[{"Label":"编辑器","Path":"d:/Tools/Visual Studio Code.LnK"}]"#;
        let entries = LocalLaunchEntries::parse_json(raw).unwrap();
        let value = &entries.as_slice()[0];
        assert_eq!(value.label(), "编辑器");
        assert_eq!(value.path(), Path::new(r"D:\Tools\Visual Studio Code.LnK"));
        assert_eq!(value.search_alias(), Some("Visual Studio Code"));
        assert_eq!(entry("Folder", r"C:\测试").search_alias(), Some("测试"));
        assert_eq!(entry("Drive", r"C:\").search_alias(), None);
        assert_eq!(
            LocalLaunchEntries::parse_json(&entries.write_json().unwrap()).unwrap(),
            entries
        );
        assert!(serde_json::from_str::<LocalLaunchEntries>(
            r#"[{"Label":"one","Path":"c:/App.exe"},{"Label":"two","Path":"C:\\APP.exe"}]"#
        )
        .is_err());
        assert!(
            serde_json::from_str::<LocalLaunchEntries>(r#"[{"Label":"one","Path":"x.exe"}]"#)
                .is_err()
        );
        assert!(serde_json::from_str::<LocalLaunchEntry>(
            r#"{"Label":"one","Path":"c:/x","Elevated":true}"#
        )
        .is_err());
        assert!(serde_json::from_str::<LocalLaunchEntries>("null").is_err());
    }

    #[test]
    fn size_failure_does_not_change_existing_values() {
        let rows = (0..MAX_LOCAL_ENTRIES)
            .map(|i| entry("App", &format!("c:/Apps/App{i}.exe")))
            .collect();
        let mut full = LocalLaunchEntries::new(rows).unwrap();
        let before = full.clone();
        assert_eq!(
            full.upsert(entry("More", "c:/Apps/more.exe")),
            Err(LocalLaunchError::TooManyEntries)
        );
        assert_eq!(full, before);
        assert!(full.upsert(entry("Renamed", "c:/APPS/app0.exe")).is_ok());
        let too_many = (0..=MAX_LOCAL_ENTRIES)
            .map(|i| {
                serde_json::json!({
                    "Label": "App", "Path": format!("C:/Apps/App{i}.exe"),
                })
            })
            .collect::<Vec<_>>();
        assert!(
            serde_json::from_value::<LocalLaunchEntries>(serde_json::Value::Array(too_many))
                .is_err()
        );
        assert_eq!(
            LocalLaunchEntries::parse_json(&" ".repeat(MAX_LOCAL_JSON_BYTES + 1)),
            Err(LocalLaunchError::JsonTooLarge)
        );
        let rows = (0..40)
            .map(|i| entry("Long", &format!("c:/{}-{i}", "x".repeat(3600))))
            .collect();
        assert_eq!(
            LocalLaunchEntries::new(rows),
            Err(LocalLaunchError::TotalPathsTooLarge)
        );
    }
}
