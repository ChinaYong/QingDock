//! Read-only disk evidence for generic Home and Pick v1 actions.
//! Object evidence contains only immutable path descriptors or image metadata.
//! Called by the worker after a deliberate action, never by catalogue matching/painting.
//! A receipt binds the resolved path and metadata at observation time, not a
//! kernel lease on the image Windows will subsequently open by pathname.

use crate::{
    core::Res,
    host_input::{HostInput, ImageMetadata, ShellItemKind},
    native::{self, ExecutableIdentity},
    plugins::{self, Match, Registry, Run, Surface},
};
use std::{
    ffi::OsString,
    fs::{File, OpenOptions},
    os::windows::fs::{MetadataExt, OpenOptionsExt},
    path::{Path, PathBuf},
};
use windows_sys::Win32::Storage::FileSystem::{
    FILE_ATTRIBUTE_OFFLINE, FILE_ATTRIBUTE_RECALL_ON_DATA_ACCESS, FILE_ATTRIBUTE_RECALL_ON_OPEN,
    FILE_ATTRIBUTE_REPARSE_POINT, FILE_FLAG_BACKUP_SEMANTICS, FILE_FLAG_OPEN_REPARSE_POINT,
    FILE_READ_ATTRIBUTES, FILE_SHARE_READ, FILE_SHARE_WRITE,
};

const CHANGED: &str = "插件动作、清单或程序已改变，请重新选择。";

#[derive(PartialEq, Eq)]
enum ObjectSnapshot {
    // Use exact OS spellings, not Path's component-normalized equality.
    Files {
        ordered: Vec<OsString>,
        kinds: Vec<ShellItemKind>,
    },
    Image(ImageMetadata),
}

impl ObjectSnapshot {
    fn files(paths: &[PathBuf], kinds: &[ShellItemKind]) -> Self {
        Self::Files {
            ordered: paths
                .iter()
                .map(|path| path.as_os_str().to_os_string())
                .collect(),
            kinds: kinds.to_vec(),
        }
    }
}

#[derive(PartialEq, Eq)]
pub(super) struct Evidence {
    surface: Surface,
    object: Option<ObjectSnapshot>,
    root: PathBuf,
    root_key: (u32, u64),
    manifest: String,
    manifest_identity: ExecutableIdentity,
    program: PathBuf,
    program_identity: ExecutableIdentity,
}

impl Evidence {
    pub(super) fn program(&self) -> &Path {
        &self.program
    }

    pub(super) fn manifest_revision(&self) -> plugins::ExternalManifestRevision {
        plugins::ExternalManifestRevision::new(&self.manifest)
    }

    pub(super) fn root_key(&self) -> (u32, u64) {
        self.root_key
    }
}

fn ordinary_handle(file: &File, directory: bool) -> Res<ExecutableIdentity> {
    let metadata = file.metadata().map_err(|_| CHANGED)?;
    let forbidden = FILE_ATTRIBUTE_OFFLINE
        | FILE_ATTRIBUTE_REPARSE_POINT
        | FILE_ATTRIBUTE_RECALL_ON_OPEN
        | FILE_ATTRIBUTE_RECALL_ON_DATA_ACCESS;
    let correct_kind = if directory {
        metadata.is_dir()
    } else {
        metadata.is_file()
    };
    if !correct_kind || metadata.file_attributes() & forbidden != 0 {
        return Err(CHANGED.into());
    }
    let identity = native::plugin_path_identity(file)?;
    // Unsupported file systems may report no usable file index. Such
    // metadata can describe a file but cannot bind the confirmation to it.
    if identity.file_key().1 == 0 {
        return Err(CHANGED.into());
    }
    Ok(identity)
}

