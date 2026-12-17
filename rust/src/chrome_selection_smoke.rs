//! Optional diagnostic for an owned, local Chrome page. It is not a smoke
//! verdict, a browser compatibility claim, or a selection fallback.
use super::{is_same_executable, native, wide, App};
use std::{
    ffi::c_void, fs, mem::size_of, path::{Component, Path, PathBuf, Prefix},
    ptr::{null, null_mut}, sync::atomic::AtomicBool, thread,
    time::{Duration, Instant, SystemTime, UNIX_EPOCH},
};
use windows_sys::Win32::{
    Foundation::{CloseHandle, HANDLE, HWND, WAIT_TIMEOUT},
    System::{
        JobObjects::{AssignProcessToJobObject, CreateJobObjectW, JobObjectExtendedLimitInformation,
            SetInformationJobObject, JOBOBJECT_EXTENDED_LIMIT_INFORMATION, JOB_OBJECT_LIMIT_KILL_ON_JOB_CLOSE},
        Threading::{CreateProcessW, ResumeThread, TerminateProcess, WaitForSingleObject,
            CREATE_SUSPENDED, PROCESS_INFORMATION, STARTUPINFOW},
    },
    UI::WindowsAndMessaging::{
        AllowSetForegroundWindow, GetAncestor, GetForegroundWindow, GetWindowTextW, GetWindowThreadProcessId,
        IsWindowVisible, GA_ROOT,
    },
};

const EXPECTED: &str = "QingDock owned browser prose";
const HTML: &str = r##"<!DOCTYPE html><meta charset="utf-8">
<meta http-equiv="Content-Security-Policy" content="default-src 'none'; script-src 'unsafe-inline'">
<title>Owned probe waiting</title>
<p id="plain" tabindex="0">QingDock owned browser prose</p>
<p id="nested" tabindex="0" hidden><strong>QingDock</strong> owned <em>browser</em> <a href="#owned">prose</a></p>
<script>
const nonce = "__NONCE__";
let phase = -1, selectedAt = 0;
function begin(n, now) {
  phase = n;
  const first = document.getElementById('plain'), second = document.getElementById('nested');
  first.hidden = n !== 0; second.hidden = n !== 1;
  const target = n === 0 ? first : second;
  target.focus({preventScroll:true});
  const range = document.createRange();
  range.selectNodeContents(target);
  const selection = window.getSelection();
  selection.removeAllRanges();
  selection.addRange(range);
  selectedAt = now;
}
function witness() {
  const selected = window.getSelection();
  const target = phase === 0 ? document.getElementById('plain') : document.getElementById('nested');
  const ready = phase >= 0 && document.visibilityState === 'visible' && document.hasFocus()
    && document.activeElement === target && selected.rangeCount === 1
    && target.contains(selected.anchorNode) && target.contains(selected.focusNode)
    && selected.toString() === "QingDock owned browser prose";
  const label = nonce + (ready ? (phase === 0 ? " plain ready" : " nested ready") : " waiting");
  if (document.title !== label) document.title = label;
}
function frame(now) {
  if (document.visibilityState === 'visible' && document.hasFocus()) {
    if (phase < 0) begin(0, now);
    else if (phase === 0 && now - selectedAt >= 1150) begin(1, now);
  }
  witness();
  requestAnimationFrame(frame);
}
document.addEventListener('selectionchange', witness);
document.addEventListener('visibilitychange', witness);
window.addEventListener('blur', witness);
requestAnimationFrame(frame);
</script>"##;

struct OwnedDir(PathBuf);
impl Drop for OwnedDir {
    fn drop(&mut self) { let _ = fs::remove_dir_all(&self.0); }
}

struct Child { job: HANDLE, process: HANDLE, pid: u32 }
impl Drop for Child {
    fn drop(&mut self) {
        unsafe {
            CloseHandle(self.job); // The job contains only this suspended-launch tree.
            WaitForSingleObject(self.process, 200);
            CloseHandle(self.process);
        }
    }
}

