// A loopback-only deterministic HTTP fixture for the user-workflow smoke test.
// It serves fixed strings, never provider credentials, and never writes user data.
use crate::core::{Provider, Res};
use std::{
    io::{self, BufRead, BufReader, Read, Write},
    net::TcpListener,
    thread,
    time::{Duration, Instant},
};

pub const QUESTION: &str = "一段仅用于 Windows 自动验收的文本。";
pub const CONTINUED: &str = "请继续。";
pub const FIRST: &str = "完整答案第一段。\n\n最后一行要能检查。";
pub const SECOND: &str = "已在原会话续答。";

pub fn loopback() -> Res<(Provider, thread::JoinHandle<Res<()>>)> {
    let server = TcpListener::bind("127.0.0.1:0").map_err(|e| e.to_string())?;
    server.set_nonblocking(true).map_err(|e| e.to_string())?;
    let address = server.local_addr().map_err(|e| e.to_string())?;
    let provider = Provider {
        id: "smoke-loopback".into(),
        url: format!("http://{address}/v1/chat/completions"),
        model: "qingdock-smoke".into(),
        token_env: None,
    };
    let handle = thread::spawn(move || serve(server));
    Ok((provider, handle))
}

fn serve(server: TcpListener) -> Res<()> {
    let end = Instant::now() + Duration::from_secs(9);
    for (ask, answer) in [(QUESTION, FIRST), (CONTINUED, SECOND)] {
        let mut socket = loop {
            match server.accept() {
                Ok((s, _)) => break s,
                Err(e) if e.kind() == io::ErrorKind::WouldBlock && Instant::now() < end => {
                    thread::sleep(Duration::from_millis(12));
                }
                Err(e) => return Err(format!("no loopback test request: {e}")),
            }
        };
        socket
            .set_read_timeout(Some(Duration::from_secs(2)))
            .map_err(|e| e.to_string())?;
        socket
            .set_write_timeout(Some(Duration::from_secs(2)))
            .map_err(|e| e.to_string())?;
        let mut reader = BufReader::new(&mut socket);
        let mut header = String::new();
        let got = (&mut reader)
            .take(8000)
            .read_line(&mut header)
            .map_err(|e| e.to_string())?;
        if got == 0 || !header.starts_with("POST /v1/chat/completions ") {
            return Err("incorrect request path".into());
        }
        let mut length = 0usize;
        for _ in 0..40 {
            header.clear();
            let n = (&mut reader)
                .take(8000)
                .read_line(&mut header)
                .map_err(|e| e.to_string())?;
            if n == 0 || header == "\r\n" {
                break;
            }
            if let Some(s) = header.to_ascii_lowercase().strip_prefix("content-length:") {
                length = s.trim().parse().map_err(|_| "bad Content-Length")?;
            }
        }
        if !(1..=16_000).contains(&length) {
            return Err("unexpected request size".into());
        }
        let mut bytes = vec![0; length];
        reader.read_exact(&mut bytes).map_err(|e| e.to_string())?;
        let value: serde_json::Value = serde_json::from_slice(&bytes).map_err(|e| e.to_string())?;
        let messages = value["messages"].as_array().ok_or("missing messages")?;
        if messages.last().and_then(|m| m["content"].as_str()) != Some(ask) {
            return Err("incorrect current prompt".into());
        }
        if ask == CONTINUED
            && !messages
                .iter()
                .any(|m| m["role"] == "assistant" && m["content"] == FIRST)
        {
            return Err("previous reply was not retained".into());
        }
        let data = serde_json::json!({"choices":[{"delta":{"content":answer}}]});
        let body = format!("data: {data}\n\ndata: [DONE]\n\n");
        write!(socket,"HTTP/1.1 200 OK\r\nContent-Type: text/event-stream\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",body.len()).map_err(|e|e.to_string())?;
    }
    Ok(())
}
