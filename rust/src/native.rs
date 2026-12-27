use crate::core::{self, Res, Shortcut};
use std::{
    ffi::{c_void, OsStr},
    io::{self, Read, Write},
    os::windows::{ffi::OsStrExt, io::AsRawHandle, process::CommandExt},
    path::{Component, Path, PathBuf, Prefix},
    process::{Child, Command, Stdio},
    ptr::{null, null_mut},
    sync::{
        atomic::{AtomicBool, AtomicU32, AtomicU64, Ordering},
        mpsc, Arc,
    },
    thread,
    time::{Duration, Instant},
};
use windows::core::{IUnknown, IUnknown_Vtbl, Interface, BSTR, GUID, HRESULT, PCWSTR};
use windows::Win32::{
    Storage::FileSystem::GetDriveTypeW,
    System::Com::{
        CoCreateInstance, CoInitializeEx, CoUninitialize, IServiceProvider, CLSCTX_INPROC_SERVER,
        COINIT_MULTITHREADED,
    },
    UI::Accessibility::{
        CUIAutomation, IAccessible, IUIAutomation, IUIAutomationElement,
        IUIAutomationLegacyIAccessiblePattern, IUIAutomationTextPattern, UIA_DocumentControlTypeId,
        UIA_EditControlTypeId, UIA_LegacyIAccessiblePatternId, UIA_TextPatternId,
    },
};
use windows_sys::Win32::{
    Foundation::{GlobalFree, ERROR_BROKEN_PIPE, ERROR_NO_DATA, HWND},
    Globalization::{MultiByteToWideChar, CP_OEMCP},
    System::{
        DataExchange::*,
        Memory::*,
        Pipes::PeekNamedPipe,
        ProcessStatus::{K32GetProcessMemoryInfo, PROCESS_MEMORY_COUNTERS},
        SystemInformation::{GlobalMemoryStatusEx, MEMORYSTATUSEX},
        Threading::{GetCurrentProcess, CREATE_NO_WINDOW},
    },
    UI::{Shell::ShellExecuteW, WindowsAndMessaging::*},
};

pub fn wide(s: &str) -> Vec<u16> {
    s.encode_utf16().chain(Some(0)).collect()
}
pub fn wide_os(s: &OsStr) -> Res<Vec<u16>> {
    let data: Vec<_> = s.encode_wide().chain(Some(0)).collect();
    if data[..data.len() - 1].contains(&0) {
        return Err("路径含无效字符。".into());
    }
    Ok(data)
}
pub fn open(path: &OsStr) -> Res<()> {
    let w = wide_os(path)?;
    let x = unsafe {
        ShellExecuteW(
            null_mut(),
            null(),
            w.as_ptr(),
            null(),
            null(),
            SW_SHOWNORMAL,
        )
    };
    if x as usize <= 32 {
        Err(format!("无法打开目标（错误 {}）。", x as usize))
    } else {
        Ok(())
    }
}
pub(crate) struct StartMenuApp {
    pub(crate) name: String,
    pub(crate) label: String,
    pub(crate) path: PathBuf,
}

pub(crate) fn apps() -> Vec<StartMenuApp> {
    let [user, shared] = ["APPDATA", "PROGRAMDATA"].map(|key| {
        std::env::var_os(key)
            .map(|path| PathBuf::from(path).join("Microsoft/Windows/Start Menu/Programs"))
    });
    start_menu_apps([user.as_deref(), shared.as_deref()])
}

/// Scan the two existing Start Menu roots without resolving shortcuts. Even
/// links to the same EXE can specify different arguments and working folders.
pub(crate) fn start_menu_apps(roots: [Option<&Path>; 2]) -> Vec<StartMenuApp> {
    struct Found {
        name: String,
        folded: String,
        path: PathBuf,
        source: usize,
    }
    fn scan(root: &Path, depth: u8, source: usize, out: &mut Vec<Found>) {
        if depth > 6 || out.len() > 3500 {
            return;
        }
        let Ok(read) = std::fs::read_dir(root) else {
            return;
        };
        for f in read.flatten() {
            if out.len() > 3500 {
                break;
            }
            let Ok(meta) = f.file_type() else {
                continue;
            };
            let path = f.path();
            if meta.is_dir() {
                scan(&path, depth + 1, source, out);
            } else if meta.is_file()
                && path
                    .extension()
                    .is_some_and(|s| s.eq_ignore_ascii_case("lnk"))
            {
                if let Some(stem) = path.file_stem() {
                    let name = stem.to_string_lossy().into_owned();
                    out.push(Found {
                        folded: name.to_lowercase(),
                        name,
                        path,
                        source,
                    });
                }
            }
        }
    }
    let mut found = Vec::new();
    let mut unique_roots = std::collections::HashSet::new();
    for (source, root) in roots.into_iter().enumerate() {
        if let Some(root) = root.filter(|root| unique_roots.insert(*root)) {
            scan(root, 0, source, &mut found);
        }
    }
    found.sort_by(|a, b| (&a.folded, a.source, &a.path).cmp(&(&b.folded, b.source, &b.path)));
    // Display names are not identities. Only coalesce the same lexical path.
    let mut paths = std::collections::HashSet::new();
    found.retain(|app| paths.insert(app.path.clone()));

    let mut result = Vec::with_capacity(found.len());
    for group in found.chunk_by(|a, b| a.folded == b.folded) {
        let mut source_counts = [0usize; 2];
        for app in group {
            source_counts[app.source] += 1;
        }
        let mut source_index = [0usize; 2];
        for app in group {
            let name = app.name.clone();
            let label = if group.len() == 1 {
                name.clone()
            } else {
                let source = ["当前用户", "所有用户"][app.source];
                if source_counts[app.source] == 1 {
                    format!("{name} · {source}")
                } else {
                    source_index[app.source] += 1;
                    format!("{name} · {source} {}", source_index[app.source])
                }
            };
            result.push(StartMenuApp {
                name,
                label,
                path: app.path.clone(),
            });
        }
    }
    result
}
pub(crate) fn physical_memory() -> Option<(u64, u64)> {
    let mut memory: MEMORYSTATUSEX = unsafe { std::mem::zeroed() };
    memory.dwLength = std::mem::size_of::<MEMORYSTATUSEX>() as u32;
    (unsafe { GlobalMemoryStatusEx(&mut memory) } != 0)
        .then_some((memory.ullAvailPhys, memory.ullTotalPhys))
}

pub fn system() -> (String, bool) {
    let mut own: PROCESS_MEMORY_COUNTERS = unsafe { std::mem::zeroed() };
    own.cb = std::mem::size_of::<PROCESS_MEMORY_COUNTERS>() as u32;
    let mib = 1_048_576;
    let memory = physical_memory();
    let has_working_set =
        unsafe { K32GetProcessMemoryInfo(GetCurrentProcess(), &mut own, own.cb) } != 0;
    let total = if let Some((available, total)) = memory {
        format!(
            "机器可用物理内存：{} MiB / {} MiB",
            available / mib,
            total / mib
        )
    } else {
        "无法读取系统内存".into()
    };
    let ours = if has_working_set {
        format!(
            "轻坞当前工作集：{:.1} MiB",
            own.WorkingSetSize as f64 / mib as f64
        )
    } else {
        "无法读取轻坞工作集".into()
    };
    let report = format!("{total}\n{ours}\n\n工作集是当前驻留页面，不是私有提交；打开本窗口也会改变读数。\n不包含浏览器或 Ollama。");
    (report, memory.is_some() || has_working_set)
}
pub use crate::core::supported_shortcut;
pub fn script_path(s: &Shortcut, exe_dir: &Path, config_dir: &Path) -> Res<PathBuf> {
    let (root, value) = if let Some(v) = s
        .path
        .strip_prefix("@app/")
        .or_else(|| s.path.strip_prefix("@app\\"))
    {
        (exe_dir, v)
    } else {
        (config_dir, s.path.as_str())
    };
    let path = Path::new(value);
    let absolute = path.is_absolute();
    if (absolute && value.starts_with(r"\\"))
        || (!absolute
            && path.components().any(|c| {
                !matches!(
                    c,
                    std::path::Component::Normal(_) | std::path::Component::CurDir
                )
            }))
    {
        return Err("快捷指令必须是本地文件；相对路径不能走出配置目录。".into());
    }
    let p = if absolute {
        path.to_owned()
    } else {
        root.join(path)
    };
    let final_path = p
        .canonicalize()
        .map_err(|_| format!("找不到指令文件：{}", p.display()))?;
    if !absolute && !final_path.starts_with(root.canonicalize().map_err(|e| e.to_string())?) {
        return Err("指令文件指向目录之外。".into());
    }
    let d = final_path.to_string_lossy();
    if d.starts_with(r"\\?\UNC\") || d.starts_with(r"\\.\") || !final_path.is_file() {
        return Err("只支持本地文件，不支持 UNC 或设备路径。".into());
    }
    if supported_shortcut(&final_path) {
        Ok(final_path)
    } else {
        Err("快捷指令支持本地 .ps1、.exe、.cmd 和 .bat。".into())
    }
}
fn decode_console(raw: &[u8]) -> String {
    if let Some(b) = raw.strip_prefix(&[0xff, 0xfe]) {
        return String::from_utf16_lossy(
            &b.as_chunks::<2>()
                .0
                .iter()
                .map(|v| u16::from_le_bytes(*v))
                .collect::<Vec<_>>(),
        );
    }
    let raw = raw.strip_prefix(&[0xef, 0xbb, 0xbf]).unwrap_or(raw);
    if let Ok(s) = std::str::from_utf8(raw) {
        return s.into();
    }
    // Windows command shells may return OEM text. Try the system OEM code page after UTF-8.
    unsafe {
        let n = MultiByteToWideChar(CP_OEMCP, 0, raw.as_ptr(), raw.len() as i32, null_mut(), 0);
        if n > 0 {
            let mut buf = vec![0u16; n as usize];
            let written = MultiByteToWideChar(
                CP_OEMCP,
                0,
                raw.as_ptr(),
                raw.len() as i32,
                buf.as_mut_ptr(),
                n,
            );
            if written > 0 {
                return String::from_utf16_lossy(&buf[..written as usize]);
            }
        }
    }
    String::from_utf8_lossy(raw).into_owned()
}

// Drain each pipe fairly on the existing process worker. A descendant can
// inherit a writer after the primary program exits; don't wait for EOF in
// that case, but don't throw away the bytes the primary program did write.
#[derive(Default)]
struct PipeOutput {
    bytes: Vec<u8>,
    truncated: bool,
    finished: bool,
    read_error: bool,
}

impl PipeOutput {
    fn poll(&mut self, pipe: &mut (impl Read + AsRawHandle)) -> bool {
        if self.finished {
            return false;
        }
        let mut available = 0;
        let ok = unsafe {
            PeekNamedPipe(
                pipe.as_raw_handle(),
                null_mut(),
                0,
                null_mut(),
                &mut available,
                null_mut(),
            )
        };
        if ok == 0 {
            let error = io::Error::last_os_error().raw_os_error();
            self.finished = true;
            self.read_error =
                !error.is_some_and(|n| n == ERROR_BROKEN_PIPE as i32 || n == ERROR_NO_DATA as i32);
            return false;
        }
        let mut buffer = [0u8; 8192];
        let budget = (available as usize).min(64 * 1024);
        let mut remaining = budget;
        while remaining != 0 {
            // This is the only reader. Never ask for bytes beyond the
            // available snapshot, even if another writer keeps its end open.
            let wanted = remaining.min(buffer.len());
            match pipe.read(&mut buffer[..wanted]) {
                Ok(0) => {
                    self.finished = true;
                    break;
                }
                Ok(n) => {
                    remaining -= n;
                    let keep = n.min(150_000usize.saturating_sub(self.bytes.len()));
                    self.bytes.extend_from_slice(&buffer[..keep]);
                    self.truncated |= keep < n;
                }
                Err(error) if error.kind() == io::ErrorKind::Interrupted => continue,
                Err(_) => {
                    self.finished = true;
                    self.read_error = true;
                    break;
                }
            }
        }
        remaining < budget
    }

    fn render(self, report_open_pipe: bool) -> String {
        let mut text = decode_console(&self.bytes);
        if self.truncated {
            text.push_str("\n［超出显示上限］");
        }
        if self.read_error {
            text.push_str("\n［部分输出无法读取］");
        } else if report_open_pipe && !self.finished {
            text.push_str("\n［输出通道尚未关闭；仅显示指令退出时已收到的内容］");
        }
        text
    }
}

pub fn script(s: &Shortcut, p: &Path, input: &str, stop: &AtomicBool) -> Res<String> {
    execute(p, &s.args, s.use_input.then_some(input), None, &[], stop)
}
pub fn save_plugin_state(root: &Path, value: &str) -> Res<()> {
    save_json(root, "plugins-enabled.json", value)
}
pub(crate) fn new_shortcut_history_id() -> Res<String> {
    let mut guid = windows_sys::core::GUID::from_u128(0);
    let result = unsafe { windows_sys::Win32::System::Com::CoCreateGuid(&mut guid) };
    if result < 0 {
        return Err("无法生成快捷指令历史标识。".into());
    }
    let suffix = u64::from_be_bytes(guid.data4);
    Ok(format!(
        "{:08x}{:04x}{:04x}{suffix:016x}",
        guid.data1, guid.data2, guid.data3
    ))
}

pub fn save_json(root: &Path, name: &str, value: &str) -> Res<()> {
    save_json_checked(root, name, value, || Ok(()))
}

pub(crate) fn save_json_checked(
    root: &Path,
    name: &str,
    value: &str,
    verify: impl FnOnce() -> Res<()>,
) -> Res<()> {
    use std::fs::OpenOptions;
    let stamp = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|t| t.as_nanos())
        .unwrap_or(0);
    let stage = root.join(format!("{name}.{}.{}.tmp", std::process::id(), stamp));
    let final_path = root.join(name);
    {
        let mut handle = OpenOptions::new()
            .write(true)
            .create_new(true)
            .open(&stage)
            .map_err(|e| e.to_string())?;
        if let Err(e) = handle
            .write_all(value.as_bytes())
            .and_then(|_| handle.sync_all())
        {
            drop(handle);
            let _ = std::fs::remove_file(&stage);
            return Err(e.to_string());
        }
    }
    if let Err(error) =
        verify().and_then(|()| std::fs::rename(&stage, &final_path).map_err(|e| e.to_string()))
    {
        let _ = std::fs::remove_file(&stage);
        return Err(error);
    }
    Ok(())
}
pub fn plugin_program(root: &Path, path: &Path) -> Res<PathBuf> {
    let base = root.canonicalize().map_err(|_| "找不到插件目录。")?;
    let full = root
        .join(path)
        .canonicalize()
        .map_err(|_| "找不到插件的可执行文件。")?;
    if !full.starts_with(&base) || !full.is_file() {
        return Err("插件程序必须在自己的目录内。".into());
    }
    if !matches!(
        full.extension()
            .and_then(|s| s.to_str())
            .map(str::to_ascii_lowercase)
            .as_deref(),
        Some("exe" | "ps1")
    ) {
        return Err("插件程序的实际路径不是支持的 EXE 或 PS1。".into());
    }
    Ok(full)
}
/// Resolve an EXE below the package root, and reject UNC, device and mapped
/// network paths even when the plug-in root itself is on such a volume.
pub fn plugin_window_program(root: &Path, relative: &Path) -> Res<PathBuf> {
    local_plugin_exe(root, relative)
}

pub(crate) fn local_plugin_exe(root: &Path, relative: &Path) -> Res<PathBuf> {
    let path = plugin_program(root, relative)?;
    if !path
        .extension()
        .and_then(|s| s.to_str())
        .is_some_and(|s| s.eq_ignore_ascii_case("exe"))
    {
        return Err("插件动作只支持本地 EXE。".into());
    }
    let disk = match path.components().next() {
        Some(Component::Prefix(p)) => match p.kind() {
            Prefix::Disk(letter) | Prefix::VerbatimDisk(letter) => letter,
            _ => return Err("插件不从网络或设备路径启动。".into()),
        },
        _ => return Err("插件需要本地磁盘路径。".into()),
    };
    if !is_local_drive(disk) {
        return Err("插件只从本地磁盘启动。".into());
    }
    Ok(path)
}

fn is_local_drive(disk: u8) -> bool {
    let drive_root = [u16::from(disk), b':' as u16, b'\\' as u16, 0];
    let drive_type = unsafe { GetDriveTypeW(PCWSTR(drive_root.as_ptr())) };
    // DRIVE_REMOVABLE, DRIVE_FIXED, DRIVE_CDROM, DRIVE_RAMDISK. Excludes
    // DRIVE_REMOTE (mapped network drive), UNKNOWN and NO_ROOT_DIR.
    matches!(drive_type, 2 | 3 | 5 | 6)
}

