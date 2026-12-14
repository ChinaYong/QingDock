//! Opt-in Explorer contract probe for a disposable interactive Windows desktop.

use super::*;
use crate::{core::Settings, plugins::{Registry, COPY_FILE_STEMS}};
use std::{
    fs,
    io::{self, Write},
    path::Path,
    sync::atomic::AtomicBool,
    time::Duration,
};
use windows::Win32::UI::Shell::{IFolderView, IShellItemArray, SVGIO_SELECTION};
use windows_sys::Win32::System::DataExchange::GetClipboardSequenceNumber;

pub(super) fn hosted_empty_shell_probe() -> bool {
    cfg!(target_arch = "aarch64")
        && std::env::var("GITHUB_ACTIONS").as_deref() == Ok("true")
        && std::env::var("RUNNER_ENVIRONMENT").as_deref() == Ok("github-hosted")
        && std::env::var("QINGDOCK_HOSTED_EXPLORER_CAPTURE").as_deref() == Ok("1")
        && std::env::var("QINGDOCK_EXPLORER_PHASE").as_deref() == Ok("empty_panel")
        && std::env::var("QINGDOCK_EXPLORER_TAB").as_deref() == Ok("a")
}

pub(super) unsafe fn trace_shell_selection(view: &IFolderView2) -> Option<IShellItemArray> {
    let mut items = std::ptr::null_mut();
    let selection_hr = (view.vtable().GetSelection)(view.as_raw(), false.into(), &mut items);
    let folder: &IFolderView = view;
    let mut selected = -1;
    let count_hr = (folder.vtable().ItemCount)(folder.as_raw(), SVGIO_SELECTION.0 as u32, &mut selected);
    println!("shell_empty_native selection_hr={:08X} array_present={} item_count_hr={:08X} item_count_zero={}",
        selection_hr.0 as u32, !items.is_null(), count_hr.0 as u32, selected == 0);
    // Match the generated binding. This probe records evidence without accepting a null array.
    selection_hr.and_then(|| windows::core::Type::from_abi(items)).ok()
}

struct Fixture(PathBuf);

impl Drop for Fixture {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.0);
    }
}

// Check the folder of the exact Shell view before requesting any selection.
// Folder identity uses a single Shell item, never the view's selected items.
fn owned_view(root: HWND, focus: ViewFocus, expected: &Path) -> Option<HWND> {
    let (_, view, view_hwnd) = active_shell_view(root, focus)?;
    let path = unsafe {
        let folder: IShellItemArray = view.cast::<IFolderView2>().ok()?.GetFolder().ok()?;
        if folder.GetCount().ok()? != 1 {
            return None;
        }
        let text = folder.GetItemAt(0).ok()?.GetDisplayName(SIGDN_FILESYSPATH).ok()?;
        if text.is_null() {
            return None;
        }
        let path = file_path(PCWSTR(text.0).as_wide());
        CoTaskMemFree(Some(text.0.cast()));
        path?
    };
    (path == expected && view_focus(root) == Some(focus)).then_some(view_hwnd)
}

fn prepare(step: &str) {
    println!("\n{step}");
    print!("Press Enter here, then complete the step in Explorer within 8 seconds: ");
    io::stdout().flush().unwrap();
    let mut ready = String::new();
    assert_ne!(io::stdin().read_line(&mut ready).unwrap(), 0, "interactive console input required");
    std::thread::sleep(Duration::from_secs(8));
}

fn expect_items(
    selected: ExplorerFiles, folder: &Path, expected: &[(&str, &[ShellItemKind])],
    registry: &Registry,
) {
    let ExplorerFiles::Files { input, kinds } = selected else {
        panic!("expected file selection from the fixture view, got {selected:?}");
    };
    let paths = input.as_files().expect("Shell paths");
    assert_eq!(paths.len(), expected.len(), "incomplete or extra selection");
    assert_eq!(kinds.len(), paths.len());
    for (name, allowed) in expected {
        let index = paths.iter().position(|p| *p == folder.join(name))
            .unwrap_or_else(|| panic!("missing fixture item {name}"));
        assert!(allowed.contains(&kinds[index]), "unexpected kind {:?} for {name}", kinds[index]);
    }
    let hits = registry.query_pick(&input, &kinds);
    assert!(hits.iter().any(|hit| hit.id == "core/object/copy-paths"));
    // Every ordinary file in this fixture has an extension. ZIP is eligible
    // only if Explorer confirmed File, rather than reporting overlapping flags.
    assert_eq!(
        hits.iter().any(|hit| hit.id == COPY_FILE_STEMS),
        kinds.iter().all(|kind| *kind == ShellItemKind::File),
        "candidate disagrees with the captured Explorer kinds",
    );
}

