// A loopback-only deterministic HTTP fixture for the user-workflow smoke test.
// It serves fixed strings, never provider credentials, and never writes user data.
use crate::core::{Provider, Res};
use std::{
    io::{self, BufRead, BufReader, Read, Write},
    net::TcpListener,
    sync::{
        atomic::{AtomicU8, Ordering},
        Arc,
    },
    thread,
    time::{Duration, Instant},
};

pub const QUESTION: &str = "一段仅用于 Windows 自动验收的文本。";
pub const CONTINUED: &str = "请继续。";
pub const FIRST: &str = "完整答案第一段。\n\n最后一行要能检查。";
pub const SECOND: &str = "已在原会话续答。";
pub const HOME_TRANSLATION_INPUT: &str = "MiX  中文🦊   尾部  ";

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct ClientTrace {
    pub stage: &'static str,
    pub os_error: Option<i32>,
}

pub fn client_trace(label: &str) -> ClientTrace {
    let label = label.trim();
    let os_error = label
        .rsplit_once("(os error ")
        .and_then(|(_, suffix)| suffix.strip_suffix(')'))
        .and_then(|n| n.parse::<i32>().ok());
    let stage = if label.starts_with("完成") {
        "done"
    } else if label.starts_with("连接 ") {
        "pending"
    } else if label.starts_with("无法读取 Windows 凭据") {
        "credentials"
    } else if label.starts_with("无法初始化 HTTP") {
        "initialize"
    } else if label.starts_with("无法配置超时") {
        "configure"
    } else if label.starts_with("无法连接模型") {
        "connect"
    } else if label.starts_with("无法创建请求") {
        "request"
    } else if label.starts_with("无法禁用 HTTP 重定向及 Cookie") {
        "headers_setup"
    } else if label.starts_with("模型请求发送失败") {
        "send"
    } else if label.starts_with("没有收到模型响应") {
        "receive_headers"
    } else if label.starts_with("无法读取 HTTP 状态") || label.starts_with("模型返回 HTTP ")
    {
        "http_status"
    } else if label.starts_with("连接提前关闭") || label.starts_with("连接在模型生成正文前关闭")
    {
        "early_close"
    } else if label.starts_with("流式响应格式不匹配")
        || label.starts_with("不是兼容的 JSON 响应")
        || label.starts_with("接口返回无效 UTF-8")
    {
        "decode"
    } else if label.starts_with("模型没有返回可显示的文本") {
        "no_text"
    } else if label.starts_with("已取消") {
        "cancel"
    } else if os_error.is_some() {
        "body_io"
    } else {
        "other"
    };
    ClientTrace { stage, os_error }
}

#[derive(Debug)]
pub struct ServerTrace {
    pub stage: &'static str,
    pub state: &'static str,
    pub os_error: Option<i32>,
}
struct Failure {
    state: &'static str,
    os_error: Option<i32>,
}
fn fail(state: &'static str) -> Failure {
    Failure {
        state,
        os_error: None,
    }
}
fn io_fail(state: &'static str, error: io::Error) -> Failure {
    Failure {
        state,
        os_error: error.raw_os_error(),
    }
}

pub struct LoopbackProbe {
    stage: Arc<AtomicU8>,
    worker: thread::JoinHandle<Result<(), Failure>>,
}
impl LoopbackProbe {
    pub fn awaiting_first_request(&self) -> bool {
        self.stage.load(Ordering::Relaxed) == 0
    }

    pub fn finish(self, response_received: bool) -> ServerTrace {
        let end = Instant::now() + Duration::from_millis(250);
        while !self.worker.is_finished() && Instant::now() < end {
            thread::sleep(Duration::from_millis(4));
        }
        // A confirmed second answer means the server has already written its
        // last bytes. Preserve the original successful join in that case.
        let (state, os_error) = if response_received || self.worker.is_finished() {
            match self.worker.join() {
                Ok(Ok(())) => ("served", None),
                Ok(Err(Failure { state, os_error })) => (state, os_error),
                Err(_) => ("panic", None),
            }
        } else {
            ("pending", None)
        };
        let stage = match self.stage.load(Ordering::Relaxed) {
            0 => "first_accept",
            1 => "first_read",
            2 => "first_write",
            3 => "follow_up_accept",
            4 => "follow_up_read",
            5 => "follow_up_write",
            _ => "complete",
        };
        ServerTrace {
            stage,
            state,
            os_error,
        }
    }
}