pub(crate) fn shortcut_files_on_local_drives(paths: &[PathBuf]) -> bool {
    // Only a drive-root metadata check, after an explicit action. Never open
    // these files, follow links, or normalize the captured paths for delivery.
    paths.iter().all(|path| {
        matches!(path.components().next(), Some(Component::Prefix(prefix))
            if matches!(prefix.kind(), Prefix::Disk(letter) | Prefix::VerbatimDisk(letter) if is_local_drive(letter)))
    })
}

// Handle-based path metadata, not a content fingerprint. Windows still
// opens the image by pathname at spawn.
#[derive(Clone, Copy, PartialEq, Eq)]
pub(crate) struct ExecutableIdentity {
    volume: u32,
    file_index: u64,
    length: u64,
    last_write: i64,
    change: i64,
}

impl ExecutableIdentity {
    pub(crate) fn file_key(&self) -> (u32, u64) {
        (self.volume, self.file_index)
    }
}

fn path_identity(file: &std::fs::File, error_context: &str) -> Res<ExecutableIdentity> {
    use windows_sys::Win32::Storage::FileSystem::{
        FileBasicInfo, GetFileInformationByHandle, GetFileInformationByHandleEx,
        BY_HANDLE_FILE_INFORMATION, FILE_BASIC_INFO,
    };

    let mut info: BY_HANDLE_FILE_INFORMATION = unsafe { std::mem::zeroed() };
    let mut basic: FILE_BASIC_INFO = unsafe { std::mem::zeroed() };
    let handle = file.as_raw_handle().cast();
    if unsafe {
        GetFileInformationByHandle(handle, &mut info) == 0
            || GetFileInformationByHandleEx(
                handle,
                FileBasicInfo,
                (&mut basic as *mut FILE_BASIC_INFO).cast(),
                std::mem::size_of::<FILE_BASIC_INFO>() as u32,
            ) == 0
    } {
        return Err(format!("{error_context}：{}", io::Error::last_os_error()));
    }
    let length = (u64::from(info.nFileSizeHigh) << 32) | u64::from(info.nFileSizeLow);
    Ok(ExecutableIdentity {
        volume: info.dwVolumeSerialNumber,
        file_index: (u64::from(info.nFileIndexHigh) << 32) | u64::from(info.nFileIndexLow),
        length,
        last_write: basic.LastWriteTime,
        change: basic.ChangeTime,
    })
}

pub(crate) fn plugin_path_identity(file: &std::fs::File) -> Res<ExecutableIdentity> {
    path_identity(file, "无法确认插件文件身份")
}

pub(crate) fn shortcut_program_identity(path: &Path) -> Res<ExecutableIdentity> {
    use std::os::windows::fs::OpenOptionsExt;
    use windows_sys::Win32::Storage::FileSystem::FILE_READ_ATTRIBUTES;

    let file = std::fs::OpenOptions::new()
        .access_mode(FILE_READ_ATTRIBUTES)
        .open(path)
        .map_err(|error| format!("无法核对指令程序：{error}"))?;
    path_identity(&file, "无法确认指令程序身份")
}

fn executable_identity(file: &std::fs::File) -> Res<ExecutableIdentity> {
    let identity = path_identity(file, "无法确认样例文件身份")?;
    if identity.length > 8 * 1024 * 1024 {
        return Err("网址拆解样例程序超过 8 MiB。".into());
    }
    Ok(identity)
}

pub(crate) fn sample_executable_identity(path: &Path) -> Res<ExecutableIdentity> {
    use std::os::windows::fs::OpenOptionsExt;
    use windows_sys::Win32::Storage::FileSystem::FILE_READ_ATTRIBUTES;

    let file = std::fs::OpenOptions::new()
        .access_mode(FILE_READ_ATTRIBUTES)
        .open(path)
        .map_err(|e| e.to_string())?;
    executable_identity(&file)
}

pub(crate) fn sample_fingerprint(
    path: &Path,
    expected: ExecutableIdentity,
    seed: &std::hash::RandomState,
) -> Res<u64> {
    use std::hash::{BuildHasher, Hasher};

    let mut file = std::fs::File::open(path).map_err(|e| e.to_string())?;
    let changed = "网址拆解样例文件已改变，请重新选择。";
    if executable_identity(&file)? != expected {
        return Err(changed.into());
    }
    let mut hasher = seed.build_hasher();
    let mut remaining = expected.length as usize;
    let mut buffer = [0; 32 * 1024];
    while remaining != 0 {
        let count = remaining.min(buffer.len());
        file.read_exact(&mut buffer[..count])
            .map_err(|e| e.to_string())?;
        hasher.write(&buffer[..count]);
        remaining -= count;
    }
    if executable_identity(&file)? != expected {
        return Err(changed.into());
    }
    Ok(hasher.finish())
}

#[cfg(test)]
#[test]
fn sample_fingerprint_detects_same_size_rewrite_and_same_path_replacement() {
    use std::fs::{self, FileTimes, OpenOptions};
    use std::hash::RandomState;

    let stem = format!(
        "QingDockFingerprint-{}-{}",
        std::process::id(),
        std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap()
            .as_nanos()
    );
    let root = std::env::temp_dir().join(stem);
    fs::create_dir(&root).unwrap();
    let path = root.join("url-inspect.exe");
    fs::write(&path, b"old sample").unwrap();
    let seed = RandomState::new();
    let before = sample_executable_identity(&path).unwrap();
    let digest = sample_fingerprint(&path, before, &seed).unwrap();

    let modified = fs::metadata(&path).unwrap().modified().unwrap();
    {
        let mut file = OpenOptions::new().write(true).open(&path).unwrap();
        file.write_all(b"new sample").unwrap();
        file.sync_all().unwrap();
        file.set_times(FileTimes::new().set_modified(modified))
            .unwrap();
    }
    let rewritten = sample_executable_identity(&path).unwrap();
    assert_eq!(rewritten.file_index, before.file_index);
    assert_eq!(rewritten.length, before.length);
    assert_ne!(sample_fingerprint(&path, rewritten, &seed).unwrap(), digest);
    assert_ne!(sample_fingerprint(&path, before, &seed).ok(), Some(digest));

    let replacement = root.join("replacement.exe");
    fs::write(&replacement, b"new sample").unwrap();
    fs::rename(&replacement, &path).unwrap();
    assert!(sample_fingerprint(&path, rewritten, &seed).is_err());
    fs::remove_dir_all(root).unwrap();
}

const GUI_OS_ENV: &[&str] = &[
    "SystemRoot",
    "WINDIR",
    "SystemDrive",
    "COMSPEC",
    "USERPROFILE",
    "APPDATA",
    "LOCALAPPDATA",
    "PROGRAMDATA",
    "TEMP",
    "TMP",
    "ProgramFiles",
    "ProgramFiles(x86)",
    "ProgramW6432",
];

fn window_command(path: &Path, args: &[String], secret_env: &[String]) -> Res<Command> {
    let mut command = Command::new(path);
    command.env_clear();
    for &key in GUI_OS_ENV {
        if secret_env
            .iter()
            .any(|secret| secret.eq_ignore_ascii_case(key))
        {
            continue;
        }
        if let Some(value) = std::env::var_os(key) {
            command.env(key, value);
        }
    }
    command
        .current_dir(path.parent().ok_or("插件程序无父目录。")?)
        .args(args)
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .creation_flags(CREATE_NO_WINDOW);
    Ok(command)
}

/// Launch the verified EXE without a shell or a supervised job. A GUI's own
/// top-level window, taskbar entry, single-instance policy and lifetime remain
/// its responsibility. Dropping Child does not terminate it.
pub fn launch_plugin_window(path: &Path, args: &[String], secret_env: &[String]) -> Res<()> {
    window_command(path, args, secret_env)?
        .spawn()
        .map(drop)
        .map_err(|e| format!("无法打开插件窗口：{e}"))
}