fn open_directory(path: &Path) -> Res<File> {
    OpenOptions::new()
        .access_mode(FILE_READ_ATTRIBUTES)
        .share_mode(FILE_SHARE_READ | FILE_SHARE_WRITE)
        .custom_flags(FILE_FLAG_BACKUP_SEMANTICS | FILE_FLAG_OPEN_REPARSE_POINT)
        .open(path)
        .map_err(|_| CHANGED.into())
}

/// Recheck only the installed manifest for a successful-use receipt. The
/// author-facing preflight requires exact spelling; an installed path can
/// already have been authorized through a DOS alias. Trust neither spelling:
/// hold and verify the same directory identity already bound at launch.
pub(super) fn receipt_manifest_matches(
    root: &Path,
    expected_root: (u32, u64),
    expected_manifest: plugins::ExternalManifestRevision,
) -> Res<bool> {
    let held = open_directory(root)?;
    if ordinary_handle(&held, true)?.file_key() != expected_root {
        return Ok(false);
    }
    let canonical = root.canonicalize().map_err(|_| CHANGED)?;
    let root_is_held = |path: &Path| -> Res<bool> {
        let observed = open_directory(path)?;
        Ok(ordinary_handle(&observed, true)?.file_key() == expected_root)
    };
    if !root_is_held(&canonical)? {
        return Ok(false);
    }
    // Feed the verified spelling to the existing protected reader. It still
    // rejects UNC, reparse and offline files, multi-link files and nonlocal drives.
    let dos = canonical
        .to_str()
        .and_then(|path| path.strip_prefix(r"\\?\"))
        .ok_or(CHANGED)?;
    let raw = crate::plugin_import::read_preflight_declaration_manifest(Path::new(dos))?;
    Ok(expected_manifest.matches(&raw) && root_is_held(&canonical)? && root_is_held(root)?)
}

pub(super) fn read(hit: &Match, input: &HostInput, user: &Path) -> Res<Evidence> {
    read_on_surface(hit, input, &[], user, Surface::Launcher)
}

/// Only the Home object's frozen descriptor enters this route. Paths are
/// never resolved or opened, and the image variant contains no raster.
pub(super) fn read_home_object(hit: &Match, input: &HostInput, user: &Path) -> Res<Evidence> {
    if hit.surface != Surface::Launcher
        || !hit.input.is_empty()
        || !matches!(&hit.run, Run::External { .. } | Run::ExternalWindow { .. })
    {
        return Err(CHANGED.into());
    }
    let object = match input {
        HostInput::FileList(files) => ObjectSnapshot::files(files.paths(), &[]),
        HostInput::Image(metadata) => ObjectSnapshot::Image(*metadata),
        _ => return Err(CHANGED.into()),
    };
    let mut evidence = read_on_surface(hit, input, &[], user, Surface::Launcher)?;
    evidence.object = Some(object);
    Ok(evidence)
}

/// The Pick owner supplies one already-frozen text snapshot. Window actions
/// use it only to revalidate matching, not as a program input.
pub(super) fn read_pick_text(hit: &Match, input: &HostInput, user: &Path) -> Res<Evidence> {
    if !input.as_text().is_some_and(|text| !text.trim().is_empty()) {
        return Err(CHANGED.into());
    }
    read_on_surface(hit, input, &[], user, Surface::Selection)
}

/// The native owner must already have confirmed the absence of selection
/// for this exact session; this only replays that frozen empty Match on disk.
pub(super) fn read_pick_empty(
    hit: &Match,
    input: &HostInput,
    kinds: &[ShellItemKind],
    user: &Path,
) -> Res<Evidence> {
    if !matches!(input, HostInput::None) || !kinds.is_empty() || !hit.input.is_empty() {
        return Err(CHANGED.into());
    }
    read_on_surface(hit, input, kinds, user, Surface::Selection)
}

/// Revalidate the exact complete selection against the package manifest.
/// This worker stores only the captured OS spellings and Shell kinds; it
/// never resolves or opens a selected item. Window does not project a payload.
pub(super) fn read_pick_files(
    hit: &Match,
    input: &HostInput,
    kinds: &[ShellItemKind],
    user: &Path,
) -> Res<Evidence> {
    let Some(paths) = input.as_files() else {
        return Err(CHANGED.into());
    };
    if paths.len() != kinds.len()
        || !hit.input.is_empty()
        || !matches!(&hit.run, Run::External { .. } | Run::ExternalWindow { .. })
    {
        return Err(CHANGED.into());
    }
    let mut evidence = read_on_surface(hit, input, kinds, user, Surface::Selection)?;
    evidence.object = Some(ObjectSnapshot::files(paths, kinds));
    Ok(evidence)
}

fn read_on_surface(
    hit: &Match,
    input: &HostInput,
    kinds: &[ShellItemKind],
    user: &Path,
    surface: Surface,
) -> Res<Evidence> {
    if hit.surface != surface || hit.input_kind != input.kind() || hit.id == plugins::URL_INSPECT {
        return Err(CHANGED.into());
    }
    let pick_window = surface == Surface::Selection
        && hit.input.is_empty()
        && match input {
            HostInput::None | HostInput::Text(_) => kinds.is_empty(),
            HostInput::FileList(files) => files.paths().len() == kinds.len(),
            _ => false,
        };
    let (root, relative, window) = match &hit.run {
        Run::External { root, path, .. } => (root, path, false),
        Run::ExternalWindow { root, path, .. } if surface == Surface::Launcher || pick_window => {
            (root, path, true)
        }
        _ => return Err(CHANGED.into()),
    };
    let enabled_and_visible = || -> Res<bool> {
        Ok(Registry::enabled_on_disk(user, &hit.plugin, false)?
            && Registry::action_visibility_on_disk(user, &hit.plugin, &hit.id, surface)?)
    };
    if !enabled_and_visible()? {
        return Err(CHANGED.into());
    }

    // Hold the original package directory for this snapshot without delete
    // sharing. Do not let a replacement symlink become the manifest source.
    let dir = open_directory(root)?;
    let root_key = ordinary_handle(&dir, true)?.file_key();
    let canonical_root = root.canonicalize().map_err(|_| CHANGED)?;
    // The unchanged metadata of a held handle is not enough: the pathname
    // used below could name a new directory after an ancestor is redirected.
    // Reopen that exact path and compare its key at each observation boundary.
    let root_path_is_held = || -> Res<bool> {
        let observed = open_directory(&canonical_root)?;
        Ok(ordinary_handle(&observed, true)?.file_key() == root_key)
    };
    if !root_path_is_held()? {
        return Err(CHANGED.into());
    }
    let mut file = OpenOptions::new()
        .read(true)
        .share_mode(FILE_SHARE_READ)
        .custom_flags(FILE_FLAG_OPEN_REPARSE_POINT)
        .open(canonical_root.join("plugin.json"))
        .map_err(|_| CHANGED)?;
    let manifest_identity = ordinary_handle(&file, false)?;
    let manifest = plugins::read_bounded(&mut file)?;
    if ordinary_handle(&file, false)? != manifest_identity
        || !Registry::external_manifest_matches_for_user(hit, input, kinds, &manifest, user)?
        || !root_path_is_held()?
    {
        return Err(CHANGED.into());
    }

    let resolve = || {
        if window {
            native::plugin_window_program(&canonical_root, relative)
        } else {
            native::plugin_program(&canonical_root, relative)
        }
    };
    let program = resolve()?;
    // Read metadata only. Real v1 targets need not fit the example's 8 MiB
    // fingerprint limit. No target contents or selected file data are read.
    let target = OpenOptions::new()
        .access_mode(FILE_READ_ATTRIBUTES)
        .share_mode(FILE_SHARE_READ)
        .custom_flags(FILE_FLAG_OPEN_REPARSE_POINT)
        .open(&program)
        .map_err(|_| CHANGED)?;
    let program_identity = ordinary_handle(&target, false)?;
    if !enabled_and_visible()?
        || resolve()?.as_os_str() != program.as_os_str()
        || root.canonicalize().map_err(|_| CHANGED)?.as_os_str() != canonical_root.as_os_str()
        || !root_path_is_held()?
    {
        return Err(CHANGED.into());
    }
    Ok(Evidence {
        surface,
        object: None,
        root: canonical_root,
        root_key,
        manifest,
        manifest_identity,
        program,
        program_identity,
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{core::Settings, host_input::ImageFormat};
    use std::os::windows::ffi::OsStringExt;

    #[test]
    fn installed_receipt_accepts_verified_alias_but_rejects_a_replaced_package() {
        struct Profile(PathBuf);
        impl Drop for Profile {
            fn drop(&mut self) {
                let _ = std::fs::remove_dir_all(&self.0);
            }
        }
        let stamp = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap()
            .as_nanos();
        let profile = Profile(
            std::env::temp_dir().join(format!("qd-v1-mru-{}-{stamp:x}", std::process::id())),
        );
        let root = profile.0.join("owned-package");
        std::fs::create_dir_all(&root).unwrap();
        let raw = r#"{"ApiVersion":1,"Id":"fixture.receipt","Name":"Owned manifest","Version":"1",
            "Actions":[{"Id":"files","Title":"Files","Surfaces":["Launcher"],
            "Match":[{"Kind":"Files"}],"Run":{"Kind":"Process","Path":"owned.exe"}}]}"#;
        std::fs::write(root.join("plugin.json"), raw).unwrap();
        let identity = ordinary_handle(&open_directory(&root).unwrap(), true)
            .unwrap()
            .file_key();
        let revision = plugins::ExternalManifestRevision::new(raw);
        assert_eq!(
            receipt_manifest_matches(&root, identity, revision),
            Ok(true)
        );

        // Hosted Windows often reports TEMP through an actual DOS alias.
        // On ordinary NTFS profiles without that alias, exercise case aliasing
        // of this fixture's own directory. Case-sensitive roots may have no alias.
        let canonical = root.canonicalize().unwrap();
        let canonical_dos = canonical
            .to_str()
            .and_then(|path| path.strip_prefix(r"\\?\"))
            .unwrap();
        let candidate = if root.as_os_str() != Path::new(canonical_dos).as_os_str() {
            root.clone()
        } else {
            root.with_file_name("OWNED-PACKAGE")
        };
        if let Ok(alias) = candidate.canonicalize() {
            assert_eq!(alias, canonical);
            assert_ne!(candidate.as_os_str(), Path::new(canonical_dos).as_os_str());
            assert!(crate::plugin_import::read_preflight_declaration_manifest(&candidate).is_err());
            assert_eq!(
                receipt_manifest_matches(&candidate, identity, revision),
                Ok(true)
            );
        }

        std::fs::write(root.join("plugin.json"), format!("{raw} ")).unwrap();
        assert_eq!(
            receipt_manifest_matches(&root, identity, revision),
            Ok(false)
        );
        // An exact byte-for-byte copy cannot authenticate a new directory.
        std::fs::rename(&root, profile.0.join("retired")).unwrap();
        std::fs::create_dir(&root).unwrap();
        std::fs::write(root.join("plugin.json"), raw).unwrap();
        assert_eq!(
            receipt_manifest_matches(&root, identity, revision),
            Ok(false)
        );
    }

    #[test]
    fn home_worker_evidence_replays_exact_v1_manifest_and_binds_target_without_sample_cap() {
        struct Profile(PathBuf);
        impl Drop for Profile {
            fn drop(&mut self) {
                let _ = std::fs::remove_dir_all(&self.0);
            }
        }
        let stamp = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap()
            .as_nanos();
        let path = std::env::temp_dir().join(format!(
            "qingdock-v1-evidence-{}-{stamp:x}",
            std::process::id()
        ));
        std::fs::create_dir(&path).unwrap();
        let profile = Profile(path);
        let root = profile.0.join("plugins/allowed");
        std::fs::create_dir_all(&root).unwrap();
        let path = root.join("owned.exe");
        // It's never invoked or read. Deliberately exceeds the sample limit.
        let program = OpenOptions::new()
            .write(true)
            .create_new(true)
            .open(&path)
            .unwrap();
        program.set_len(8 * 1024 * 1024 + 1).unwrap();
        drop(program);
        let manifest = r#"{
            "ApiVersion":1,"Id":"fixture.evidence","Name":"Owned fixture","Version":"1",
            "Actions":[
              {"Id":"inspect","Title":"Inspect URL","Surfaces":["Launcher","Selection"],
               "Match":[{"Kind":"Url"},{"Kind":"AnyText","Surfaces":["Selection"]}],
               "Run":{"Kind":"Process","Path":"owned.exe","Args":["fixed"]}},
              {"Id":"window","Title":"Open window","Surfaces":["Selection"],
               "Match":[{"Kind":"Regex","Value":"确认本次选中文字"},{"Kind":"Files"}],
               "Run":{"Kind":"Window","Path":"owned.exe","Args":["window-fixed"]}},
              {"Id":"object","Title":"Inspect object","Surfaces":["Launcher"],
               "Match":[{"Kind":"Files"},{"Kind":"Image"}],"Run":{"Kind":"Process","Path":"owned.exe"}},
              {"Id":"object-window","Title":"Open object window","Surfaces":["Launcher"],
               "Match":[{"Kind":"Files"},{"Kind":"Image"}],"Run":{"Kind":"Window","Path":"owned.exe"}}
            ]
        }"#;
        let manifest_path = root.join("plugin.json");
        std::fs::write(&manifest_path, manifest).unwrap();
        let enable_path = profile.0.join("plugins-enabled.json");
        std::fs::write(&enable_path, r#"{"fixture.evidence":true}"#).unwrap();
        let registry = Registry::load(&Settings::default(), &profile.0, &profile.0);
        let input = HostInput::text("https://fixture.invalid/exact?x=1").unwrap();
        let matched = registry
            .query_input(Surface::Launcher, &input, false)
            .into_iter()
            .find(|hit| hit.id == "fixture.evidence/inspect")
            .unwrap();

        let first = read(&matched, &input, &profile.0).unwrap();
        assert_eq!(first.program(), path.canonicalize().unwrap().as_path());
        assert!(read(&matched, &input, &profile.0).unwrap() == first);

        let selected = HostInput::text("  确认本次选中文字 🦊\r\n  ").unwrap();
        let pick_candidates = registry.query_pick(&selected, &[]);
        let pick = pick_candidates
            .iter()
            .find(|hit| hit.id == "fixture.evidence/inspect")
            .unwrap();
        let window = pick_candidates
            .iter()
            .find(|hit| hit.id == "fixture.evidence/window")
            .unwrap();
        assert_eq!(Some(pick.input.as_str()), selected.as_text());
        let pick_evidence = read_pick_text(pick, &selected, &profile.0).unwrap();
        assert_eq!(pick_evidence.program(), first.program());
        assert!(pick_evidence != first);
        assert!(read_pick_text(pick, &selected, &profile.0).unwrap() == pick_evidence);
        assert!(read_pick_text(pick, &input, &profile.0).is_err());
        assert!(read_pick_text(pick, &HostInput::None, &profile.0).is_err());
        assert!(window.input.is_empty());
        let window_evidence = read_pick_text(window, &selected, &profile.0).unwrap();
        assert_eq!(window_evidence.program(), first.program());
        assert!(read_pick_text(window, &selected, &profile.0).unwrap() == window_evidence);
        assert!(read_pick_text(window, &input, &profile.0).is_err());
        assert!(read_pick_text(window, &HostInput::None, &profile.0).is_err());
        let mut forged_payload = (*window).clone();
        forged_payload.input = "not a window input".into();
        assert!(read_pick_text(&forged_payload, &selected, &profile.0).is_err());
        assert!(read(pick, &selected, &profile.0).is_err());
        assert!(read(window, &selected, &profile.0).is_err());
        assert!(read_pick_text(&matched, &input, &profile.0).is_err());
        let visibility = profile.0.join(plugins::VISIBILITY_FILE);
        std::fs::write(
            &visibility,
            r#"{"fixture.evidence":{"HideSelection":true}}"#,
        )
        .unwrap();
        assert!(read_pick_text(pick, &selected, &profile.0).is_err());
        assert!(read_pick_text(window, &selected, &profile.0).is_err());
        assert!(read(&matched, &input, &profile.0).is_ok());
        std::fs::remove_file(visibility).unwrap();

        let absent = [
            profile.0.join("甲 不存在.txt"),
            profile.0.join("乙 不存在.txt"),
        ];
        let files = HostInput::files(absent.to_vec()).unwrap();
        let mixed = HostInput::files(vec![profile.0.join("甲.目录"), absent[0].clone()]).unwrap();
        let kinds = [ShellItemKind::Folder, ShellItemKind::File];
        let pick_files = registry.query_pick(&mixed, &kinds);
        let pick_file_window = pick_files
            .iter()
            .find(|hit| hit.id == "fixture.evidence/window")
            .unwrap();
        assert!(pick_file_window.input.is_empty());
        let mixed_evidence = read_pick_files(pick_file_window, &mixed, &kinds, &profile.0).unwrap();
        assert_eq!(mixed_evidence.program(), first.program());
        assert!(
            read_pick_files(pick_file_window, &mixed, &kinds, &profile.0).unwrap()
                == mixed_evidence
        );
        let paths = mixed.as_files().unwrap();
        let reversed = HostInput::files(vec![paths[1].clone(), paths[0].clone()]).unwrap();
        let reversed_kinds = [ShellItemKind::File, ShellItemKind::Folder];
        assert!(
            read_pick_files(pick_file_window, &reversed, &reversed_kinds, &profile.0).unwrap()
                != mixed_evidence
        );
        assert!(
            read_pick_files(pick_file_window, &mixed, &reversed_kinds, &profile.0).unwrap()
                != mixed_evidence
        );
        let unknown_kind = [ShellItemKind::Unknown, ShellItemKind::File];
        assert!(
            read_pick_files(pick_file_window, &mixed, &unknown_kind, &profile.0).unwrap()
                != mixed_evidence
        );
        assert!(read_pick_files(pick_file_window, &mixed, &kinds[..1], &profile.0).is_err());
        assert!(read_pick_text(pick_file_window, &mixed, &profile.0).is_err());
        assert!(read_home_object(pick_file_window, &mixed, &profile.0).is_err());
        // No selected target needs to exist, even with an OS spelling that
        // cannot be projected into Process's UTF-8 wire.
        let non_utf8 = profile
            .0
            .join(OsString::from_wide(&[0xd800, b'.' as u16, b'x' as u16]));
        assert!(non_utf8.to_str().is_none());
        let exact_os_paths = HostInput::files(vec![paths[0].clone(), non_utf8]).unwrap();
        assert!(
            read_pick_files(pick_file_window, &exact_os_paths, &kinds, &profile.0).unwrap()
                != mixed_evidence
        );
        let hits = registry.query_input(Surface::Launcher, &files, false);
        let file_hit = hits
            .iter()
            .find(|hit| hit.id == "fixture.evidence/object")
            .unwrap();
        let window_hit = hits
            .iter()
            .find(|hit| hit.id == "fixture.evidence/object-window")
            .unwrap();
        let file_evidence = read_home_object(file_hit, &files, &profile.0).unwrap();
        assert!(read_home_object(file_hit, &files, &profile.0).unwrap() == file_evidence);
        let reordered = HostInput::files(vec![absent[1].clone(), absent[0].clone()]).unwrap();
        assert!(registry
            .query_input(Surface::Launcher, &reordered, false)
            .contains(file_hit));
        assert!(read_home_object(file_hit, &reordered, &profile.0).unwrap() != file_evidence);
        assert!(absent.iter().all(|path| !path.exists()));
        assert!(
            window_hit.input.is_empty()
                && super::super::external_home::is_home_external(window_hit)
        );
        let window_files = read_home_object(window_hit, &files, &profile.0).unwrap();
        assert!(read_home_object(window_hit, &files, &profile.0).unwrap() == window_files);
        assert!(read_home_object(window_hit, &reordered, &profile.0).unwrap() != window_files);
        assert!(read_home_object(window_hit, &exact_os_paths, &profile.0).unwrap() != window_files);
        let mut forged = window_hit.clone();
        forged.input = "not an object Window input".into();
        assert!(read_home_object(&forged, &files, &profile.0).is_err());
        assert!(read_home_object(&matched, &input, &profile.0).is_err());
        assert!(read_home_object(pick, &selected, &profile.0).is_err());

        let image = HostInput::image(ImageMetadata::new(640, 480, ImageFormat::Png).unwrap());
        let replacement =
            HostInput::image(ImageMetadata::new(640, 480, ImageFormat::Jpeg).unwrap());
        let hits = registry.query_input(Surface::Launcher, &image, false);
        let image_hit = hits
            .iter()
            .find(|hit| hit.id == "fixture.evidence/object")
            .unwrap();
        let image_evidence = read_home_object(image_hit, &image, &profile.0).unwrap();
        let image_window = hits
            .iter()
            .find(|hit| hit.id == "fixture.evidence/object-window")
            .unwrap();
        assert!(
            image_window.input.is_empty()
                && super::super::external_home::is_home_external(image_window)
        );
        let window_image = read_home_object(image_window, &image, &profile.0).unwrap();
        assert!(window_image != window_files);
        assert!(read_home_object(image_window, &replacement, &profile.0).unwrap() != window_image);
        assert!(registry
            .query_input(Surface::Launcher, &replacement, false)
            .contains(image_hit));
        assert!(read_home_object(image_hit, &replacement, &profile.0).unwrap() != image_evidence);
        // Even a valid manifest edit invisible to the exact projected Match
        // invalidates the old evidence, not just changed args or matching rules.
        let version = manifest.replace(r#""Version":"1""#, r#""Version":"2""#);
        std::fs::write(&manifest_path, &version).unwrap();
        let changed = read_home_object(image_hit, &image, &profile.0).unwrap();
        assert_eq!(changed.manifest, version);
        assert!(changed != image_evidence);
        assert!(read_home_object(image_window, &image, &profile.0).unwrap() != window_image);
        std::fs::write(&manifest_path, manifest).unwrap();

        let other_input = HostInput::text("https://fixture.invalid/different").unwrap();
        assert!(read(&matched, &other_input, &profile.0).is_err());

        OpenOptions::new()
            .write(true)
            .open(&path)
            .unwrap()
            .set_len(9 * 1024 * 1024)
            .unwrap();
        assert!(read(&matched, &input, &profile.0).unwrap() != first);
        assert!(read_home_object(window_hit, &files, &profile.0).unwrap() != window_files);
        std::fs::write(&manifest_path, manifest.replace("fixed", "changed")).unwrap();
        assert!(read(&matched, &input, &profile.0).is_err());
        std::fs::write(&manifest_path, manifest).unwrap();
        assert!(read(&matched, &input, &profile.0).is_ok());
        std::fs::write(&enable_path, r#"{"fixture.evidence":false}"#).unwrap();
        assert!(read(&matched, &input, &profile.0).is_err());
    }
}
