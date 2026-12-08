//! Application icons for the launcher. Only request indexed Start-menu links.
//! The UI side does not touch the file system or shell, including during paint.
use crate::native;
use std::{
    collections::{HashMap, HashSet, VecDeque},
    ffi::{OsStr, OsString},
    fs,
    os::windows::ffi::{OsStrExt, OsStringExt},
    os::windows::fs::MetadataExt,
    path::{Component, Path, PathBuf, Prefix},
    ptr::null_mut,
    sync::{Arc, Condvar, Mutex, MutexGuard},
    thread,
};
use windows::{
    core::{Interface, PCWSTR},
    Win32::{
        Storage::FileSystem::GetDriveTypeW,
        System::Com::{
            CoCreateInstance, CoInitializeEx, CoUninitialize, IPersistFile, CLSCTX_INPROC_SERVER,
            COINIT_APARTMENTTHREADED, STGM_READ,
        },
        UI::Shell::{IShellLinkW, ShellLink, SLGP_RAWPATH},
    },
};
use windows_sys::Win32::UI::{
    Shell::ExtractIconExW,
    WindowsAndMessaging::{DestroyIcon, PostMessageW, HICON, WM_APP},
};
use windows_sys::Win32::Foundation::HWND;

pub const ICONS_READY: u32 = WM_APP + 23;
pub const CACHE_LIMIT: usize = 64;
const MAX_LINK_BYTES: u64 = 256 * 1024;
const MAX_ICON_SOURCE_BYTES: u64 = 768 * 1024 * 1024;

// Non-shared icon from ExtractIconExW, transferable within this process.
// Retaining the handle as an integer keeps Win32 pointer types out of the
// worker message, while Drop ensures exactly one DestroyIcon per handle.
struct Icon(usize);
impl Icon {
    fn handle(&self) -> HICON {
        self.0 as HICON
    }
}
impl Drop for Icon {
    fn drop(&mut self) {
        unsafe { DestroyIcon(self.handle()) };
    }
}

#[derive(Default)]
struct Work {
    wanted: HashSet<PathBuf>,
    todo: VecDeque<PathBuf>,
    working: Option<PathBuf>,
    done: Vec<(PathBuf, Option<Icon>)>,
    closed: bool,
}

#[derive(Default)]
struct Inbox {
    work: Mutex<Work>,
    available: Condvar,
}
impl Inbox {
    fn lock(&self) -> MutexGuard<'_, Work> {
        self.work.lock().unwrap_or_else(|p| p.into_inner())
    }
}

pub struct IconCache {
    notify: usize,
    inbox: Arc<Inbox>,
    worker_started: bool,
    desired: Vec<PathBuf>,
    // None is a cached miss so broken or virtual links do not retrigger work.
    icons: HashMap<PathBuf, Option<Icon>>,
}

impl IconCache {
    pub fn new(notify: HWND) -> Self {
        Self {
            notify: notify as usize,
            inbox: Arc::new(Inbox::default()),
            worker_started: false,
            desired: Vec::new(),
            icons: HashMap::new(),
        }
    }

    /// Pass indexed app paths in viewport / prefetch order; ignore extra items.
    /// Never called from paint. The list is coalesced to the latest request.
    pub fn request<'a>(&mut self, paths: impl IntoIterator<Item = &'a Path>) {
        let mut seen = HashSet::new();
        let mut next = Vec::new();
        for path in paths.into_iter().take(CACHE_LIMIT * 2) {
            if extension_is(path, "lnk") && seen.insert(path) {
                next.push(path);
                if next.len() == CACHE_LIMIT {
                    break;
                }
            }
        }
        if next.iter().copied().eq(self.desired.iter().map(PathBuf::as_path)) {
            return;
        }
        if !next.is_empty() && !self.worker_started {
            let inbox = self.inbox.clone();
            let notify = self.notify;
            if thread::Builder::new()
                .name("qingdock-icons".into())
                .spawn(move || worker(inbox, notify))
                .is_err()
            {
                return;
            }
            self.worker_started = true;
        }

        let mut work = self.inbox.lock();
        if work.closed {
            return;
        }
        let next: Vec<PathBuf> = next.into_iter().map(Path::to_path_buf).collect();
        let wanted: HashSet<PathBuf> = next.iter().cloned().collect();
        self.icons.retain(|path, _| wanted.contains(path));
        work.done.retain(|(path, _)| wanted.contains(path));
        let todo = next
            .iter()
            .filter(|path| {
                !self.icons.contains_key(path.as_path())
                    && work.working.as_ref() != Some(*path)
                    && !work.done.iter().any(|(p, _)| p == *path)
            })
            .cloned()
            .collect();
        work.wanted = wanted;
        work.todo = todo;
        self.desired = next;
        self.inbox.available.notify_one();
    }

    /// Handle ICONS_READY in the normal GUI event loop, then redraw if true.
    pub fn collect(&mut self) -> bool {
        let done = std::mem::take(&mut self.inbox.lock().done);
        let mut changed = false;
        for (path, icon) in done {
            changed |= icon.is_some();
            self.icons.insert(path, icon);
        }
        changed
    }

    /// Non-owning HICON; use immediately, before the next update or shutdown.
    pub fn get(&self, path: &Path) -> Option<HICON> {
        self.icons.get(path)?.as_ref().map(Icon::handle)
    }

    pub fn shutdown(&mut self) {
        let mut work = self.inbox.lock();
        work.closed = true;
        work.todo.clear();
        work.wanted.clear();
        work.done.clear();
        self.icons.clear();
        self.desired.clear();
        self.inbox.available.notify_one();
    }
}
impl Drop for IconCache {
    fn drop(&mut self) {
        self.shutdown();
    }
}