fn dos_path(p: &Path) -> Res<String> {
    let raw = p.to_str().ok_or("无法转换脚本路径。")?;
    if raw.starts_with(r"\\?\UNC\") || raw.starts_with(r"\\.\") {
        return Err("不支持网络或设备脚本路径。".into());
    }
    Ok(raw.strip_prefix(r"\\?\").unwrap_or(raw).to_string())
}
fn validate_batch_literals(file: &str, args: &[String]) -> Res<()> {
    if std::iter::once(file)
        .chain(args.iter().map(String::as_str))
        .any(|value| {
            value.chars().any(|c| {
                c.is_control() || matches!(c, '"' | '%' | '!' | '&' | '|' | '<' | '>' | '^')
            })
        })
    {
        return Err("批处理的路径或静态参数带有命令行特殊字符。复杂参数请改用 PS1 / EXE，选区文本不要放在参数里。".into());
    }
    Ok(())
}
pub fn execute(
    p: &Path,
    args: &[String],
    env_input: Option<&str>,
    stdin: Option<Vec<u8>>,
    secret_env: &[String],
    stop: &AtomicBool,
) -> Res<String> {
    let child = spawn_process(p, args, env_input, stdin.is_some(), secret_env)?;
    collect_process(child, stdin, stop)
}

pub(crate) const SHORTCUT_FILES_JSON_MAX_UNITS: usize = 4096;
const SHORTCUT_FILES_ENV: &str = "QINGDOCK_FILES_JSON";

enum ProcessInput<'a> {
    Text(Option<&'a str>),
    ShortcutFiles(&'a str),
}

pub(crate) fn spawn_process(
    p: &Path,
    args: &[String],
    env_input: Option<&str>,
    has_stdin: bool,
    secret_env: &[String],
) -> Res<Child> {
    process_command(
        p,
        args,
        ProcessInput::Text(env_input),
        has_stdin,
        secret_env,
    )?
    .spawn()
    .map_err(|e| format!("无法启动指令：{e}"))
}

pub(crate) fn spawn_file_shortcut(
    p: &Path,
    args: &[String],
    json: &str,
    secret_env: &[String],
) -> Res<Child> {
    process_command(
        p,
        args,
        ProcessInput::ShortcutFiles(json),
        false,
        secret_env,
    )?
    .spawn()
    .map_err(|e| format!("无法启动指令：{e}"))
}

fn process_command(
    p: &Path,
    args: &[String],
    input: ProcessInput<'_>,
    has_stdin: bool,
    secret_env: &[String],
) -> Res<Command> {
    if let ProcessInput::ShortcutFiles(json) = &input {
        if !core::supported_file_shortcut(p)
            || has_stdin
            || json.is_empty()
            || json.contains('\0')
            || json.encode_utf16().count() > SHORTCUT_FILES_JSON_MAX_UNITS
        {
            return Err("文件输入只能交给本地 PS1 或 EXE，且不得超过传入上限。".into());
        }
    }
    let ext = p
        .extension()
        .and_then(|x| x.to_str())
        .unwrap_or("")
        .to_ascii_lowercase();
    let root = || {
        std::env::var_os("SystemRoot")
            .map(PathBuf::from)
            .ok_or("无法找到 Windows 路径。")
    };
    let mut cmd = match ext.as_str() {
        "ps1" => {
            let mut c =
                Command::new(root()?.join("System32/WindowsPowerShell/v1.0/powershell.exe"));
            let file = dos_path(p)?;
            c.args(["-NoLogo", "-NoProfile", "-NonInteractive", "-File"])
                .arg(&file)
                .args(args);
            c
        }
        "cmd" | "bat" => {
            let file = dos_path(p)?;
            validate_batch_literals(&file, args)?;
            // Current Rust std detects .cmd/.bat and handles Windows cmd quoting.
            // Never use raw_arg here; matched content is passed separately via env/stdin.
            let mut c = Command::new(&file);
            c.args(args);
            c
        }
        "exe" => {
            let mut c = Command::new(p);
            c.args(args);
            c
        }
        _ => return Err("不是支持的本地程序。".into()),
    };
    for key in secret_env {
        cmd.env_remove(key);
    }
    // Absent data must not inherit leftover values of either reserved name.
    cmd.env_remove("QINGDOCK_INPUT")
        .env_remove(SHORTCUT_FILES_ENV);
    match input {
        ProcessInput::Text(Some(value)) => {
            cmd.env("QINGDOCK_INPUT", value);
        }
        ProcessInput::ShortcutFiles(json) => {
            cmd.env(SHORTCUT_FILES_ENV, json);
        }
        ProcessInput::Text(None) => {}
    }
    cmd.current_dir(p.parent().ok_or("指令无父目录。")?)
        .stdin(if has_stdin {
            Stdio::piped()
        } else {
            Stdio::null()
        })
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .creation_flags(0x08000000);
    Ok(cmd)
}

const PROCESS_CANCELLED: &str = "指令已取消。其另行启动的进程不一定退出。";
const PROCESS_TIMED_OUT: &str = "指令执行超时。其另行启动的进程不一定退出。";

pub(crate) fn collect_process(
    child: Child,
    stdin: Option<Vec<u8>>,
    stop: &AtomicBool,
) -> Res<String> {
    collect_process_with_deadline(child, stdin, stop, |elapsed| {
        elapsed > Duration::from_secs(60)
    })
}

fn collect_process_with_deadline(
    mut child: Child,
    stdin: Option<Vec<u8>>,
    stop: &AtomicBool,
    mut timed_out: impl FnMut(Duration) -> bool,
) -> Res<String> {
    if stop.load(Ordering::Acquire) {
        let _ = child.kill();
        let _ = child.wait();
        return Err(PROCESS_CANCELLED.into());
    }
    if let (Some(mut pipe), Some(data)) = (child.stdin.take(), stdin) {
        thread::spawn(move || {
            let _ = pipe.write_all(&data);
        });
    }
    let mut out = child.stdout.take().unwrap();
    let mut err = child.stderr.take().unwrap();
    let (mut captured_out, mut captured_err) = (PipeOutput::default(), PipeOutput::default());
    let started = Instant::now();
    let outcome = loop {
        let reason = if stop.load(Ordering::Relaxed) {
            Some(PROCESS_CANCELLED)
        } else if timed_out(started.elapsed()) {
            Some(PROCESS_TIMED_OUT)
        } else {
            None
        };
        if let Some(reason) = reason {
            let _ = child.kill();
            let _ = child.wait();
            // Only report what we already read. Descendants may still own a writer.
            break Err(reason);
        }
        let stdout_progress = captured_out.poll(&mut out);
        let stderr_progress = captured_err.poll(&mut err);
        if let Some(status) = child.try_wait().map_err(|e| e.to_string())? {
            // Collect anything written since the last poll. A second peek
            // distinguishes an open pipe from buffered output followed by EOF.
            for _ in 0..2 {
                captured_out.poll(&mut out);
                captured_err.poll(&mut err);
            }
            break Ok(status);
        }
        if !stdout_progress && !stderr_progress {
            thread::sleep(Duration::from_millis(15));
        }
    };
    let mut stdout = captured_out.render(outcome.is_ok());
    let stderr = captured_err.render(outcome.is_ok());
    if !stderr.is_empty() {
        stdout.push_str("\n[stderr]\n");
        stdout.push_str(&stderr);
    }
    let status = match outcome {
        Ok(status) => status,
        Err(reason) if stdout.is_empty() => return Err(reason.into()),
        Err(reason) => return Err(format!("{reason}\n\n［未完成的输出］\n{stdout}")),
    };
    let report = format!(
        "退出码：{}\n\n{}",
        status
            .code()
            .map(|n| n.to_string())
            .unwrap_or_else(|| "?".into()),
        stdout
    );
    if status.success() {
        Ok(report)
    } else {
        Err(report)
    }
}

struct Clip;
impl Drop for Clip {
    fn drop(&mut self) {
        unsafe {
            CloseClipboard();
        }
    }
}
fn clip(owner: HWND) -> Res<Clip> {
    if unsafe { OpenClipboard(owner) } == 0 {
        Err("剪贴板暂时被其他程序占用。".into())
    } else {
        Ok(Clip)
    }
}
fn read_format(f: u32, limit: usize, trunc: bool) -> Res<Vec<u8>> {
    unsafe {
        let h = GetClipboardData(f);
        if h.is_null() {
            return Err("无法读取剪贴板数据。".into());
        }
        let full = GlobalSize(h);
        if full == 0 || (full > limit && !trunc) {
            return Err("剪贴板数据过大或无法安全保存。".into());
        }
        let p = GlobalLock(h);
        if p.is_null() {
            return Err("无法锁定剪贴板内容。".into());
        }
        let data = std::slice::from_raw_parts(p.cast::<u8>(), full.min(limit)).to_vec();
        GlobalUnlock(h);
        Ok(data)
    }
}
fn put_formats(data: &[(u32, Vec<u8>)]) -> Res<()> {
    put_formats_if_current(data, || true)
}

fn put_formats_if_current(data: &[(u32, Vec<u8>)], is_current: impl FnOnce() -> bool) -> Res<()> {
    let mut handles: Vec<(u32, *mut c_void)> = vec![];
    let result = (|| unsafe {
        for (f, buf) in data {
            let h = GlobalAlloc(GMEM_MOVEABLE, buf.len());
            if h.is_null() {
                return Err("无法分配剪贴板内存。".into());
            }
            handles.push((*f, h));
            let p = GlobalLock(h);
            if p.is_null() {
                return Err("无法写入剪贴板。".into());
            }
            std::ptr::copy_nonoverlapping(buf.as_ptr(), p.cast(), buf.len());
            GlobalUnlock(h);
        }
        if !is_current() {
            return Err("选区已改变，没有复制旧内容。".into());
        }
        if EmptyClipboard() == 0 {
            return Err("无法清空剪贴板。".into());
        }
        for (f, h) in handles.iter_mut() {
            if SetClipboardData(*f, *h).is_null() {
                return Err("剪贴板写入失败。".into());
            }
            *h = null_mut();
        }
        Ok(())
    })();
    for (_, h) in handles {
        if !h.is_null() {
            unsafe {
                GlobalFree(h);
            }
        }
    }
    result
}
pub fn copy(h: HWND, s: &str) -> Res<()> {
    let _c = clip(h)?;
    let b = wide(s).into_iter().flat_map(u16::to_le_bytes).collect();
    put_formats(&[(13, b)])
}
/// Do not let a delayed write replace a more recent explicit clipboard action.
pub fn copy_if_unchanged(
    h: HWND,
    s: &str,
    expected_sequence: u32,
    is_current: impl Fn() -> bool,
) -> Res<()> {
    if !is_current() {
        return Err("选区已改变，没有复制旧内容。".into());
    }
    let _c = clip(h)?;
    if expected_sequence == 0 || unsafe { GetClipboardSequenceNumber() } != expected_sequence {
        return Err("剪贴板已变化，没有覆盖新内容。".into());
    }
    let b = wide(s).into_iter().flat_map(u16::to_le_bytes).collect();
    put_formats_if_current(&[(13, b)], is_current)
}

#[derive(PartialEq, Eq)]
enum ClipChange {
    Pending,
    OriginalApp,
    OtherWriter,
}
fn clipboard_change(
    before: u32,
    observed: u32,
    locked: u32,
    expected_pid: u32,
    writer_pid: u32,
) -> ClipChange {
    if observed == before {
        ClipChange::Pending
    } else if observed != locked || expected_pid == 0 || expected_pid != writer_pid {
        ClipChange::OtherWriter
    } else {
        ClipChange::OriginalApp
    }
}
fn non_blank_selection(text: String) -> Option<String> {
    (!text.trim().is_empty()).then_some(text)
}

const INCOMPLETE_SELECTION: &str = "未能完整读取选区。";

fn decode_copied_selection(data: &[u8]) -> Res<(Option<String>, bool)> {
    let mut text = Vec::new();
    for bytes in data.chunks_exact(2).take(core::MAX_TEXT + 1) {
        let unit = u16::from_le_bytes([bytes[0], bytes[1]]);
        if unit == 0 {
            // CF_UNICODETEXT is NUL-terminated; GlobalSize may include padding.
            let text = String::from_utf16(&text).map_err(|_| INCOMPLETE_SELECTION)?;
            let text = non_blank_selection(text);
            let confirmed_empty = text.is_none();
            return Ok((text, confirmed_empty));
        }
        if text.len() == core::MAX_TEXT {
            break;
        }
        text.push(unit);
    }
    Err(INCOMPLETE_SELECTION.into())
}

// Call while holding the clipboard open to prevent interleaving restoration with another write.
fn read_and_restore_text(prev: &[(u32, Vec<u8>)]) -> Res<(Option<String>, bool)> {
    let new = read_format(13, (core::MAX_TEXT + 1) * 2, true);
    put_formats(prev)?;
    decode_copied_selection(&new?)
}

enum Selection {
    Found(String),
    Empty, // An empty observation, not proof that the active selection is empty.
    ConfirmedEmpty,
    Password,
    Unsupported,
    RangeUnavailable,
    Incomplete,
    FocusUnverified,
    DocumentUnreadable(DocumentReadIssue),
    DocumentEmbeddedObject,
    TimedOut,
    Unknown,
    Busy,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum DocumentReadIssue {
    FocusUnverified,
    InterfaceUnavailable,
    RangeUnverified,
    EmbeddedObject,
    BudgetEnded,
}

const DOCUMENT_INTERFACE_UNAVAILABLE: &str = "未取得同一文档的兼容选区接口。";
const DOCUMENT_RANGE_UNVERIFIED: &str = "未能核实文档的文字范围。";
const DOCUMENT_EMBEDDED_OBJECT: &str = "接口返回对象占位符，选区未核实。";

/// These are this broker's fixed outcomes from a normal, initially attested
/// Document. A protected, unknown or focus-unverified source cannot opt in.
pub(crate) fn document_failure_allows_manual_recovery(error: &str) -> bool {
    matches!(
        error,
        DOCUMENT_INTERFACE_UNAVAILABLE | DOCUMENT_RANGE_UNVERIFIED | DOCUMENT_EMBEDDED_OBJECT
    )
}

// This classification reports only outcomes already known to the original
// request; it does not query, log or retry the provider.
fn selection_unavailable(selection: &Selection, fallback: bool) -> &'static str {
    match selection {
        Selection::Busy => "上次选区读取尚未结束。",
        Selection::TimedOut => "读取选区超时。",
        Selection::Unsupported => "本次未取得文本选区接口。",
        Selection::RangeUnavailable => "应用未返回可读的选区范围。",
        Selection::Incomplete => INCOMPLETE_SELECTION,
        Selection::Empty => "未确认选区，请在原窗口重选后再呼出。",
        Selection::FocusUnverified => "无法确认选区的焦点来源。",
        Selection::DocumentUnreadable(issue) => match issue {
            DocumentReadIssue::FocusUnverified => "未能确认同一文档的焦点。",
            DocumentReadIssue::InterfaceUnavailable => DOCUMENT_INTERFACE_UNAVAILABLE,
            DocumentReadIssue::RangeUnverified => DOCUMENT_RANGE_UNVERIFIED,
            DocumentReadIssue::EmbeddedObject => DOCUMENT_EMBEDDED_OBJECT,
            DocumentReadIssue::BudgetEnded => "读取选区超时。",
        },
        Selection::DocumentEmbeddedObject => DOCUMENT_EMBEDDED_OBJECT,
        _ if fallback => "无法确认选区。未向原应用发送复制。",
        _ => "没有可读选区。",
    }
}

// Only the first owned WPF smoke capture supplies this observer. It records
// stages of calls already made by that request, never their data or raw errors.
macro_rules! smoke_uia_codes {
    ($name:ident { $($value:ident),+ $(,)? }) => {
        #[derive(Clone, Copy)]
        #[repr(u8)]
        enum $name { $($value),+ }
        impl $name {
            fn name(value: u8) -> &'static str {
                match value { $(v if v == Self::$value as u8 => stringify!($value),)+ _ => "Invalid" }
            }
        }
    };
}

smoke_uia_codes!(SmokeUiaStage {
    Unseen,
    Admission,
    DispatchThread,
    NativeFocusBefore,
    ComInit,
    Automation,
    UiaFocus,
    Ancestry,
    TextPattern,
    GetSelection,
    ReadRanges,
    UiaFocusRecheck,
    ComCleanup,
    NativeFocusAfter,
});
smoke_uia_codes!(SmokeUiaOutcome {
    NoReceipt,
    LeaseBusy,
    SpawnFailed,
    Timeout,
    Disconnected,
    FocusChanged,
    Found,
    Empty,
    Password,
    Unsupported,
    Unknown,
    UnverifiedEmpty,
});

impl SmokeUiaOutcome {
    fn selected(selected: &Selection) -> Self {
        match selected {
            Selection::Found(_) => Self::Found,
            Selection::Empty => Self::UnverifiedEmpty,
            Selection::ConfirmedEmpty => Self::Empty,
            Selection::Password => Self::Password,
            Selection::Unsupported => Self::Unsupported,
            Selection::TimedOut => Self::Timeout,
            Selection::Unknown
            | Selection::FocusUnverified
            | Selection::RangeUnavailable
            | Selection::Incomplete
            | Selection::DocumentUnreadable(_)
            | Selection::DocumentEmbeddedObject => Self::Unknown,
            Selection::Busy => Self::LeaseBusy,
        }
    }
}

#[derive(Default)]
pub(crate) struct SmokeUiaTrace {
    // During dispatch only the caller writes here, then only its UIA worker.
    // Low byte: most recent stage, next two: provider candidate phase/class.
    worker: AtomicU32,
    // One waiter snapshot: elapsed milliseconds, worker state, waiter class.
    receipt: AtomicU64,
}

impl SmokeUiaTrace {
    fn mark(trace: Option<&Self>, phase: SmokeUiaStage) {
        if let Some(trace) = trace {
            let worker = trace.worker.load(Ordering::Relaxed);
            trace
                .worker
                .store((worker & !0xff) | phase as u32, Ordering::Release);
        }
    }

    fn candidate(&self, outcome: SmokeUiaOutcome) {
        let phase = self.worker.load(Ordering::Relaxed) & 0xff;
        self.worker.store(
            ((outcome as u32) << 16) | (phase << 8) | phase,
            Ordering::Release,
        );
    }

    fn receive(&self, outcome: SmokeUiaOutcome, waited: Option<Duration>) {
        let worker = self.worker.load(Ordering::Acquire);
        // The encoded wait is 0 when no wait was started, otherwise ms + 1.
        let elapsed = waited.map_or(0, |time| {
            time.as_millis().min(u16::MAX as u128 - 1) as u64 + 1
        });
        self.receipt.store(
            (elapsed << 32) | (u64::from(worker) << 8) | outcome as u64,
            Ordering::Release,
        );
    }

    pub(crate) fn has_receipt(&self) -> bool {
        self.receipt.load(Ordering::Acquire) != 0
    }

    pub(crate) fn summary(&self) -> String {
        let receipt = self.receipt.load(Ordering::Acquire);
        let worker = if receipt == 0 {
            self.worker.load(Ordering::Acquire)
        } else {
            (receipt as u32) >> 8
        };
        let elapsed_ms = (receipt >> 32).checked_sub(1);
        format!(
            "wait={} elapsed_ms={elapsed_ms:?} phase={} candidate={} candidate_phase={}",
            SmokeUiaOutcome::name(receipt as u8),
            SmokeUiaStage::name(worker as u8),
            SmokeUiaOutcome::name((worker >> 16) as u8),
            SmokeUiaStage::name((worker >> 8) as u8)
        )
    }
}

#[cfg(test)]
#[test]
fn smoke_uia_receipt_keeps_wait_phase_if_the_worker_later_completes() {
    let trace = SmokeUiaTrace::default();
    SmokeUiaTrace::mark(Some(&trace), SmokeUiaStage::ReadRanges);
    trace.receive(SmokeUiaOutcome::Timeout, Some(Duration::from_millis(650)));
    trace.candidate(SmokeUiaOutcome::Found);
    SmokeUiaTrace::mark(Some(&trace), SmokeUiaStage::ComCleanup);
    assert_eq!(trace.summary(),
        "wait=Timeout elapsed_ms=Some(650) phase=ReadRanges candidate=NoReceipt candidate_phase=Unseen");

    let finished = SmokeUiaTrace::default();
    SmokeUiaTrace::mark(Some(&finished), SmokeUiaStage::UiaFocus);
    finished.candidate(SmokeUiaOutcome::Unknown);
    SmokeUiaTrace::mark(Some(&finished), SmokeUiaStage::ComCleanup);
    finished.receive(SmokeUiaOutcome::Disconnected, Some(Duration::ZERO));
    assert_eq!(finished.summary(),
        "wait=Disconnected elapsed_ms=Some(0) phase=ComCleanup candidate=Unknown candidate_phase=UiaFocus");
}

fn scoped_text_selection(candidates: impl IntoIterator<Item = (bool, Selection)>) -> Selection {
    let mut empty = false;
    let mut unknown = false;
    let mut range_unavailable = false;
    for (at_text_boundary, candidate) in candidates {
        match candidate {
            // An empty passive descendant (e.g., a text run) cannot disprove
            // selection on its containing document. An editor/document can.
            Selection::Empty | Selection::ConfirmedEmpty if !at_text_boundary => empty = true,
            Selection::Unsupported if !at_text_boundary => {}
            Selection::Unknown if !at_text_boundary => unknown = true,
            Selection::RangeUnavailable if !at_text_boundary => range_unavailable = true,
            result => return result,
        }
    }
    if unknown {
        Selection::Unknown
    } else if range_unavailable {
        Selection::RangeUnavailable
    } else if empty {
        Selection::Empty
    } else {
        Selection::Unsupported
    }
}

unsafe fn text_pattern_selection(
    el: &IUIAutomationElement,
    trace: Option<&SmokeUiaTrace>,
) -> Selection {
    SmokeUiaTrace::mark(trace, SmokeUiaStage::TextPattern);
    let Ok(pattern): Result<IUIAutomationTextPattern, _> =
        el.GetCurrentPatternAs(UIA_TextPatternId)
    else {
        return Selection::Unsupported;
    };
    SmokeUiaTrace::mark(trace, SmokeUiaStage::GetSelection);
    let Ok(ranges) = pattern.GetSelection() else {
        return Selection::RangeUnavailable;
    };
    SmokeUiaTrace::mark(trace, SmokeUiaStage::ReadRanges);
    let Ok(count) = ranges.Length() else {
        return Selection::RangeUnavailable;
    };
    bounded_uia_selection(count, |i, limit| {
        ranges
            .GetElement(i)
            .and_then(|r| r.GetText(limit as i32))
            .ok()
    })
}

fn bounded_uia_selection<T: std::ops::Deref<Target = [u16]>>(
    count: i32,
    mut read: impl FnMut(i32, usize) -> Option<T>,
) -> Selection {
    if !(0..=64).contains(&count) {
        return Selection::Incomplete;
    }
    let mut text = String::new();
    let mut remaining = core::MAX_TEXT;
    for i in 0..count {
        let Some(part) = read(i, remaining) else {
            // Preserve the existing fallback for an unavailable first range.
            // Once any range was read, a failure means the group is incomplete.
            return if i == 0 {
                Selection::RangeUnavailable
            } else {
                Selection::Incomplete
            };
        };
        let len = part.len();
        // A filled bounded request cannot establish the end of the range.
        // Count UTF-16 units across ranges, not Rust scalar values.
        if len >= remaining || part.contains(&0) {
            return Selection::Incomplete;
        }
        let Ok(decoded) = String::from_utf16(&part) else {
            return Selection::Incomplete;
        };
        remaining -= len;
        text.push_str(&decoded);
    }
    // Chromium triple-click across user-select:none controls can expose an
    // overshot UIA range containing U+FFFC object placeholders and adjacent
    // unselected UI text. Fail closed like exact_ia2_range_text instead of
    // handing unverified text to actions.
    if text.contains('\u{fffc}') {
        return Selection::DocumentUnreadable(DocumentReadIssue::EmbeddedObject);
    }
    match non_blank_selection(text) {
        Some(selected) => Selection::Found(selected),
        None => Selection::ConfirmedEmpty,
    }
}

fn bind_complete_empty(focus_bound: bool) -> Selection {
    if focus_bound {
        Selection::ConfirmedEmpty
    } else {
        Selection::Empty
    }
}

#[cfg(test)]
#[test]
fn complete_empty_proof_requires_a_complete_read_and_the_original_text_scope() {
    assert!(matches!(
        bounded_uia_selection::<Vec<u16>>(0, |_, _| panic!("unexpected range")),
        Selection::ConfirmedEmpty
    ));
    assert!(matches!(
        bounded_uia_selection(1, |_, _| Some(" \t".encode_utf16().collect::<Vec<_>>())),
        Selection::ConfirmedEmpty
    ));
    assert!(matches!(
        scoped_text_selection([(false, Selection::ConfirmedEmpty)]),
        Selection::Empty
    ));
    assert!(matches!(
        scoped_text_selection([(true, Selection::ConfirmedEmpty)]),
        Selection::ConfirmedEmpty
    ));
    assert!(matches!(bind_complete_empty(false), Selection::Empty));
    assert!(matches!(
        bind_complete_empty(true),
        Selection::ConfirmedEmpty
    ));
}

#[cfg(test)]
#[test]
fn bounded_uia_rejects_omitted_ranges_full_budget_and_failed_suffix() {
    for count in [-1, 65] {
        assert!(matches!(
            bounded_uia_selection::<Vec<u16>>(count, |_, _| panic!("read an incomplete group")),
            Selection::Incomplete
        ));
    }
    assert!(
        matches!(bounded_uia_selection(64, |i, _| Some(vec![if i == 63 { b'z' } else { b'x' } as u16])),
        Selection::Found(text) if text == format!("{}z", "x".repeat(63)))
    );
    for unit in [32, b'x' as u16] {
        for extra in [0, 1] {
            assert!(matches!(
                bounded_uia_selection(1, |_, limit| Some(vec![unit; limit + extra])),
                Selection::Incomplete
            ));
        }
    }
    assert!(matches!(
        bounded_uia_selection(2, |i, _| (i == 0).then(|| vec![b'x' as u16])),
        Selection::Incomplete
    ));
    assert!(matches!(
        bounded_uia_selection::<Vec<u16>>(1, |_, _| None),
        Selection::RangeUnavailable
    ));
    for malformed in [vec![0xd800], vec![b'x' as u16, 0, b'y' as u16]] {
        assert!(matches!(
            bounded_uia_selection(1, |_, _| Some(malformed.clone())),
            Selection::Incomplete
        ));
    }
    let candidates =
        std::iter::once((false, Selection::Incomplete)).chain(std::iter::once_with(|| {
            panic!("replaced an incomplete capture with an ancestor")
        }));
    assert!(matches!(
        scoped_text_selection(candidates),
        Selection::Incomplete
    ));
}

#[cfg(test)]
#[test]
fn bounded_uia_joins_complete_ranges_with_verbatim_utf16() {
    let parts = [" 甲🦊\r\n", "乙\t "].map(|part| part.encode_utf16().collect::<Vec<_>>());
    let selected = bounded_uia_selection(2, |i, limit| {
        assert_eq!(
            limit,
            core::MAX_TEXT - if i == 0 { 0 } else { parts[0].len() }
        );
        Some(parts[i as usize].as_slice())
    });
    assert!(matches!(selected, Selection::Found(text) if text == " 甲🦊\r\n乙\t "));
}

#[cfg(test)]
#[test]
fn copied_selection_requires_a_terminator_within_the_budget_and_valid_utf16() {
    let encode = |units: &[u16]| {
        units
            .iter()
            .copied()
            .flat_map(u16::to_le_bytes)
            .collect::<Vec<_>>()
    };
    let exact = " 甲🦊\r\n乙\t ";
    assert_eq!(
        decode_copied_selection(&encode(&wide(exact))),
        Ok((Some(exact.into()), false))
    );
    assert_eq!(
        decode_copied_selection(&[b' ', 0, b'\t', 0, 0, 0]),
        Ok((None, true))
    );
    assert_eq!(decode_copied_selection(&[0, 0]), Ok((None, true)));
    assert_eq!(
        decode_copied_selection(&[b'x', 0, 0, 0, 0xff]),
        Ok((Some("x".into()), false))
    );
    for malformed in [
        &[][..],
        &[b' ', 0, b'\t', 0],
        &[b'x', 0, 0],
        &[0, 0xd8, 0, 0],
    ] {
        assert_eq!(
            decode_copied_selection(malformed),
            Err(INCOMPLETE_SELECTION.into())
        );
    }
    let mut units = vec![b'x' as u16; core::MAX_TEXT + 1];
    units.push(0);
    assert_eq!(
        decode_copied_selection(&encode(&units)),
        Err(INCOMPLETE_SELECTION.into())
    );
    units[core::MAX_TEXT] = 0;
    assert_eq!(
        decode_copied_selection(&encode(&units)),
        Ok((Some("x".repeat(core::MAX_TEXT)), false))
    );
}

fn access_budget_open(deadline: Option<Instant>) -> bool {
    deadline.is_none_or(|deadline| Instant::now() < deadline)
}

// Browser content can sit dozens of raw UIA nodes below the window provider.
const MAX_UIA_FOCUS_ANCESTORS: usize = 96;

unsafe fn focused_path(
    automation: &IUIAutomation,
    source: HWND,
    focused: &IUIAutomationElement,
    deadline: Option<Instant>,
) -> Result<(Vec<IUIAutomationElement>, HWND), Selection> {
    if !access_budget_open(deadline) {
        return Err(Selection::TimedOut);
    }
    let root = automation
        .ElementFromHandle(windows::Win32::Foundation::HWND(source))
        .map_err(|_| Selection::Unknown)?;
    if !access_budget_open(deadline) {
        return Err(Selection::TimedOut);
    }
    let walker = automation.RawViewWalker().map_err(|_| Selection::Unknown)?;
    let mut path = Vec::new();
    let mut current = focused.clone();
    let mut nearest_window: HWND = null_mut();
    // The focus element may not have a HWND (e.g. a text run inside a web
    // document). Prove it belongs to the captured foreground window before
    // reading a single range. Never search sibling trees, tabs or the pointer.
    for _ in 0..MAX_UIA_FOCUS_ANCESTORS {
        if !access_budget_open(deadline) {
            return Err(Selection::TimedOut);
        }
        let hwnd = current
            .CurrentNativeWindowHandle()
            .map_err(|_| Selection::Unknown)?
            .0;
        if !hwnd.is_null() && GetAncestor(hwnd, GA_ROOT) != source {
            return Err(Selection::Unknown);
        }
        if !access_budget_open(deadline) {
            return Err(Selection::TimedOut);
        }
        if current
            .CurrentIsPassword()
            .map_err(|_| Selection::Unknown)?
            .as_bool()
        {
            return Err(Selection::Password);
        }
        if !access_budget_open(deadline) {
            return Err(Selection::TimedOut);
        }
        let is_root = automation
            .CompareElements(&current, &root)
            .map_err(|_| Selection::Unknown)?
            .as_bool();
        if !access_budget_open(deadline) {
            return Err(Selection::TimedOut);
        }
        if nearest_window.is_null() && (!is_root || path.is_empty()) {
            nearest_window = hwnd;
        }
        if is_root {
            // Don't read selection from the generic window root unless it
            // actually holds keyboard focus.
            if path.is_empty() {
                path.push(current);
            }
            return Ok((path, nearest_window));
        }
        let parent = walker
            .GetParentElement(&current)
            .map_err(|_| Selection::Unknown)?;
        path.push(current);
        current = parent;
    }
    Err(Selection::Unknown)
}

// Same-object UIA -> native MSAA -> IA2 bridge, not MSAA object selection.
// Interface IDs and the vtable prefix below follow the BSD IA2 IDL:
// https://github.com/chromium/chromium/blob/d6d648b6dc54c1c78936dc506e5ccebe23cee7a3/third_party/iaccessible2/ia2_api_all.idl#L2576-L2817
#[repr(transparent)]
#[derive(Clone)]
struct Ia2Object(IUnknown);
unsafe impl Interface for Ia2Object {
    type Vtable = IUnknown_Vtbl; // Only IUnknown methods are needed on IAccessible2 itself.
    const IID: GUID = GUID::from_u128(0xe89f726e_c4f4_4c19_bb19_b647d7fa8478);
}

#[repr(transparent)]
#[derive(Clone)]
struct Ia2Text(IUnknown);
unsafe impl Interface for Ia2Text {
    type Vtable = Ia2TextVtable;
    const IID: GUID = GUID::from_u128(0x24fd2ffb_3aad_4a08_8335_a3ad89c0fb4b);
}
type Ia2This = *mut c_void;

#[repr(C)]
struct Ia2TextVtable {
    base: IUnknown_Vtbl,
    _add_selection: unsafe extern "system" fn(Ia2This, i32, i32) -> HRESULT,
    _attributes: unsafe extern "system" fn(Ia2This, i32, *mut i32, *mut i32, *mut BSTR) -> HRESULT,
    _caret_offset: unsafe extern "system" fn(Ia2This, *mut i32) -> HRESULT,
    _character_extents: unsafe extern "system" fn(
        Ia2This,
        i32,
        i32,
        *mut i32,
        *mut i32,
        *mut i32,
        *mut i32,
    ) -> HRESULT,
    selection_count: unsafe extern "system" fn(Ia2This, *mut i32) -> HRESULT,
    _offset_at_point: unsafe extern "system" fn(Ia2This, i32, i32, i32, *mut i32) -> HRESULT,
    selection: unsafe extern "system" fn(Ia2This, i32, *mut i32, *mut i32) -> HRESULT,
    text: unsafe extern "system" fn(Ia2This, i32, i32, *mut BSTR) -> HRESULT,
}

fn ia2_has_fallback(boundary: bool, native_focus_matches: bool, selected: &Selection) -> bool {
    boundary
        && native_focus_matches
        && matches!(
            selected,
            Selection::Unsupported | Selection::RangeUnavailable
        )
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Ia2BoundaryKind {
    Edit,
    Document,
}

fn ia2_range_len(start: i32, end: i32) -> Option<usize> {
    let len = u32::try_from(end.checked_sub(start)?).ok()? as usize;
    (start >= 0 && len > 0 && len <= core::MAX_TEXT).then_some(len)
}

fn exact_ia2_range_text(start: i32, end: i32, text: &[u16]) -> Result<String, DocumentReadIssue> {
    use DocumentReadIssue::{EmbeddedObject, RangeUnverified};
    if ia2_range_len(start, end) != Some(text.len()) || text.contains(&0) {
        return Err(RangeUnverified);
    }
    let decoded = String::from_utf16(text).map_err(|_| RangeUnverified)?;
    if decoded.contains('\u{fffc}') {
        return Err(EmbeddedObject);
    }
    non_blank_selection(decoded).ok_or(RangeUnverified)
}

impl Ia2Text {
    unsafe fn single_range(&self, deadline: Instant) -> Option<(i32, i32)> {
        let mut count = 0;
        if Instant::now() >= deadline
            || (self.vtable().selection_count)(self.as_raw(), &mut count).0 != 0
            || count != 1
        {
            return None;
        }
        let (mut start, mut end) = (-1, -1);
        if Instant::now() >= deadline
            || (self.vtable().selection)(self.as_raw(), 0, &mut start, &mut end).0 != 0
        {
            return None;
        }
        ia2_range_len(start, end).map(|_| (start, end))
    }
}

struct Ia2Capture<'a> {
    automation: &'a IUIAutomation,
    source: HWND,
    native_focus: HWND,
    uia_focus: &'a IUIAutomationElement,
    boundary: &'a IUIAutomationElement,
    boundary_kind: Ia2BoundaryKind,
    deadline: Instant,
}

impl Ia2Capture<'_> {
    fn within_budget(&self) -> bool {
        Instant::now() < self.deadline
    }

    unsafe fn current_focus(&self) -> Option<IUIAutomationElement> {
        if !self.within_budget() || !same_capture_focus(self.source, self.native_focus) {
            return None;
        }
        let focus = self.automation.GetFocusedElement().ok()?;
        (self.within_budget()
            && self
                .automation
                .CompareElements(self.uia_focus, &focus)
                .ok()?
                .as_bool()
            && self.within_budget()
            && same_capture_focus(self.source, self.native_focus))
        .then_some(focus)
    }

    unsafe fn current_boundary(&self) -> Option<()> {
        let focus = self.current_focus()?;
        // Re-attest the actual text boundary. A same-window but different
        // document or editor is not sufficient. Password checks are part of
        // focused_path.
        let (path, nearest) =
            focused_path(self.automation, self.source, &focus, Some(self.deadline)).ok()?;
        if nearest != self.native_focus {
            return None;
        }
        let expected_role = match self.boundary_kind {
            Ia2BoundaryKind::Edit => UIA_EditControlTypeId,
            Ia2BoundaryKind::Document => UIA_DocumentControlTypeId,
        };
        let mut same_boundary = false;
        for element in &path {
            if !self.within_budget() {
                return None;
            }
            let role = element.CurrentControlType().ok()?;
            // A document IA2 object can cover the page around a focused
            // contenteditable control. Keep the old document guard, then use
            // the edit boundary for Chromium composers where the document
            // object does not expose the active range.
            if self.boundary_kind == Ia2BoundaryKind::Document && role == UIA_EditControlTypeId {
                return None;
            }
            if role == expected_role
                && self
                    .automation
                    .CompareElements(self.boundary, element)
                    .ok()?
                    .as_bool()
            {
                same_boundary = true;
            }
        }
        (same_boundary
            && self.within_budget()
            && same_capture_focus(self.source, self.native_focus))
        .then_some(())
    }

    unsafe fn read(&self) -> Result<String, DocumentReadIssue> {
        use DocumentReadIssue::{
            BudgetEnded, FocusUnverified, InterfaceUnavailable, RangeUnverified,
        };
        let check_budget = || self.within_budget().then_some(()).ok_or(BudgetEnded);
        self.current_focus().ok_or(FocusUnverified)?;
        let legacy: IUIAutomationLegacyIAccessiblePattern = self
            .boundary
            .GetCurrentPatternAs(UIA_LegacyIAccessiblePatternId)
            .map_err(|_| InterfaceUnavailable)?;
        // Nonzero child IDs can name a different object represented by this MSAA server.
        check_budget()?;
        if legacy.CurrentChildId().map_err(|_| InterfaceUnavailable)? != 0 {
            return Err(InterfaceUnavailable);
        }
        check_budget()?;
        let accessible = legacy.GetIAccessible().map_err(|_| InterfaceUnavailable)?; // No proxy.
        check_budget()?;
        let services: IServiceProvider = accessible.cast().map_err(|_| InterfaceUnavailable)?;
        check_budget()?;
        // Chromium exposes IAccessible2 through the IA2 service identifier.
        // Older providers used the IAccessible identifier instead, so keep a
        // compatibility fallback for those servers. The UIA document element
        // and the focus/document rechecks below remain the source binding.
        let object: Ia2Object = services
            .QueryService(&Ia2Object::IID)
            .or_else(|_| services.QueryService(&IAccessible::IID))
            .map_err(|_| InterfaceUnavailable)?;
        check_budget()?;
        let text: Ia2Text = object.cast().map_err(|_| InterfaceUnavailable)?;
        check_budget()?;
        let (start, end) = text.single_range(self.deadline).ok_or(RangeUnverified)?;
        self.current_boundary().ok_or(FocusUnverified)?;
        let mut selected = BSTR::new();
        if (text.vtable().text)(text.as_raw(), start, end, &mut selected).0 != 0 {
            return Err(RangeUnverified);
        }
        let result = exact_ia2_range_text(start, end, &selected)?;
        // Nothing from an old receipt is published if the range or document changed.
        if text.single_range(self.deadline) != Some((start, end)) {
            return Err(RangeUnverified);
        }
        self.current_boundary().ok_or(FocusUnverified)?;
        Ok(result)
    }
}

fn accessibility(
    source: HWND,
    native_focus: HWND,
    ia2_deadline: Option<Instant>,
    trace: Option<&SmokeUiaTrace>,
    legacy_empty_ready: &AtomicBool,
    deadline: Instant,
) -> Selection {
    unsafe {
        SmokeUiaTrace::mark(trace, SmokeUiaStage::ComInit);
        if CoInitializeEx(None, COINIT_MULTITHREADED).is_err() {
            if let Some(trace) = trace {
                trace.candidate(SmokeUiaOutcome::Unknown);
            }
            return Selection::Unknown;
        }
        let res = (|| -> Option<Selection> {
            SmokeUiaTrace::mark(trace, SmokeUiaStage::Automation);
            let u: IUIAutomation =
                CoCreateInstance(&CUIAutomation, None, CLSCTX_INPROC_SERVER).ok()?;
            SmokeUiaTrace::mark(trace, SmokeUiaStage::UiaFocus);
            let Ok(focused) = u.GetFocusedElement() else {
                return Some(Selection::FocusUnverified);
            };
            SmokeUiaTrace::mark(trace, SmokeUiaStage::Ancestry);
            let (path, nearest_window) = match focused_path(&u, source, &focused, Some(deadline)) {
                Ok(path) => path,
                Err(Selection::Unknown) => return Some(Selection::FocusUnverified),
                Err(result) => return Some(result),
            };
            // The source can lose foreground while UIA walks a deep tree.
            if !same_capture_focus(source, native_focus) {
                return Some(Selection::FocusUnverified);
            }
            let mut edit = None;
            let mut document = None;
            let selected = scoped_text_selection(path.iter().map(|element| {
                if Instant::now() >= deadline {
                    return (true, Selection::TimedOut);
                }
                let Ok(role) = element.CurrentControlType() else {
                    return (true, Selection::Unknown);
                };
                if Instant::now() >= deadline {
                    return (true, Selection::TimedOut);
                }
                if role == UIA_DocumentControlTypeId {
                    document = Some(element);
                }
                if role == UIA_EditControlTypeId && edit.is_none() {
                    edit = Some(element);
                }
                let at_text_boundary =
                    role == UIA_EditControlTypeId || role == UIA_DocumentControlTypeId;
                (at_text_boundary, text_pattern_selection(element, trace))
            }));
            if let Some(deadline) = ia2_deadline {
                let native_focus_matches =
                    !native_focus.is_null() && nearest_window == native_focus;
                let mut ia2_error = None;
                let mut boundaries = Vec::with_capacity(2);
                if let Some(edit) = edit {
                    boundaries.push((edit, Ia2BoundaryKind::Edit));
                }
                if let Some(document) = document {
                    boundaries.push((document, Ia2BoundaryKind::Document));
                }
                for (boundary, boundary_kind) in boundaries {
                    if !ia2_has_fallback(true, native_focus_matches, &selected) {
                        break;
                    }
                    let capture = Ia2Capture {
                        automation: &u,
                        source,
                        native_focus,
                        uia_focus: &focused,
                        boundary,
                        boundary_kind,
                        deadline,
                    };
                    // This exposes only an outcome of calls already made. Do
                    // not retry, inspect another document, or identify an app.
                    match capture.read() {
                        Ok(text) => return Some(Selection::Found(text)),
                        Err(DocumentReadIssue::BudgetEnded) => return Some(selected),
                        Err(_) if !capture.within_budget() => return Some(selected),
                        Err(issue) => ia2_error = Some(issue),
                    }
                }
                if let Some(issue) = ia2_error {
                    return Some(Selection::DocumentUnreadable(issue));
                }
                if ia2_has_fallback(true, true, &selected) {
                    return Some(Selection::DocumentUnreadable(
                        DocumentReadIssue::FocusUnverified,
                    ));
                }
            }
            if matches!(selected, Selection::ConfirmedEmpty) {
                // An empty range is not yet tied to the original focused element.
                // If the recheck stalls, report that uncertainty within the original
                // budget; a late identity check cannot open the shortcut menu.
                if Instant::now() >= deadline {
                    return Some(Selection::TimedOut);
                }
                legacy_empty_ready.store(true, Ordering::Release);
                SmokeUiaTrace::mark(trace, SmokeUiaStage::UiaFocusRecheck);
                let bound = Instant::now() < deadline
                    && u.GetFocusedElement().is_ok_and(|current| {
                        Instant::now() < deadline
                            && u.CompareElements(&focused, &current)
                                .is_ok_and(|same| same.as_bool() && Instant::now() < deadline)
                    });
                return Some(bind_complete_empty(bound));
            }
            if matches!(
                selected,
                Selection::DocumentUnreadable(DocumentReadIssue::EmbeddedObject)
            ) {
                let mut has_document = document.is_some();
                if !has_document {
                    for element in &path {
                        if Instant::now() >= deadline {
                            break;
                        }
                        if element.CurrentControlType().ok() == Some(UIA_DocumentControlTypeId) {
                            has_document = true;
                            break;
                        }
                    }
                }
                if has_document
                    && Instant::now() < deadline
                    && same_capture_focus(source, native_focus)
                {
                    SmokeUiaTrace::mark(trace, SmokeUiaStage::UiaFocusRecheck);
                    let current = u.GetFocusedElement().ok()?;
                    if !u.CompareElements(&focused, &current).ok()?.as_bool() {
                        return None;
                    }
                    return Some(Selection::DocumentEmbeddedObject);
                }
            }
            if matches!(selected, Selection::Found(_)) {
                SmokeUiaTrace::mark(trace, SmokeUiaStage::UiaFocusRecheck);
                let current = u.GetFocusedElement().ok()?;
                if !u.CompareElements(&focused, &current).ok()?.as_bool() {
                    return None;
                }
            }
            Some(selected)
        })();
        if let Some(trace) = trace {
            trace.candidate(
                res.as_ref()
                    .map_or(SmokeUiaOutcome::Unknown, SmokeUiaOutcome::selected),
            );
            SmokeUiaTrace::mark(Some(trace), SmokeUiaStage::ComCleanup);
        }
        CoUninitialize();
        res.unwrap_or(Selection::Unknown)
    }
}

fn pid(hwnd: HWND) -> u32 {
    let mut p = 0;
    unsafe {
        GetWindowThreadProcessId(hwnd, &mut p);
    }
    p
}

pub(crate) fn focused_window(source: HWND) -> HWND {
    unsafe {
        let thread = GetWindowThreadProcessId(source, null_mut());
        let mut info: GUITHREADINFO = std::mem::zeroed();
        info.cbSize = std::mem::size_of::<GUITHREADINFO>() as u32;
        if thread != 0
            && GetGUIThreadInfo(thread, &mut info) != 0
            && GetAncestor(info.hwndFocus, GA_ROOT) == source
        {
            info.hwndFocus
        } else {
            null_mut()
        }
    }
}

fn same_capture_focus(source: HWND, focused: HWND) -> bool {
    (unsafe { GetForegroundWindow() == source })
        && (focused.is_null() || focused_window(source) == focused)
}

fn edit_class_name(hwnd: HWND) -> Option<String> {
    if hwnd.is_null() {
        return None;
    }
    unsafe {
        let mut buf = [0u16; 64];
        let n = GetClassNameW(hwnd, buf.as_mut_ptr(), buf.len() as i32);
        if n == 0 || n as usize == buf.len() - 1 {
            return None;
        }
        Some(String::from_utf16_lossy(&buf[..n as usize]))
    }
}

/// Classify the exact focused HWND. A class read failure is different from
/// a verified non-edit HWND.
pub(crate) fn is_standard_text_edit(hwnd: HWND) -> Option<bool> {
    let class = edit_class_name(hwnd)?;
    Some(
        ["Edit", "RichEdit20W", "RichEdit20A", "RichEdit50W"]
            .iter()
            .any(|name| class.eq_ignore_ascii_case(name)),
    )
}

fn standard_edit_password(hwnd: HWND) -> Option<bool> {
    is_standard_text_edit(hwnd)?
        .then(|| unsafe { GetWindowLongPtrW(hwnd, GWL_STYLE) & ES_PASSWORD as isize != 0 })
}

#[derive(Debug, PartialEq, Eq)]
enum EditEvidence {
    Unknown,
    Password,
    Empty,
    Selected,
}

fn native_edit_selection(hwnd: HWND) -> EditEvidence {
    use windows_sys::Win32::UI::Controls::EM_GETSEL;
    match standard_edit_password(hwnd) {
        Some(true) => return EditEvidence::Password,
        Some(false) => {}
        None => return EditEvidence::Unknown,
    }
    let mut range = 0;
    if unsafe { SendMessageTimeoutW(hwnd, EM_GETSEL, 0, 0, SMTO_ABORTIFHUNG, 100, &mut range) } == 0
        || range as u32 == u32::MAX
    {
        return EditEvidence::Unknown;
    }
    // EM_GETSEL returns two packed 16-bit endpoints (or -1 for larger indices).
    if (range & 0xffff) == ((range >> 16) & 0xffff) {
        EditEvidence::Empty
    } else {
        EditEvidence::Selected
    }
}

fn edit_message(hwnd: HWND, message: u32, wparam: usize, lparam: isize) -> Option<usize> {
    let mut result = 0;
    (unsafe {
        SendMessageTimeoutW(
            hwnd,
            message,
            wparam,
            lparam,
            SMTO_ABORTIFHUNG | SMTO_ERRORONEXIT,
            100,
            &mut result,
        )
    } != 0)
        .then_some(result)
}

fn classic_edit_range(hwnd: HWND) -> Option<(usize, usize)> {
    use windows_sys::Win32::UI::Controls::EM_GETSEL;
    let (mut start, mut end) = (u32::MAX, u32::MAX);
    let packed = edit_message(
        hwnd,
        EM_GETSEL,
        (&mut start as *mut u32) as usize,
        (&mut end as *mut u32) as isize,
    )? as u32;
    if end != u32::MAX && start <= end {
        Some((start as usize, end as usize))
    } else {
        let (start, end) = (packed & 0xffff, packed >> 16);
        (packed != u32::MAX && start <= end).then_some((start as usize, end as usize))
    }
}

fn classic_edit_selection(hwnd: HWND) -> Res<Option<Selection>> {
    use windows_sys::Win32::UI::Controls::EM_GETPASSWORDCHAR;
    if !edit_class_name(hwnd).is_some_and(|name| name.eq_ignore_ascii_case("Edit"))
        || unsafe { IsWindowUnicode(hwnd) } == 0
    {
        return Ok(None);
    }
    if standard_edit_password(hwnd) == Some(true) {
        return Ok(Some(Selection::Password));
    }
    match edit_message(hwnd, EM_GETPASSWORDCHAR, 0, 0) {
        Some(0) => {}
        Some(_) => return Ok(Some(Selection::Password)),
        None => return Ok(None),
    }
    let Some((start, end)) = classic_edit_range(hwnd) else {
        return Ok(None);
    };
    if start == end {
        return Ok(Some(Selection::ConfirmedEmpty));
    }
    if end - start > crate::host_input::MAX_TEXT_BYTES {
        return Ok(Some(Selection::Incomplete));
    }
    // WM_GETTEXT marshals across processes but takes a prefix. Bound that
    // prefix and retain only the exact selection, never the surrounding text.
    if end > 256 * 1024 {
        return Ok(None);
    }
    let mut prefix = vec![0u16; end + 1];
    let Some(copied) = edit_message(hwnd, WM_GETTEXT, prefix.len(), prefix.as_mut_ptr() as isize)
    else {
        return Ok(None);
    };
    if copied != end || classic_edit_range(hwnd) != Some((start, end)) {
        return Err("选区在读取时已改变，请重试。".into());
    }
    if standard_edit_password(hwnd) != Some(false)
        || edit_message(hwnd, EM_GETPASSWORDCHAR, 0, 0) != Some(0)
    {
        return Err("无法确认编辑框可读取。".into());
    }
    let text = String::from_utf16(&prefix[start..end]).map_err(|_| INCOMPLETE_SELECTION)?;
    Ok(Some(Selection::Found(text)))
}

#[cfg(test)]
#[test]
fn classic_edit_reads_only_current_selection_and_excludes_password_controls() {
    use windows_sys::Win32::{System::LibraryLoader::GetModuleHandleW, UI::Controls::EM_SETSEL};

    let prefix = "This line stays unselected.\r\n";
    let expected = "Open the settings 😀.";
    let text = wide(&format!(
        "{prefix}{expected}\r\nThis line stays unselected too."
    ));
    let class = wide("Edit");
    let create = |value: &[u16], style: u32| unsafe {
        CreateWindowExW(
            0,
            class.as_ptr(),
            value.as_ptr(),
            WS_POPUP | style,
            0,
            0,
            320,
            200,
            null_mut(),
            null_mut(),
            GetModuleHandleW(null()),
            null_mut(),
        )
    };
    let edit = create(&text, ES_MULTILINE as u32);
    assert!(!edit.is_null());
    let start = prefix.encode_utf16().count();
    let end = start + expected.encode_utf16().count();
    unsafe {
        SendMessageW(edit, EM_SETSEL, start, end as isize);
    }
    let mut times = Vec::new();
    for _ in 0..30 {
        let started = Instant::now();
        let selected = classic_edit_selection(edit).unwrap();
        times.push(started.elapsed().as_micros());
        assert!(matches!(selected, Some(Selection::Found(found)) if found == expected));
    }
    times.sort_unstable();
    eprintln!(
        "synthetic classic Edit read: samples=30 median_us={} p95_us={}",
        times[15], times[28]
    );
    unsafe {
        SendMessageW(edit, EM_SETSEL, start, start as isize);
    }
    let empty = classic_edit_selection(edit).unwrap();
    unsafe {
        DestroyWindow(edit);
    }
    assert!(matches!(empty, Some(Selection::ConfirmedEmpty)));

    let password = create(&wide("synthetic password"), ES_PASSWORD as u32);
    assert!(!password.is_null());
    unsafe {
        SendMessageW(password, EM_SETSEL, 0, -1);
    }
    let blocked = classic_edit_selection(password).unwrap();
    unsafe {
        DestroyWindow(password);
    }
    assert!(matches!(blocked, Some(Selection::Password)));
}

fn selection_still_requested(cancel: &AtomicBool) -> Res<()> {
    if cancel.load(Ordering::Acquire) {
        Err("已取消读取选区。".into())
    } else {
        Ok(())
    }
}

fn send_copy_to_edit(hwnd: HWND, cancel: &AtomicBool) -> Res<bool> {
    // Recheck after inspecting clipboard contents, edit selection and focus.
    selection_still_requested(cancel)?;
    let mut ignored = 0;
    // Settle on the verified control instead of injecting a global Ctrl+C:
    // Ctrl+C in an unrelated application may stop a command rather than copy.
    Ok(
        (unsafe { SendMessageTimeoutW(hwnd, WM_COPY, 0, 0, SMTO_ABORTIFHUNG, 300, &mut ignored) })
            != 0,
    )
}

fn appcommand_copy_lparam() -> isize {
    const APPCOMMAND_COPY: isize = 36;
    APPCOMMAND_COPY << 16
}

fn send_appcommand_copy(source: HWND, cancel: &AtomicBool) -> Res<bool> {
    // Recheck after inspecting clipboard contents and foreground focus.
    selection_still_requested(cancel)?;
    let mut result = 0;
    // Target the verified foreground Document window with WM_APPCOMMAND(APPCOMMAND_COPY)
    // instead of injecting a global Ctrl+C shortcut.
    let sent = unsafe {
        SendMessageTimeoutW(
            source,
            WM_APPCOMMAND,
            source as usize,
            appcommand_copy_lparam(),
            SMTO_ABORTIFHUNG,
            300,
            &mut result,
        )
    };
    Ok(sent != 0 && result != 0)
}

fn is_restorable_registered_clipboard_format(name: &str) -> bool {
    matches!(
        name,
        "HTML Format" | "Chromium internal source RFH token" | "Chromium internal source URL"
    )
}

fn clipboard_format_name(format: u32) -> Option<String> {
    if format < 0xc000 {
        return None;
    }
    let mut buf = [0u16; 128];
    let len = unsafe { GetClipboardFormatNameW(format, buf.as_mut_ptr(), buf.len() as i32) };
    if len <= 0 || len as usize >= buf.len() - 1 {
        return None;
    }
    Some(String::from_utf16_lossy(&buf[..len as usize]))
}

fn is_restorable_clipboard_format(format: u32, allow_browser_text_html: bool) -> bool {
    matches!(format, 1 | 7 | 13 | 16)
        || (allow_browser_text_html
            && clipboard_format_name(format)
                .as_deref()
                .is_some_and(is_restorable_registered_clipboard_format))
}

unsafe fn save_restorable_clipboard(
    owner: HWND,
    allow_browser_text_html: bool,
) -> Res<(Vec<(u32, Vec<u8>)>, u32)> {
    const MAX_SAVED_FORMAT_BYTES: usize = 1_048_576;
    const MAX_SAVED_TOTAL_BYTES: usize = 2_097_152;
    let _c = clip(owner)?;
    let mut prev = vec![];
    let mut total = 0usize;
    let mut f = EnumClipboardFormats(0);
    while f != 0 {
        if !is_restorable_clipboard_format(f, allow_browser_text_html) {
            return Err("剪贴板含非纯文本，未自动覆盖。".into());
        }
        let data = read_format(f, MAX_SAVED_FORMAT_BYTES, false)?;
        total = total.saturating_add(data.len());
        if total > MAX_SAVED_TOTAL_BYTES {
            return Err("剪贴板数据过大或无法安全保存。".into());
        }
        prev.push((f, data));
        f = EnumClipboardFormats(f);
    }
    Ok((prev, GetClipboardSequenceNumber()))
}

static UIA_BUSY: AtomicBool = AtomicBool::new(false);
static UIA_SELECTION_CHECK_BUSY: AtomicBool = AtomicBool::new(false);
const UIA_WAIT: Duration = Duration::from_millis(650);

fn request_accessibility(
    source_id: usize,
    focused_id: usize,
    allow_document_ia2: bool,
    lease: &'static AtomicBool,
    trace: Option<Arc<SmokeUiaTrace>>,
) -> Res<Selection> {
    if lease.swap(true, Ordering::SeqCst) {
        // Do not queue another UIA request or clear the outstanding lease.
        if let Some(trace) = &trace {
            trace.receive(SmokeUiaOutcome::LeaseBusy, None);
        }
        return Ok(Selection::Busy);
    }
    SmokeUiaTrace::mark(trace.as_deref(), SmokeUiaStage::DispatchThread);
    let worker_trace = trace.clone();
    let (tx, rx) = mpsc::channel();
    // The alternative range API shares this worker and the original UIA wait,
    // including time spent on the first API. It gets no restart or new lease.
    let deadline = Instant::now() + UIA_WAIT;
    let ia2_deadline = allow_document_ia2.then_some(deadline);
    let legacy_empty_ready = Arc::new(AtomicBool::new(false));
    let worker_empty_ready = Arc::clone(&legacy_empty_ready);
    if thread::Builder::new()
        .name("qingdock-uia".into())
        .spawn(move || {
            let trace = worker_trace.as_deref();
            SmokeUiaTrace::mark(trace, SmokeUiaStage::NativeFocusBefore);
            let source = source_id as HWND;
            let focused = focused_id as HWND;
            let result = if same_capture_focus(source, focused) {
                let selected = accessibility(
                    source,
                    focused,
                    ia2_deadline,
                    trace,
                    &worker_empty_ready,
                    deadline,
                );
                SmokeUiaTrace::mark(trace, SmokeUiaStage::NativeFocusAfter);
                same_capture_focus(source, focused).then_some(selected)
            } else {
                None
            };
            lease.store(false, Ordering::SeqCst);
            let _ = tx.send(result);
        })
        .is_err()
    {
        lease.store(false, Ordering::SeqCst);
        if let Some(trace) = &trace {
            trace.receive(SmokeUiaOutcome::SpawnFailed, None);
        }
        return Err("无法开始读取选区。可手动复制并粘贴。".into());
    }
    let start = trace.as_ref().map(|_| Instant::now());
    let result = rx.recv_timeout(UIA_WAIT);
    let empty_at_timeout = matches!(&result, Err(mpsc::RecvTimeoutError::Timeout))
        && legacy_empty_ready.load(Ordering::Acquire);
    if let Some(trace) = &trace {
        let outcome = match &result {
            Ok(Some(selected)) => SmokeUiaOutcome::selected(selected),
            Ok(None) => SmokeUiaOutcome::FocusChanged,
            Err(mpsc::RecvTimeoutError::Timeout) if empty_at_timeout => {
                SmokeUiaOutcome::UnverifiedEmpty
            }
            Err(mpsc::RecvTimeoutError::Timeout) => SmokeUiaOutcome::Timeout,
            Err(mpsc::RecvTimeoutError::Disconnected) => SmokeUiaOutcome::Disconnected,
        };
        trace.receive(outcome, start.map(|start| start.elapsed()));
    }
    match result {
        Ok(Some(selected)) => Ok(selected),
        Ok(None) => Err("读取过程中前台窗口或输入位置已改变。".into()),
        Err(mpsc::RecvTimeoutError::Timeout) if empty_at_timeout => Ok(Selection::Empty),
        Err(mpsc::RecvTimeoutError::Timeout) => Ok(Selection::TimedOut),
        Err(mpsc::RecvTimeoutError::Disconnected) => Ok(Selection::Unknown),
    }
}

pub fn selection(
    source_id: usize,
    owner_id: usize,
    fallback: bool,
    cancel: &AtomicBool,
    confirmed_empty: &mut bool,
) -> Res<Option<String>> {
    selection_with_lease(
        source_id,
        owner_id,
        fallback,
        None,
        true,
        &UIA_BUSY,
        cancel,
        None,
        confirmed_empty,
    )
}

pub(crate) fn selection_with_smoke_trace(
    source_id: usize,
    owner_id: usize,
    fallback: bool,
    cancel: &AtomicBool,
    trace: Arc<SmokeUiaTrace>,
    confirmed_empty: &mut bool,
) -> Res<Option<String>> {
    selection_with_lease(
        source_id,
        owner_id,
        fallback,
        None,
        true,
        &UIA_BUSY,
        cancel,
        Some(trace),
        confirmed_empty,
    )
}

pub(crate) fn selection_at_focus(
    source_id: usize,
    owner_id: usize,
    focused: usize,
    cancel: &AtomicBool,
) -> Res<Option<String>> {
    selection_with_lease(
        source_id,
        owner_id,
        false,
        Some(focused),
        false,
        &UIA_BUSY,
        cancel,
        None,
        &mut false,
    )
}

pub(crate) fn selection_still_matches(
    source: usize,
    owner: usize,
    focused: usize,
    expected: &str,
    cancel: &AtomicBool,
    background: bool,
) -> bool {
    // A background check must not take the lease for a fresh, user-triggered read.
    let lease = if background {
        &UIA_SELECTION_CHECK_BUSY
    } else {
        &UIA_BUSY
    };
    selection_with_lease(
        source,
        owner,
        false,
        Some(focused),
        true,
        lease,
        cancel,
        None,
        &mut false,
    )
    .is_ok_and(|text| text.as_deref() == Some(expected))
}

// No independent native selection is available. Only a focus-bound, complete
// UIA read can produce an empty Pick input; a blank observation is not one.
fn empty_or_unavailable(
    selected: &Selection,
    fallback: bool,
    confirmed_empty: &mut bool,
) -> Res<Option<String>> {
    *confirmed_empty = matches!(selected, Selection::ConfirmedEmpty);
    if *confirmed_empty {
        Ok(None)
    } else {
        Err(selection_unavailable(selected, fallback).into())
    }
}

fn selection_with_lease(
    source_id: usize,
    owner_id: usize,
    fallback: bool,
    expected_focus: Option<usize>,
    allow_document: bool,
    lease: &'static AtomicBool,
    cancel: &AtomicBool,
    trace: Option<Arc<SmokeUiaTrace>>,
    confirmed_empty: &mut bool,
) -> Res<Option<String>> {
    *confirmed_empty = false;
    SmokeUiaTrace::mark(trace.as_deref(), SmokeUiaStage::Admission);
    selection_still_requested(cancel)?;
    let source = source_id as HWND;
    let owner = owner_id as HWND;
    if source.is_null() || source == owner {
        return Err("请先在别的窗口选中文字。".into());
    }
    let focused = focused_window(source);
    if expected_focus.is_some_and(|expected| expected == 0 || focused as usize != expected)
        || !same_capture_focus(source, focused)
    {
        return Err("前台窗口或输入位置已改变。".into());
    }
    if standard_edit_password(focused) == Some(true) {
        return Err("不读取密码字段。".into());
    }
    let selected =
        request_accessibility(source_id, focused as usize, allow_document, lease, trace)?;
    selection_still_requested(cancel)?;
    if !same_capture_focus(source, focused) {
        return Err("前台窗口或输入位置已改变。".into());
    }
    match selected {
        Selection::Found(text) => return Ok(Some(text)),
        Selection::Password => return Err("不读取密码字段。".into()),
        // Do not turn a partially read group into a new object or an empty
        // selection by proceeding down the native edit fallback.
        Selection::Incomplete => return Err(selection_unavailable(&selected, fallback).into()),
        Selection::DocumentEmbeddedObject => {
            return clipboard_document_selection(
                source,
                focused,
                owner,
                fallback,
                &selected,
                cancel,
                confirmed_empty,
            );
        }
        Selection::Empty
        | Selection::ConfirmedEmpty
        | Selection::Unsupported
        | Selection::RangeUnavailable
        | Selection::FocusUnverified
        | Selection::DocumentUnreadable(_)
        | Selection::TimedOut
        | Selection::Unknown
        | Selection::Busy => {}
    }
    if let Some(direct) = classic_edit_selection(focused)? {
        selection_still_requested(cancel)?;
        if !same_capture_focus(source, focused) {
            return Err("前台窗口或输入位置已改变。".into());
        }
        return match direct {
            Selection::Found(text) => Ok(Some(text)),
            Selection::Password => Err("不读取密码字段。".into()),
            _ => empty_or_unavailable(&direct, fallback, confirmed_empty),
        };
    }
    clipboard_edit_selection(
        source,
        focused,
        owner,
        fallback,
        &selected,
        cancel,
        confirmed_empty,
    )
}

fn clipboard_edit_selection(
    source: HWND,
    focused: HWND,
    owner: HWND,
    fallback: bool,
    selected: &Selection,
    cancel: &AtomicBool,
    confirmed_empty: &mut bool,
) -> Res<Option<String>> {
    if !fallback {
        return empty_or_unavailable(selected, false, confirmed_empty);
    }
    // A busy UIA provider does not prevent checking an independently verifiable
    // native edit. All the existing same-focus/clipboard safeguards still apply.
    match native_edit_selection(focused) {
        EditEvidence::Password => return Err("不读取密码字段。".into()),
        EditEvidence::Empty => {
            *confirmed_empty = true;
            return Ok(None);
        }
        EditEvidence::Unknown => return empty_or_unavailable(selected, true, confirmed_empty),
        EditEvidence::Selected => {}
    }
    unsafe {
        let (prev, before) = save_restorable_clipboard(owner, false)?;
        let source_pid = pid(focused);
        if source_pid == 0
            || !same_capture_focus(source, focused)
            || native_edit_selection(focused) != EditEvidence::Selected
            || GetClipboardSequenceNumber() != before
        {
            return Err("选区、输入位置或剪贴板已改变，请在原窗口重试。".into());
        }
        let copy_replied = send_copy_to_edit(focused, cancel)?;
        // Even if the source did not return in time, restore a write already
        // made by that exact process; never overwrite a concurrent writer.
        let until = Instant::now() + Duration::from_millis(if copy_replied { 450 } else { 150 });
        while Instant::now() < until {
            thread::sleep(Duration::from_millis(15));
            let seq = GetClipboardSequenceNumber();
            if seq == before {
                continue;
            }
            let Ok(_c) = clip(owner) else { continue };
            match clipboard_change(
                before,
                seq,
                GetClipboardSequenceNumber(),
                source_pid,
                pid(GetClipboardOwner()),
            ) {
                ClipChange::Pending => continue,
                ClipChange::OtherWriter => {
                    return Err("剪贴板由另一个进程写入，没有读取或恢复。".into())
                }
                ClipChange::OriginalApp => {}
            }
            let (text, complete) = read_and_restore_text(&prev)?;
            // Never interrupt the clipboard restoration after sending WM_COPY.
            selection_still_requested(cancel)?;
            if !same_capture_focus(source, focused) {
                return Err("前台窗口或输入位置已切换，已恢复原剪贴板。".into());
            }
            *confirmed_empty = complete;
            return Ok(text);
        }
    }
    Err("没有复制到文本。".into())
}

fn clipboard_document_selection(
    source: HWND,
    focused: HWND,
    owner: HWND,
    fallback: bool,
    selected: &Selection,
    cancel: &AtomicBool,
    confirmed_empty: &mut bool,
) -> Res<Option<String>> {
    if !fallback {
        return empty_or_unavailable(selected, false, confirmed_empty);
    }
    if standard_edit_password(focused) == Some(true) {
        return Err("不读取密码字段。".into());
    }
    let source_pid = pid(source);
    if source_pid == 0
        || (!focused.is_null() && pid(focused) != source_pid)
        || !same_capture_focus(source, focused)
    {
        return empty_or_unavailable(selected, true, confirmed_empty);
    }
    unsafe {
        let (prev, before) = save_restorable_clipboard(owner, true)?;
        if !same_capture_focus(source, focused) || GetClipboardSequenceNumber() != before {
            return Err("选区、输入位置或剪贴板已改变，请在原窗口重试。".into());
        }
        let copy_replied = send_appcommand_copy(source, cancel)?;
        // Wait for the verified browser/document process to publish its copy,
        // then immediately read and restore the original clipboard.
        let until = Instant::now() + Duration::from_millis(if copy_replied { 450 } else { 150 });
        while Instant::now() < until {
            thread::sleep(Duration::from_millis(15));
            let seq = GetClipboardSequenceNumber();
            if seq == before {
                continue;
            }
            let Ok(_c) = clip(owner) else { continue };
            match clipboard_change(
                before,
                seq,
                GetClipboardSequenceNumber(),
                source_pid,
                pid(GetClipboardOwner()),
            ) {
                ClipChange::Pending => continue,
                ClipChange::OtherWriter => {
                    return Err("剪贴板由另一个进程写入，没有读取或恢复。".into())
                }
                ClipChange::OriginalApp => {}
            }
            let (text, _complete) = read_and_restore_text(&prev)?;
            // Never interrupt the clipboard restoration after sending APPCOMMAND_COPY.
            selection_still_requested(cancel)?;
            if !same_capture_focus(source, focused) {
                return Err("前台窗口或输入位置已切换，已恢复原剪贴板。".into());
            }
            return match text {
                Some(text) => Ok(Some(text)),
                None => empty_or_unavailable(selected, true, confirmed_empty),
            };
        }
    }
    empty_or_unavailable(selected, true, confirmed_empty)
}

static STALLED_UIA: AtomicBool = AtomicBool::new(true);

// This exercises real native copying only on a GitHub-hosted test desktop,
// with a synthetic edit and synthetic clipboard data. It is not a user diagnostic.
pub fn smoke_busy_provider(source: HWND, edit: HWND, owner: HWND, fixture: &str) -> (bool, String) {
    if std::env::var("GITHUB_ACTIONS").as_deref() != Ok("true")
        || std::env::var("RUNNER_ENVIRONMENT").as_deref() != Ok("github-hosted")
    {
        return (true, "skipped outside hosted fixture".into());
    }
    use windows_sys::Win32::UI::Controls::EM_SETSEL;
    let value = wide("轻坞 CI 剪贴板 🦊")
        .into_iter()
        .flat_map(u16::to_le_bytes)
        .collect::<Vec<_>>();
    let cancel = AtomicBool::new(false);
    let capture = |allowed| {
        selection_still_requested(&cancel)?;
        if !same_capture_focus(source, edit) {
            return Err("测试选区失去焦点。".into());
        }
        let selected =
            request_accessibility(source as usize, edit as usize, true, &STALLED_UIA, None)?;
        clipboard_edit_selection(source, edit, owner, allowed, &selected, &cancel, &mut false)
    };
    {
        let Ok(_c) = clip(owner) else {
            return (false, "fixture clipboard open failed".into());
        };
        if put_formats(&[(13, value.clone())]).is_err() {
            return (false, "fixture clipboard write failed".into());
        }
    }
    // Closing the clipboard can synthesize locale and alternate text formats.
    let sequence = unsafe { GetClipboardSequenceNumber() };
    let off = capture(false).is_err_and(|e| e.contains("上次"))
        && unsafe { GetClipboardSequenceNumber() == sequence };
    unsafe {
        SendMessageW(edit, EM_SETSEL, 0, 0);
    }
    let empty = capture(true).is_ok_and(|value| value.is_none())
        && unsafe { GetClipboardSequenceNumber() == sequence };
    unsafe {
        SendMessageW(edit, EM_SETSEL, 0, -1);
    }
    let password_blocked = unsafe {
        let style = GetWindowLongPtrW(edit, GWL_STYLE);
        SetWindowLongPtrW(edit, GWL_STYLE, style | ES_PASSWORD as isize);
        let blocked = capture(true).is_err_and(|e| e.contains("密码"))
            && GetClipboardSequenceNumber() == sequence;
        SetWindowLongPtrW(edit, GWL_STYLE, style);
        blocked
    };
    unsafe {
        SendMessageW(edit, EM_SETSEL, 0, -1);
    }
    cancel.store(true, Ordering::Release);
    let canceled_request = capture(true).is_err_and(|e| e.contains("已取消"))
        && unsafe { GetClipboardSequenceNumber() == sequence };
    let canceled_before_copy = native_edit_selection(edit) == EditEvidence::Selected
        && send_copy_to_edit(edit, &cancel).is_err_and(|e| e.contains("已取消"))
        && unsafe { GetClipboardSequenceNumber() == sequence };
    cancel.store(false, Ordering::Release);
    let copy_result = capture(true);
    let copied = copy_result
        .as_ref()
        .is_ok_and(|value| value.as_deref() == Some(fixture));
    let restored = unsafe {
        let Ok(_c) = clip(owner) else {
            return (false, "fixture clipboard re-open failed".into());
        };
        let restored = read_format(13, 4096, false).is_ok_and(|bytes| bytes.starts_with(&value));
        if restored {
            EmptyClipboard();
        }
        restored
    };
    let lease_held = STALLED_UIA.load(Ordering::SeqCst);
    // The only possible error text here is from this isolated synthetic fixture.
    let reason = copy_result.err().unwrap_or_default();
    (off && empty && password_blocked && canceled_request && canceled_before_copy && copied && restored && lease_held,
     format!("off={off} empty={empty} password={password_blocked} canceled_request={canceled_request} canceled_before_copy={canceled_before_copy} copied={copied} restored={restored} lease={lease_held} copy_error={reason}"))
}

// Read back only a just-copied synthetic answer owned by this app, with a
// known CF_UNICODETEXT length. Never raise the real clipboard input limit.
pub(crate) fn smoke_copied_answer_matches(owner: HWND, sequence: u32, expected: &str) -> bool {
    if std::env::var_os("QINGDOCK_CI_CAPTURE").is_none()
        || std::env::var("GITHUB_ACTIONS").as_deref() != Ok("true")
        || std::env::var("RUNNER_ENVIRONMENT").as_deref() != Ok("github-hosted")
        || expected.len() > core::MAX_ANSWER * 2
        || expected.contains('\0')
    {
        return false;
    }
    let Ok(_clip) = clip(owner) else {
        return false;
    };
    if sequence == 0
        || unsafe { GetClipboardSequenceNumber() != sequence || GetClipboardOwner() != owner }
    {
        return false;
    }
    // Compare through the terminator; GlobalSize may also include padding.
    let bytes: Vec<_> = wide(expected)
        .into_iter()
        .flat_map(u16::to_le_bytes)
        .collect();
    read_format(13, bytes.len(), true).is_ok_and(|got| got == bytes)
}

fn read_plain_clipboard(owner: HWND) -> Option<Option<Vec<u8>>> {
    let _c = clip(owner).ok()?;
    let mut format = unsafe { EnumClipboardFormats(0) };
    let mut any_format = false;
    while format != 0 {
        if !matches!(format, 1 | 7 | 13 | 16) {
            return None;
        }
        any_format = true;
        format = unsafe { EnumClipboardFormats(format) };
    }
    if any_format {
        Some(Some(read_format(13, 1_048_576, false).ok()?))
    } else {
        Some(None)
    }
}

// Failure-only smoke diagnostic. Never fetches text, searches other controls,
// or counts as evidence that the original selection read was successful.
pub(crate) fn smoke_edit_capabilities(
    source_id: usize,
    fixture_pid: u32,
    focused_id: usize,
) -> Res<i32> {
    let source = source_id as HWND;
    let focused = focused_id as HWND;
    if source.is_null()
        || focused.is_null()
        || fixture_pid == 0
        || pid(source) != fixture_pid
        || pid(focused) != fixture_pid
        || !same_capture_focus(source, focused)
        || UIA_BUSY.load(Ordering::Acquire)
    {
        return Err("source_or_lease".into());
    }
    let failure = |step: &'static str| {
        move |e: windows::core::Error| format!("{step}:{:08x}", e.code().0 as u32)
    };
    unsafe {
        CoInitializeEx(None, COINIT_MULTITHREADED)
            .ok()
            .map_err(failure("init"))?;
        let result = (|| -> Res<i32> {
            let u: IUIAutomation = CoCreateInstance(&CUIAutomation, None, CLSCTX_INPROC_SERVER)
                .map_err(failure("automation"))?;
            let el = u.GetFocusedElement().map_err(failure("focus"))?;
            let hwnd = el.CurrentNativeWindowHandle().map_err(failure("hwnd"))?.0;
            let role = el.CurrentControlType().map_err(failure("role"))?;
            if (!hwnd.is_null() && hwnd != source && hwnd != focused)
                || role != UIA_EditControlTypeId
            {
                return Err("not_fixture_edit".into());
            }
            let _ = focused_path(&u, source, &el, None).map_err(|_| "ancestry_or_password")?;
            let pattern: IUIAutomationTextPattern = el
                .GetCurrentPatternAs(UIA_TextPatternId)
                .map_err(failure("text_pattern"))?;
            let ranges = pattern.GetSelection().map_err(failure("get_selection"))?;
            ranges.Length().map_err(failure("range_count"))
        })();
        CoUninitialize();
        result
    }
}

