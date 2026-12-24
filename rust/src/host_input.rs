//! Typed, bounded input for launcher, selection and other host surfaces.
//!
//! These are **descriptors**, not capabilities. Validation does not open a
//! file, canonicalize a path, read pixels, contact an endpoint or run an action.
//! Only kind and text are considered by the pure matching policy. In particular,
//! a matching rule does not grant permission to transmit an input to a plugin or
//! provider. The host must separately own, bound and authorize any pixel payload.

use regex::{Regex, RegexBuilder};
use serde::{Deserialize, Serialize};
use std::{
    fmt,
    path::{Path, PathBuf},
};

/// Same byte ceiling as the legacy string matcher.
pub const MAX_TEXT_BYTES: usize = 64 * 1024;
pub const MAX_FILE_COUNT: usize = 32;
pub const MAX_FILE_PATH_BYTES: usize = 4096;
pub const MAX_FILE_LIST_BYTES: usize = 64 * 1024;
pub const MAX_IMAGE_DIMENSION: u32 = 16_384;
pub const MAX_IMAGE_PIXELS: u64 = 64 * 1024 * 1024;
const MAX_PREDICATE_BYTES: usize = 1024;

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub enum InputKind {
    None,
    Text,
    Image,
    FileList,
}

impl InputKind {
    fn bit(self) -> u8 {
        match self {
            Self::None => 1 << 0,
            Self::Text => 1 << 1,
            Self::Image => 1 << 2,
            Self::FileList => 1 << 3,
        }
    }
}

/// The filesystem type reported by the active Shell view.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
#[cfg_attr(not(windows), allow(dead_code))]
pub(crate) enum ShellItemKind {
    File,
    Folder,
    Unknown,
}

/// Only a zero-count Shell selection is empty. An item without a valid
/// filesystem path fails the whole batch before it can become an action input.
#[cfg(any(windows, test))]
pub(crate) fn shell_selection(
    count: usize,
    item: impl FnMut(usize) -> Option<(PathBuf, ShellItemKind)>,
) -> Result<Option<(HostInput, Vec<ShellItemKind>)>, InputError> {
    if count == 0 {
        return Ok(None);
    }
    if count > MAX_FILE_COUNT {
        return Err(InputError::TooManyFiles);
    }
    let (paths, kinds): (Vec<_>, Vec<_>) = (0..count)
        .map(item)
        .collect::<Option<Vec<_>>>()
        .ok_or(InputError::InvalidFilePath)?
        .into_iter()
        .unzip();
    Ok(Some((HostInput::files(paths)?, kinds)))
}

/// Lexically validate the whole captured batch. Only its final extensions are
/// removed. Incomplete type records, directories and ambiguous kinds fail closed.
pub(crate) fn file_stems<'a>(
    input: &'a HostInput,
    kinds: &[ShellItemKind],
) -> Option<impl Iterator<Item = &'a str>> {
    fn stem(path: &Path) -> Option<&str> {
        if path.extension()?.is_empty() {
            return None;
        }
        let name = path.file_stem()?.to_str()?;
        (!name.is_empty() && !name.contains(['\r', '\n'])).then_some(name)
    }

    let paths = input.as_files()?;
    if paths.is_empty()
        || paths.len() != kinds.len()
        || kinds.iter().any(|kind| *kind != ShellItemKind::File)
        || paths.iter().any(|path| stem(path).is_none())
    {
        return None;
    }
    Some(paths.iter().filter_map(|path| stem(path)))
}

/// Intentionally not serializable. A plugin or network protocol should define
/// its own explicitly chosen, minimal fields rather than send a host input.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub enum HostInput {
    #[default]
    None,
    Text(BoundedText),
    Image(ImageMetadata),
    FileList(BoundedFiles),
}

impl HostInput {
    /// Empty text is still Text. Use None if no input was supplied.
    pub fn text(text: impl Into<String>) -> Result<Self, InputError> {
        Ok(Self::Text(BoundedText::new(text.into())?))
    }

    pub fn image(metadata: ImageMetadata) -> Self {
        Self::Image(metadata)
    }

    pub fn files(paths: Vec<PathBuf>) -> Result<Self, InputError> {
        Ok(Self::FileList(BoundedFiles::new(paths)?))
    }

    pub fn kind(&self) -> InputKind {
        match self {
            Self::None => InputKind::None,
            Self::Text(_) => InputKind::Text,
            Self::Image(_) => InputKind::Image,
            Self::FileList(_) => InputKind::FileList,
        }
    }

