use serde_json::{json, Value};
use std::{
    io::Write,
    process::{Command, Output, Stdio},
};

fn invoke(wire: &[u8]) -> Output {
    let mut child = Command::new(env!("CARGO_BIN_EXE_json-format"))
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .unwrap();
    child.stdin.take().unwrap().write_all(wire).unwrap();
    child.wait_with_output().unwrap()
}

fn request(surface: &str, text: &str) -> Output {
    let payload = json!({"ApiVersion":1,"Action":"format","Surface":surface,"Text":text});
    invoke(&serde_json::to_vec(&payload).unwrap())
}

fn success(out: Output) -> String {
    assert!(out.status.success(), "{:?}", out);
    assert!(out.stderr.is_empty());
    String::from_utf8(out.stdout).unwrap()
}

fn failure(out: Output) -> String {
    assert_eq!(out.status.code(), Some(1));
    assert!(out.stdout.is_empty(), "{:?}", out);
    String::from_utf8(out.stderr).unwrap()
}

#[test]
fn both_surfaces_preserve_tokens_in_nested_data() {
    let raw = r#" { "k" : -0.000E+000, "k": [], "中" : ["a\\\"[ ]", "\uD83D\uDE03", "\/", 90071992547409931234567890, 2e9999, { }] } "#;
    let expected = concat!(
        "{\n",
        "  \"k\": -0.000E+000,\n",
        "  \"k\": [],\n",
        "  \"中\": [\n",
        "    \"a\\\\\\\"[ ]\",\n",
        "    \"\\uD83D\\uDE03\",\n",
        "    \"\\/\",\n",
        "    90071992547409931234567890,\n",
        "    2e9999,\n",
        "    {}\n",
        "  ]\n",
        "}\n",
    );
    for source in ["Launcher", "Selection"] {
        assert_eq!(success(request(source, raw)), expected);
    }
    assert_eq!(success(request("Launcher", expected)), expected);
    // JSON keys don't carry serde_json's internal number/newtype meaning.
    assert_eq!(
        success(request(
            "Launcher",
            "{\"$serde_json::private::Number\":\"not a number\"}"
        )),
        "{\n  \"$serde_json::private::Number\": \"not a number\"\n}\n"
    );
}

#[test]
fn launcher_accepts_scalar_and_reports_missing_body() {
    assert_eq!(success(request("Launcher", " null ")), "null\n");
    assert_eq!(success(request("Launcher", " \"轻坞\" ")), "\"轻坞\"\n");
    assert!(failure(request("Selection", "null")).contains("对象和数组"));
    assert!(failure(request("Launcher", "")).contains(">json"));
}

#[test]
fn invalid_input_reports_location_without_partial_output() {
    let err = failure(request("Selection", "{\n  \"k\": 3,\n}"));
    assert!(err.contains("第 3 行，字节列 1"), "{err}");
    for invalid in [
        "[01]",
        "[1,]",
        "[NaN]",
        "[+1]",
        "[true] false",
        "{/* comment */}",
        "\u{feff}[]",
    ] {
        assert!(
            failure(request("Launcher", invalid)).contains("JSON 语法无效"),
            "{invalid:?}"
        );
    }
    let err = failure(request("Selection", "[\n  \"\\uD800\"\n]"));
    assert!(err.contains("Unicode 转义无效（第 2 行"), "{err}");
    assert!(failure(request("Selection", r#"{"\uDC00":0}"#)).contains("Unicode"));
}

#[test]
fn rejects_incompatible_or_typed_envelopes() {
    for input in [
        r#"{"ApiVersion":2,"Action":"format","Surface":"Selection","Text":"[]"}"#,
        r#"{"ApiVersion":1,"Action":"other","Surface":"Selection","Text":"[]"}"#,
        r#"{"ApiVersion":1,"Action":"format","Surface":"Other","Text":"[]"}"#,
        r#"{"ApiVersion":1,"Action":"format","Surface":"Selection","Text":"[]","Input":{"Kind":"FileList","Paths":[]}}"#,
        r#"{"ApiVersion":1,"Action":"format","Surface":"Selection","Text":"[]","Text":"{}"}"#,
    ] {
        assert!(!failure(invoke(input.as_bytes())).is_empty());
    }
}

#[test]
fn caps_request_text_depth_and_output_without_truncation() {
    let max_text = format!("\"{}\"", "a".repeat(64 * 1024 - 2));
    assert_eq!(
        success(request("Launcher", &max_text)),
        format!("{max_text}\n")
    );
    assert!(failure(request("Launcher", &format!("{max_text} "))).contains("64 KiB"));
    assert!(failure(invoke(&vec![b' '; 512 * 1024 + 1])).contains("请求过长"));
    let deep = format!("{}0{}", "[".repeat(129), "]".repeat(129));
    assert!(failure(request("Launcher", &deep)).contains("128 层"));
    let expansion = format!(
        "{}0{}{}",
        "[".repeat(100),
        ",0".repeat(1_000),
        "]".repeat(100)
    );
    assert!(failure(request("Launcher", &expansion)).contains("未输出截断内容"));
}

#[test]
fn manifest_only_offers_pick_for_json_shaped_text() {
    let manifest: Value = serde_json::from_str(include_str!("../plugin.json")).unwrap();
    let action = &manifest["Actions"][0];
    assert_eq!(manifest["ApiVersion"], 1);
    assert_eq!(action["Id"], "format");
    assert_eq!(
        action["Run"],
        json!({"Kind":"Process","Path":"json-format.exe"})
    );
    assert_eq!(
        action["Match"][0],
        json!({"Kind":"Keyword","Value":"json","Surfaces":["Launcher"]})
    );
    let pick = &action["Match"][1];
    assert_eq!(pick["Surfaces"], json!(["Selection"]));
    let shape = regex::RegexBuilder::new(pick["Value"].as_str().unwrap())
        .size_limit(256 * 1024)
        .dfa_size_limit(128 * 1024)
        .build()
        .unwrap();
    for yes in [
        r#"{"id":1}"#,
        "{ }",
        "[\n true\n]",
        "[\n]",
        "[[0],1]",
        r#"["x"]"#,
        "[-3]",
        "[null]",
        "[false]",
    ] {
        assert!(shape.is_match(yes.trim()), "{yes}");
    }
    for no in [
        "",
        "x",
        "note [1]",
        "[Monday]",
        "{Hello}",
        "{} other {}",
        "null",
    ] {
        assert!(!shape.is_match(no.trim()), "{no}");
    }
}
