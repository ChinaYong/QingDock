use crate::{
    action_session::{send_if_current, TranslationPermit},
    anywhere_vision::PreparedVision,
    core::{self, Provider, Res, Turn},
    credentials,
    native::wide,
    online_translation,
};
use std::{
    ffi::c_void,
    io::{self, BufReader, Read},
    path::Path,
    ptr::{null, null_mut},
    sync::atomic::{AtomicBool, Ordering},
    time::{Duration, Instant},
};
use windows_sys::Win32::Networking::WinHttp::*;

struct Handle(*mut c_void);
impl Drop for Handle {
    fn drop(&mut self) {
        unsafe {
            if !self.0.is_null() {
                WinHttpCloseHandle(self.0);
            }
        }
    }
}
fn err(context: &str) -> String {
    format!("{context}：{}", io::Error::last_os_error())
}
fn make(h: *mut c_void, stage: &str) -> Res<Handle> {
    if h.is_null() {
        Err(err(stage))
    } else {
        Ok(Handle(h))
    }
}
fn check(value: i32, stage: &str) -> Res<()> {
    if value == 0 {
        Err(err(stage))
    } else {
        Ok(())
    }
}
pub(crate) fn http_failure(status: u32, wait_seconds: Option<u32>) -> String {
    let hint = match status {
        401 => "身份验证未通过，请检查 API 密钥。",
        402 => "请求因额度或预算限制被拒绝，请检查账户额度和密钥上限。",
        403 => "请求被拒绝，请检查模型访问权限或服务策略。",
        429 => "请求过于频繁或已达用量限制，请稍后再试。",
        503 => "服务暂时不可用，或当前没有可用的模型路由，请稍后再试。",
        500..=599 => "模型服务暂时出错，请稍后再试。",
        _ => "请求未成功，请检查服务地址、模型和配置。",
    };
    let mut message = format!("模型返回 HTTP {status}。{hint}");
    if let Some(seconds) =
        wait_seconds.filter(|s| (1..=3600).contains(s) && matches!(status, 429 | 503))
    {
        message.push_str(&format!(" 服务建议等待约 {seconds} 秒。"));
    }
    message
}

fn retry_seconds(value: &[u16]) -> Option<u32> {
    let text = String::from_utf16(value).ok()?;
    let text = text.trim();
    if text.is_empty() || !text.bytes().all(|b| b.is_ascii_digit()) {
        return None;
    }
    // Interpret only a short numeric delay. Dates or out-of-range values are
    // irrelevant to the generic message and are never surfaced as raw headers.
    text.parse().ok().filter(|s| (1..=3600).contains(s))
}
struct Response<'a>(&'a Handle, &'a AtomicBool);
impl Read for Response<'_> {
    fn read(&mut self, b: &mut [u8]) -> io::Result<usize> {
        if self.1.load(Ordering::Relaxed) {
            return Err(io::Error::other("已取消"));
        }
        let mut n = 0;
        if unsafe {
            WinHttpReadData(
                self.0 .0,
                b.as_mut_ptr().cast(),
                b.len().min(u32::MAX as usize) as u32,
                &mut n,
            )
        } == 0
        {
            return Err(io::Error::last_os_error());
        }
        Ok(n as usize)
    }
}
pub fn ask_scoped(
    provider: &Provider,
    scope: &Path,
    turns: &[Turn],
    cancel: &AtomicBool,
    auto: Option<&TranslationPermit>,
    require_remote_key: bool,
    on_delta: impl FnMut(&str) -> Res<()>,
) -> Res<core::Reply> {
    let saved_key = credentials::read(&credentials::target(scope, provider)?)?;
    ask_inner(
        provider,
        saved_key,
        turns,
        cancel,
        auto,
        require_remote_key,
        on_delta,
    )
}

pub(crate) fn ask_host_translation(
    provider: &Provider,
    scope: &Path,
    turns: &[Turn],
    cancel: &AtomicBool,
    auto: Option<&TranslationPermit>,
    on_delta: impl FnMut(&str) -> Res<()>,
) -> Res<core::Reply> {
    let target = credentials::target_in(scope, provider, credentials::Namespace::Host)?;
    let saved_key = credentials::read(&target)?;
    ask_inner(provider, saved_key, turns, cancel, auto, false, on_delta)
}

pub(crate) fn translate_online(
    translation: &online_translation::Translation,
    scope: &Path,
    text: &str,
    cancel: &AtomicBool,
    permit: &TranslationPermit,
) -> Res<Option<String>> {
    let key = credentials::read(&online_translation::credential_target(scope)?)?
        .ok_or("请先保存微软 Translator 的 API 密钥。")?;
    let (url, body) = translation.request(text)?;
    let reply = post_machine_translation(&url, &translation.headers(&key), &body, cancel, permit)?;
    translation.decode(&reply)
}