    pub fn as_text(&self) -> Option<&str> {
        match self {
            Self::Text(text) => Some(text.as_str()),
            _ => None,
        }
    }

    pub fn as_image(&self) -> Option<&ImageMetadata> {
        match self {
            Self::Image(image) => Some(image),
            _ => None,
        }
    }

    pub fn as_files(&self) -> Option<&[PathBuf]> {
        match self {
            Self::FileList(files) => Some(files.paths()),
            _ => None,
        }
    }
}

#[derive(Clone, PartialEq, Eq)]
pub struct BoundedText(String);

impl BoundedText {
    pub fn new(text: String) -> Result<Self, InputError> {
        if text.len() > MAX_TEXT_BYTES {
            return Err(InputError::TextTooLong);
        }
        if text.as_bytes().contains(&0) {
            // A NUL would let the host or a plugin treat the matched text and
            // the dispatched text differently when it later crosses a C API.
            return Err(InputError::TextContainsNul);
        }
        Ok(Self(text))
    }

    pub fn as_str(&self) -> &str {
        &self.0
    }

    pub fn into_string(self) -> String {
        self.0
    }
}

impl fmt::Debug for BoundedText {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("BoundedText")
            .field("byte_len", &self.0.len())
            .finish()
    }
}

#[derive(Clone, PartialEq, Eq)]
pub struct BoundedFiles(Vec<PathBuf>);

impl BoundedFiles {
    /// Preserve the exact absolute paths and their order. Even a remote or
    /// nonexistent path can be represented; recording one never dereferences it.
    /// Validation has no relationship to permissions or file contents.
    pub fn new(paths: Vec<PathBuf>) -> Result<Self, InputError> {
        if paths.is_empty() {
            return Err(InputError::EmptyFileList);
        }
        if paths.len() > MAX_FILE_COUNT {
            return Err(InputError::TooManyFiles);
        }
        let mut sum = 0;
        for path in &paths {
            let encoded = path.as_os_str().as_encoded_bytes();
            if !path.is_absolute() || encoded.contains(&0) {
                return Err(InputError::InvalidFilePath);
            }
            if encoded.len() > MAX_FILE_PATH_BYTES {
                return Err(InputError::FilePathTooLong);
            }
            // Each piece and the number of pieces were checked above, so sum
            // is bounded even before the aggregate check.
            sum += encoded.len();
            if sum > MAX_FILE_LIST_BYTES {
                return Err(InputError::FileListTooLarge);
            }
        }
        Ok(Self(paths))
    }

    pub fn paths(&self) -> &[PathBuf] {
        &self.0
    }

    pub fn into_paths(self) -> Vec<PathBuf> {
        self.0
    }
}

impl fmt::Debug for BoundedFiles {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("BoundedFiles")
            .field("count", &self.0.len())
            .finish()
    }
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum ImageFormat {
    #[default]
    Unknown,
    Dib,
    Png,
    Jpeg,
    Bmp,
    Gif,
    WebP,
    Tiff,
}

/// Metadata only: no encoded bytes, pixels, path, clipboard handle or URL.
/// The producer is responsible for validating actual decoded data against this
/// descriptor and placing a separate byte limit on buffers and decoding.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct ImageMetadata {
    width: u32,
    height: u32,
    format: ImageFormat,
}

impl ImageMetadata {
    pub fn new(width: u32, height: u32, format: ImageFormat) -> Result<Self, InputError> {
        if width == 0 || height == 0 || width > MAX_IMAGE_DIMENSION || height > MAX_IMAGE_DIMENSION
        {
            return Err(InputError::InvalidImageDimensions);
        }
        if u64::from(width) * u64::from(height) > MAX_IMAGE_PIXELS {
            return Err(InputError::TooManyImagePixels);
        }
        Ok(Self {
            width,
            height,
            format,
        })
    }

    pub fn width(&self) -> u32 {
        self.width
    }

    pub fn height(&self) -> u32 {
        self.height
    }

    pub fn format(&self) -> ImageFormat {
        self.format
    }

