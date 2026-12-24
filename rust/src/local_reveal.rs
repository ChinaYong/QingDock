//! A selected-object command, not a file launcher or an indexer.
use crate::{host_input::HostInput, local_launch::LocalLaunchEntry};
use std::path::{Path, PathBuf};

/// Only a single ordinary drive-absolute item. This check is purely lexical,
/// so rendering or ranking search rows never probes the disk.
pub fn candidate(input: &HostInput) -> Option<PathBuf> {
    let [one] = input.as_files()? else {
        return None;
    };
    checked_path(one)
}

fn checked_path(path: &Path) -> Option<PathBuf> {
    let checked = LocalLaunchEntry::new("资源管理器定位", path.to_path_buf()).ok()?;
    (checked.path().to_str()?.len() > 3).then(|| checked.path().to_path_buf())
}

#[cfg(windows)]
pub use platform::reveal;

#[cfg(windows)]
mod platform {
    use super::checked_path;
    use crate::{
        core::Res,
        native::{wide, wide_os},
    };
    use std::{
        fs,
        os::windows::fs::MetadataExt,
        path::{Path, PathBuf},
        ptr::{null, null_mut},
    };
    use windows_sys::Win32::{
        Storage::FileSystem::{
            GetDriveTypeW, FILE_ATTRIBUTE_OFFLINE, FILE_ATTRIBUTE_REPARSE_POINT,
        },
        System::Com::{CoInitializeEx, CoTaskMemFree, CoUninitialize, COINIT_APARTMENTTHREADED},
        UI::Shell::{Common::ITEMIDLIST, SHOpenFolderAndSelectItems, SHParseDisplayName},
    };

    struct Apartment;
    impl Apartment {
        fn enter() -> Res<Self> {
            let hr = unsafe { CoInitializeEx(null(), COINIT_APARTMENTTHREADED as u32) };
            if hr < 0 {
                return Err(format!("无法初始化资源管理器接口（0x{:08X}）。", hr as u32));
            }
            Ok(Self)
        }
    }
    impl Drop for Apartment {
        fn drop(&mut self) {
            unsafe {
                CoUninitialize();
            }
        }
    }

    struct ItemId(*mut ITEMIDLIST);
    impl Drop for ItemId {
        fn drop(&mut self) {
            unsafe {
                CoTaskMemFree(self.0.cast());
            }
        }
    }

    fn validate_local(path: &Path) -> Res<PathBuf> {
        let path = checked_path(path).ok_or("只能定位一个普通的本地磁盘文件或文件夹。")?;
        let text = path.to_str().ok_or("路径无法原样处理。")?;
        let drive = &text[..3]; // validated ASCII drive prefix
        let drive_type = unsafe { GetDriveTypeW(wide(drive).as_ptr()) };
        // Windows DRIVE_REMOVABLE and DRIVE_FIXED only. In particular a
        // drive-letter mapped network share still returns DRIVE_REMOTE.
        if !matches!(drive_type, 2 | 3) {
            return Err("不定位网络、虚拟或不可用的磁盘位置。".into());
        }
        let mut current = PathBuf::from(drive);
        for (index, leaf) in text[3..].split('\\').enumerate() {
            if index >= 96 {
                return Err("目录层数过多，未定位。".into());
            }
            current.push(leaf);
            let metadata =
                fs::symlink_metadata(&current).map_err(|_| "找不到此项目，或无法访问其位置。")?;
            let flags = metadata.file_attributes();
            if flags & (FILE_ATTRIBUTE_REPARSE_POINT | FILE_ATTRIBUTE_OFFLINE) != 0 {
                return Err("未跟随链接、挂载点或仅在线的项目。".into());
            }
        }
        Ok(path)
    }

