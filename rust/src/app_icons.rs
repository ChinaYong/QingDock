//! Application icons for indexed Start-menu links and registered packaged apps.
//! The UI side does not touch the file system or shell, including during paint.
use crate::{native, windows_apps::{self, PackagedAppId}};
use std::{
    borrow::Cow,
    collections::{HashMap, HashSet, VecDeque},
    ffi::{OsStr, OsString},
    fs,
    os::windows::ffi::{OsStrExt, OsStringExt},
    os::windows::fs::MetadataExt,
    path::{Component, Path, PathBuf, Prefix},
    ptr::null_mut,
    sync::{Arc, Condvar, Mutex, MutexGuard},
    thread,
    time::{Duration, Instant},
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
    Shell::{ExtractIconExW, ILFree, SHGetFileInfoW, SHGetIDListFromObject, SHFILEINFOW,
        SHGFI_ICON, SHGFI_LARGEICON, SHGFI_PIDL},
    WindowsAndMessaging::{DestroyIcon, PostMessageW, HICON, WM_APP},
};
use windows_sys::Win32::Foundation::HWND;

pub const ICONS_READY: u32 = WM_APP + 23;
pub const CACHE_LIMIT: usize = 64;
const MISS_LIMIT: usize = 64;
const MISS_RETRY_AFTER: Duration = Duration::from_secs(30);
const MAX_LINK_BYTES: u64 = 256 * 1024;
const MAX_ICON_SOURCE_BYTES: u64 = 768 * 1024 * 1024;

// Non-shared icon from the Shell, transferable within this process.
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

/// Lookup uses the same typed identity at request time, on the worker and
/// when attaching to *current* rows. Borrowed lookup does not allocate per row.
#[derive(Clone, Debug, PartialEq, Eq, Hash)]
pub(crate) enum IconTarget<'a> {
    Link(Cow<'a, Path>),
    Packaged(Cow<'a, PackagedAppId>),
}

type IconKey = IconTarget<'static>;

impl IconTarget<'_> {
    fn into_key(self) -> IconKey {
        match self {
            Self::Link(path) => IconTarget::Link(Cow::Owned(path.into_owned())),
            Self::Packaged(id) => IconTarget::Packaged(Cow::Owned(id.into_owned())),
        }
    }
}