// Exercises real WM_COPY fallback with UIA stalled on the isolated hosted runner.
// Never seeds or empties the clipboard itself; selection_with_lease restores the
// exact pre-test plain-text/empty state and refuses non-text or concurrent writers.
pub(crate) fn smoke_stalled_fallback_capture(
    source: HWND,
    owner: HWND,
) -> Option<(Res<Option<String>>, bool, bool)> {
    if std::env::var_os("QINGDOCK_CI_CAPTURE").is_none()
        || std::env::var("GITHUB_ACTIONS").as_deref() != Ok("true")
        || std::env::var("RUNNER_ENVIRONMENT").as_deref() != Ok("github-hosted")
    {
        return None;
    }
    let before = read_plain_clipboard(owner)?;
    let seq_before = unsafe { GetClipboardSequenceNumber() };
    let cancel = AtomicBool::new(false);
    let result = selection_with_lease(
        source as usize,
        owner as usize,
        true,
        None,
        true,
        &STALLED_UIA,
        &cancel,
        None,
        &mut false,
    );
    let seq_changed = unsafe { GetClipboardSequenceNumber() != seq_before };
    let restored =
        read_plain_clipboard(owner) == Some(before) && STALLED_UIA.load(Ordering::SeqCst);
    Some((result, seq_changed, restored))
}

