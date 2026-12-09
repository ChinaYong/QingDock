use crate::{
    core::{self, Provider, Res, Turn},
    credentials,
    native::wide,
};
use std::{
    ffi::c_void,
    io::{self, BufReader, Read},
    path::Path,
    ptr::{null, null_mut},
    sync::atomic::{AtomicBool, Ordering},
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
    on_delta: impl FnMut(&str) -> Res<()>,
) -> Res<String> {
    let saved_key = credentials::read(&credentials::target(scope, provider)?)?;
    ask_inner(provider, saved_key, turns, cancel, on_delta)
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
    on_delta: impl FnMut(&str) -> Res<()>,
) -> Res<String> {
    let url = provider.endpoint()?;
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
    let body = serde_json::to_vec(
        &serde_json::json!({"model":provider.model,"stream":true,"messages":turns}),
    )
    .map_err(|e| e.to_string())?;
    let mut header =
        "Content-Type: application/json\r\nAccept: text/event-stream, application/json\r\n"
            .to_owned();
    let token = resolve_token(saved_key, provider.token_env.as_deref(), |var| {
        std::env::var(var).map_err(|_| format!("未找到密钥环境变量 {var}。"))
    })?;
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
        let disable = WINHTTP_DISABLE_COOKIES | WINHTTP_DISABLE_REDIRECTS;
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
            WinHttpSendRequest(
                req.0,
                header.as_ptr(),
                (header.len() - 1) as u32,
                body.as_ptr().cast(),
                body.len() as u32,
                body.len() as u32,
                0,
            ),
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
            return Err(format!("模型返回 HTTP {status}，请检查地址、模型或授权。"));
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
        core::decode_reply(BufReader::new(Response(&req, cancel)), sse, on_delta)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::{
        io::{BufRead, Write},
        net::TcpListener,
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
        assert!(resolve_token(None, None, |_| unreachable!()).unwrap().is_none());
    }

    fn local_sse(body: &'static str) -> (Res<String>, String) {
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
                    Err(e) => panic!("{e}"),
                }
            };
            socket
                .set_read_timeout(Some(Duration::from_secs(4)))
                .unwrap();
            let mut reader = BufReader::new(socket);
            let mut line = String::new();
            reader.read_line(&mut line).unwrap();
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
            write!(reader.get_mut(),"HTTP/1.1 200 OK\r\nContent-Type: text/event-stream\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{}",body.len(),body).unwrap();
        });
        let mut visible = String::new();
        let answer = ask_inner(
            &provider,
            Some("test-key".into()),
            &[Turn::new("user", "你好")],
            &AtomicBool::new(false),
            |part| { visible.push_str(part); Ok(()) },
        );
        thread.join().unwrap();
        (answer, visible)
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
        for (body, expected) in [(LENGTH, "输出上限"), (ERROR, "中断"), (CLOSED, "提前关闭")] {
            let (reply, visible) = local_sse(body);
            assert!(reply.unwrap_err().contains(expected));
            assert_eq!(visible, "部分回答");
        }
    }
}