fn post_machine_translation(
    url: &url::Url,
    headers: &str,
    body: &[u8],
    cancel: &AtomicBool,
    permit: &TranslationPermit,
) -> Res<Vec<u8>> {
    const MAX_REPLY: u64 = 128 * 1024;
    if cancel.load(Ordering::Acquire) || !permit.is_current() {
        return Err("本次翻译已取消。".into());
    }
    let host = wide(url.host_str().ok_or("在线机翻地址无效。")?);
    let path = wide(&url[url::Position::BeforePath..]);
    let method = wide("POST");
    let agent = wide("QingDock/Translator");
    let headers = wide(headers);
    let https = url.scheme() == "https";
    let access = if https {
        WINHTTP_ACCESS_TYPE_AUTOMATIC_PROXY
    } else {
        WINHTTP_ACCESS_TYPE_NO_PROXY
    };
    unsafe {
        let session = make(
            WinHttpOpen(agent.as_ptr(), access, null(), null(), 0),
            "无法初始化在线机翻",
        )?;
        check(
            WinHttpSetTimeouts(session.0, 4000, 4000, 6000, 8000),
            "无法设置机翻超时",
        )?;
        let connection = make(
            WinHttpConnect(
                session.0,
                host.as_ptr(),
                url.port_or_known_default().ok_or("在线机翻端口无效。")?,
                0,
            ),
            "无法连接机翻服务",
        )?;
        let request = make(
            WinHttpOpenRequest(
                connection.0,
                method.as_ptr(),
                path.as_ptr(),
                null(),
                null(),
                null(),
                if https { WINHTTP_FLAG_SECURE } else { 0 },
            ),
            "无法创建机翻请求",
        )?;
        let disabled =
            WINHTTP_DISABLE_REDIRECTS | WINHTTP_DISABLE_COOKIES | WINHTTP_DISABLE_AUTHENTICATION;
        check(
            WinHttpSetOption(
                request.0,
                WINHTTP_OPTION_DISABLE_FEATURE,
                (&disabled as *const u32).cast(),
                4,
            ),
            "无法限制机翻请求",
        )?;
        check(
            send_if_current(Some(permit), cancel, || {
                WinHttpSendRequest(
                    request.0,
                    headers.as_ptr(),
                    (headers.len() - 1) as u32,
                    body.as_ptr().cast(),
                    body.len() as u32,
                    body.len() as u32,
                    0,
                )
            })
            .ok_or("本次翻译已取消。")?,
            "机翻请求发送失败",
        )?;
        check(
            WinHttpReceiveResponse(request.0, null_mut()),
            "未收到机翻响应",
        )?;
        let (mut status, mut size) = (0u32, 4u32);
        check(
            WinHttpQueryHeaders(
                request.0,
                WINHTTP_QUERY_STATUS_CODE | WINHTTP_QUERY_FLAG_NUMBER,
                null(),
                (&mut status as *mut u32).cast(),
                &mut size,
                null_mut(),
            ),
            "无法读取机翻响应状态",
        )?;
        if status != 200 {
            return Err(format!("微软 Translator 返回 HTTP {status}。"));
        }
        let mut bytes = Vec::new();
        Response(&request, cancel)
            .take(MAX_REPLY + 1)
            .read_to_end(&mut bytes)
            .map_err(|_| "未能读取完整机翻响应。")?;
        if bytes.len() as u64 > MAX_REPLY {
            return Err("机翻响应过大。".into());
        }
        Ok(bytes)
    }
}

/// Explicit Anywhere worker only. Keep the existing detached-reply policy
/// separate from the decoder's positive terminal evidence for launcher MRU.
pub(crate) struct VisionReply {
    pub(crate) reply: core::Reply,
    pub(crate) positive_terminal: bool,
}

/// The one-shot body was bound to the exact current/disk connection at approval.
pub(crate) fn ask_vision_scoped(
    scope: &Path,
    prepared: PreparedVision,
    cancel: &AtomicBool,
    on_delta: impl FnMut(&str) -> Res<()>,
) -> Res<VisionReply> {
    if cancel.load(Ordering::Acquire) {
        return Err("本次发送已取消。".into());
    }
    let saved_key = credentials::read(&credentials::target(scope, prepared.provider())?)?;
    ask_vision_inner(prepared, saved_key, cancel, on_delta)
}

fn ask_vision_inner(
    prepared: PreparedVision,
    saved_key: Option<String>,
    cancel: &AtomicBool,
    on_delta: impl FnMut(&str) -> Res<()>,
) -> Res<VisionReply> {
    if cancel.load(Ordering::Acquire) {
        return Err("本次发送已取消。".into());
    }
    let (provider, body) = prepared.into_wire()?;
    let url = provider.endpoint()?;
    let mut reply = ask_wire(
        &provider,
        saved_key,
        url,
        body,
        cancel,
        DispatchPolicy::Vision,
        on_delta,
    )?;
    let positive_terminal = reply.complete_for_history;
    // Detached one-shot media must not become an ordinary chat transcript.
    reply.complete_for_history = false;
    Ok(VisionReply {
        reply,
        positive_terminal,
    })
}

fn resolve_token(
    saved_key: Option<String>,
    token_env: Option<&str>,
    env: impl FnOnce(&str) -> Res<String>,
) -> Res<Option<String>> {
    match (saved_key, token_env.filter(|s| !s.trim().is_empty())) {
        (Some(key), _) => Ok(Some(key)),
        (None, Some(var)) => env(var).map(Some),
        _ => Ok(None),
    }
}

fn ask_inner(
    provider: &Provider,
    saved_key: Option<String>,
    turns: &[Turn],
    cancel: &AtomicBool,
    auto: Option<&TranslationPermit>,
    require_remote_key: bool,
    on_delta: impl FnMut(&str) -> Res<()>,
) -> Res<core::Reply> {
    let url = provider.endpoint()?;
    let body = serde_json::to_vec(
        &serde_json::json!({"model":provider.model,"stream":true,"messages":turns}),
    )
    .map_err(|e| e.to_string())?;
    ask_wire(
        provider,
        saved_key,
        url,
        body,
        cancel,
        DispatchPolicy::Text {
            auto,
            require_remote_key,
        },
        on_delta,
    )
}