#[cfg(test)]
mod plugin_process_tests {
    use super::*;
    #[test]
    fn non_blank_selection_preserves_indentation_and_rejects_whitespace_only() {
        let indented = "  if ok {\r\n    run()\r\n";
        assert_eq!(
            non_blank_selection(indented.into()).as_deref(),
            Some(indented)
        );
        assert_eq!(
            non_blank_selection("\tline\n".into()).as_deref(),
            Some("\tline\n")
        );
        for blank in ["", " ", "  \r\n\t ", "\u{3000}\n"] {
            assert_eq!(non_blank_selection(blank.into()), None);
        }
    }

    #[test]
    fn clipboard_sequence_prevents_overwriting_a_newer_writer() {
        assert!(matches!(
            clipboard_change(9, 9, 9, 11, 11),
            ClipChange::Pending
        ));
        assert!(matches!(
            clipboard_change(9, 10, 10, 11, 11),
            ClipChange::OriginalApp
        ));
        assert!(matches!(
            clipboard_change(9, 10, 10, 11, 12),
            ClipChange::OtherWriter
        ));
        assert!(matches!(
            clipboard_change(9, 10, 11, 11, 11),
            ClipChange::OtherWriter
        ));
    }

    #[test]
    fn clipboard_fallback_restores_unicode_text_in_actions() {
        // Write synthetic clipboard data only on our isolated GitHub-hosted runner.
        if std::env::var("GITHUB_ACTIONS").as_deref() != Ok("true")
            || std::env::var("RUNNER_ENVIRONMENT").as_deref() != Ok("github-hosted")
        {
            return;
        }
        unsafe {
            let h = CreateWindowExW(
                0,
                wide("STATIC").as_ptr(),
                wide("QingDock clipboard CI").as_ptr(),
                0,
                0,
                0,
                0,
                0,
                null_mut(),
                null_mut(),
                null_mut(),
                std::ptr::null(),
            );
            assert!(!h.is_null());
            let encode = |s: &str| {
                wide(s)
                    .into_iter()
                    .flat_map(u16::to_le_bytes)
                    .collect::<Vec<u8>>()
            };
            let original = "原剪贴板 Unicode 🦊";
            let fixture = "划词结果 sample Ω";
            let indented = "  if ok {\r\n    run()\r\n";
            {
                let _locked = clip(h).expect("open isolated runner clipboard");
                for (raw, expected) in [
                    (fixture, Some(fixture)),
                    (indented, Some(indented)),
                    ("  \r\n\t ", None),
                ] {
                    put_formats(&[(13, encode(raw))]).unwrap();
                    assert_eq!(
                        read_and_restore_text(&[(13, encode(original))])
                            .unwrap()
                            .0
                            .as_deref(),
                        expected
                    );
                    let saved = read_format(13, 4096, false).unwrap();
                    assert!(saved.starts_with(&encode(original)));
                }
                // The real terminator is beyond the bounded read. Reject the
                // copied prefix but still leave the old clipboard in place.
                put_formats(&[(13, encode(&"x".repeat(core::MAX_TEXT + 1)))]).unwrap();
                let result = read_and_restore_text(&[(13, encode(original))]);
                let restored = read_format(13, 4096, false)
                    .unwrap()
                    .starts_with(&encode(original));
                EmptyClipboard();
                assert_eq!(result, Err(INCOMPLETE_SELECTION.into()));
                assert!(restored);
            }
            DestroyWindow(h);
        }
    }