impl<'a> IconTarget<'a> {
    pub(crate) fn link(path: &'a Path) -> Self { Self::Link(Cow::Borrowed(path)) }
    pub(crate) fn packaged(id: &'a PackagedAppId) -> Self { Self::Packaged(Cow::Borrowed(id)) }
}

struct Lru<T> {
    entries: HashMap<IconKey, (T, u64)>,
    clock: u64,
}

impl<T> Default for Lru<T> {
    fn default() -> Self {
        Self { entries: HashMap::new(), clock: 0 }
    }
}

impl<T> Lru<T> {
    fn get<'a>(&'a self, target: &IconTarget<'a>) -> Option<&'a T> {
        let entries: &HashMap<IconTarget<'a>, _> = &self.entries;
        entries.get(target).map(|(value, _)| value)
    }

    fn touch(&mut self, target: &IconKey) -> bool {
        let Some((_, last)) = self.entries.get_mut(target) else { return false };
        self.clock = self.clock.saturating_add(1);
        *last = self.clock;
        true
    }

    fn insert(
        &mut self, target: IconKey, value: T, limit: usize, protected: impl Fn(&IconKey) -> bool,
    ) -> bool {
        if self.entries.len() >= limit && !self.entries.contains_key(&target) {
            let victim = self.entries.iter().filter(|(key, _)| !protected(key))
                .min_by_key(|(_, (_, last))| *last).map(|(key, _)| key.clone());
            let Some(victim) = victim else { return false; };
            // Dropping a positive entry also releases its owned HICON.
            self.entries.remove(&victim);
        }
        self.clock = self.clock.saturating_add(1);
        self.entries.insert(target, (value, self.clock));
        true
    }
}

#[derive(Default)]
struct Work {
    wanted: HashSet<IconKey>,
    todo: VecDeque<IconKey>,
    working: Option<IconKey>,
    done: Vec<(IconKey, Option<Icon>)>,
    closed: bool,
}

impl Work {
    // Coalesce in-flight updates without dropping a current viewport result
    // in favor of work completed for an earlier query.
    fn publish(&mut self, path: IconKey, icon: Option<Icon>) -> bool {
        if icon.is_none() && !self.wanted.contains(&path) {
            return false;
        }
        let notify = self.done.is_empty();
        if self.done.len() >= CACHE_LIMIT {
            let victim = self.done.iter().enumerate()
                .filter(|(_, (path, _))| !self.wanted.contains(path))
                .min_by_key(|(_, (_, icon))| icon.is_some())
                .map(|(index, _)| index);
            let Some(victim) = victim else { return false; };
            self.done.remove(victim);
        }
        self.done.push((path, icon));
        notify
    }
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
    fixture_root: Option<PathBuf>,
    inbox: Arc<Inbox>,
    worker_started: bool,
    desired: Vec<IconKey>,
    icons: Lru<Icon>,
    // Cache misses independently; they never take an owned icon's slot.
    misses: Lru<Instant>,
}

impl IconCache {
    pub fn new(notify: HWND) -> Self {
        Self {
            notify: notify as usize,
            fixture_root: None,
            inbox: Arc::new(Inbox::default()),
            worker_started: false,
            desired: Vec::new(),
            icons: Lru::default(),
            misses: Lru::default(),
        }
    }

    // A smoke-only worker for generated temporary links. Never indexes or
    // modifies the installed Start menu, even on a user-started smoke run.
    pub fn for_fixture(notify: HWND, root: &Path) -> Self {
        let mut cache = Self::new(notify);
        cache.fixture_root = Some(root.to_owned());
        cache
    }

    /// Pass indexed app targets in viewport / prefetch order; ignore extra
    /// items. Never called from paint. Coalesce to the latest request.
    pub(crate) fn request<'a>(&mut self, targets: impl IntoIterator<Item = IconTarget<'a>>) {
        self.request_at(targets, Instant::now());
    }

    fn request_at<'a>(&mut self, targets: impl IntoIterator<Item = IconTarget<'a>>, now: Instant) {
        let retry_due = |failed: &Instant| now.saturating_duration_since(*failed) >= MISS_RETRY_AFTER;
        let mut seen = HashSet::new();
        let mut next = Vec::new();
        for target in targets.into_iter().take(CACHE_LIMIT * 2) {
            let valid = match &target {
                IconTarget::Link(path) => extension_is(path, "lnk"),
                // Never touch an installed app in the smoke-only link worker.
                IconTarget::Packaged(_) => self.fixture_root.is_none(),
            };
            if valid && seen.insert(target.clone()) {
                next.push(target);
                if next.len() == CACHE_LIMIT {
                    break;
                }
            }
        }
        // A reopened launcher or a repeated query can have exactly the same
        // viewport. Only reconsider its cached misses when the cooldown expires.
        if next == self.desired
            && !next.iter().any(|target| self.misses.get(target).is_some_and(retry_due))
        {
            return;
        }
        if !next.is_empty() && !self.worker_started {
            let inbox = self.inbox.clone();
            let notify = self.notify;
            let fixture_root = self.fixture_root.clone();
            if thread::Builder::new()
                .name("qingdock-icons".into())
                .spawn(move || worker(inbox, notify, fixture_root))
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
        let next: Vec<IconKey> = next.into_iter().map(IconTarget::into_key).collect();
        let wanted: HashSet<_> = next.iter().cloned().collect();
        // Current candidates govern what work starts, not what icons live.
        // Mark visible/near paths last so a later prefetch is oldest first.
        let mut todo = VecDeque::new();
        for path in next.iter().rev() {
            if self.misses.get(path).is_some_and(retry_due) {
                self.misses.entries.remove(path);
            }
            if !self.icons.touch(path)
                && !self.misses.touch(path)
                && work.working.as_ref() != Some(path)
                && !work.done.iter().any(|(p, _)| p == path)
            {
                todo.push_front(path.clone());
            }
        }
        work.wanted = wanted;
        work.todo = todo;
        self.desired = next;
        self.inbox.available.notify_one();
    }

    /// Handle ICONS_READY in the normal GUI event loop, then redraw if true.
    pub fn collect(&mut self) -> bool {
        let done = std::mem::take(&mut self.inbox.lock().done);
        if done.is_empty() { return false; }
        let wanted: HashSet<_> = self.desired.iter().collect();
        let mut changed = false;
        for (path, icon) in done {
            if let Some(icon) = icon {
                self.misses.entries.remove(&path);
                changed |= self.icons.insert(path, icon, CACHE_LIMIT, |p| wanted.contains(p));
            } else if self.icons.get(&path).is_none() {
                self.misses.insert(path, Instant::now(), MISS_LIMIT, |_| false);
            }
        }
        changed
    }

    /// Put a generated fixture icon through the ordinary owned mailbox. A
    /// fixture cache has no access to package assets or installed shortcuts.
    pub(crate) fn publish_packaged_fixture(&mut self, id: &PackagedAppId) -> bool {
        let Some(root) = &self.fixture_root else { return false; };
        let Some(icon) = extract_resource(&root.join("fixture.ico"), 0) else { return false; };
        let key = IconTarget::packaged(id).into_key();
        let mut work = self.inbox.lock();
        work.publish(key.clone(), Some(icon));
        work.done.iter().any(|(target, icon)| *target == key && icon.is_some())
    }

    /// Non-owning HICON; use immediately, before the next update or shutdown.
    pub(crate) fn icon(&self, target: &IconTarget<'_>) -> Option<HICON> {
        self.icons.get(target).map(Icon::handle)
    }

    // Existing Start-menu smoke scenarios only have paths.
    pub fn get(&self, path: &Path) -> Option<HICON> {
        self.icon(&IconTarget::link(path))
    }

    pub fn shutdown(&mut self) {
        let mut work = self.inbox.lock();
        work.closed = true;
        work.todo.clear();
        work.wanted.clear();
        work.done.clear();
        self.icons.entries.clear();
        self.misses.entries.clear();
        self.desired.clear();
        self.inbox.available.notify_one();
    }
}
impl Drop for IconCache {
    fn drop(&mut self) {
        self.shutdown();
    }
}

pub fn create_scroll_fixture(root: &Path, count: usize) -> Option<Vec<PathBuf>> {
    let resource = root.join("fixture.ico");
    // One 32x32 32-bit image and its 1-bit mask, no external binary or shell command.
    let mut ico = vec![0, 0, 1, 0, 1, 0, 32, 32, 0, 0, 1, 0, 32, 0];
    for n in [4264u32, 22, 40, 32, 64] { ico.extend(n.to_le_bytes()); }
    ico.extend([1, 0, 32, 0]);
    for n in [0u32, 4096, 0, 0, 0, 0] { ico.extend(n.to_le_bytes()); }
    for _ in 0..1024 { ico.extend([0x60, 0xa0, 0xff, 0xff]); }
    ico.extend([0; 128]);
    fs::write(&resource, ico).ok()?;
    let source = native::wide_os(resource.as_os_str()).ok()?;
    unsafe {
        CoInitializeEx(None, COINIT_APARTMENTTHREADED).ok().ok()?;
        struct Guard;
        impl Drop for Guard {
            fn drop(&mut self) { unsafe { CoUninitialize(); } }
        }
        let _guard = Guard;
        (0..count).map(|i| {
            let path = root.join(format!("fixture-{i:03}.lnk"));
            let name = native::wide_os(path.as_os_str()).ok()?;
            let link: IShellLinkW =
                CoCreateInstance(&ShellLink, None, CLSCTX_INPROC_SERVER).ok()?;
            link.SetPath(PCWSTR(source.as_ptr())).ok()?;
            link.SetIconLocation(PCWSTR(source.as_ptr()), 0).ok()?;
            let file: IPersistFile = link.cast().ok()?;
            file.Save(PCWSTR(name.as_ptr()), false).ok()?;
            Some(path)
        }).collect()
    }
}

fn worker(inbox: Arc<Inbox>, notify: usize, fixture_root: Option<PathBuf>) {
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
    let roots: Vec<PathBuf> = if let Some(root) = fixture_root {
        vec![root]
    } else {
        ["APPDATA", "PROGRAMDATA"].into_iter()
            .filter_map(|name| std::env::var_os(name))
            .map(|root| PathBuf::from(root).join("Microsoft/Windows/Start Menu/Programs"))
            .collect()
    };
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
        let icon = match &path {
            IconTarget::Link(path) => extract_link(path, &roots),
            IconTarget::Packaged(id) => extract_packaged(id),
        };
        let mut work = inbox.lock();
        work.working = None;
        if work.closed {
            return;
        }
        // Even if the user has cleared or narrowed the query, a successful
        // icon for its indexed path remains useful when that path reappears.
        if work.publish(path, icon) {
            // Only the first result of each pending batch needs a wake.
            // Posting under this lock orders it before shutdown closes it.
            unsafe { PostMessageW(notify as HWND, ICONS_READY, 0, 0) };
        }
    }
}