enum DispatchPolicy<'a> {
    Text {
        auto: Option<&'a TranslationPermit>,
        require_remote_key: bool,
    },
    Vision,
}

// Native HTTP is private to the module: no out-of-module caller can supply
// arbitrary JSON/media or reuse the typed vision preparation as a text turn.
fn ask_wire(
    provider: &Provider,
    saved_key: Option<String>,
    url: url::Url,
    body: Vec<u8>,
    cancel: &AtomicBool,
    policy: DispatchPolicy<'_>,
    on_delta: impl FnMut(&str) -> Res<()>,
) -> Res<core::Reply> {
    let (auto, require_remote_key, vision) = match policy {
        DispatchPolicy::Text {
            auto,
            require_remote_key,
        } => (auto, require_remote_key, false),
        DispatchPolicy::Vision => (None, true, true),
    };
    let host = match url.host().unwrap() {
        url::Host::Ipv6(ip) => ip.to_string(),
        h => h.to_string(),
    };
    let mut path = url.path().to_string();
    if let Some(q) = url.query() {
        path.push('?');
        path.push_str(q);
    }
    let https = url.scheme() == "https";
    let agent = wide(concat!("QingDock/", env!("CARGO_PKG_VERSION")));
    let host = wide(&host);
    let path = wide(&path);
    let method = wide("POST");
    let mut header =
        "Content-Type: application/json\r\nAccept: text/event-stream, application/json\r\n"
            .to_owned();
    let token = resolve_token(saved_key, provider.token_env.as_deref(), |var| {
        std::env::var(var).map_err(|_| format!("未找到密钥环境变量 {var}。"))
    })?;
    if require_remote_key && !provider.is_local() && token.is_none() {
        return Err((if vision {
            "发送图片前，请先为当前模型连接配置 API 密钥。"
        } else {
            "发送选区前，请先为当前模型连接配置 API 密钥。"
        })
        .into());
    }
    if let Some(token) = token {
        let token = token.trim();
        credentials::validate_header(token)?;
        header.push_str("Authorization: Bearer ");
        header.push_str(token);
        header.push_str("\r\n");
    }
    let header = wide(&header);
    unsafe {
        // Local servers bypass proxies; HTTPS remote endpoints use Windows proxy defaults.
        let access = if provider.is_local() {
            WINHTTP_ACCESS_TYPE_NO_PROXY
        } else {
            WINHTTP_ACCESS_TYPE_AUTOMATIC_PROXY
        };
        let session = make(
            WinHttpOpen(agent.as_ptr(), access, null(), null(), 0),
            "无法初始化 HTTP",
        )?;
        check(
            WinHttpSetTimeouts(session.0, 5000, 5000, 10000, 22000),
            "无法配置超时",
        )?;
        let conn = make(
            WinHttpConnect(
                session.0,
                host.as_ptr(),
                url.port_or_known_default().unwrap_or(443),
                0,
            ),
            "无法连接模型",
        )?;
        let req = make(
            WinHttpOpenRequest(
                conn.0,
                method.as_ptr(),
                path.as_ptr(),
                null(),
                null(),
                null(),
                if https { WINHTTP_FLAG_SECURE } else { 0 },
            ),
            "无法创建请求",
        )?;
        let disable = WINHTTP_DISABLE_COOKIES
            | WINHTTP_DISABLE_REDIRECTS
            | (if vision {
                WINHTTP_DISABLE_AUTHENTICATION
            } else {
                0
            });
        check(
            WinHttpSetOption(
                req.0,
                WINHTTP_OPTION_DISABLE_FEATURE,
                (&disable as *const u32).cast(),
                4,
            ),
            "无法禁用 HTTP 重定向及 Cookie",
        )?;
        let mut size = 4;
        let mut status = 0u32;
        check(
            send_if_current(auto, cancel, || {
                WinHttpSendRequest(
                    req.0,
                    header.as_ptr(),
                    (header.len() - 1) as u32,
                    body.as_ptr().cast(),
                    body.len() as u32,
                    body.len() as u32,
                    0,
                )
            })
            .ok_or("本次发送已取消。")?,
            "模型请求发送失败",
        )?;
        check(
            WinHttpReceiveResponse(req.0, null_mut()),
            "没有收到模型响应",
        )?;
        check(
            WinHttpQueryHeaders(
                req.0,
                WINHTTP_QUERY_STATUS_CODE | WINHTTP_QUERY_FLAG_NUMBER,
                null(),
                (&mut status as *mut u32).cast(),
                &mut size,
                null_mut(),
            ),
            "无法读取 HTTP 状态",
        )?;
        if !(200..300).contains(&status) {
            let wait_seconds = if matches!(status, 429 | 503) {
                let name = wide("Retry-After");
                let mut value = [0u16; 32];
                let mut length = std::mem::size_of_val(&value) as u32;
                if WinHttpQueryHeaders(
                    req.0,
                    WINHTTP_QUERY_CUSTOM,
                    name.as_ptr(),
                    value.as_mut_ptr().cast(),
                    &mut length,
                    null_mut(),
                ) != 0
                {
                    value.get(..(length / 2) as usize).and_then(retry_seconds)
                } else {
                    None
                }
            } else {
                None
            };
            return Err(http_failure(status, wait_seconds));
        }
        let mut content_type = [0u16; 512];
        size = (content_type.len() * 2) as u32;
        let sse = WinHttpQueryHeaders(
            req.0,
            WINHTTP_QUERY_CONTENT_TYPE,
            null(),
            content_type.as_mut_ptr().cast(),
            &mut size,
            null_mut(),
        ) != 0
            && String::from_utf16_lossy(&content_type[..(size / 2) as usize])
                .to_ascii_lowercase()
                .contains("text/event-stream");
        core::decode_reply_with_completion(BufReader::new(Response(&req, cancel)), sse, on_delta)
    }
}