pub fn loopback(question: &'static str, answer: &str) -> Res<(Provider, LoopbackProbe)> {
    start_loopback(
        vec![
            (question.into(), answer.into()),
            (CONTINUED.into(), SECOND.into()),
        ],
        Fixture::Regular,
    )
}

pub fn selection_loopback(
    question: &'static str,
    answer: &str,
    length_limited: bool,
) -> Res<(Provider, LoopbackProbe)> {
    start_loopback(
        vec![(question.into(), answer.into())],
        Fixture::Selection { length_limited },
    )
}

pub fn text_preset_loopback(
    inputs: [&'static str; 2],
    systems: [&'static str; 2],
) -> Res<(Provider, LoopbackProbe)> {
    start_loopback(
        vec![
            (inputs[0].into(), FIRST.into()),
            (inputs[1].into(), SECOND.into()),
        ],
        Fixture::TextPreset { systems },
    )
}

pub fn direct_file_loopback(
    input: &'static str,
    system: &'static str,
) -> Res<(Provider, LoopbackProbe)> {
    start_loopback(
        vec![(input.into(), FIRST.into())],
        Fixture::DirectFile { system, png: false },
    )
}

pub fn direct_png_loopback(
    input: &'static str,
    system: &'static str,
) -> Res<(Provider, LoopbackProbe)> {
    start_loopback(
        vec![(input.into(), FIRST.into())],
        Fixture::DirectFile { system, png: true },
    )
}

// Same one-request PNG peer, with exact frozen bytes in addition to the
// existing model, literal question, instruction and request-shape checks.
pub fn direct_png_exact_loopback(
    input: &'static str,
    system: &'static str,
    png: Vec<u8>,
) -> Res<(Provider, LoopbackProbe)> {
    start_loopback_with_png(
        vec![(input.into(), FIRST.into())],
        Fixture::DirectFile { system, png: true },
        Some(png),
    )
}

pub fn ordinary_loopback() -> Res<(Provider, LoopbackProbe)> {
    start_loopback(
        vec![
            (QUESTION.into(), FIRST.into()),
            (CONTINUED.into(), SECOND.into()),
        ],
        Fixture::Ordinary,
    )
}

pub fn translation_loopback() -> Res<(Provider, LoopbackProbe)> {
    start_loopback(
        vec![(
            crate::core::translation_user_prompt("zh-CN", QUESTION),
            FIRST.into(),
        )],
        Fixture::Regular,
    )
}

pub fn automatic_pick_translation_loopback() -> Res<(Provider, LoopbackProbe)> {
    let prompt = crate::core::translation_user_prompt("zh-CN", "composer");
    let system = format!(
        "{}单词给出主要词义，常见缩写给出全称及含义。",
        crate::core::translation_system_prompt("zh-CN")
    );
    start_loopback(
        vec![(prompt.clone(), "作曲家".into()), (prompt, "作曲家".into())],
        Fixture::HomeTranslation { system },
    )
}

#[derive(Clone)]
enum Fixture {
    Regular,
    Ordinary,
    TextPreset { systems: [&'static str; 2] },
    DirectFile { system: &'static str, png: bool },
    Selection { length_limited: bool },
    HomeTranslation { system: String },
}

pub fn home_translation_loopback() -> Res<(Provider, LoopbackProbe)> {
    start_loopback(
        vec![(
            crate::core::translation_user_prompt("ja-JP", HOME_TRANSLATION_INPUT),
            FIRST.into(),
        )],
        Fixture::HomeTranslation {
            system: crate::core::translation_system_prompt("ja-JP"),
        },
    )
}

const HOME_TRANSLATION_MODEL: &str = "qingdock-smoke-home-translation";

fn start_loopback(
    exchanges: Vec<(String, String)>,
    fixture: Fixture,
) -> Res<(Provider, LoopbackProbe)> {
    start_loopback_with_png(exchanges, fixture, None)
}

fn start_loopback_with_png(
    exchanges: Vec<(String, String)>,
    fixture: Fixture,
    expected_png: Option<Vec<u8>>,
) -> Res<(Provider, LoopbackProbe)> {
    let server = TcpListener::bind("127.0.0.1:0").map_err(|e| e.to_string())?;
    server.set_nonblocking(true).map_err(|e| e.to_string())?;
    let address = server.local_addr().map_err(|e| e.to_string())?;
    let provider = Provider {
        id: match fixture {
            Fixture::Regular => "smoke-loopback".into(),
            Fixture::Ordinary => "smoke-ordinary".into(),
            Fixture::TextPreset { .. } => "smoke-text-preset".into(),
            Fixture::DirectFile { png: true, .. } => "smoke-direct-png".into(),
            Fixture::DirectFile { png: false, .. } => "smoke-direct-file".into(),
            Fixture::Selection { .. } => format!("smoke-selection-{}", address.port()),
            Fixture::HomeTranslation { .. } => "smoke-home-translation".into(),
        },
        url: format!("http://{address}/v1/chat/completions"),
        model: if matches!(fixture, Fixture::HomeTranslation { .. }) {
            HOME_TRANSLATION_MODEL
        } else {
            "qingdock-smoke"
        }
        .into(),
        token_env: None,
    };
    let stage = Arc::new(AtomicU8::new(0));
    let worker_stage = stage.clone();
    let worker = thread::spawn(move || {
        serve_exchanges(
            server,
            &worker_stage,
            &exchanges,
            fixture,
            expected_png.as_deref(),
        )
    });
    Ok((provider, LoopbackProbe { stage, worker }))
}

fn serve_exchanges(
    server: TcpListener,
    stage: &AtomicU8,
    exchanges: &[(String, String)],
    fixture: Fixture,
    expected_png: Option<&[u8]>,
) -> Result<(), Failure> {
    let selection = matches!(fixture, Fixture::Selection { .. });
    let ordinary = matches!(fixture, Fixture::Ordinary);
    let direct_file = matches!(fixture, Fixture::DirectFile { .. });
    let direct_png = matches!(fixture, Fixture::DirectFile { png: true, .. });
    let preset_systems = match &fixture {
        Fixture::TextPreset { systems } => Some(*systems),
        Fixture::DirectFile { system, .. } => Some([*system, ""]),
        _ => None,
    };
    let translation_system = match &fixture {
        Fixture::HomeTranslation { system } => Some(system.as_str()),
        _ => None,
    };
    let end = Instant::now() + Duration::from_secs(9);
    for (i, (ask, answer)) in exchanges.iter().enumerate() {
        let ask = ask.as_str();
        let offset = i as u8 * 3;
        stage.store(offset, Ordering::Relaxed);
        let mut socket = loop {
            match server.accept() {
                Ok((s, _)) => break s,
                Err(e) if e.kind() == io::ErrorKind::WouldBlock && Instant::now() < end => {
                    thread::sleep(Duration::from_millis(12));
                }
                Err(e) => return Err(io_fail("accept", e)),
            }
        };
        stage.store(offset + 1, Ordering::Relaxed);
        // Winsock may inherit the listening socket's nonblocking mode.
        // Keep accept bounded by its polling deadline and reads by their timeout.
        socket
            .set_nonblocking(false)
            .map_err(|e| io_fail("socket_setup", e))?;
        socket
            .set_read_timeout(Some(Duration::from_secs(2)))
            .map_err(|e| io_fail("socket_setup", e))?;
        socket
            .set_write_timeout(Some(Duration::from_secs(2)))
            .map_err(|e| io_fail("socket_setup", e))?;
        let mut reader = BufReader::new(&mut socket);
        let mut header = String::new();
        let got = (&mut reader)
            .take(8000)
            .read_line(&mut header)
            .map_err(|e| io_fail("request_line_io", e))?;
        if got == 0 || !header.starts_with("POST /v1/chat/completions ") {
            return Err(fail(if got == 0 {
                "request_line_empty"
            } else {
                "request_path"
            }));
        }
        let mut length = 0usize;
        for _ in 0..40 {
            header.clear();
            let n = (&mut reader)
                .take(8000)
                .read_line(&mut header)
                .map_err(|e| io_fail("request_headers_io", e))?;
            if n == 0 || header == "\r\n" {
                break;
            }
            let header_name = header.to_ascii_lowercase();
            if (direct_png || ordinary) && header_name.starts_with("cookie:") {
                return Err(fail("unexpected_cookie"));
            }
            if (selection || preset_systems.is_some() || ordinary)
                && header_name.starts_with("authorization:")
            {
                return Err(fail("unexpected_authorization"));
            }
            if translation_system.is_some() && header_name.starts_with("authorization:") {
                return Err(fail("unexpected_auth_header"));
            }
            if let Some(s) = header_name.strip_prefix("content-length:") {
                length = s.trim().parse().map_err(|_| fail("content_length"))?;
            }
        }
        let max_length = expected_png.map_or(16_000, |png| png.len().div_ceil(3) * 4 + 4096);
        if !(1..=max_length).contains(&length) {
            return Err(fail("request_size"));
        }
        let mut bytes = vec![0; length];
        reader
            .read_exact(&mut bytes)
            .map_err(|e| io_fail("request_body_io", e))?;
        let value: serde_json::Value =
            serde_json::from_slice(&bytes).map_err(|_| fail("request_json"))?;
        let messages = value["messages"]
            .as_array()
            .ok_or_else(|| fail("request_messages"))?;
        if selection
            && (value["stream"].as_bool() != Some(true)
                || messages.len() != 1
                || messages[0]["role"].as_str() != Some("user"))
        {
            return Err(fail("selected_request_shape"));
        }
        if direct_file
            && (value["model"] != "qingdock-smoke"
                || value.as_object().is_none_or(|obj| obj.len() != 3)
                || messages
                    .iter()
                    .any(|turn| turn.as_object().is_none_or(|obj| obj.len() != 2)))
        {
            return Err(fail("direct_file_request_fields"));
        }
        if direct_png {
            let parts = messages
                .last()
                .and_then(|m| m["content"].as_array())
                .ok_or_else(|| fail("direct_png_parts"))?;
            if parts.len() != 2 {
                return Err(fail("direct_png_parts"));
            }
            let uri = parts[1]["image_url"]["url"]
                .as_str()
                .ok_or_else(|| fail("direct_png_url"))?;
            let encoded = uri
                .strip_prefix("data:image/png;base64,")
                .ok_or_else(|| fail("direct_png_url"))?;
            if encoded.is_empty()
                || expected_png.is_some_and(|png| !exact_png_data(encoded, png))
                || parts[0] != serde_json::json!({"type":"text","text":ask})
                || parts[1] != serde_json::json!({"type":"image_url","image_url":{"url":uri}})
            {
                return Err(fail("direct_png_payload"));
            }
        } else if messages.last().and_then(|m| m["content"].as_str()) != Some(ask) {
            return Err(fail("prompt_mismatch"));
        }
        if ordinary
            && (value["model"] != "qingdock-smoke"
                || value["stream"].as_bool() != Some(true)
                || messages.len() != 1 + 2 * i
                || messages
                    .iter()
                    .enumerate()
                    .any(|(j, turn)| turn["role"] != if j % 2 == 0 { "user" } else { "assistant" }))
        {
            return Err(fail("ordinary_plain_request_shape"));
        }
        if let Some(system) = translation_system {
            if value["model"].as_str() != Some(HOME_TRANSLATION_MODEL)
                || value["stream"].as_bool() != Some(true)
                || messages.len() != 2
                || messages[0]["role"].as_str() != Some("system")
                || messages[0]["content"].as_str() != Some(system)
                || messages[1]["role"].as_str() != Some("user")
            {
                return Err(fail("unexpected_translation_request"));
            }
        }
        if let Some(systems) = preset_systems {
            if value["stream"].as_bool() != Some(true)
                || messages.len() != 2
                || messages[0]["role"] != "system"
                || messages[0]["content"].as_str() != Some(systems[i])
                || messages[1]["role"] != "user"
            {
                return Err(fail("text_preset_request_shape_or_history"));
            }
        } else if let Some((previous_ask, previous_answer)) = i
            .checked_sub(1)
            .filter(|_| translation_system.is_none())
            .and_then(|j| exchanges.get(j))
        {
            if !messages.windows(3).any(|turns| {
                turns[0]["role"] == "user"
                    && turns[0]["content"].as_str() == Some(previous_ask.as_str())
                    && turns[1]["role"] == "assistant"
                    && turns[1]["content"].as_str() == Some(previous_answer.as_str())
                    && turns[2]["role"] == "user"
                    && turns[2]["content"].as_str() == Some(ask)
            }) {
                return Err(fail("history_mismatch"));
            }
        }
        stage.store(offset + 2, Ordering::Relaxed);
        let mut body = String::new();
        let mut remaining = answer.as_str();
        let mut chunks = 0;
        while !remaining.is_empty() {
            let mut end = if selection {
                remaining.len().min(4096)
            } else {
                remaining.len()
            };
            while !remaining.is_char_boundary(end) {
                end -= 1;
            }
            let (chunk, rest) = remaining.split_at(end);
            let data = serde_json::json!({"choices":[{"delta":{"content":chunk}}]});
            body.push_str(&format!("data: {data}\n\n"));
            remaining = rest;
            chunks += 1;
        }
        if selection && chunks < 3 {
            return Err(fail("selection_fixture_too_short"));
        }
        if matches!(
            fixture,
            Fixture::Selection {
                length_limited: true
            }
        ) {
            body.push_str("data: {\"choices\":[{\"finish_reason\":\"length\"}]}\n\n");
        }
        body.push_str("data: [DONE]\n\n");
        write!(socket,"HTTP/1.1 200 OK\r\nContent-Type: text/event-stream\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",body.len()).map_err(|e|io_fail("response_write", e))?;
    }
    if translation_system.is_some() || direct_file {
        let end = Instant::now() + Duration::from_millis(120);
        loop {
            match server.accept() {
                Ok(_) => {
                    return Err(fail(if direct_file {
                        "extra_direct_file_request"
                    } else {
                        "extra_translation_request"
                    }))
                }
                Err(e) if e.kind() == io::ErrorKind::WouldBlock && Instant::now() >= end => break,
                Err(e) if e.kind() == io::ErrorKind::WouldBlock => {
                    thread::sleep(Duration::from_millis(8))
                }
                Err(e) => return Err(io_fail("translation_extra_accept", e)),
            }
        }
    }
    stage.store(6, Ordering::Relaxed);
    Ok(())
}

// Independently decode the test peer's base64 stream and check it against
// the exact already-frozen PNG. Bound it before iteration; no image decoding.
fn exact_png_data(input: &str, expected: &[u8]) -> bool {
    const ALPHABET: &[u8; 64] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789+/";
    let encoded = input.trim_end_matches('=');
    let padding = (3 - expected.len() % 3) % 3;
    if input.len() != expected.len().div_ceil(3) * 4 || input.len() - encoded.len() != padding {
        return false;
    }
    let (mut bits, mut acc, mut index) = (0, 0u16, 0usize);
    for symbol in encoded.bytes() {
        let Some(code) = ALPHABET.iter().position(|&c| c == symbol) else {
            return false;
        };
        acc = (acc << 6) | code as u16;
        bits += 6;
        if bits >= 8 {
            bits -= 8;
            if expected.get(index) != Some(&((acc >> bits) as u8)) {
                return false;
            }
            index += 1;
        }
    }
    index == expected.len() && (acc & ((1 << bits) - 1)) == 0
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn client_diagnostics_do_not_echo_arbitrary_error_text() {
        assert_eq!(
            client_trace("没有收到模型响应：synthetic secret (os error 12030)"),
            ClientTrace {
                stage: "receive_headers",
                os_error: Some(12030)
            }
        );
        let unrecognized = client_trace("example message with a pretend key or URL");
        assert_eq!(
            unrecognized,
            ClientTrace {
                stage: "other",
                os_error: None
            }
        );
        assert_eq!(client_trace("流式响应格式不匹配。").stage, "decode");
        assert_eq!(client_trace("模型没有返回可显示的文本。").stage, "no_text");
    }

    #[test]
    fn probe_reports_missing_prior_answer_without_echoing_request_body() {
        fn post(port: u16, prompt: &str) {
            use std::net::{Shutdown, TcpStream};
            let mut stream = TcpStream::connect(("127.0.0.1", port)).unwrap();
            stream
                .set_read_timeout(Some(Duration::from_secs(3)))
                .unwrap();
            let bytes = serde_json::to_vec(
                &serde_json::json!({"messages":[{"role":"user","content":prompt}]}),
            )
            .unwrap();
            write!(stream, "POST /v1/chat/completions HTTP/1.1\r\nHost: localhost\r\nContent-Length: {}\r\n\r\n", bytes.len()).unwrap();
            stream.write_all(&bytes).unwrap();
            stream.shutdown(Shutdown::Write).unwrap();
            let mut response = Vec::new();
            stream.read_to_end(&mut response).unwrap();
        }
        let (provider, probe) = loopback(QUESTION, FIRST).unwrap();
        let port = provider.endpoint().unwrap().port().unwrap();
        post(port, QUESTION);
        post(port, CONTINUED);
        let trace = probe.finish(false);
        assert_eq!(trace.stage, "follow_up_read");
        assert_eq!(trace.state, "history_mismatch");
        assert_eq!(trace.os_error, None);
    }
}