fn worker(inbox: Arc<Inbox>, notify: usize) {
    unsafe {
        if CoInitializeEx(None, COINIT_APARTMENTTHREADED).is_err() {
            inbox.lock().closed = true;
            return;
        }
    }
    struct ComGuard;
    impl Drop for ComGuard {
        fn drop(&mut self) {
            unsafe { CoUninitialize() };
        }
    }
    let _com = ComGuard;
    let roots: Vec<PathBuf> = ["APPDATA", "PROGRAMDATA"]
        .into_iter()
        .filter_map(|name| std::env::var_os(name))
        .map(|root| PathBuf::from(root).join("Microsoft/Windows/Start Menu/Programs"))
        .collect();
    loop {
        let path = {
            let mut work = inbox.lock();
            loop {
                if work.closed {
                    return;
                }
                if let Some(path) = work.todo.pop_front() {
                    work.working = Some(path.clone());
                    break path;
                }
                work = inbox.available.wait(work).unwrap_or_else(|p| p.into_inner());
            }
        };
        let icon = extract_link(&path, &roots);
        let mut work = inbox.lock();
        work.working = None;
        if work.closed {
            return;
        }
        if work.wanted.contains(&path) {
            let notify_gui = work.done.is_empty();
            work.done.push((path, icon));
            if notify_gui {
                // Only the first result of each pending batch needs a wake.
                // Posting under this lock orders it before shutdown closes it.
                unsafe { PostMessageW(notify as HWND, ICONS_READY, 0, 0) };
            }
        }
    }
}

fn extension_is(path: &Path, expected: &str) -> bool {
    path.extension()
        .and_then(OsStr::to_str)
        .is_some_and(|s| s.eq_ignore_ascii_case(expected))
}

fn disk_letter(path: &Path) -> Option<u8> {
    let mut parts = path.components();
    let Component::Prefix(prefix) = parts.next()? else { return None };
    let (Prefix::Disk(drive) | Prefix::VerbatimDisk(drive)) = prefix.kind() else {
        return None;
    };
    if parts.next() != Some(Component::RootDir) {
        return None;
    }
    parts
        .all(|part| matches!(part, Component::Normal(s)
            if !s.encode_wide().any(|c| c == b':' as u16 || c == 0)))
        .then_some(drive)
}

// Refuse remote paths, mapped network drives, and reparse/offline objects.
// Each ancestor is inspected before walking deeper. This is best-effort:
// Windows paths can still change between validation and extraction.
fn local_file(path: &Path, max_bytes: u64) -> Option<()> {
    const FIXED_DISK: u32 = 3;
    const REPARSE_OR_OFFLINE: u32 = 0x400 | 0x1000 | 0x40000 | 0x400000;
    let drive = disk_letter(path)?;
    let root = [drive as u16, b':' as u16, b'\\' as u16, 0];
    if unsafe { GetDriveTypeW(PCWSTR(root.as_ptr())) } != FIXED_DISK {
        return None;
    }
    let ancestors: Vec<_> = path.ancestors().take(48).collect();
    if ancestors.len() == 48 {
        return None;
    }
    for part in ancestors.into_iter().rev() {
        let metadata = fs::symlink_metadata(part).ok()?;
        if metadata.file_attributes() & REPARSE_OR_OFFLINE != 0 {
            return None;
        }
        if part == path {
            (metadata.is_file() && metadata.len() <= max_bytes).then_some(())?;
        } else if !metadata.is_dir() {
            return None;
        }
    }
    Some(())
}

fn link_path(buf: &[u16]) -> Option<PathBuf> {
    let len = buf.iter().position(|c| *c == 0)?;
    let units = &buf[..len];
    let units = if units.len() >= 2
        && units.first() == Some(&(b'"' as u16))
        && units.last() == Some(&(b'"' as u16))
    {
        &units[1..units.len() - 1]
    } else {
        units
    };
    if units.is_empty() {
        return None;
    }
    if !units.contains(&(b'%' as u16)) {
        return Some(PathBuf::from(OsString::from_wide(units)));
    }
    // Expand one level of Windows environment references; the resulting path
    // must still pass the fixed-disk and reparse checks before any file read.
    let text = String::from_utf16(units).ok()?;
    let mut result = OsString::new();
    let mut parts = text.split('%');
    result.push(parts.next()?);
    while let Some(var) = parts.next() {
        if var.is_empty() || var.len() > 128 {
            return None;
        }
        result.push(std::env::var_os(var)?);
        result.push(parts.next()?);
    }
    Some(PathBuf::from(result))
}