#[test]
#[ignore = "requires explicit opt-in and a disposable interactive Windows 11 Explorer desktop"]
fn foreground_explorer_owned_fixture() {
    use ShellItemKind::{File, Folder, Unknown};

    assert_eq!(
        std::env::var("QINGDOCK_EXPLORER_ACCEPTANCE").as_deref(),
        Ok("1"),
        "run only on an approved disposable Windows desktop",
    );
    let root = std::env::temp_dir().join(format!("QingDock-Explorer-{}", std::process::id()));
    fs::create_dir(&root).expect("create a new fixture directory");
    let fixture = Fixture(root);
    let a = fixture.0.join("A");
    let b = fixture.0.join("B");
    fs::create_dir(&a).unwrap();
    fs::create_dir(&b).unwrap();
    fs::create_dir(a.join("album.png")).unwrap();
    fs::write(a.join("photo.PNG"), b"owned fixture").unwrap();
    fs::write(a.join("second.PNG"), b"owned fixture").unwrap();
    fs::write(b.join("other-tab.txt"), b"owned fixture").unwrap();
    let mut zip = [0; 22];
    zip[..4].copy_from_slice(b"PK\x05\x06");
    fs::write(a.join("archive.zip"), zip).unwrap();
    let registry = Registry::load(&Settings::default(), &fixture.0, &fixture.0);

    println!("Use one Explorer window with these two tabs.\nA: {}\nB: {}", a.display(), b.display());
    println!("Use only these test folders. Cancel the F2 edit with Esc after the last observation.");
    unsafe { CoInitializeEx(None, COINIT_APARTMENTTHREADED) }.ok().unwrap();
    let _apartment = Apartment;
    let mut window = None;
    let cases: &[(&str, &Path, Option<&[(&str, &[ShellItemKind])]>)] = &[
        ("B file: select other-tab.txt in B and keep it selected.", &b, Some(&[("other-tab.txt", &[File])])),
        ("A empty: switch to A. Click the file pane background so it has focus and no items are selected.", &a, Some(&[])),
        ("A file: select only photo.PNG; leave B's selection alone.", &a, Some(&[("photo.PNG", &[File])])),
        ("A files: Ctrl+click to select exactly photo.PNG and second.PNG.", &a,
            Some(&[("photo.PNG", &[File]), ("second.PNG", &[File])])),
        ("A folder: select only album.png without opening it.", &a, Some(&[("album.png", &[Folder])])),
        ("A ZIP: select only archive.zip without opening it.", &a, Some(&[("archive.zip", &[File, Unknown])])),
        ("A mixed: Ctrl+click to select exactly photo.PNG and album.png.", &a,
            Some(&[("photo.PNG", &[File]), ("album.png", &[Folder])])),
        ("B again: return to B with focus in the file pane and leave other-tab.txt selected.", &b,
            Some(&[("other-tab.txt", &[File])])),
        ("F2: select photo.PNG in A and press F2. Leave its default name selection open.", &a, None),
    ];
    for &(step, folder, expected) in cases {
        prepare(step);
        let foreground = unsafe { GetForegroundWindow() };
        assert!(is_file_explorer(foreground), "{step}: Explorer must be in front");
        assert_eq!(*window.get_or_insert(foreground), foreground, "{step}: use tabs in the same Explorer window");
        let focus = view_focus(foreground).unwrap_or_else(|| panic!("{step}: no stable Explorer focus"));
        let view = owned_view(foreground, focus, folder)
            .unwrap_or_else(|| panic!("{step}: could not confirm the expected active fixture tab"));
        let sequence = unsafe { GetClipboardSequenceNumber() };
        assert_ne!(sequence, 0, "{step}: clipboard sequence unavailable");
        let selected = capture(foreground, focus.hwnd as usize);
        match expected {
            Some([]) => assert_eq!(selected, ExplorerFiles::NoFiles, "{step}"),
            Some(items) => expect_items(selected, folder, items, &registry),
            None => match selected {
                ExplorerFiles::TextFocus(editor) => {
                    let cancel = AtomicBool::new(false);
                    let text = crate::native::selection_at_focus(foreground as usize, 0, editor, &cancel);
                    match text {
                        Ok(Some(text)) => {
                            assert!(text == "photo", "F2 text differs from the fixture stem");
                            println!("F2: exact fixture text confirmed");
                        }
                        _ => println!("F2: text route confirmed; UIA did not return the fixture text"),
                    }
                }
                ExplorerFiles::Unavailable => println!("F2: editor unavailable; no file input returned"),
                _ => panic!("F2 did not isolate the editor from the file selection"),
            },
        }
        assert_eq!(capture(foreground, 0), ExplorerFiles::Unavailable, "{step}: stale focus");
        assert_eq!(owned_view(foreground, focus, folder), Some(view), "{step}: source/focus changed");
        assert_eq!(unsafe { GetClipboardSequenceNumber() }, sequence, "{step}: clipboard sequence changed");
        println!("Checked: {step}");
    }
}