    #[test]
    fn interrupted_process_keeps_captured_streams_as_an_error() {
        let root = std::env::temp_dir().join(format!(
            "QingDock process output {}",
            new_shortcut_history_id().unwrap()
        ));
        std::fs::create_dir(&root).unwrap();
        let script = root.join("report.cmd");
        let ready = root.join("ready");
        for (cancel, with_output) in [(true, true), (false, true), (false, false)] {
            let output = if with_output {
                "echo first line\r\necho warning line 1>&2\r\n"
            } else {
                ""
            };
            std::fs::write(
                &script,
                format!("@echo off\r\n{output}type nul > ready\r\nset /p hold=\r\n"),
            )
            .unwrap();
            let mut child = spawn_process(&script, &[], None, true, &[]).unwrap();
            // Leave the writer open so the owned script cannot exit before collection.
            let _keep_stdin_open = child.stdin.take().unwrap();
            let start = Instant::now();
            while !ready.exists() {
                if start.elapsed() >= Duration::from_secs(5) {
                    let _ = child.kill();
                    let _ = child.wait();
                    panic!("synthetic script did not report ready");
                }
                thread::sleep(Duration::from_millis(5));
            }
            let stop = AtomicBool::new(false);
            let mut polled = false;
            let error = collect_process_with_deadline(child, None, &stop, |_| {
                if cancel {
                    stop.store(true, Ordering::Relaxed);
                }
                // Read one already-ready batch before interrupting the collector.
                std::mem::replace(&mut polled, true)
            })
            .unwrap_err();
            let reason = if cancel {
                PROCESS_CANCELLED
            } else {
                PROCESS_TIMED_OUT
            };
            if with_output {
                assert!(error.starts_with(&format!("{reason}\n\n［未完成的输出］\nfirst line")));
                assert!(error.contains("[stderr]\nwarning line"));
                assert!(!error.contains("输出通道尚未关闭"));
            } else {
                assert_eq!(error, reason);
            }
            std::fs::remove_file(&ready).unwrap();
        }
        std::fs::remove_dir_all(root).unwrap();
    }