    pub fn pixels(&self) -> u64 {
        u64::from(self.width) * u64::from(self.height)
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum InputError {
    TextTooLong,
    TextContainsNul,
    EmptyFileList,
    TooManyFiles,
    InvalidFilePath,
    FilePathTooLong,
    FileListTooLarge,
    InvalidImageDimensions,
    TooManyImagePixels,
    InvalidPredicate,
    InvalidRegex,
}

impl fmt::Display for InputError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(match self {
            Self::TextTooLong => "输入文本超出 64 KiB。",
            Self::TextContainsNul => "输入文本包含无效的空字符。",
            Self::EmptyFileList => "没有选择文件。",
            Self::TooManyFiles => "每次最多选择 32 个文件。",
            Self::InvalidFilePath => "文件项必须是无空字符的绝对路径。",
            Self::FilePathTooLong => "单个文件路径过长。",
            Self::FileListTooLarge => "文件路径列表超出 64 KiB。",
            Self::InvalidImageDimensions => "图片宽高不可为零，且各不超过 16,384 像素。",
            Self::TooManyImagePixels => "图片像素总数超出上限。",
            Self::InvalidPredicate => "文本匹配条件为空、过长或包含无效字符。",
            Self::InvalidRegex => "正则匹配条件无效或超出编译限制。",
        })
    }
}

impl std::error::Error for InputError {}

#[derive(Clone, Debug)]
pub struct TextPredicate(Predicate);

#[derive(Clone, Debug)]
enum Predicate {
    Any,
    NonEmpty,
    Exact(String),
    Prefix(String),
    Contains(String),
    Regex(Regex),
}

impl TextPredicate {
    pub fn any() -> Self {
        Self(Predicate::Any)
    }

    /// Test for at least one non-whitespace character; does not modify text.
    pub fn non_empty() -> Self {
        Self(Predicate::NonEmpty)
    }

    pub fn exact(text: impl Into<String>) -> Result<Self, InputError> {
        Self::literal(text.into(), Predicate::Exact)
    }

    pub fn prefix(text: impl Into<String>) -> Result<Self, InputError> {
        Self::literal(text.into(), Predicate::Prefix)
    }

    pub fn contains(text: impl Into<String>) -> Result<Self, InputError> {
        Self::literal(text.into(), Predicate::Contains)
    }

    /// Compile once at registration, not on every search/capture.
    pub fn regex(pattern: &str) -> Result<Self, InputError> {
        Self::validate(pattern)?;
        RegexBuilder::new(pattern)
            .size_limit(256 * 1024)
            .dfa_size_limit(128 * 1024)
            .build()
            .map(|r| Self(Predicate::Regex(r)))
            .map_err(|_| InputError::InvalidRegex)
    }

    fn literal(text: String, kind: fn(String) -> Predicate) -> Result<Self, InputError> {
        Self::validate(&text)?;
        Ok(Self(kind(text)))
    }

    fn validate(text: &str) -> Result<(), InputError> {
        if text.is_empty() || text.len() > MAX_PREDICATE_BYTES || text.as_bytes().contains(&0) {
            return Err(InputError::InvalidPredicate);
        }
        Ok(())
    }

    fn matches(&self, text: &str) -> bool {
        match &self.0 {
            Predicate::Any => true,
            Predicate::NonEmpty => !text.trim().is_empty(),
            Predicate::Exact(value) => text == value,
            Predicate::Prefix(value) => text.starts_with(value),
            Predicate::Contains(value) => text.contains(value),
            Predicate::Regex(value) => value.is_match(text),
        }
    }
}

/// An action predicate: an explicit kind allowlist and an optional restriction
/// on text. Non-text kinds can only match by explicit opt-in.
#[derive(Clone, Debug)]
pub struct MatchPolicy {
    kinds: u8,
    text: Option<TextPredicate>,
}

impl MatchPolicy {
    pub fn kinds(allowed: &[InputKind]) -> Self {
        let kinds = allowed.iter().fold(0, |bits, kind| bits | kind.bit());
        Self { kinds, text: None }
    }

    pub fn text(predicate: TextPredicate) -> Self {
        Self::kinds(&[InputKind::Text]).with_text_predicate(predicate)
    }

    /// Applies only to the Text branch. Does not add Text to the allowlist.
    pub fn with_text_predicate(mut self, predicate: TextPredicate) -> Self {
        self.text = Some(predicate);
        self
    }

    pub fn allows_kind(&self, kind: InputKind) -> bool {
        self.kinds & kind.bit() != 0
    }

    pub fn matches(&self, input: &HostInput) -> bool {
        self.allows_kind(input.kind())
            && input
                .as_text()
                .zip(self.text.as_ref())
                .is_none_or(|(text, predicate)| predicate.matches(text))
    }
}