// The hosted driver creates and owns the two tabs. Rust independently checks
// the exact foreground HWND, active Shell view, folder, and native focus.
#[test]
#[ignore = "requires the owned same-frame Explorer fixture on hosted Windows ARM64"]
fn hosted_same_frame_capture() {
    use std::{os::windows::fs::MetadataExt, path::Prefix};
    use windows_sys::Win32::Storage::FileSystem::{GetDriveTypeW, FILE_ATTRIBUTE_REPARSE_POINT};

    assert!(
        cfg!(target_arch = "aarch64")
            && std::env::var("GITHUB_ACTIONS").as_deref() == Ok("true")
            && std::env::var("RUNNER_ENVIRONMENT").as_deref() == Ok("github-hosted")
            && std::env::var("RUNNER_ARCH").as_deref() == Ok("ARM64")
            && std::env::var("QINGDOCK_HOSTED_EXPLORER_CAPTURE").as_deref() == Ok("1"),
        "requires explicit opt-in on the GitHub-hosted Windows ARM64 fixture",
    );
    let arg = |key| std::env::var(key).unwrap_or_else(|_| panic!("missing fixture field {key}"));
    let phase = arg("QINGDOCK_EXPLORER_PHASE");
    assert!(matches!(phase.as_str(), "locate" | "outside_locate" | "outside" | "selected" | "empty" | "copy_path" | "empty_panel"), "fixture phase");
    let tab = arg("QINGDOCK_EXPLORER_TAB");
    assert!(matches!(tab.as_str(), "a" | "b"), "fixture tab");
    let marker = arg("QINGDOCK_EXPLORER_MARKER");
    assert!(marker.strip_prefix("qd-").is_some_and(|id| id.len() == 32
        && id.bytes().all(|b| b.is_ascii_digit() || (b'a'..=b'f').contains(&b))), "fixture marker");
    let root = arg("QINGDOCK_EXPLORER_HWND").parse::<usize>().ok()
        .filter(|&hwnd| hwnd != 0).expect("fixture frame") as HWND;
    let explorer_pid = arg("QINGDOCK_EXPLORER_PID").parse::<u32>().ok()
        .filter(|&pid| pid != 0).expect("fixture process");
    let owned_focus = || view_focus(root).filter(|focus| focus.process == explorer_pid);
    assert!(is_file_explorer(root) && owned_focus().is_some(), "fixture foreground");

    let temp = PathBuf::from(arg("RUNNER_TEMP"));
    let mut components = temp.components();
    let Some(Component::Prefix(prefix)) = components.next() else { panic!("fixture temp drive") };
    let Prefix::Disk(drive) = prefix.kind() else { panic!("fixture temp drive") };
    assert!(temp.is_absolute() && components.all(|part| matches!(part, Component::RootDir | Component::Normal(_))),
        "fixture temp path");
    let drive_root = [u16::from(drive), u16::from(b':'), u16::from(b'\\'), 0];
    const DRIVE_FIXED: u32 = 3;
    assert_eq!(unsafe { GetDriveTypeW(drive_root.as_ptr()) }, DRIVE_FIXED, "fixture temp drive");
    let fixture = temp.join(&marker);
    let folder = fixture.join(format!("{marker}-{tab}"));
    let file = folder.join("same-name.txt");
    for (path, directory) in [(&temp, true), (&fixture, true), (&folder, true), (&file, false)] {
        let meta = fs::symlink_metadata(path).expect("fixture metadata");
        assert!(meta.file_attributes() & FILE_ATTRIBUTE_REPARSE_POINT == 0
            && if directory { meta.is_dir() } else { meta.is_file() }, "fixture path type");
    }
    // canonicalize returns a verbatim path on Windows; the Shell reports a
    // normal filesystem path. Reject redirection and compare the exact spelling.
    let canonical = fs::canonicalize(&folder).expect("fixture canonical folder");
    assert!(canonical.to_str().and_then(|path| path.strip_prefix(r"\\?\")).is_some_and(|path| Some(path) == folder.to_str()),
        "fixture folder differs from its canonical local path");

    unsafe { CoInitializeEx(None, COINIT_APARTMENTTHREADED) }.ok().expect("fixture STA");
    let _apartment = Apartment;
    let focus = owned_focus().expect("fixture focus changed before capture");
    let outside_probe = matches!(phase.as_str(), "outside_locate" | "outside");
    let view = if outside_probe {
        // The driver separately checks active tab B and its exact selection.
        // The production Shell correlator is allowed to refuse outside focus.
        assert_eq!(tab, "b", "fixture pinned tab");
        arg("QINGDOCK_EXPLORER_VIEW_HWND").parse::<usize>().ok()
            .filter(|&hwnd| hwnd != 0).expect("fixture pinned view handle") as HWND
    } else {
        owned_view(root, focus, &folder).expect("exact active fixture view not verified")
    };
    let pinned_stable = || view_focus(root) == Some(focus) && visible_view(root, view, focus);
    assert!(!outside_probe || pinned_stable(), "fixture pinned view or focus changed");
    let in_view = owns_focus(view, focus);
    if phase == "locate" || phase == "outside_locate" {
        // Driver consumes this handle privately to scope UI Automation.
        println!("\nowned_view_hwnd={} focus_in_view={in_view}", view as usize);
        return;
    }
    println!("\ncapture_probe phase={phase} focus_in_view={in_view}");
    assert_eq!(in_view, phase != "outside", "fixture focus condition not established");
    assert!(!outside_probe || pinned_stable(), "fixture pinned view or focus changed");

    if matches!(phase.as_str(), "copy_path" | "empty_panel") {
        assert!(phase != "empty_panel" || tab == "a", "empty panel fixture tab");
        let expected_file = (phase == "copy_path").then_some(&file);
        crate::app::explorer_panel_acceptance::exercise_panel(root, focus.hwnd, expected_file);
        assert!(owned_view(root, focus, &folder) == Some(view), "panel fixture view changed");
        if expected_file.is_some() {
            println!("panel_copy exact_path=true clipboard_clean=true source_foreground=true");
        }
        return;
    }

    let captured = capture(root, focus.hwnd as usize);
    let (kind, exact) = match (&captured, phase.as_str()) {
        (ExplorerFiles::Files { input, kinds }, phase) => ("files", phase == "selected"
            && input.as_files().is_some_and(|paths| paths.len() == 1 && paths[0] == file)
            && kinds.as_slice() == [ShellItemKind::File]),
        (ExplorerFiles::NoFiles, phase) => ("empty", phase == "empty"),
        (ExplorerFiles::TextFocus(hwnd), phase) => ("text_route", phase == "outside" && *hwnd == focus.hwnd as usize),
        (ExplorerFiles::Unavailable, phase) => ("unavailable", phase == "outside"),
        (ExplorerFiles::NotExplorer, _) => ("not_explorer", false),
    };
    let stable = if outside_probe { pinned_stable() } else { owned_view(root, focus, &folder) == Some(view) };
    assert!(stable, "fixture active view or focus changed after capture");
    let stale_closed = matches!(capture(root, 0), ExplorerFiles::Unavailable);
    println!("capture_probe phase={phase} result={kind} exact={exact} stable={stable} stale_closed={stale_closed}");
    assert!(exact && stale_closed, "product capture differed from verified fixture expectation");
    if phase == "selected" && tab == "b" {
        // Only the driver consumes the verified positive view handle.
        println!("captured_view_hwnd={}", view as usize);
    }
}