pub(crate) fn fetch_model_catalog(
    url: &url::Url,
    token: Option<&str>,
    cancel: &AtomicBool,
) -> Res<core::ModelCatalog> {
    const CONNECTION: &str = "未能读取模型列表。请检查连接，或手动填写模型名。";
    let deadline = Instant::now() + Duration::from_secs(7);
    let current = || {
        if cancel.load(Ordering::Relaxed) || Instant::now() >= deadline {
            Err(CONNECTION.to_owned())
        } else {
            Ok(())
        }
    };
    current()?;
    let host = match url.host().ok_or(CONNECTION)? {
        url::Host::Ipv6(ip) => ip.to_string(),
        host => host.to_string(),
    };
    let agent = wide(concat!("QingDock/", env!("CARGO_PKG_VERSION")));
    let host = wide(&host);
    let path = wide(url.path());
    let method = wide("GET");
    let mut headers = "Accept: application/json\r\n".to_owned();
    if let Some(token) = token {
        credentials::validate(token)?;
        headers.push_str("Authorization: Bearer ");
        headers.push_str(token);
        headers.push_str("\r\n");
    }
    let headers = wide(&headers);
    let access = if core::local(url) {
        WINHTTP_ACCESS_TYPE_NO_PROXY
    } else {
        WINHTTP_ACCESS_TYPE_AUTOMATIC_PROXY
    };
    let connected = |ok| {
        if ok {
            Ok(())
        } else {
            Err(CONNECTION.to_owned())
        }
    };
    unsafe {
        let session = Handle(WinHttpOpen(agent.as_ptr(), access, null(), null(), 0));
        connected(!session.0.is_null())?;
        connected(WinHttpSetTimeouts(session.0, 2000, 2000, 2000, 1500) != 0)?;
        let conn = Handle(WinHttpConnect(
            session.0,
            host.as_ptr(),
            url.port_or_known_default().ok_or(CONNECTION)?,
            0,
        ));
        connected(!conn.0.is_null())?;
        let request = Handle(WinHttpOpenRequest(
            conn.0,
            method.as_ptr(),
            path.as_ptr(),
            null(),
            null(),
            null(),
            if url.scheme() == "https" {
                WINHTTP_FLAG_SECURE
            } else {
                0
            },
        ));
        connected(!request.0.is_null())?;
        let disable =
            WINHTTP_DISABLE_COOKIES | WINHTTP_DISABLE_REDIRECTS | WINHTTP_DISABLE_AUTHENTICATION;
        // Cap the whole header wait in addition to the per-receive timeout.
        let header_ms = 2000u32;
        for (option, value) in [
            (WINHTTP_OPTION_DISABLE_FEATURE, disable),
            (WINHTTP_OPTION_RECEIVE_RESPONSE_TIMEOUT, header_ms),
        ] {
            connected(WinHttpSetOption(request.0, option, (&value as *const u32).cast(), 4) != 0)?;
        }
        current()?;
        connected(
            WinHttpSendRequest(
                request.0,
                headers.as_ptr(),
                (headers.len() - 1) as u32,
                null(),
                0,
                0,
                0,
            ) != 0,
        )?;
        current()?;
        connected(WinHttpReceiveResponse(request.0, null_mut()) != 0)?;
        current()?;
        let mut status = 0u32;
        let mut size = 4;
        connected(
            WinHttpQueryHeaders(
                request.0,
                WINHTTP_QUERY_STATUS_CODE | WINHTTP_QUERY_FLAG_NUMBER,
                null(),
                (&mut status as *mut u32).cast(),
                &mut size,
                null_mut(),
            ) != 0,
        )?;
        if status != 200 {
            let reason = match status {
                401 | 403 => "模型列表未授权，请检查 API 密钥和权限。",
                404 | 405 => "此服务未提供兼容的模型列表。",
                300..=399 => "模型列表返回重定向。",
                _ => "服务未返回模型列表。",
            };
            return Err(format!("HTTP {status}：{reason}请手动填写模型名。"));
        }
        let mut body = Vec::new();
        let mut chunk = [0; 8192];
        let mut reader = Response(&request, cancel);
        loop {
            current()?;
            let remaining = (core::MAX_CATALOG_BODY + 1 - body.len()).min(chunk.len());
            let n = reader
                .read(&mut chunk[..remaining])
                .map_err(|_| CONNECTION)?;
            current()?;
            if n == 0 {
                break;
            }
            if body.len() + n > core::MAX_CATALOG_BODY {
                return Err("模型列表过大。请手动填写模型名。".into());
            }
            body.extend_from_slice(&chunk[..n]);
        }
        core::decode_catalog(&body, token)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::{
        io::{BufRead, Write},
        net::{TcpListener, TcpStream},
        thread,
        time::Duration,
    };
    #[test]
    fn saved_key_takes_precedence_then_environment_fallback() {
        let session_key = resolve_token(Some("direct".into()), Some("ENV"), |_| {
            panic!("saved key must bypass environment lookup")
        })
        .unwrap();
        assert_eq!(session_key.as_deref(), Some("direct"));
        let inherited_key = resolve_token(None, Some("ENV"), |name| {
            assert_eq!(name, "ENV");
            Ok("inherited".into())
        })
        .unwrap();
        assert_eq!(inherited_key.as_deref(), Some("inherited"));
        assert!(resolve_token(None, None, |_| unreachable!())
            .unwrap()
            .is_none());
    }

    fn fixture_reader(socket: TcpStream, timeout: Duration) -> BufReader<TcpStream> {
        // Winsock accepts streams in the listener's nonblocking mode. Keep
        // listener.accept() bounded, but let the connected stream wait for I/O.
        socket
            .set_nonblocking(false)
            .expect("loopback stream: restore blocking mode");
        socket
            .set_read_timeout(Some(timeout))
            .expect("loopback stream: set read timeout");
        socket
            .set_write_timeout(Some(timeout))
            .expect("loopback stream: set write timeout");
        BufReader::new(socket)
    }

    #[test]
    fn loopback_fixture_waits_for_silent_peer_with_a_timeout() {
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        listener.set_nonblocking(true).unwrap();
        let _client =
            TcpStream::connect_timeout(&listener.local_addr().unwrap(), Duration::from_secs(2))
                .unwrap();
        let accept_start = Instant::now();
        let socket = loop {
            match listener.accept() {
                Ok((socket, _)) => break socket,
                Err(error)
                    if error.kind() == io::ErrorKind::WouldBlock
                        && accept_start.elapsed() < Duration::from_secs(2) =>
                {
                    thread::sleep(Duration::from_millis(10));
                }
                Err(error) => panic!("loopback idle fixture accept: {error}"),
            }
        };
        let mut reader = fixture_reader(socket, Duration::from_millis(100));
        // Leave the peer connected without writing. A nonblocking accepted
        // stream would return WouldBlock instead of Windows' receive timeout.
        let err = reader
            .read_line(&mut String::new())
            .expect_err("silent peer must time out");
        assert_eq!(
            err.kind(),
            io::ErrorKind::TimedOut,
            "unexpected idle receive error: {err:?}"
        );
    }

    fn local_sse(body: &'static str) -> (Res<String>, String) {
        local_reply(200, None, body)
    }

    fn local_reply(
        status: u32,
        retry_after: Option<&'static str>,
        body: &'static str,
    ) -> (Res<String>, String) {
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let provider = Provider {
            id: "test".into(),
            url: format!(
                "http://{}/v1/chat/completions",
                listener.local_addr().unwrap()
            ),
            model: "test".into(),
            token_env: None,
        };
        let thread = thread::spawn(move || {
            listener.set_nonblocking(true).unwrap();
            let start = std::time::Instant::now();
            let (socket, _) = loop {
                match listener.accept() {
                    Ok(x) => break x,
                    Err(e)
                        if e.kind() == io::ErrorKind::WouldBlock
                            && start.elapsed() < Duration::from_secs(8) =>
                    {
                        thread::sleep(Duration::from_millis(20))
                    }
                    Err(e) => panic!("loopback SSE accept: {e}"),
                }
            };
            let mut reader = fixture_reader(socket, Duration::from_secs(4));
            let mut line = String::new();
            reader
                .read_line(&mut line)
                .expect("loopback SSE request line");
            assert!(line.starts_with("POST /v1/chat/completions "));
            let mut length = 0;
            let mut authorized = false;
            loop {
                line.clear();
                let n = reader.read_line(&mut line).unwrap();
                if n == 0 || line == "\r\n" {
                    break;
                }
                if let Some((name, value)) = line.split_once(':') {
                    if name.eq_ignore_ascii_case("content-length") {
                        length = value.trim().parse::<usize>().unwrap();
                    } else if name.eq_ignore_ascii_case("authorization") {
                        authorized = value.trim() == "Bearer test-key";
                    }
                }
            }
            assert!(length > 0 && length < 4096);
            assert!(authorized);
            let mut b = vec![0; length];
            reader.read_exact(&mut b).unwrap();
            let payload: serde_json::Value = serde_json::from_slice(&b).unwrap();
            assert_eq!(payload["messages"][0]["content"], "你好");
            let extra =
                retry_after.map_or(String::new(), |value| format!("Retry-After: {value}\r\n"));
            write!(reader.get_mut(), "HTTP/1.1 {status} Fixture\r\nContent-Type: text/event-stream\r\nContent-Length: {}\r\n{extra}Connection: close\r\n\r\n{body}", body.len()).unwrap();
            listener
        });
        let mut visible = String::new();
        let answer = ask_inner(
            &provider,
            Some("test-key".into()),
            &[Turn::new("user", "你好")],
            &AtomicBool::new(false),
            None,
            false,
            |part| {
                visible.push_str(part);
                Ok(())
            },
        );
        let listener = thread.join().unwrap();
        assert!(
            matches!(listener.accept(), Err(e) if e.kind() == io::ErrorKind::WouldBlock),
            "a single user request must not open a second connection"
        );
        (answer.map(|reply| reply.text), visible)
    }

    #[test]
    fn one_owned_vision_request_carries_exact_png_and_question_without_auth_or_history() {
        owned_vision_request_peer(false, Some("stop"));
    }

    #[test]
    fn one_owned_direct_panel_png_request_carries_only_fixed_question_and_exact_png() {
        // Starts at the prepared Document boundary. The dormant production
        // flag still prevents native PNG Direct Send; TXT/MD smoke separately
        // exercises the shared painted/fresh native confirmation receipt.
        owned_vision_request_peer(true, Some("stop"));
    }

    #[test]
    fn owned_vision_only_reports_positive_mru_evidence_for_complete_reply() {
        owned_vision_request_peer(false, Some("fixture-unknown-finish"));
        owned_vision_request_peer(false, Some("length"));
        owned_vision_request_peer(false, None);
    }

    fn owned_vision_request_peer(panel_direct: bool, finish_reason: Option<&str>) {
        let finish_reason = finish_reason.map(str::to_owned);
        use crate::{
            anywhere_question::{Document, DocumentId},
            anywhere_vision::fixture_profile,
            anywhere_wic::{normalize_png, PNG_FIXTURE},
            core::{TextDispatch, TextDispatchMode},
        };
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        listener.set_nonblocking(true).unwrap();
        let mut config = fixture_profile(&format!(
            "http://{}/v1/chat/completions",
            listener.local_addr().unwrap()
        ));
        // Independent literal oracle, not the production fixed-question constant.
        let (question, system) = if panel_direct {
            (
                "请按预设指令处理这张图片。",
                "合成图片预设 🦊\r\n只核对图像。  ",
            )
        } else {
            (
                "  >图像不是关键字 你好🦊\r\n\t保持尾空格  ",
                "看图，不要改写。\r\n ",
            )
        };
        config.presets[0].system_prompt = system.into();
        config.presets[0].text_dispatch = Some(TextDispatch {
            mode: if panel_direct {
                TextDispatchMode::Direct
            } else {
                TextDispatchMode::Compose
            },
            home: false,
            super_panel: false,
            question_image: !panel_direct,
            super_panel_file_body: false,
            super_panel_file_direct: false,
            super_panel_png: false,
            super_panel_png_direct: panel_direct,
            super_panel_jpeg: false,
            super_panel_jpeg_direct: false,
            super_panel_jpeg_downsample: false,
        });
        let preset = config.presets[0].clone();
        let target = (if panel_direct {
            config.super_panel_direct_png_target(&preset)
        } else {
            config.question_image_target(&preset)
        })
        .unwrap();
        let mut next_doc = 0;
        let mut prepare = |image| {
            let id = DocumentId::allocate(&mut next_doc).unwrap();
            let image = std::sync::Arc::new(image);
            if panel_direct {
                let doc =
                    Document::from_direct_panel_png(id, preset.clone(), target.clone(), image)
                        .unwrap();
                assert!(
                    doc.direct_file_waiting()
                        && doc.pending().is_none()
                        && doc.vision_local_basename().is_none()
                );
                return doc
                    .prepare_confirmed_direct_image(doc.stamp(), &config, &config)
                    .unwrap()
                    .request;
            }
            let mut doc = Document::from_home_vision(
                id,
                question.into(),
                preset.clone(),
                target.clone(),
                image,
            )
            .unwrap();
            assert_eq!(doc.initial_question(), question);
            assert!(!doc.change_preview(true) && !doc.can_copy_context() && !doc.can_replace());
            assert!(doc
                .prepare_vision_send(doc.stamp(), question, &config, &config, true)
                .is_err());
            doc.prepare_vision_send(doc.stamp(), question, &config, &config, false)
                .unwrap()
                .request
        };
        let cancelled_image = normalize_png(PNG_FIXTURE.to_vec()).unwrap();
        assert!(ask_vision_inner(
            prepare(cancelled_image),
            None,
            &AtomicBool::new(true),
            |_| Ok(())
        )
        .is_err());
        assert!(matches!(listener.accept(), Err(e) if e.kind() == io::ErrorKind::WouldBlock));
        let image = normalize_png(PNG_FIXTURE.to_vec()).unwrap();
        let original = image.fixture_bytes().to_vec(); // exact compressed object that will move into the request
        let prepared = prepare(image);
        let expected = match finish_reason.as_deref() {
            Some("stop") => Some(true),
            Some("fixture-unknown-finish") => Some(false),
            _ => None,
        };
        let server = thread::spawn(move || {
            let start = Instant::now();
            let socket = loop {
                match listener.accept() {
                    Ok((socket, _)) => break socket,
                    Err(error)
                        if error.kind() == io::ErrorKind::WouldBlock
                            && start.elapsed() < Duration::from_secs(8) =>
                    {
                        thread::sleep(Duration::from_millis(20))
                    }
                    Err(error) => panic!("vision fixture accept: {error}"),
                }
            };
            let mut reader = fixture_reader(socket, Duration::from_secs(4));
            let mut line = String::new();
            reader.read_line(&mut line).unwrap();
            assert!(line.starts_with("POST /v1/chat/completions "));
            let mut n = 0;
            loop {
                line.clear();
                let count = reader.read_line(&mut line).unwrap();
                if count == 0 || line == "\r\n" {
                    break;
                }
                if let Some((name, value)) = line.split_once(':') {
                    assert!(!name.eq_ignore_ascii_case("authorization"));
                    assert!(!name.eq_ignore_ascii_case("cookie"));
                    if name.eq_ignore_ascii_case("content-length") {
                        n = value.trim().parse::<usize>().unwrap();
                    }
                }
            }
            assert!((1..4096).contains(&n));
            let mut data = vec![0u8; n];
            reader.read_exact(&mut data).unwrap();
            let body: serde_json::Value = serde_json::from_slice(&data).unwrap();
            let url = body["messages"][1]["content"][1]["image_url"]["url"]
                .as_str()
                .unwrap();
            let encoded = url.strip_prefix("data:image/png;base64,").unwrap();
            // Independent little fixture decoder (streaming bits, not the
            // serializer's three-byte encoder); check the exact owned bytes.
            let alphabet = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789+/";
            let mut decoded = Vec::new();
            let (mut bits, mut acc) = (0, 0u16);
            for byte in encoded.bytes().take_while(|&b| b != b'=') {
                acc = (acc << 6) | alphabet.iter().position(|&c| c == byte).unwrap() as u16;
                bits += 6;
                if bits >= 8 {
                    bits -= 8;
                    decoded.push((acc >> bits) as u8);
                }
            }
            assert_eq!(decoded, original);
            assert_eq!(
                body,
                serde_json::json!({"model":"ordinary-fixture-name","stream":true,"messages":[
                    {"role":"system","content":system},
                    {"role":"user","content":[
                        {"type":"text","text":question},
                        {"type":"image_url","image_url":{"url":url}}
                    ]}
                ]})
            );
            let event = serde_json::json!({"choices":[{"delta":{"content":"图像回答"},"finish_reason":finish_reason}]});
            let done = if finish_reason.as_deref() == Some("stop") {
                "data: [DONE]\n\n"
            } else {
                ""
            };
            let reply = format!("data: {event}\n\n{done}");
            write!(reader.get_mut(), "HTTP/1.1 200 Fixture\r\nContent-Type: text/event-stream\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{reply}", reply.len()).unwrap();
            listener
        });
        let mut ink = String::new();
        let result = ask_vision_inner(prepared, None, &AtomicBool::new(false), |part| {
            ink.push_str(part);
            Ok(())
        });
        let listener = server.join().unwrap();
        if let Some(expected) = expected {
            let VisionReply {
                reply,
                positive_terminal,
            } = result.unwrap();
            assert_eq!(positive_terminal, expected);
            assert_eq!(reply.text, "图像回答");
            assert_eq!(ink, reply.text);
            assert!(!reply.complete_for_history);
        } else {
            assert!(result.is_err());
            assert_eq!(ink, "图像回答");
        }
        assert!(matches!(listener.accept(), Err(e) if e.kind() == io::ErrorKind::WouldBlock));
    }

    #[test]
    fn winhttp_reports_sanitized_status_without_repeating_request() {
        for (status, retry_after, hint, delay) in [
            (401, Some("17"), "API 密钥", false),
            (402, None, "预算", false),
            (403, None, "访问权限", false),
            (429, Some("17"), "用量限制", true),
            (503, None, "暂时不可用", false),
            (503, Some("99999"), "暂时不可用", false),
        ] {
            let (reply, visible) = local_reply(status, retry_after, "untrusted server body");
            let error = reply.unwrap_err();
            assert!(
                error.contains(&format!("HTTP {status}")) && error.contains(hint),
                "{error}"
            );
            assert_eq!(error.contains("17 秒"), delay, "{error}");
            assert!(!error.contains("99999") && !error.contains("untrusted server body"));
            assert!(visible.is_empty());
        }
    }

    #[test]
    fn winhttp_machine_translation_rechecks_approval_and_does_not_follow_redirects() {
        use crate::{action_session::InputEpoch, core::Settings};
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        listener.set_nonblocking(true).unwrap();
        let url = url::Url::parse(&format!(
            "http://{}/translate?api-version=3.0&to=zh-hans",
            listener.local_addr().unwrap()
        ))
        .unwrap();
        let settings = Settings {
            approved_azure_auto_translation_region: Some(String::new()),
            ..Settings::default()
        };
        let translation = online_translation::Translation::from_settings(&settings).unwrap();
        let source = "Please save your work.";
        let (_, body) = translation.request(source).unwrap();
        let headers = translation.headers("machine-fixture-key");
        let epoch = InputEpoch::default();
        let permit = epoch.automatic_translation(true, source, "zh-CN").unwrap();
        let stopped = AtomicBool::new(false);
        let denied = permit.clone().with_send_check(|| false);
        assert!(
            post_machine_translation(&url, &headers, &body, &stopped, &denied)
                .unwrap_err()
                .contains("已取消")
        );
        assert!(matches!(listener.accept(), Err(e) if e.kind() == io::ErrorKind::WouldBlock));

        let worker = thread::spawn(move || {
            let deadline = Instant::now() + Duration::from_secs(4);
            let socket = loop {
                match listener.accept() {
                    Ok((socket, _)) => break socket,
                    Err(error)
                        if error.kind() == io::ErrorKind::WouldBlock
                            && Instant::now() < deadline =>
                    {
                        thread::sleep(Duration::from_millis(10))
                    }
                    Err(error) => panic!("machine translation fixture: {error}"),
                }
            };
            let mut reader = fixture_reader(socket, Duration::from_secs(3));
            let mut line = String::new();
            reader.read_line(&mut line).unwrap();
            assert!(line.starts_with("POST /translate?api-version=3.0&to=zh-hans "));
            let mut received_key = false;
            let mut length = None;
            loop {
                line.clear();
                assert_ne!(reader.read_line(&mut line).unwrap(), 0);
                if line == "\r\n" {
                    break;
                }
                let (name, value) = line.split_once(':').unwrap();
                if name.eq_ignore_ascii_case("Ocp-Apim-Subscription-Key") {
                    received_key = value.trim() == "machine-fixture-key";
                }
                if name.eq_ignore_ascii_case("content-length") {
                    length = Some(value.trim().parse::<usize>().unwrap());
                }
                assert!(
                    !name.eq_ignore_ascii_case("cookie")
                        && !name.eq_ignore_ascii_case("authorization")
                );
            }
            let mut received = vec![0; length.unwrap().min(1024)];
            reader.read_exact(&mut received).unwrap();
            assert_eq!(
                serde_json::from_slice::<serde_json::Value>(&received).unwrap()[0]["Text"],
                source
            );
            assert!(received_key);
            write!(reader.get_mut(),
                "HTTP/1.1 302 Fixture\r\nLocation: /do-not-follow\r\nContent-Length: 0\r\nConnection: close\r\n\r\n").unwrap();
            listener
        });
        assert!(
            post_machine_translation(&url, &headers, &body, &stopped, &permit)
                .unwrap_err()
                .contains("HTTP 302")
        );
        let listener = worker.join().unwrap();
        assert!(matches!(listener.accept(), Err(e) if e.kind() == io::ErrorKind::WouldBlock));
    }

    #[test]
    fn winhttp_catalog_uses_one_get_without_body_and_never_follows_redirects() {
        for (status, body, expected) in [
            (200, r#"{"data":[{"id":"fixture/model"}]}"#, "fixture/model"),
            (200, r#"{"data":[]}"#, "未返回可选模型"),
            (200, "server-fixture-private", "格式"),
            (302, "server-fixture-private", "重定向"),
            (401, "server-fixture-private", "未授权"),
            (404, "server-fixture-private", "未提供"),
        ] {
            let listener = TcpListener::bind("127.0.0.1:0").unwrap();
            let url = url::Url::parse(&format!(
                "http://{}/custom/v1/models",
                listener.local_addr().unwrap()
            ))
            .unwrap();
            let worker = thread::spawn(move || {
                listener.set_nonblocking(true).unwrap();
                let start = Instant::now();
                let socket = loop {
                    match listener.accept() {
                        Ok((socket, _)) => break socket,
                        Err(error)
                            if error.kind() == io::ErrorKind::WouldBlock
                                && start.elapsed() < Duration::from_secs(5) =>
                        {
                            thread::sleep(Duration::from_millis(10));
                        }
                        Err(error) => panic!("loopback catalog accept: {error}"),
                    }
                };
                let mut reader = fixture_reader(socket, Duration::from_secs(3));
                let mut line = String::new();
                reader
                    .read_line(&mut line)
                    .expect("loopback catalog request line");
                assert!(line.starts_with("GET /custom/v1/models "));
                let mut authorization = false;
                loop {
                    line.clear();
                    assert_ne!(reader.read_line(&mut line).unwrap(), 0);
                    if line == "\r\n" {
                        break;
                    }
                    let (name, value) = line.split_once(':').unwrap();
                    if name.eq_ignore_ascii_case("authorization") {
                        authorization = value.trim() == "Bearer fixture-marker";
                    }
                    if name.eq_ignore_ascii_case("content-length") {
                        assert_eq!(value.trim(), "0");
                    }
                    assert!(!name.eq_ignore_ascii_case("transfer-encoding"));
                }
                assert!(authorization);
                let location = if status == 302 {
                    "Location: /must-not-follow\r\n"
                } else {
                    ""
                };
                write!(reader.get_mut(), "HTTP/1.1 {status} Fixture\r\n{location}Content-Length: {}\r\nConnection: close\r\n\r\n{body}", body.len()).unwrap();
                listener
            });
            let result = fetch_model_catalog(&url, Some("fixture-marker"), &AtomicBool::new(false));
            let listener = worker.join().expect("loopback catalog fixture worker");
            assert!(
                matches!(listener.accept(), Err(e) if e.kind() == io::ErrorKind::WouldBlock),
                "a single model catalog request must not open a second connection"
            );
            let shown = match result {
                Ok(catalog) => catalog.models.join(","),
                Err(error) => error,
            };
            assert!(shown.contains(expected));
            assert!(!shown.contains("fixture-marker") && !shown.contains("server-fixture-private"));
        }
    }

    #[test]
    fn winhttp_posts_local_sse() {
        let (reply, visible) = local_sse(concat!(
            "data: {\"choices\":[{\"delta\":{\"content\":\"窗口已连接\"}}]}\n\n",
            "data: [DONE]\n\n",
        ));
        assert_eq!(reply.unwrap(), "窗口已连接");
        assert_eq!(visible, "窗口已连接");
    }

    #[test]
    fn winhttp_reports_length_without_answer() {
        let (reply, visible) = local_sse(concat!(
            "data: {\"choices\":[{\"delta\":{\"reasoning\":\"not an answer\"}}]}\n\n",
            "data: {\"choices\":[{\"finish_reason\":\"length\"}]}\n\n",
            "data: [DONE]\n\n",
        ));
        assert!(reply.unwrap_err().contains("没有生成正文"));
        assert!(visible.is_empty());
    }

    #[test]
    fn winhttp_preserves_partial_text_on_length_or_stream_loss() {
        const LENGTH: &str = concat!(
            "data: {\"choices\":[{\"delta\":{\"content\":\"部分回答\"}}]}\n\n",
            "data: {\"choices\":[{\"finish_reason\":\"length\"}]}\n\n",
            "data: [DONE]\n\n",
        );
        const ERROR: &str = concat!(
            "data: {\"choices\":[{\"delta\":{\"content\":\"部分回答\"}}]}\n\n",
            "data: {\"error\":{\"message\":\"not injected into UI\"}}\n\n",
        );
        const CLOSED: &str = "data: {\"choices\":[{\"delta\":{\"content\":\"部分回答\"}}]}\n\n";
        for (body, expected) in [(LENGTH, "输出上限"), (ERROR, "中断"), (CLOSED, "提前关闭")]
        {
            let (reply, visible) = local_sse(body);
            assert!(reply.unwrap_err().contains(expected));
            assert_eq!(visible, "部分回答");
        }
    }
}