impl Default for MatchPolicy {
    /// A legacy action does not acquire access to files or images implicitly.
    fn default() -> Self {
        Self::kinds(&[InputKind::None, InputKind::Text])
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn path(name: &str) -> PathBuf {
        std::env::temp_dir().join(name)
    }

    #[test]
    fn no_input_is_distinct_from_empty_text() {
        let absent = HostInput::default();
        let empty = HostInput::text("").unwrap();
        assert_eq!(absent.kind(), InputKind::None);
        assert_eq!(empty.kind(), InputKind::Text);
        assert_eq!(absent.as_text(), None);
        assert_eq!(empty.as_text(), Some(""));
        assert_ne!(absent, empty);
    }

    #[test]
    fn exact_byte_ceiling_with_unicode_and_no_silent_truncation() {
        let text = "🙂".repeat(MAX_TEXT_BYTES / "🙂".len());
        let input = HostInput::text(text.clone()).unwrap();
        assert_eq!(input.as_text(), Some(text.as_str()));
        assert_eq!(HostInput::text(text + "A"), Err(InputError::TextTooLong));
        assert_eq!(
            HostInput::text("foo\0bar"),
            Err(InputError::TextContainsNul)
        );
        assert_eq!(
            HostInput::text("行\n\t文").unwrap().as_text(),
            Some("行\n\t文")
        );
    }

    #[test]
    fn shell_selection_keeps_types_and_requires_the_entire_batch() {
        let entries = [
            (path("目录.png"), ShellItemKind::Folder),
            (path("图.PNG"), ShellItemKind::File),
        ];
        let (input, kinds) = shell_selection(2, |i| Some(entries[i].clone()))
            .unwrap()
            .unwrap();
        assert_eq!(
            input.as_files().unwrap(),
            &[entries[0].0.clone(), entries[1].0.clone()]
        );
        assert_eq!(kinds, [ShellItemKind::Folder, ShellItemKind::File]);
        assert_eq!(
            shell_selection(0, |_| panic!("empty selection should not read items")),
            Ok(None)
        );
        assert!(shell_selection(1, |_| None).is_err());
        assert!(shell_selection(2, |i| (i == 0).then(|| entries[0].clone())).is_err());
        assert!(shell_selection(MAX_FILE_COUNT + 1, |_| panic!(
            "oversized selection should not read items"
        ))
        .is_err());
    }

    #[test]
    fn files_preserve_exact_order_without_needing_real_files() {
        let values = vec![path("private test α/第2项"), path("第1项"), path("第1项")];
        let input = HostInput::files(values.clone()).unwrap();
        assert_eq!(input.kind(), InputKind::FileList);
        assert_eq!(input.as_files(), Some(values.as_slice()));
        assert_eq!(input.as_text(), None);
        let HostInput::FileList(owned) = input else {
            panic!("expected files");
        };
        assert_eq!(owned.into_paths(), values);
    }

    #[test]
    fn files_enforce_count_aggregate_and_per_path_bounds() {
        assert_eq!(HostInput::files(vec![]), Err(InputError::EmptyFileList));
        assert_eq!(
            HostInput::files(vec![path("test"); MAX_FILE_COUNT + 1]),
            Err(InputError::TooManyFiles)
        );
        assert_eq!(
            HostInput::files(vec![PathBuf::from("relative.txt")]),
            Err(InputError::InvalidFilePath)
        );
        assert_eq!(
            HostInput::files(vec![path("nul\0test")]),
            Err(InputError::InvalidFilePath)
        );
        assert_eq!(
            HostInput::files(vec![path(&"x".repeat(MAX_FILE_PATH_BYTES + 1))]),
            Err(InputError::FilePathTooLong)
        );
        // Paths need not exist. The individual encoded size stays below 4096,
        // but 32 of them would exceed the aggregate 64 KiB cap.
        let large = path(&"x".repeat(2200));
        assert!(large.as_os_str().as_encoded_bytes().len() <= MAX_FILE_PATH_BYTES);
        assert_eq!(
            HostInput::files(vec![large; MAX_FILE_COUNT]),
            Err(InputError::FileListTooLarge)
        );
    }

    #[test]
    fn image_metadata_cannot_exceed_safe_descriptor_limits() {
        let metadata = ImageMetadata::new(3840, 2160, ImageFormat::Dib).unwrap();
        let payload = HostInput::image(metadata);
        assert_eq!(payload.kind(), InputKind::Image);
        assert_eq!(payload.as_image(), Some(&metadata));
        assert_eq!(
            (metadata.width(), metadata.height(), metadata.format()),
            (3840, 2160, ImageFormat::Dib)
        );
        assert_eq!(metadata.pixels(), 3840 * 2160);
        assert!(ImageMetadata::new(8192, 8192, ImageFormat::Png).is_ok());
        assert_eq!(
            ImageMetadata::new(8192, 8193, ImageFormat::Png),
            Err(InputError::TooManyImagePixels)
        );
        for (w, h) in [
            (0, 480),
            (1, 0),
            (u32::MAX, 12),
            (320, MAX_IMAGE_DIMENSION + 1),
        ] {
            assert_eq!(
                ImageMetadata::new(w, h, ImageFormat::Unknown),
                Err(InputError::InvalidImageDimensions)
            );
        }
    }

    #[test]
    fn debug_does_not_expose_text_or_paths() {
        assert!(!format!("{:?}", HostInput::text("private-text").unwrap()).contains("private-text"));
        assert!(!format!(
            "{:?}",
            HostInput::files(vec![path("private-file")]).unwrap()
        )
        .contains("private-file"));
    }

    #[test]
    fn input_kinds_are_stable_manifest_values() {
        for (kind, name) in [
            (InputKind::None, "None"),
            (InputKind::Text, "Text"),
            (InputKind::Image, "Image"),
            (InputKind::FileList, "FileList"),
        ] {
            let json = format!("\"{name}\"");
            assert_eq!(serde_json::to_string(&kind).unwrap(), json);
            assert_eq!(serde_json::from_str::<InputKind>(&json).unwrap(), kind);
        }
        assert!(serde_json::from_str::<InputKind>(r#""Any""#).is_err());
    }

    #[test]
    fn legacy_and_explicit_kind_policies_fail_closed() {
        let input = HostInput::text("sample").unwrap();
        let files = HostInput::files(vec![path("not fetched")]).unwrap();
        let image = HostInput::image(ImageMetadata::new(1, 1, ImageFormat::Unknown).unwrap());
        assert!(MatchPolicy::default().matches(&HostInput::None));
        assert!(MatchPolicy::default().matches(&input));
        assert!(!MatchPolicy::default().matches(&files));
        assert!(!MatchPolicy::default().matches(&image));

        let policy = MatchPolicy::kinds(&[InputKind::FileList, InputKind::Image, InputKind::Image]);
        assert!(policy.matches(&files) && policy.matches(&image));
        assert!(!policy.matches(&HostInput::None) && !policy.matches(&input));
        assert!(!MatchPolicy::kinds(&[]).matches(&HostInput::None));
    }

    #[test]
    fn text_policy_is_pure_and_does_not_consider_path_names() {
        let exact = MatchPolicy::text(TextPredicate::exact("你好; echo").unwrap());
        assert!(exact.matches(&HostInput::text("你好; echo").unwrap()));
        assert!(!exact.matches(&HostInput::text("你好; echo ").unwrap()));
        assert!(!exact.matches(&HostInput::files(vec![path("你好; echo")]).unwrap()));
        assert!(!exact.matches(&HostInput::None));
        assert!(MatchPolicy::text(TextPredicate::prefix("甲").unwrap())
            .matches(&HostInput::text("甲乙").unwrap()));
        assert!(MatchPolicy::text(TextPredicate::contains("音").unwrap())
            .matches(&HostInput::text("词：拼音。").unwrap()));
        assert!(
            MatchPolicy::text(TextPredicate::regex(r"^编号：\d{4}$").unwrap())
                .matches(&HostInput::text("编号：0123").unwrap())
        );
        assert!(!MatchPolicy::text(TextPredicate::non_empty())
            .matches(&HostInput::text(" \n\t　").unwrap()));
        assert!(MatchPolicy::text(TextPredicate::any()).matches(&HostInput::text("").unwrap()));
    }

    #[test]
    fn predicate_limitations_and_mixed_kind_opt_in_are_explicit() {
        assert!(matches!(
            TextPredicate::contains(""),
            Err(InputError::InvalidPredicate)
        ));
        assert!(matches!(
            TextPredicate::exact("x".repeat(MAX_PREDICATE_BYTES + 1)),
            Err(InputError::InvalidPredicate)
        ));
        assert!(matches!(
            TextPredicate::prefix("x\0"),
            Err(InputError::InvalidPredicate)
        ));
        assert!(matches!(
            TextPredicate::regex("("),
            Err(InputError::InvalidRegex)
        ));
        let files = HostInput::files(vec![path("some file")]).unwrap();
        let mixed = MatchPolicy::kinds(&[InputKind::Text, InputKind::FileList])
            .with_text_predicate(TextPredicate::non_empty());
        assert!(mixed.matches(&files));
        assert!(!mixed.matches(&HostInput::text("").unwrap()));
        assert!(mixed.matches(&HostInput::text("normal").unwrap()));
        let file_only =
            MatchPolicy::kinds(&[InputKind::FileList]).with_text_predicate(TextPredicate::any());
        assert!(!file_only.matches(&HostInput::text("normal").unwrap()));
    }
}
