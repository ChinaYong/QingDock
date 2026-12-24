#[path = "../src/url_input.rs"]
mod url_input;

use serde::Deserialize;
use std::io::{self, Read};
#[derive(Deserialize)]
#[serde(rename_all = "PascalCase")]
struct Request {
    api_version: u32,
    action: String,
    text: String,
}
fn run() -> Result<(), String> {
    let mut v = String::new();
    io::stdin()
        .take(1_000_001)
        .read_to_string(&mut v)
        .map_err(|e| e.to_string())?;
    if v.len() > 1_000_000 {
        return Err("输入包过大".into());
    }
    let r: Request = serde_json::from_str(&v).map_err(|e| e.to_string())?;
    if r.api_version != 1 || r.action != "inspect" {
        return Err("不能识别插件动作".into());
    }
    let u = url_input::parse(r.text.trim()).ok_or("请输入有效的 http(s) 网址。")?;
    println!(
        "协议：{}\n主机：{}\n端口：{}\n路径：{}\n查询参数数量：{}",
        u.scheme(),
        u.host_str().unwrap_or(""),
        u.port_or_known_default().unwrap_or(0),
        u.path(),
        u.query_pairs().count()
    );
    for (name, value) in u.query_pairs() {
        println!("  {}={}", name.escape_debug(), value.escape_debug());
    }
    println!("\n此操作仅在本地解析，没有访问网站。");
    Ok(())
}
fn main() {
    if let Err(e) = run() {
        eprintln!("{e}");
        std::process::exit(1);
    }
}
