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
use windows::Win32::UI::Shell::IShellItemArray;
use windows_sys::Win32::System::DataExchange::GetClipboardSequenceNumber;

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
