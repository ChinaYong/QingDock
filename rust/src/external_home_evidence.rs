//! Read-only disk evidence for generic Home v1 actions and Pick text processes.
//! Called by the worker after a deliberate action, never by catalogue matching/painting.
//! A receipt binds the resolved path and metadata at observation time, not a
//! kernel lease on the image Windows will subsequently open by pathname.

use crate::{
    core::Res,
    host_input::HostInput,
    native::{self, ExecutableIdentity},
    plugins::{self, Match, Registry, Run, Surface},
};
use std::{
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
pub(super) struct Evidence {
    surface: Surface,
    root: PathBuf,
    root_key: (u32, u64),
    manifest: String,
    manifest_identity: ExecutableIdentity,
    program: PathBuf,
    program_identity: ExecutableIdentity,
}

impl Evidence {
    pub(super) fn program(&self) -> &Path { &self.program }
}

fn ordinary_handle(file: &File, directory: bool) -> Res<ExecutableIdentity> {
    let metadata = file.metadata().map_err(|_| CHANGED)?;
    let forbidden = FILE_ATTRIBUTE_OFFLINE | FILE_ATTRIBUTE_REPARSE_POINT
        | FILE_ATTRIBUTE_RECALL_ON_OPEN | FILE_ATTRIBUTE_RECALL_ON_DATA_ACCESS;
    let correct_kind = if directory { metadata.is_dir() } else { metadata.is_file() };
    if !correct_kind || metadata.file_attributes() & forbidden != 0 { return Err(CHANGED.into()); }
    let identity = native::plugin_path_identity(file)?;
    // Unsupported file systems may report no usable file index. Such
    // metadata can describe a file but cannot bind the confirmation to it.
    if identity.file_key().1 == 0 { return Err(CHANGED.into()); }
    Ok(identity)
}

fn open_directory(path: &Path) -> Res<File> {
    OpenOptions::new().access_mode(FILE_READ_ATTRIBUTES)
        .share_mode(FILE_SHARE_READ | FILE_SHARE_WRITE)
        .custom_flags(FILE_FLAG_BACKUP_SEMANTICS | FILE_FLAG_OPEN_REPARSE_POINT)
        .open(path).map_err(|_| CHANGED.into())
}

pub(super) fn read(hit: &Match, input: &HostInput, user: &Path) -> Res<Evidence> {
    read_on_surface(hit, input, user, Surface::Launcher)
}

/// The Pick owner supplies one already-frozen text snapshot. Local file/image
/// payloads and standalone-window actions keep their existing separate routes.
pub(super) fn read_pick_text(hit: &Match, input: &HostInput, user: &Path) -> Res<Evidence> {
    if !input.as_text().is_some_and(|text| !text.trim().is_empty()) {
        return Err(CHANGED.into());
    }
    read_on_surface(hit, input, user, Surface::Selection)
}

fn read_on_surface(hit: &Match, input: &HostInput, user: &Path, surface: Surface) -> Res<Evidence> {
    if hit.surface != surface || hit.input_kind != input.kind() || hit.id == plugins::URL_INSPECT {
        return Err(CHANGED.into());
    }
    let (root, relative, window) = match &hit.run {
        Run::External { root, path, .. } => (root, path, false),
        Run::ExternalWindow { root, path, .. } if surface == Surface::Launcher => (root, path, true),
        _ => return Err(CHANGED.into()),
    };
    let enabled_and_visible = || -> Res<bool> {
        Ok(Registry::enabled_on_disk(user, &hit.plugin, false)?
            && Registry::visibility_on_disk(user, &hit.plugin, surface)?)
    };
    if !enabled_and_visible()? { return Err(CHANGED.into()); }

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
    if !root_path_is_held()? { return Err(CHANGED.into()); }
    let mut file = OpenOptions::new().read(true).share_mode(FILE_SHARE_READ)
        .custom_flags(FILE_FLAG_OPEN_REPARSE_POINT)
        .open(canonical_root.join("plugin.json")).map_err(|_| CHANGED)?;
    let manifest_identity = ordinary_handle(&file, false)?;
    let manifest = plugins::read_bounded(&mut file)?;
    if ordinary_handle(&file, false)? != manifest_identity
        || !Registry::external_manifest_matches(hit, input, &[], &manifest)?
        || !root_path_is_held()?
    {
        return Err(CHANGED.into());
    }

    let resolve = || {
        if window { native::plugin_window_program(&canonical_root, relative) }
        else { native::plugin_program(&canonical_root, relative) }
    };
    let program = resolve()?;
    // Read metadata only. Real v1 targets need not fit the example's 8 MiB
    // fingerprint limit. No target contents or selected file data are read.
    let target = OpenOptions::new().access_mode(FILE_READ_ATTRIBUTES).share_mode(FILE_SHARE_READ)
        .custom_flags(FILE_FLAG_OPEN_REPARSE_POINT).open(&program).map_err(|_| CHANGED)?;
    let program_identity = ordinary_handle(&target, false)?;
    if !enabled_and_visible()? || resolve()?.as_os_str() != program.as_os_str()
        || root.canonicalize().map_err(|_| CHANGED)?.as_os_str() != canonical_root.as_os_str()
        || !root_path_is_held()?
    {
        return Err(CHANGED.into());
    }
    Ok(Evidence { surface, root: canonical_root, root_key, manifest, manifest_identity, program, program_identity })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::core::Settings;

    #[test]
    fn home_worker_evidence_replays_exact_v1_manifest_and_binds_target_without_sample_cap() {
        struct Profile(PathBuf);
        impl Drop for Profile {
            fn drop(&mut self) { let _ = std::fs::remove_dir_all(&self.0); }
        }
        let stamp = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).unwrap().as_nanos();
        let path = std::env::temp_dir().join(format!("qingdock-v1-evidence-{}-{stamp:x}", std::process::id()));
        std::fs::create_dir(&path).unwrap();
        let profile = Profile(path);
        let root = profile.0.join("plugins/allowed");
        std::fs::create_dir_all(&root).unwrap();
        let path = root.join("owned.exe");
        // It's never invoked or read. Deliberately exceeds the sample limit.
        let program = OpenOptions::new().write(true).create_new(true).open(&path).unwrap();
        program.set_len(8 * 1024 * 1024 + 1).unwrap();
        drop(program);
        let manifest = r#"{
            "ApiVersion":1,"Id":"fixture.evidence","Name":"Owned fixture","Version":"1",
            "Actions":[
              {"Id":"inspect","Title":"Inspect URL","Surfaces":["Launcher","Selection"],
               "Match":[{"Kind":"Url"},{"Kind":"AnyText","Surfaces":["Selection"]}],
               "Run":{"Kind":"Process","Path":"owned.exe","Args":["fixed"]}},
              {"Id":"window","Title":"Open window","Surfaces":["Selection"],
               "Match":[{"Kind":"AnyText"}],"Run":{"Kind":"Window","Path":"owned.exe"}}
            ]
        }"#;
        let manifest_path = root.join("plugin.json");
        std::fs::write(&manifest_path, manifest).unwrap();
        let enable_path = profile.0.join("plugins-enabled.json");
        std::fs::write(&enable_path, r#"{"fixture.evidence":true}"#).unwrap();
        let registry = Registry::load(&Settings::default(), &profile.0, &profile.0);
        let input = HostInput::text("https://fixture.invalid/exact?x=1").unwrap();
        let matched = registry.query_input(Surface::Launcher, &input, false).into_iter()
            .find(|hit| hit.id == "fixture.evidence/inspect").unwrap();

        let first = read(&matched, &input, &profile.0).unwrap();
        assert_eq!(first.program(), path.canonicalize().unwrap().as_path());
        assert!(read(&matched, &input, &profile.0).unwrap() == first);

        let selected = HostInput::text("  确认本次选中文字 🦊\r\n  ").unwrap();
        let pick_candidates = registry.query_pick(&selected, &[]);
        let pick = pick_candidates.iter().find(|hit| hit.id == "fixture.evidence/inspect").unwrap();
        let window = pick_candidates.iter().find(|hit| hit.id == "fixture.evidence/window").unwrap();
        assert_eq!(Some(pick.input.as_str()), selected.as_text());
        let pick_evidence = read_pick_text(pick, &selected, &profile.0).unwrap();
        assert_eq!(pick_evidence.program(), first.program());
        assert!(pick_evidence != first);
        assert!(read_pick_text(pick, &selected, &profile.0).unwrap() == pick_evidence);
        assert!(read_pick_text(pick, &input, &profile.0).is_err());
        assert!(read_pick_text(pick, &HostInput::None, &profile.0).is_err());
        assert!(read_pick_text(window, &selected, &profile.0).is_err());
        assert!(read(pick, &selected, &profile.0).is_err());
        assert!(read_pick_text(&matched, &input, &profile.0).is_err());
        let visibility = profile.0.join(plugins::VISIBILITY_FILE);
        std::fs::write(&visibility, r#"{"fixture.evidence":{"HideSelection":true}}"#).unwrap();
        assert!(read_pick_text(pick, &selected, &profile.0).is_err());
        assert!(read(&matched, &input, &profile.0).is_ok());
        std::fs::remove_file(visibility).unwrap();

        let other_input = HostInput::text("https://fixture.invalid/different").unwrap();
        assert!(read(&matched, &other_input, &profile.0).is_err());

        OpenOptions::new().write(true).open(&path).unwrap().set_len(9 * 1024 * 1024).unwrap();
        assert!(read(&matched, &input, &profile.0).unwrap() != first);
        std::fs::write(&manifest_path, manifest.replace("fixed", "changed")).unwrap();
        assert!(read(&matched, &input, &profile.0).is_err());
        std::fs::write(&manifest_path, manifest).unwrap();
        assert!(read(&matched, &input, &profile.0).is_ok());
        std::fs::write(&enable_path, r#"{"fixture.evidence":false}"#).unwrap();
        assert!(read(&matched, &input, &profile.0).is_err());
    }
}