fn canonical_dos(path: &Path) -> Option<PathBuf> {
    let full = fs::canonicalize(path).ok()?;
    let raw = full.to_str()?;
    let raw = raw.strip_prefix(r"\\?\").unwrap_or(raw);
    if raw.chars().any(|c| matches!(c, '"' | '\r' | '\n')) || raw.encode_utf16().count() > 1024 { return None; }
    let path = Path::new(raw);
    (path.is_absolute() && matches!(path.components().next(),
        Some(Component::Prefix(prefix)) if matches!(prefix.kind(), Prefix::Disk(_))))
        .then(|| path.to_owned())
}

fn launch(exe: &Path, profile: &Path, page: &url::Url, owner: HWND, deadline: Instant)
    -> Result<Child, &'static str>
{
    let application = wide(exe.to_str().ok_or("inconclusive_binary_path")?);
    let mut command = wide(&format!(
        r#""{}" --user-data-dir="{}" --no-first-run --no-default-browser-check --disable-sync --disable-background-networking --new-window "{}""#,
        exe.to_str().ok_or("inconclusive_binary_path")?, profile.to_str().ok_or("inconclusive_profile_path")?, page));
    unsafe {
        let job = CreateJobObjectW(null(), null());
        if job.is_null() { return Err("inconclusive_job_create"); }
        let mut limits: JOBOBJECT_EXTENDED_LIMIT_INFORMATION = std::mem::zeroed();
        limits.BasicLimitInformation.LimitFlags = JOB_OBJECT_LIMIT_KILL_ON_JOB_CLOSE;
        if SetInformationJobObject(job, JobObjectExtendedLimitInformation,
            (&limits as *const JOBOBJECT_EXTENDED_LIMIT_INFORMATION).cast::<c_void>(),
            size_of::<JOBOBJECT_EXTENDED_LIMIT_INFORMATION>() as u32) == 0
        {
            CloseHandle(job);
            return Err("inconclusive_job_limits");
        }
        let mut start: STARTUPINFOW = std::mem::zeroed();
        start.cb = size_of::<STARTUPINFOW>() as u32;
        let mut proc: PROCESS_INFORMATION = std::mem::zeroed();
        if CreateProcessW(application.as_ptr(), command.as_mut_ptr(), null(), null(), 0,
            CREATE_SUSPENDED, null(), null(), &start, &mut proc) == 0
        {
            CloseHandle(job);
            return Err("inconclusive_chrome_start");
        }
        let child = Child { job, process: proc.hProcess, pid: proc.dwProcessId };
        // No child can start before the job takes ownership. Never touch a
        // preexisting Chrome process, including when nesting is unavailable.
        let assigned = AssignProcessToJobObject(job, proc.hProcess) != 0;
        if assigned && GetForegroundWindow() == owner {
            AllowSetForegroundWindow(child.pid);
        }
        let running = assigned && Instant::now() < deadline && ResumeThread(proc.hThread) != u32::MAX;
        if !assigned { TerminateProcess(proc.hProcess, 1); }
        CloseHandle(proc.hThread);
        if !assigned { Err("inconclusive_job_assignment") }
        else if !running { Err("inconclusive_chrome_resume") }
        else { Ok(child) }
    }
}

fn witness(child: &Child, exe: &[u16], title: &str) -> Option<(HWND, HWND)> {
    unsafe {
        let root = GetForegroundWindow();
        let mut pid = 0;
        if root.is_null() || GetAncestor(root, GA_ROOT) != root || IsWindowVisible(root) == 0
            || GetWindowThreadProcessId(root, &mut pid) == 0 || pid == 0 || pid != child.pid
            || WaitForSingleObject(child.process, 0) != WAIT_TIMEOUT || !is_same_executable(pid, exe)
        { return None; }
        let mut units = [0u16; 160];
        let n = GetWindowTextW(root, units.as_mut_ptr(), units.len() as i32);
        if n <= 0 || n as usize >= units.len() - 1 { return None; }
        let actual = String::from_utf16(&units[..n as usize]).ok()?;
        if actual != title && actual.strip_suffix(" - Google Chrome") != Some(title) { return None; }
        let focus = native::focused_window(root);
        (!focus.is_null() && GetAncestor(focus, GA_ROOT) == root && GetForegroundWindow() == root)
            .then_some((root, focus))
    }
}

fn sample(child: &Child, executable: &[u16], owner: HWND, title: &str,
          ready_until: Instant, hard_end: Instant) -> &'static str {
    // The actual production broker is entitled to its original 650 ms.
    // Only admit another call with enough space in this fixture's deadline.
    while Instant::now() < ready_until && hard_end.saturating_duration_since(Instant::now()) >= Duration::from_millis(680) {
        if let Some(before) = witness(child, executable, title) {
            // Do not pass expected_focus through selection_at_focus: that
            // entry deliberately disables the same-document IA2 fallback.
            let result = native::selection(before.0 as usize, owner as usize, false, &AtomicBool::new(false));
            if witness(child, executable, title) != Some(before) { return "inconclusive_source_drift"; }
            return match result {
                Ok(Some(text)) if text == EXPECTED => "exact",
                Ok(Some(_)) => "different",
                Ok(None) => "empty",
                Err(error) => match error.as_str() {
                    "未取得同一文档的兼容选区接口。" => "document_interface",
                    "未能核实文档的文字范围。" => "document_range",
                    "接口返回对象占位符，选区未核实。" => "document_object_response",
                    "本次未取得文本选区接口。" => "unsupported",
                    "应用未返回可读的选区范围。" => "range_unreadable",
                    "无法确认选区的焦点来源。" | "未能确认同一文档的焦点。" => "focus_unverified",
                    "读取选区超时。" => "inconclusive_timeout",
                    "上次选区读取尚未结束。" => "inconclusive_broker_busy",
                    _ => "inconclusive_broker",
                },
            };
        }
        if unsafe { WaitForSingleObject(child.process, 0) } != WAIT_TIMEOUT { return "inconclusive_chrome_exit"; }
        thread::sleep(Duration::from_millis(20));
    }
    "inconclusive_readiness"
}