fn extract_link(path: &Path, roots: &[PathBuf]) -> Option<Icon> {
    if !extension_is(path, "lnk") || !roots.iter().any(|root| path.starts_with(root)) {
        return None;
    }
    local_file(path, MAX_LINK_BYTES)?;
    let path = native::wide_os(path.as_os_str()).ok()?;
    unsafe {
        let link: IShellLinkW = CoCreateInstance(&ShellLink, None, CLSCTX_INPROC_SERVER).ok()?;
        let file: IPersistFile = link.cast().ok()?;
        // Read persisted data only. Never Resolve/Execute a shortcut.
        file.Load(PCWSTR(path.as_ptr()), STGM_READ).ok()?;
        let mut buf = vec![0u16; 32768];
        let mut index = 0;
        if link.GetIconLocation(&mut buf, &mut index).is_ok() {
            if let Some(icon) = link_path(&buf).and_then(|p| extract_resource(&p, index)) {
                return Some(icon);
            }
        }
        buf.fill(0);
        link.GetPath(&mut buf, null_mut(), SLGP_RAWPATH.0 as u32).ok()?;
        link_path(&buf).and_then(|p| extract_resource(&p, 0))
    }
}

fn extract_resource(path: &Path, index: i32) -> Option<Icon> {
    if !["exe", "dll", "ico", "icl", "cpl", "ocx", "mun"]
        .into_iter()
        .any(|ext| extension_is(path, ext))
    {
        return None;
    }
    local_file(path, MAX_ICON_SOURCE_BYTES)?;
    let path = native::wide_os(path.as_os_str()).ok()?;
    let mut handle = null_mut();
    let count = unsafe { ExtractIconExW(path.as_ptr(), index, &mut handle, null_mut(), 1) };
    let owned = (!handle.is_null()).then(|| Icon(handle as usize));
    if count == 1 { owned } else { None }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn refuses_non_disk_and_non_file_paths_before_touching_disk() {
        for value in [
            r"app.lnk",
            r"C:app.lnk",
            r"\\server\share\app.lnk",
            r"\\?\UNC\server\share\app.lnk",
            r"\\.\pipe\app.lnk",
            r"C:\sub\..\app.lnk",
            r"C:\app.lnk:stream",
        ] {
            assert_eq!(disk_letter(Path::new(value)), None, "{value}");
        }
        assert_eq!(disk_letter(Path::new(r"D:\应用\App.lnk")), Some(b'D'));
    }

    #[test]
    fn does_not_attempt_an_unindexed_shortcut() {
        let allowed = [PathBuf::from(r"C:\Start")];
        assert!(extract_link(Path::new(r"C:\Other\app.lnk"), &allowed).is_none());
        assert!(extract_link(Path::new(r"C:\Start\app.exe"), &allowed).is_none());
    }

    #[test]
    fn extracts_owned_icon_from_local_unicode_shell_link() {
        let now = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap()
            .as_nanos();
        let root = std::env::temp_dir().join(format!("qd-icon-{}-{now}", std::process::id()));
        fs::create_dir(&root).unwrap();
        let resource = root.join("图标样本.ico");
        // One 32x32, 32-bit DIB and its padded 1-bit AND mask.
        let mut ico = vec![0, 0, 1, 0, 1, 0, 32, 32, 0, 0, 1, 0, 32, 0];
        for n in [4264u32, 22, 40, 32, 64] {
            ico.extend_from_slice(&n.to_le_bytes());
        }
        ico.extend_from_slice(&[1, 0, 32, 0]);
        for n in [0u32, 4096, 0, 0, 0, 0] {
            ico.extend_from_slice(&n.to_le_bytes());
        }
        for _ in 0..1024 {
            ico.extend_from_slice(&[0x60, 0xa0, 0xff, 0xff]);
        }
        ico.extend_from_slice(&[0; 128]);
        fs::write(&resource, ico).unwrap();

        let shortcut = root.join("测试快捷方式.lnk");
        let source = native::wide_os(resource.as_os_str()).unwrap();
        let path = native::wide_os(shortcut.as_os_str()).unwrap();
        let icon = unsafe {
            assert!(CoInitializeEx(None, COINIT_APARTMENTTHREADED).is_ok());
            let result = (|| {
                let link: IShellLinkW =
                    CoCreateInstance(&ShellLink, None, CLSCTX_INPROC_SERVER).ok()?;
                link.SetPath(PCWSTR(source.as_ptr())).ok()?;
                link.SetIconLocation(PCWSTR(source.as_ptr()), 0).ok()?;
                let file: IPersistFile = link.cast().ok()?;
                file.Save(PCWSTR(path.as_ptr()), false).ok()?;
                extract_link(&shortcut, std::slice::from_ref(&root))
            })();
            CoUninitialize();
            result
        };
        let _ = fs::remove_dir_all(root);
        assert!(icon.is_some());
    }
}