    #[test]
    fn completed_process_keeps_exit_status_and_output_limit() {
        let root = std::env::temp_dir().join(format!(
            "QingDock process output {}",
            new_shortcut_history_id().unwrap()
        ));
        std::fs::create_dir(&root).unwrap();
        let script = root.join("report.cmd");
        let stop = AtomicBool::new(false);
        std::fs::write(&script, b"@echo off\r\necho success\r\nexit /b 0\r\n").unwrap();
        let ok = execute(&script, &[], None, None, &[], &stop).unwrap();
        assert!(ok.starts_with("退出码：0\n\nsuccess"));
        let line = "x".repeat(320);
        std::fs::write(
            &script,
            format!("@echo off\r\nfor /l %%i in (1,1,500) do echo {line}\r\necho warning line 1>&2\r\nexit /b 7\r\n"),
        )
        .unwrap();
        let error = execute(&script, &[], None, None, &[], &stop).unwrap_err();
        assert!(error.starts_with("退出码：7\n\n"));
        assert!(error.contains("［超出显示上限］"));
        assert!(error.contains("[stderr]\nwarning line"));
        assert!(!error.contains("［未完成的输出］"));
        assert!(error.len() < 151_000);
        std::fs::remove_dir_all(root).unwrap();
    }

    #[test]
    fn file_shortcut_command_keeps_paths_out_of_arguments_and_text_env() {
        let program = Path::new(r"C:\QingDock-Fixture\never-spawned.exe");
        let args = vec!["固定 参数".to_owned()];
        let paths = [
            r"C:\QingDock-Fixture\照片 & 草稿🦊.png",
            r"C:\QingDock-Fixture\second.JPG",
        ];
        let json = serde_json::json!({"Paths": paths}).to_string();
        fn env<'a>(command: &'a Command, name: &str) -> Option<Option<&'a OsStr>> {
            command
                .get_envs()
                .find_map(|(key, value)| (key == OsStr::new(name)).then_some(value))
        }
        let files = process_command(
            program,
            &args,
            ProcessInput::ShortcutFiles(&json),
            false,
            &["TEST_TOKEN".into()],
        )
        .unwrap();
        assert_eq!(
            files.get_args().collect::<Vec<_>>(),
            [OsStr::new("固定 参数")]
        );
        assert_eq!(
            env(&files, SHORTCUT_FILES_ENV),
            Some(Some(OsStr::new(&json)))
        );
        assert_eq!(env(&files, "QINGDOCK_INPUT"), Some(None));
        assert_eq!(env(&files, "TEST_TOKEN"), Some(None));
        let text = process_command(
            program,
            &args,
            ProcessInput::Text(Some("exact")),
            false,
            &[],
        )
        .unwrap();
        assert_eq!(env(&text, SHORTCUT_FILES_ENV), Some(None));
        assert_eq!(
            env(&text, "QINGDOCK_INPUT"),
            Some(Some(OsStr::new("exact")))
        );
        assert!(process_command(
            &program.with_extension("cmd"),
            &args,
            ProcessInput::ShortcutFiles(&json),
            false,
            &[]
        )
        .is_err());
        assert!(process_command(
            program,
            &args,
            ProcessInput::ShortcutFiles(&json),
            true,
            &[]
        )
        .is_err());
    }

    #[test]
    fn shortcut_batch_uses_fixed_arguments_and_passes_context_via_env() {
        let root =
            std::env::temp_dir().join(format!("QingDock batch smoke {}", std::process::id()));
        std::fs::create_dir_all(&root).unwrap();
        let file = root.join("read words.cmd");
        std::fs::write(
            &file,
            b"@echo off\r\necho FIELD=[%~1]\r\necho INPUT=[%QINGDOCK_INPUT%]\r\n",
        )
        .unwrap();
        let full = file.canonicalize().unwrap();
        let result = execute(
            &full,
            &["two words".into()],
            Some("sample context"),
            None,
            &[],
            &AtomicBool::new(false),
        )
        .unwrap();
        let _ = std::fs::remove_dir_all(&root);
        assert!(
            result.contains("FIELD=[two words]") && result.contains("INPUT=[sample context]"),
            "{result}"
        );
        assert!(validate_batch_literals("fixture.cmd", &["variable%VAR%".into()]).is_err());
    }
    #[test]
    fn shortcut_failure_keeps_stderr_for_inspection() {
        let root =
            std::env::temp_dir().join(format!("QingDock failed batch {}", std::process::id()));
        std::fs::create_dir_all(&root).unwrap();
        let file = root.join("return failure.cmd");
        std::fs::write(
            &file,
            b"@echo off\r\necho fixture failure >&2\r\nexit /b 7\r\n",
        )
        .unwrap();
        let result = execute(
            &file.canonicalize().unwrap(),
            &[],
            None,
            None,
            &[],
            &AtomicBool::new(false),
        );
        let _ = std::fs::remove_dir_all(&root);
        let error = result.unwrap_err();
        assert!(
            error.contains("退出码：7")
                && error.contains("[stderr]")
                && error.contains("fixture failure"),
            "{error}"
        );
    }
    #[test]
    fn plugin_process_receives_utf8_json_via_stdin() {
        let ps = PathBuf::from(std::env::var_os("SystemRoot").unwrap())
            .join("System32/WindowsPowerShell/v1.0/powershell.exe");
        let input =
            r#"{"ApiVersion":1,"Action":"fixture","Surface":"Selection","Text":"中文; $literal"}"#
                .as_bytes()
                .to_vec();
        let code = "[Console]::InputEncoding=[Text.UTF8Encoding]::new($false); [Console]::OutputEncoding=[Text.UTF8Encoding]::new($false); [Console]::Write([Console]::In.ReadToEnd())";
        let result = execute(
            &ps,
            &[
                "-NoProfile".into(),
                "-NonInteractive".into(),
                "-Command".into(),
                code.into(),
            ],
            None,
            Some(input),
            &[],
            &AtomicBool::new(false),
        )
        .unwrap();
        assert!(
            result.contains("\"Action\":\"fixture\"") && result.contains("中文; $literal"),
            "{result}"
        );
    }
}

#[cfg(test)]
mod plugin_window_tests {
    use super::*;

    #[test]
    fn window_argv_and_environment_are_independent_of_the_parent_process() {
        let exe = std::env::current_exe().unwrap();
        let command = window_command(
            &exe,
            &["--title".into(), "one argument with spaces".into()],
            &["systemroot".into(), "TEMP".into()],
        )
        .unwrap();
        assert_eq!(command.get_program(), exe.as_os_str());
        assert_eq!(command.get_current_dir(), exe.parent());
        assert_eq!(
            command.get_args().collect::<Vec<_>>(),
            vec![
                OsStr::new("--title"),
                OsStr::new("one argument with spaces")
            ]
        );
        let safe = command
            .get_envs()
            .filter(|(_, v)| v.is_some())
            .collect::<Vec<_>>();
        assert!(safe
            .iter()
            .all(|(key, _)| GUI_OS_ENV.iter().any(|v| key.eq_ignore_ascii_case(v))));
        assert!(!safe.iter().any(|(key, _)| {
            key.eq_ignore_ascii_case("SystemRoot")
                || key.eq_ignore_ascii_case("TEMP")
                || key.eq_ignore_ascii_case("QINGDOCK_INPUT")
        }));
    }

    #[test]
    fn window_resolver_reuses_package_containment_and_requires_exe() {
        let dir =
            std::env::temp_dir().join(format!("qingdock-window-tests-{}", std::process::id()));
        let plug = dir.join("plug");
        std::fs::create_dir_all(&plug).unwrap();
        std::fs::write(dir.join("outside.exe"), []).unwrap();
        std::fs::write(plug.join("launch.exe"), []).unwrap();
        std::fs::write(plug.join("script.ps1"), []).unwrap();
        assert!(plugin_window_program(&plug, Path::new("launch.exe")).is_ok());
        assert!(plugin_window_program(&plug, Path::new("script.ps1")).is_err());
        assert!(plugin_window_program(&plug, Path::new("../outside.exe")).is_err());
        std::fs::remove_dir_all(dir).unwrap();
    }
}

#[cfg(test)]
mod selection_tests {
    use super::*;
    use windows_sys::Win32::UI::Controls::EM_SETSEL;

