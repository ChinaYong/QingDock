use crate::plugin_import::preflight_plugin_manifest;
use serde::Serialize;
use std::{
    ffi::{OsStr, OsString},
    io::{self, Write},
    os::windows::io::AsRawHandle,
    path::Path,
    ptr::null_mut,
};
use windows_sys::Win32::{
    Storage::FileSystem::{GetFileType, FILE_TYPE_PIPE},
    System::Pipes::GetNamedPipeInfo,
};

#[derive(Serialize)]
struct Report {
    report_version: u32,
    ok: bool,
    stage: &'static str,
    message: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    plugin_id: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    checked_actions: Option<usize>,
}

impl Report {
    fn failure(stage: &'static str, message: String) -> Self {
        Self {
            report_version: 1,
            ok: false,
            stage,
            message,
            plugin_id: None,
            checked_actions: None,
        }
    }
}

// Return None only for unrelated commands, so an invalid preflight can never start the UI.
fn parse_cli(mut args: impl Iterator<Item = OsString>) -> Option<Result<OsString, ()>> {
    if args.next().as_deref() != Some(OsStr::new("--check-plugin-folder")) {
        return None;
    }
    Some(args.next().filter(|_| args.next().is_none()).ok_or(()))
}

pub(crate) fn run_cli() -> Option<i32> {
    let input = parse_cli(std::env::args_os().skip(1))?;
    let mut output = io::stdout().lock();
    // A detached GUI binary can otherwise silently discard its standard output.
    // FILE_TYPE_PIPE also includes sockets. A successful pipe query proves this
    // is a named or anonymous pipe already supplied by the caller.
    let handle = output.as_raw_handle().cast();
    let mut flags = 0;
    let is_pipe = unsafe {
        GetFileType(handle) == FILE_TYPE_PIPE
            && GetNamedPipeInfo(handle, &mut flags, null_mut(), null_mut(), null_mut()) != 0
    };
    if !is_pipe {
        return Some(2);
    }
    let (code, report) = match input {
        Ok(path) => match preflight_plugin_manifest(Path::new(&path)) {
            Ok(v) => (
                0,
                Report {
                    report_version: 1,
                    ok: true,
                    stage: "checked",
                    message: "已检查清单和所声明程序的路径；尚未导入或运行插件。".into(),
                    plugin_id: Some(v.id),
                    checked_actions: Some(v.action_paths.len()),
                },
            ),
            Err((stage, message)) => (1, Report::failure(stage, message)),
        },
        Err(()) => (
            2,
            Report::failure(
                "usage",
                "用法：--check-plugin-folder <插件包绝对路径>；调用者须提供标准输出管道。".into(),
            ),
        ),
    };
    if serde_json::to_writer(&mut output, &report).is_err()
        || output.write_all(b"\n").is_err()
        || output.flush().is_err()
    {
        return Some(2);
    }
    Some(code)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn preflight_takes_exactly_one_literal_os_argument() {
        fn parse(values: &[&str]) -> Option<Result<OsString, ()>> {
            parse_cli(values.iter().map(|s| OsString::from(*s)))
        }
        assert_eq!(parse(&["--tray"]), None);
        assert_eq!(parse(&["--write-build-info", "out.json"]), None);
        assert_eq!(parse(&["--check-plugin-folder"]), Some(Err(())));
        assert_eq!(
            parse(&["--check-plugin-folder", r"C:\test", "--tray"]),
            Some(Err(()))
        );
        let path = r"C:\我的 包\示例";
        assert_eq!(
            parse(&["--check-plugin-folder", path]),
            Some(Ok(path.into()))
        );
    }

    #[test]
    fn rejected_manifest_report_has_stable_stage_and_no_success_fields() {
        let report = Report::failure("manifest", "插件清单无效。".into());
        assert_eq!(
            serde_json::to_value(report).unwrap(),
            serde_json::json!({
                "report_version": 1, "ok": false, "stage": "manifest", "message": "插件清单无效。"
            })
        );
    }
}