fn extract_packaged(id: &PackagedAppId) -> Option<Icon> {
    let item = windows_apps::icon_item(id)?;
    let mut pidl = null_mut();
    // SHGetIDListFromObject returns the exact item's fully-qualified Shell
    // identifier. The Shell is not asked to interpret a file-system path.
    unsafe {
        if SHGetIDListFromObject(item.as_raw(), &mut pidl) < 0 || pidl.is_null() {
            if !pidl.is_null() { ILFree(pidl); }
            return None;
        }
        let mut info = SHFILEINFOW::default();
        let ok = SHGetFileInfoW(pidl.cast(), 0, &mut info,
            std::mem::size_of::<SHFILEINFOW>() as u32, SHGFI_PIDL | SHGFI_ICON | SHGFI_LARGEICON);
        ILFree(pidl);
        let owned = (!info.hIcon.is_null()).then(|| Icon(info.hIcon as usize));
        if ok != 0 { owned } else { None }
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

    fn link_key(path: &Path) -> IconKey { IconTarget::link(path).into_key() }

    fn request_links<'a>(cache: &mut IconCache, paths: impl IntoIterator<Item = &'a Path>) {
        cache.request(paths.into_iter().map(IconTarget::link));
    }

    #[test]
    fn positive_lru_is_bounded_and_a_recent_hit_survives() {
        let mut cache = Lru::default();
        let path = |i| PathBuf::from(format!("App{i}.lnk"));
        for i in 0..CACHE_LIMIT {
            cache.insert(link_key(&path(i)), i, CACHE_LIMIT, |_| false);
        }
        assert!(cache.touch(&link_key(&path(0))));
        cache.insert(link_key(&path(CACHE_LIMIT)), CACHE_LIMIT, CACHE_LIMIT, |_| false);
        assert_eq!(cache.entries.len(), CACHE_LIMIT);
        assert_eq!(cache.get(&IconTarget::link(&path(0))), Some(&0));
        assert_eq!(cache.get(&IconTarget::link(&path(1))), None);
    }

    #[test]
    fn keeps_resolved_icon_when_query_clears_or_narrows_and_misses_accumulate() {
        use windows_sys::Win32::UI::WindowsAndMessaging::{CopyIcon, LoadIconW, IDI_APPLICATION};
        let h = unsafe { CopyIcon(LoadIconW(null_mut(), IDI_APPLICATION)) };
        assert!(!h.is_null());
        let vsc = PathBuf::from(r"C:\Fixture\Visual Studio Code.lnk");
        let visual_studio = PathBuf::from(r"C:\Fixture\Visual Studio.lnk");
        let mut cache = IconCache::new(null_mut());
        cache.worker_started = true; // Exercise the exact mailbox without spawning a worker.

        // Search "vs", then clear the query while the VSC extraction is in flight.
        request_links(&mut cache, [visual_studio.as_path(), vsc.as_path()]);
        request_links(&mut cache, std::iter::empty::<&Path>());
        assert!(cache.inbox.lock().publish(link_key(&vsc), Some(Icon(h as usize))));

        // A narrow query must reuse the still-pending completed icon.
        request_links(&mut cache, [vsc.as_path()]);
        assert!(cache.inbox.lock().todo.is_empty());
        assert!(cache.collect());
        assert_eq!(cache.get(&vsc), Some(h));

        // Scrolling among many unavailable apps must not evict the good result.
        for i in 0..(MISS_LIMIT + 8) {
            let missing = PathBuf::from(format!("Missing{i}.lnk"));
            request_links(&mut cache, [missing.as_path()]);
            assert!(cache.inbox.lock().publish(link_key(&missing), None));
            assert!(!cache.collect());
        }
        request_links(&mut cache, std::iter::empty::<&Path>());
        request_links(&mut cache, [vsc.as_path()]);
        assert_eq!(cache.get(&vsc), Some(h));
        assert!(cache.inbox.lock().todo.is_empty());
        assert_eq!(cache.misses.entries.len(), MISS_LIMIT);
    }

    fn fixture_icon() -> Icon {
        use windows_sys::Win32::UI::WindowsAndMessaging::{CopyIcon, LoadIconW, IDI_APPLICATION};
        let icon = unsafe { CopyIcon(LoadIconW(null_mut(), IDI_APPLICATION)) };
        assert!(!icon.is_null());
        Icon(icon as usize)
    }

    #[test]
    fn late_package_icon_stays_with_its_original_id_and_missing_uses_placeholder() {
        let first = PackagedAppId::icon_test_identity("Fixture.First_123456789abcd!App");
        let other = PackagedAppId::icon_test_identity("Fixture.Other_123456789abcd!App");
        let first = IconTarget::packaged(&first);
        let other = IconTarget::packaged(&other);
        // Both IDs may be displayed as "App", along with a desktop shortcut.
        let link = IconTarget::link(Path::new("App.lnk"));
        let mut cache = IconCache::new(null_mut());
        cache.worker_started = true; // Simulate completion, no real catalog or application.
        cache.request([first.clone()]);
        let in_flight = cache.inbox.lock().todo.pop_front().unwrap();
        cache.inbox.lock().working = Some(in_flight.clone());

        cache.request([other.clone(), link.clone()]);
        assert!(cache.icon(&other).is_none() && cache.icon(&link).is_none());
        let icon = fixture_icon();
        let handle = icon.handle();
        {
            let mut work = cache.inbox.lock();
            assert_eq!(work.todo.pop_front(), Some(other.clone().into_key()));
            assert_eq!(work.todo.pop_front(), Some(link.clone().into_key()));
            work.working = None;
            assert!(work.publish(in_flight, Some(icon)));
            work.publish(other.clone().into_key(), None);
        }
        assert!(cache.collect());
        assert_eq!(cache.icon(&first), Some(handle));
        assert!(cache.icon(&other).is_none() && cache.icon(&link).is_none());

        // The former exact app reappears in the viewport (including when
        // switching layout); it is warm and does not start another lookup.
        cache.request([link.clone(), first.clone(), other.clone()]);
        assert_eq!(cache.icon(&first), Some(handle));
        assert!(cache.icon(&other).is_none());
        assert_eq!(cache.inbox.lock().todo.front(), Some(&link.into_key()));
        assert_eq!(cache.inbox.lock().todo.len(), 1);
    }

    #[test]
    fn current_completion_survives_an_older_full_mailbox() {
        let app = PathBuf::from("Visual Studio Code.lnk");
        let other = PathBuf::from("Visual Studio.lnk");
        let old: Vec<_> = (1..CACHE_LIMIT).map(|i| PathBuf::from(format!("Old{i}.lnk"))).collect();
        let mut cache = IconCache::new(null_mut());
        cache.worker_started = true;
        request_links(&mut cache, std::iter::once(app.as_path()).chain(old.iter().map(PathBuf::as_path)));

        let icon = fixture_icon();
        let original = icon.handle();
        {
            let mut work = cache.inbox.lock();
            assert_eq!(work.todo.pop_front().as_ref(), Some(&link_key(&app)));
            assert!(work.publish(link_key(&app), Some(icon)));
            for path in old {
                assert_eq!(work.todo.pop_front().as_ref(), Some(&link_key(&path)));
                work.publish(link_key(&path), Some(fixture_icon()));
            }
        }
        request_links(&mut cache, [other.as_path(), app.as_path()]);

        {
            let mut work = cache.inbox.lock();
            assert_eq!(work.todo.pop_front().as_ref(), Some(&link_key(&other)));
            assert!(work.todo.is_empty());
            work.publish(link_key(&other), Some(fixture_icon()));
            assert_eq!(work.done.len(), CACHE_LIMIT);
        }
        assert!(cache.collect());
        assert_eq!(cache.get(&app), Some(original));
        assert!(cache.get(&other).is_some());
        request_links(&mut cache, [app.as_path()]);
        assert!(cache.inbox.lock().todo.is_empty());
    }

    #[test]
    fn late_positive_batch_does_not_evict_the_narrowed_query_icon() {
        let app = PathBuf::from("Visual Studio Code.lnk");
        let other = PathBuf::from("Visual Studio.lnk");
        let old: Vec<_> = (0..CACHE_LIMIT).map(|i| PathBuf::from(format!("Old{i}.lnk"))).collect();
        let mut cache = IconCache::new(null_mut());
        cache.worker_started = true;
        request_links(&mut cache, [app.as_path()]);
        let icon = fixture_icon();
        let original = icon.handle();
        {
            let mut work = cache.inbox.lock();
            assert_eq!(work.todo.pop_front().as_ref(), Some(&link_key(&app)));
            work.publish(link_key(&app), Some(icon));
        }
        assert!(cache.collect());

        request_links(&mut cache, old.iter().map(PathBuf::as_path));
        {
            let mut work = cache.inbox.lock();
            for path in &old {
                assert_eq!(work.todo.pop_front().as_ref(), Some(&link_key(path)));
                work.publish(link_key(path), Some(fixture_icon()));
            }
        }
        request_links(&mut cache, [app.as_path()]);
        assert!(cache.collect());
        assert_eq!(cache.get(&app), Some(original));
        assert_eq!(cache.icons.entries.len(), CACHE_LIMIT);
        request_links(&mut cache, [app.as_path(), other.as_path()]);
        assert_eq!(cache.inbox.lock().todo.front(), Some(&link_key(&other)));
        assert_eq!(cache.get(&app), Some(original));
    }

    #[test]
    fn retries_real_missing_link_icon_on_unchanged_demand_after_cooldown() {
        fn wait_for(cache: &mut IconCache, condition: impl Fn(&IconCache) -> bool) {
            let deadline = Instant::now() + Duration::from_secs(5);
            loop {
                cache.collect();
                if condition(cache) { return; }
                assert!(Instant::now() < deadline, "icon test worker timed out");
                thread::sleep(Duration::from_millis(5));
            }
        }

        let id = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH).unwrap().as_nanos();
        let root = std::env::temp_dir().join(format!("qd-icon-retry-{}-{id}", std::process::id()));
        fs::create_dir(&root).unwrap();
        struct Cleanup(PathBuf);
        impl Drop for Cleanup {
            fn drop(&mut self) { let _ = fs::remove_dir_all(&self.0); }
        }
        let _cleanup = Cleanup(root.clone());
        let healthy = root.join("healthy");
        fs::create_dir(&healthy).unwrap();
        let bad = create_scroll_fixture(&root, 1).unwrap().pop().unwrap();
        let good = create_scroll_fixture(&healthy, 1).unwrap().pop().unwrap();
        let source = root.join("fixture.ico");
        let saved = fs::read(&source).unwrap();
        fs::remove_file(&source).unwrap();

        let mut cache = IconCache::for_fixture(null_mut(), &root);
        let paths = [bad.as_path(), good.as_path()];
        request_links(&mut cache, paths);
        wait_for(&mut cache, |cache| cache.misses.get(&IconTarget::link(&bad)).is_some() && cache.get(&good).is_some());
        assert!(cache.get(&bad).is_none());
        let failed = *cache.misses.get(&IconTarget::link(&bad)).unwrap();
        let icon = cache.get(&good);
        fs::write(&source, saved).unwrap();

        for _ in 0..16 {
            cache.request_at(paths.into_iter().map(IconTarget::link), failed + MISS_RETRY_AFTER - Duration::from_millis(1));
        }
        assert_eq!(cache.misses.get(&IconTarget::link(&bad)), Some(&failed));
        assert!(cache.inbox.lock().todo.is_empty());
        assert_eq!(cache.get(&good), icon);

        cache.request_at(paths.into_iter().map(IconTarget::link), failed + MISS_RETRY_AFTER);
        wait_for(&mut cache, |cache| cache.get(&bad).is_some());
        assert!(cache.misses.get(&IconTarget::link(&bad)).is_none());
        assert_eq!(cache.get(&good), icon);
    }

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