fn probe(owner: HWND) -> Result<(&'static str, &'static str), &'static str> {
    let started = Instant::now();
    let hard_end = started + Duration::from_millis(4800);
    let exe = [
        r"C:\Program Files\Google\Chrome\Application\chrome.exe",
        r"C:\Program Files (x86)\Google\Chrome\Application\chrome.exe",
    ].into_iter().find_map(|candidate| {
        let path = canonical_dos(Path::new(candidate))?;
        (path.is_file() && path.to_str()?.eq_ignore_ascii_case(candidate)).then_some(path)
    }).ok_or("inconclusive_chrome_missing")?;
    let executable = wide(exe.to_str().ok_or("inconclusive_binary_path")?);
    let executable = executable.strip_suffix(&[0]).ok_or("inconclusive_binary_path")?;
    let nonce = format!("QingDockOwned-{}-{}", std::process::id(),
        SystemTime::now().duration_since(UNIX_EPOCH).map_err(|_| "inconclusive_fixture_clock")?.as_nanos());
    let temp = std::env::temp_dir().join(&nonce);
    fs::create_dir(&temp).map_err(|_| "inconclusive_profile_create")?;
    let owned = OwnedDir(temp);
    let temp = canonical_dos(&owned.0).ok_or("inconclusive_profile_path")?;
    let html = temp.join("selection.html");
    fs::write(&html, HTML.replace("__NONCE__", &nonce)).map_err(|_| "inconclusive_page_create")?;
    let html = canonical_dos(&html).ok_or("inconclusive_page_path")?;
    let page = url::Url::from_file_path(&html).map_err(|_| "inconclusive_page_path")?;
    if page.scheme() != "file" || page.host_str().is_some() || Instant::now() >= started + Duration::from_millis(850) {
        return Err("inconclusive_page_or_budget");
    }
    let child = launch(&exe, &temp.join("profile"), &page, owner,
        started + Duration::from_millis(1700))?;
    let plain = sample(&child, executable, owner, &format!("{nonce} plain ready"),
        started + Duration::from_millis(3050), hard_end);
    let nested = if plain == "inconclusive_timeout" {
        "inconclusive_first_timeout" // The broker's one real lease may remain held.
    } else {
        sample(&child, executable, owner, &format!("{nonce} nested ready"), hard_end, hard_end)
    };
    Ok((plain, nested))
}

pub(super) fn after_smoke(owner: HWND, elapsed: Duration) {
    if std::env::var_os("QINGDOCK_CI_CAPTURE").is_none()
        || std::env::var("GITHUB_ACTIONS").as_deref() != Ok("true")
        || std::env::var("RUNNER_ENVIRONMENT").as_deref() != Ok("github-hosted") { return; }
    // A near-budget successful smoke must never become a diagnostic timeout.
    if elapsed >= Duration::from_secs(83) {
        App::record_smoke(format_args!("owned Chrome selection: inconclusive_budget"));
        return;
    }
    let owner_id = owner as usize;
    let (tx, rx) = std::sync::mpsc::channel();
    if thread::Builder::new().name("qingdock-owned-chrome-smoke".into()).spawn(move || {
        let _ = tx.send(probe(owner_id as HWND));
    }).is_err() {
        App::record_smoke(format_args!("owned Chrome selection: inconclusive_fixture_thread"));
        return;
    }
    // Keep a hard outer bound even if a native process setup/cleanup call stalls.
    match rx.recv_timeout(Duration::from_millis(5200)) {
        Ok(Ok((plain, nested))) => App::record_smoke(format_args!(
            "owned Chrome selection: plain_first={plain} nested_second={nested} shared_process=true clipboard=false")),
        Ok(Err(category)) => App::record_smoke(format_args!("owned Chrome selection: {category}")),
        Err(_) => App::record_smoke(format_args!("owned Chrome selection: inconclusive_fixture_deadline")),
    }
}
