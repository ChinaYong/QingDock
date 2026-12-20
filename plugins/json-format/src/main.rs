use serde::Deserialize;
use serde_json::value::RawValue;
use std::io::{self, Read, Write};

const MAX_TEXT: usize = 64 * 1024;
// The v1 envelope can expand each text byte to a six-byte JSON escape.
const MAX_REQUEST: usize = 512 * 1024;
const MAX_DEPTH: usize = 128;
// QingDock reads at most this many bytes from each process stream.
const MAX_OUTPUT: usize = 150_000;
const INDENT: &[u8; 2 * MAX_DEPTH] = &[b' '; 2 * MAX_DEPTH];

#[derive(Deserialize)]
enum Surface {
    Launcher,
    Selection,
}

#[derive(Deserialize)]
#[serde(rename_all = "PascalCase", deny_unknown_fields)]
struct Request {
    api_version: u32,
    action: String,
    surface: Surface,
    text: String,
}

fn json_whitespace(b: u8) -> bool {
    matches!(b, b' ' | b'\t' | b'\r' | b'\n')
}

fn bounded_append(output: &mut Vec<u8>, bytes: &[u8]) -> Result<(), String> {
    if bytes.len() > MAX_OUTPUT - output.len() {
        return Err("格式化后的 JSON 超过 150,000 字节，请缩小输入。未输出截断内容。".into());
    }
    output.extend_from_slice(bytes);
    Ok(())
}

fn newline(output: &mut Vec<u8>, depth: usize) -> Result<(), String> {
    bounded_append(output, b"\n")?;
    bounded_append(output, &INDENT[..2 * depth])
}

fn format_json(input: &str) -> Result<Vec<u8>, String> {
    // Validate the whole document without a map or a floating-point conversion.
    // RawValue leaves the spelling and order of every token available to us.
    let _: &RawValue = serde_json::from_str(input).map_err(|error| {
        format!(
            "JSON 语法无效（第 {} 行，字节列 {}）。",
            error.line(),
            error.column().max(1)
        )
    })?;
    let bytes = input.as_bytes();
    let mut output = Vec::with_capacity(bytes.len());
    let mut depth = 0;
    let mut i = 0;
    let mut previous = None;
    while i < bytes.len() {
        let b = bytes[i];
        if json_whitespace(b) {
            i += 1;
            continue;
        }
        match b {
            b'"' => {
                let start = i;
                i += 1;
                while i < bytes.len() && bytes[i] != b'"' {
                    i += if bytes[i] == b'\\' { 2 } else { 1 };
                }
                // The delimiters are known to exist after RawValue validation.
                i += 1;
                let token = &input[start..i];
                // RawValue recognizes escapes syntactically, including lone
                // surrogates. Require interoperable Unicode strings/keys.
                if token.contains("\\u") {
                    serde_json::from_str::<String>(token).map_err(|error| {
                        let before = &bytes[..start];
                        let line = before.iter().filter(|&&b| b == b'\n').count() + 1;
                        let prefix = before.iter().rev().take_while(|&&b| b != b'\n').count();
                        format!(
                            "JSON 字符串的 Unicode 转义无效（第 {line} 行，字节列 {}）。",
                            prefix + error.column().max(1)
                        )
                    })?;
                }
                bounded_append(&mut output, &bytes[start..i])?;
            }
            b'{' | b'[' => {
                depth += 1;
                if depth > MAX_DEPTH {
                    return Err("JSON 嵌套超过 128 层，请缩小输入。".into());
                }
                let close = if b == b'{' { b'}' } else { b']' };
                bounded_append(&mut output, &[b])?;
                i += 1;
                while bytes.get(i).copied().is_some_and(json_whitespace) {
                    i += 1;
                }
                if bytes.get(i) != Some(&close) {
                    newline(&mut output, depth)?;
                }
            }
            b'}' | b']' => {
                depth -= 1;
                let matching_open = if b == b'}' { b'{' } else { b'[' };
                if previous != Some(matching_open) {
                    newline(&mut output, depth)?;
                }
                bounded_append(&mut output, &[b])?;
                i += 1;
            }
            b',' => {
                bounded_append(&mut output, b",")?;
                newline(&mut output, depth)?;
                i += 1;
            }
            b':' => {
                bounded_append(&mut output, b": ")?;
                i += 1;
            }
            // Remaining validated tokens are numbers, true, false and null.
            _ => {
                let start = i;
                i += 1;
                while bytes.get(i).is_some_and(|&next| {
                    !json_whitespace(next) && !matches!(next, b',' | b']' | b'}')
                }) {
                    i += 1;
                }
                bounded_append(&mut output, &bytes[start..i])?;
            }
        }
        previous = Some(b);
    }
    bounded_append(&mut output, b"\n")?;
    Ok(output)
}

fn run(input: impl Read) -> Result<Vec<u8>, String> {
    let mut wire = Vec::new();
    input
        .take((MAX_REQUEST + 1) as u64)
        .read_to_end(&mut wire)
        .map_err(|_| "无法读取插件输入。".to_owned())?;
    if wire.len() > MAX_REQUEST {
        return Err("插件请求过长。".into());
    }
    let request: Request = serde_json::from_slice(&wire).map_err(|error| {
        format!(
            "插件请求无效（第 {} 行，字节列 {}）。",
            error.line(),
            error.column().max(1)
        )
    })?;
    if request.api_version != 1 || request.action != "format" {
        return Err("不能识别插件的协议版本或动作。".into());
    }
    if request.text.len() > MAX_TEXT {
        return Err("JSON 文字超过 64 KiB，请缩小输入。".into());
    }
    let body = request
        .text
        .trim_matches(|c: char| c.is_ascii() && json_whitespace(c as u8));
    if body.is_empty() {
        return Err(
            "没有 JSON 内容。请在主页输入 >json 后加一段 JSON，或在超级面板选中对象或数组。".into(),
        );
    }
    if matches!(request.surface, Surface::Selection)
        && !matches!(body.as_bytes().first(), Some(b'{' | b'['))
    {
        return Err("超级面板只处理 JSON 对象和数组；其它 JSON 值请从主页运行。".into());
    }
    format_json(&request.text)
}

fn main() {
    let result = run(io::stdin().lock()).and_then(|body| {
        io::stdout()
            .lock()
            .write_all(&body)
            .map_err(|_| "无法写入 JSON 输出。".to_owned())
    });
    if let Err(error) = result {
        eprintln!("{error}");
        std::process::exit(1);
    }
}