    #[test]
    fn only_proven_empty_opens_pick_shortcuts_without_native_range_evidence() {
        use crate::selection_panel::{build_view, PanelSnapshot, PanelState};

        for fallback in [false, true] {
            let mut proof = true;
            for observation in [
                scoped_text_selection([(false, Selection::ConfirmedEmpty)]),
                bind_complete_empty(false),
            ] {
                let error = empty_or_unavailable(&observation, fallback, &mut proof).unwrap_err();
                assert!(!proof && !document_failure_allows_manual_recovery(&error));
                let view = build_view(&PanelSnapshot {
                    text: "",
                    object: &crate::host_input::HostInput::None,
                    file_kinds: &[],
                    error: Some(&error),
                    has_items: true,
                });
                assert_eq!(view.state, PanelState::Unavailable);
                assert_eq!(view.hint_text(), "未确认选区，请在原窗口重选后再呼出");
                assert!(!view.show_list && !view.show_pin_button && !view.show_copy_button);
            }
            assert_eq!(
                empty_or_unavailable(&bind_complete_empty(true), fallback, &mut proof),
                Ok(None)
            );
            assert!(proof);
        }
    }

    #[test]
    fn empty_or_unavailable_text_run_does_not_hide_document_selection() {
        let selection = scoped_text_selection([
            (false, Selection::Empty),
            (false, Selection::Unknown),
            (false, Selection::Unsupported),
            (false, Selection::RangeUnavailable),
            (true, Selection::Found("selected in the document".into())),
        ]);
        assert!(matches!(selection, Selection::Found(text) if text == "selected in the document"));
        let unavailable = scoped_text_selection([
            (false, Selection::Empty),
            (false, Selection::RangeUnavailable),
        ]);
        assert!(matches!(unavailable, Selection::RangeUnavailable));
    }

    #[test]
    fn uia_selection_rejects_embedded_object_placeholder() {
        for raw in [
            "Test received.\n\u{fffc}\nFeedback\nChatGPT can make mistakes.\n\u{fffc}",
            "test\n\u{fffc}\nChatGPT said:\nTest received.",
            "\u{fffc}",
        ] {
            let units: Vec<u16> = raw.encode_utf16().collect();
            let selected = bounded_uia_selection(1, |_, _| Some(units.as_slice()));
            assert!(
                matches!(
                    selected,
                    Selection::DocumentUnreadable(DocumentReadIssue::EmbeddedObject)
                ),
                "expected EmbeddedObject rejection for UIA text containing U+FFFC"
            );
            let error = selection_unavailable(&selected, false);
            assert!(document_failure_allows_manual_recovery(error));
        }

        // Truncated or malformed UTF-16 still reports Incomplete before EmbeddedObject.
        let malformed = [0xfffc_u16, 0xd800];
        assert!(matches!(
            bounded_uia_selection(1, |_, _| Some(malformed.as_slice())),
            Selection::Incomplete
        ));

        // EmbeddedObject stops the ancestor walk immediately instead of falling back.
        let candidates = std::iter::once((
            false,
            Selection::DocumentUnreadable(DocumentReadIssue::EmbeddedObject),
        ))
        .chain(std::iter::once_with(|| {
            panic!("continued walking after EmbeddedObject")
        }));
        assert!(matches!(
            scoped_text_selection(candidates),
            Selection::DocumentUnreadable(DocumentReadIssue::EmbeddedObject)
        ));
    }

    #[test]
    fn document_embedded_object_fallback_gates_and_appcommand_copy() {
        use std::sync::atomic::AtomicIsize;
        use windows_sys::Win32::System::LibraryLoader::GetModuleHandleW;

        let selected = Selection::DocumentEmbeddedObject;
        assert_eq!(
            selection_unavailable(&selected, false),
            DOCUMENT_EMBEDDED_OBJECT
        );
        assert_eq!(
            selection_unavailable(&selected, true),
            DOCUMENT_EMBEDDED_OBJECT
        );
        assert!(document_failure_allows_manual_recovery(
            selection_unavailable(&selected, false)
        ));
        assert!(!ia2_has_fallback(true, true, &selected));

        // When clipboard fallback is disabled, never touch the clipboard or send messages.
        let cancel = AtomicBool::new(false);
        let mut confirmed_empty = true;
        let disabled = clipboard_document_selection(
            null_mut(),
            null_mut(),
            null_mut(),
            false,
            &selected,
            &cancel,
            &mut confirmed_empty,
        );
        assert_eq!(disabled, Err(DOCUMENT_EMBEDDED_OBJECT.into()));
        assert!(!confirmed_empty);

        // Only plain-text and known Chromium text-HTML HGLOBAL formats are restorable.
        for allowed in [
            "HTML Format",
            "Chromium internal source RFH token",
            "Chromium internal source URL",
        ] {
            assert!(is_restorable_registered_clipboard_format(allowed));
        }
        for rejected in ["PNG", "Rich Text Format", "Object Descriptor", ""] {
            assert!(!is_restorable_registered_clipboard_format(rejected));
        }
        assert_eq!(appcommand_copy_lparam(), 36 << 16);

        // Verify targeted WM_APPCOMMAND(APPCOMMAND_COPY) dispatch & cancel gate on a local HWND.
        static RECEIVED_WPARAM: AtomicUsize = AtomicUsize::new(0);
        static RECEIVED_LPARAM: AtomicIsize = AtomicIsize::new(0);
        static REPLY_RESULT: AtomicIsize = AtomicIsize::new(1);
        use std::sync::atomic::AtomicUsize;

        unsafe extern "system" fn probe_proc(
            hwnd: HWND,
            msg: u32,
            wparam: usize,
            lparam: isize,
        ) -> isize {
            if msg == WM_APPCOMMAND {
                RECEIVED_WPARAM.store(wparam, Ordering::SeqCst);
                RECEIVED_LPARAM.store(lparam, Ordering::SeqCst);
                return REPLY_RESULT.load(Ordering::SeqCst);
            }
            DefWindowProcW(hwnd, msg, wparam, lparam)
        }

        let class_name = wide("QingDockAppCommandProbe");
        let hinstance = unsafe { GetModuleHandleW(null()) };
        let wc = WNDCLASSW {
            lpfnWndProc: Some(probe_proc),
            hInstance: hinstance,
            lpszClassName: class_name.as_ptr(),
            ..unsafe { std::mem::zeroed() }
        };
        let _ = unsafe { RegisterClassW(&wc) };
        let hwnd = unsafe {
            CreateWindowExW(
                0,
                class_name.as_ptr(),
                wide("probe").as_ptr(),
                0,
                0,
                0,
                0,
                0,
                HWND_MESSAGE,
                null_mut(),
                hinstance,
                null(),
            )
        };
        assert!(!hwnd.is_null());

        RECEIVED_WPARAM.store(0, Ordering::SeqCst);
        RECEIVED_LPARAM.store(0, Ordering::SeqCst);
        cancel.store(true, Ordering::SeqCst);
        assert!(send_appcommand_copy(hwnd, &cancel).is_err());
        assert_eq!(RECEIVED_WPARAM.load(Ordering::SeqCst), 0);

        cancel.store(false, Ordering::SeqCst);
        REPLY_RESULT.store(1, Ordering::SeqCst);
        assert_eq!(send_appcommand_copy(hwnd, &cancel), Ok(true));
        assert_eq!(RECEIVED_WPARAM.load(Ordering::SeqCst), hwnd as usize);
        assert_eq!(RECEIVED_LPARAM.load(Ordering::SeqCst), 36 << 16);

        REPLY_RESULT.store(0, Ordering::SeqCst);
        assert_eq!(send_appcommand_copy(hwnd, &cancel), Ok(false));

        unsafe {
            DestroyWindow(hwnd);
        }
    }

    #[test]
    fn does_not_probe_an_outer_document_past_the_focused_text_scope() {
        for candidate in [
            Selection::Empty,
            Selection::Unsupported,
            Selection::Unknown,
            Selection::RangeUnavailable,
        ] {
            let candidates = std::iter::once((true, candidate)).chain(std::iter::once_with(|| {
                panic!("read past the active text scope")
            }));
            assert!(!matches!(
                scoped_text_selection(candidates),
                Selection::Found(_)
            ));
        }
    }

    #[test]
    fn ia2_document_fallback_accepts_only_a_positive_exact_range() {
        for selected in [
            Selection::Empty,
            Selection::Password,
            Selection::FocusUnverified,
            Selection::Incomplete,
            Selection::TimedOut,
            Selection::Busy,
            Selection::Unknown,
            Selection::Found("old".into()),
            Selection::DocumentUnreadable(DocumentReadIssue::EmbeddedObject),
        ] {
            assert!(!ia2_has_fallback(true, true, &selected));
        }
        assert!(ia2_has_fallback(true, true, &Selection::Unsupported));
        assert!(ia2_has_fallback(true, true, &Selection::RangeUnavailable));
        assert!(!ia2_has_fallback(false, true, &Selection::Unsupported));
        assert!(!ia2_has_fallback(true, false, &Selection::Unsupported));

        let marked = Selection::DocumentUnreadable(DocumentReadIssue::EmbeddedObject);
        assert_eq!(
            selection_unavailable(&marked, false),
            "接口返回对象占位符，选区未核实。"
        );
        assert_eq!(
            selection_unavailable(&marked, true),
            "接口返回对象占位符，选区未核实。"
        );
        for issue in [
            DocumentReadIssue::InterfaceUnavailable,
            DocumentReadIssue::RangeUnverified,
            DocumentReadIssue::EmbeddedObject,
        ] {
            assert!(document_failure_allows_manual_recovery(
                selection_unavailable(&Selection::DocumentUnreadable(issue), false)
            ));
        }
        for disallowed in [
            Selection::Empty,
            Selection::Password,
            Selection::Unknown,
            Selection::FocusUnverified,
            Selection::Incomplete,
            Selection::TimedOut,
            Selection::Busy,
            Selection::RangeUnavailable,
            Selection::DocumentUnreadable(DocumentReadIssue::FocusUnverified),
        ] {
            assert!(!document_failure_allows_manual_recovery(
                selection_unavailable(&disallowed, false)
            ));
        }
        let phrase = " 甲🦊\r\n乙 ";
        let units: Vec<_> = phrase.encode_utf16().collect();
        let end = units.len() as i32 + 10;
        assert_eq!(exact_ia2_range_text(10, end, &units).as_deref(), Ok(phrase));
        assert_eq!(
            exact_ia2_range_text(0, 1, &[0xfffc]),
            Err(DocumentReadIssue::EmbeddedObject)
        );
        assert_eq!(
            exact_ia2_range_text(0, 2, &[0xfffc]),
            Err(DocumentReadIssue::RangeUnverified)
        );
        assert_eq!(
            exact_ia2_range_text(0, 2, &[0xfffc, 0xd800]),
            Err(DocumentReadIssue::RangeUnverified)
        );
        for (start, end, units) in [
            (0, 0, &[][..]),
            (-1, 0, &[b'a' as u16][..]),
            (0, 1, &[0xfffc][..]),
            (0, 1, &[0][..]),
            (0, 1, &[0xd800][..]),
            (0, 1, &[32][..]),
            (0, 2, &[b'a' as u16][..]),
            (0, i32::MAX, &[b'a' as u16][..]),
        ] {
            assert!(exact_ia2_range_text(start, end, units).is_err());
        }
    }

    #[test]
    fn verifies_a_focus_path_beyond_twenty_four_ancestors() {
        struct SourceWindow(HWND);
        impl Drop for SourceWindow {
            fn drop(&mut self) {
                unsafe {
                    DestroyWindow(self.0);
                    CoUninitialize();
                }
            }
        }

        unsafe {
            CoInitializeEx(None, COINIT_MULTITHREADED).ok().unwrap();
            let create = |class, style, parent| {
                CreateWindowExW(
                    0,
                    wide(class).as_ptr(),
                    wide("Selection fixture").as_ptr(),
                    style,
                    0,
                    0,
                    80,
                    24,
                    parent,
                    null_mut(),
                    null_mut(),
                    null(),
                )
            };
            let source = SourceWindow(create("Static", 0, null_mut()));
            assert!(!source.0.is_null());
            let mut parent = source.0;
            for _ in 0..32 {
                parent = create("Static", WS_CHILD | WS_VISIBLE, parent);
                assert!(!parent.is_null());
            }
            let edit = create("Edit", WS_CHILD | WS_VISIBLE, parent);
            assert!(!edit.is_null());

            let automation: IUIAutomation =
                CoCreateInstance(&CUIAutomation, None, CLSCTX_INPROC_SERVER).unwrap();
            let element = automation
                .ElementFromHandle(windows::Win32::Foundation::HWND(edit))
                .unwrap();
            let path = focused_path(
                &automation,
                source.0,
                &element,
                Some(Instant::now() + UIA_WAIT),
            );
            assert!(matches!(path, Ok((path, nearest)) if path.len() > 24 && nearest == edit));
            assert!(matches!(
                focused_path(&automation, source.0, &element, Some(Instant::now())),
                Err(Selection::TimedOut)
            ));
            assert!(matches!(
                focused_path(
                    &automation,
                    parent,
                    &element,
                    Some(Instant::now() + UIA_WAIT)
                ),
                Err(Selection::Unknown)
            ));
        }
    }

    #[test]
    fn verifies_a_native_edit_range_without_changing_the_clipboard() {
        unsafe {
            let window = |class, style| {
                CreateWindowExW(
                    0,
                    wide(class).as_ptr(),
                    wide("sample text").as_ptr(),
                    style,
                    0,
                    0,
                    80,
                    24,
                    null_mut(),
                    null_mut(),
                    null_mut(),
                    null(),
                )
            };
            let edit = window("Edit", 0);
            let secret = window("Edit", ES_PASSWORD as u32);
            let non_text = window("Static", 0);
            assert!(!edit.is_null() && !secret.is_null() && !non_text.is_null());
            SendMessageW(edit, EM_SETSEL, 4, 4);
            assert_eq!(native_edit_selection(edit), EditEvidence::Empty);
            SendMessageW(edit, EM_SETSEL, 0, 6);
            assert_eq!(native_edit_selection(edit), EditEvidence::Selected);
            SendMessageW(secret, EM_SETSEL, 0, 6);
            assert_eq!(native_edit_selection(secret), EditEvidence::Password);
            assert_eq!(native_edit_selection(non_text), EditEvidence::Unknown);
            DestroyWindow(non_text);
            DestroyWindow(secret);
            DestroyWindow(edit);
        }
    }
}

#[cfg(test)]
mod process_output_tests {
    use super::*;

    #[test]
    fn retains_output_without_waiting_for_inherited_writers() {
        const NAME: &str =
            "native::process_output_tests::retains_output_without_waiting_for_inherited_writers";
        const ARGS: [&str; 3] = ["--exact", NAME, "--nocapture"];
        let executable = std::env::current_exe().unwrap();
        match std::env::var("QINGDOCK_INPUT").as_deref() {
            Ok("qingdock-test-inherited-reader-parent") => {
                write!(io::stdout(), "stdout-before-exit").unwrap();
                write!(io::stderr(), "stderr-before-exit").unwrap();
                io::stdout().flush().unwrap();
                io::stderr().flush().unwrap();
                Command::new(executable)
                    .args(ARGS)
                    .stdin(Stdio::null())
                    .stdout(Stdio::inherit())
                    .stderr(Stdio::inherit())
                    .env("QINGDOCK_INPUT", "qingdock-test-inherited-reader-child")
                    .creation_flags(CREATE_NO_WINDOW)
                    .spawn()
                    .unwrap();
            }
            Ok("qingdock-test-inherited-reader-volume") => {
                for _ in 0..32 {
                    io::stdout().write_all(&[b'x'; 8192]).unwrap();
                }
                io::stderr()
                    .write_all(b"stderr-after-large-stdout")
                    .unwrap();
            }
            Ok("qingdock-test-inherited-reader-child") => {
                thread::sleep(Duration::from_secs(3));
                // No test-harness write after the caller drops the read ends.
                std::process::exit(0);
            }
            _ => {
                let args = ARGS.map(str::to_owned);
                let result = execute(
                    &executable,
                    &args,
                    Some("qingdock-test-inherited-reader-parent"),
                    None,
                    &[],
                    &AtomicBool::new(false),
                )
                .unwrap();
                assert!(result.contains("stdout-before-exit"), "{result}");
                assert!(result.contains("stderr-before-exit"), "{result}");
                assert!(result.contains("输出通道尚未关闭"), "{result}");
                let volume = execute(
                    &executable,
                    &args,
                    Some("qingdock-test-inherited-reader-volume"),
                    None,
                    &[],
                    &AtomicBool::new(false),
                )
                .unwrap();
                assert!(
                    volume.contains("超出显示上限") && volume.contains("stderr-after-large-stdout")
                );
                assert!(!volume.contains("输出通道尚未关闭") && volume.len() < 151_000);
            }
        }
    }
}