    fn prepare(path: &Path) -> Res<ItemId> {
        let path = validate_local(path)?;
        let mut raw = null_mut();
        let hr = unsafe {
            SHParseDisplayName(
                wide_os(path.as_os_str())?.as_ptr(),
                null_mut(),
                &mut raw,
                0,
                null_mut(),
            )
        };
        if hr < 0 || raw.is_null() {
            if !raw.is_null() {
                unsafe {
                    CoTaskMemFree(raw.cast());
                }
            }
            return Err(format!(
                "资源管理器不能识别这个项目（0x{:08X}）。",
                hr as u32
            ));
        }
        Ok(ItemId(raw))
    }

    /// Ask Explorer to select the item, not open/run its default verb.
    /// Run on an STA worker; filesystem and Shell extensions can be slow.
    pub fn reveal(path: &Path) -> Res<()> {
        let _apartment = Apartment::enter()?;
        let item = prepare(path)?;
        // A zero child count means pidl is the item, not the parent folder.
        let hr = unsafe { SHOpenFolderAndSelectItems(item.0, 0, null(), 0) };
        if hr < 0 {
            return Err(format!("资源管理器未接受定位请求（0x{:08X}）。", hr as u32));
        }
        Ok(())
    }

    #[cfg(test)]
    mod tests {
        use super::*;
        use windows_sys::Win32::UI::Shell::SHGetPathFromIDListW;

        #[test]
        fn builds_the_real_desktop_item_id_for_a_unicode_temp_file() {
            let dir = std::env::temp_dir().join(format!("qingdock-reveal-{}", std::process::id()));
            fs::create_dir_all(&dir).unwrap();
            let file = dir.join("定位 项目 🌿.txt");
            fs::write(&file, b"fixture").unwrap();
            let _apartment = Apartment::enter().unwrap();
            let item = prepare(&file).unwrap();
            let mut returned = [0u16; 260];
            assert_ne!(
                unsafe { SHGetPathFromIDListW(item.0, returned.as_mut_ptr()) },
                0
            );
            let length = returned.iter().position(|&c| c == 0).unwrap();
            let back = String::from_utf16(&returned[..length]).unwrap();
            // Windows TEMP can be reported using an 8.3 alias, while the
            // Shell expands one or more directory components. Require the
            // actual same fixture and Unicode filename, not identical spelling.
            let returned_path = Path::new(&back);
            let unicode_name = returned_path.file_name() == file.file_name();
            let original = fs::canonicalize(&file).unwrap();
            let returned = fs::canonicalize(returned_path).unwrap();
            drop(item);
            fs::remove_dir_all(&dir).unwrap();
            assert!(unicode_name, "Shell changed the fixture's Unicode name");
            assert!(
                original
                    .to_str()
                    .unwrap()
                    .eq_ignore_ascii_case(returned.to_str().unwrap()),
                "Shell returned a different item: {original:?} versus {returned:?}"
            );
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[cfg(windows)]
    #[test]
    fn only_single_local_candidate_is_eligible_without_touching_disk() {
        let file = PathBuf::from(r"C:\fixture-not-opened\笔记.txt");
        let one = HostInput::files(vec![file.clone()]).unwrap();
        assert_eq!(candidate(&one), Some(file.clone()));
        let two = HostInput::files(vec![
            file.clone(),
            PathBuf::from(r"D:\fixture-not-opened\照片.jpg"),
        ])
        .unwrap();
        assert!(candidate(&two).is_none());
        let share =
            HostInput::files(vec![PathBuf::from(r"\\example.invalid\share\note.txt")]).unwrap();
        assert!(candidate(&share).is_none());
    }

    #[test]
    fn reveal_rejects_network_virtual_root_and_traversal_without_io() {
        for bad in [
            r"\\server\share\note.txt",
            r"\\?\C:\a\file.txt",
            r"C:\",
            r"C:\a\..\note.txt",
            r"C:\folder\x.txt:stream",
            r"C:\folder\NUL",
            r"C:relative.txt",
        ] {
            assert!(checked_path(Path::new(bad)).is_none(), "{bad}");
        }
        assert_eq!(
            checked_path(Path::new(r"c:/一个目录/笔记.txt")).unwrap(),
            PathBuf::from(r"C:\一个目录\笔记.txt")
        );
    }
}
