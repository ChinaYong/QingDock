pub const VERSION: &str = env!("CARGO_PKG_VERSION");
const COMMIT: Option<&str> = option_env!("QINGDOCK_EMBEDDED_COMMIT");

#[cfg(any(windows, test))]
pub fn label() -> String {
    match COMMIT {
        Some(sha) => format!("v{VERSION} · {}", &sha[..8]),
        None => format!("v{VERSION} · 本地构建"),
    }
}

// A GUI-subsystem binary is not guaranteed to have a console. Write to a new,
// explicitly requested file instead of starting the UI or relying on stdout.
pub fn write_new(path: &std::path::Path) -> std::io::Result<()> {
    use std::io::Write;
    let record = serde_json::json!({
        "version": VERSION,
        "commit": COMMIT,
    });
    let mut file = std::fs::OpenOptions::new()
        .write(true)
        .create_new(true)
        .open(path)?;
    writeln!(file, "{record}")
}

pub fn run_cli() -> Option<i32> {
    let mut args = std::env::args_os().skip(1);
    if args.next().as_deref() != Some(std::ffi::OsStr::new("--write-build-info")) {
        return None;
    }
    let Some(path) = args.next().filter(|_| args.next().is_none()) else {
        return Some(2);
    };
    Some(if write_new(std::path::Path::new(&path)).is_ok() {
        0
    } else {
        1
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn build_record_agrees_with_display_and_never_overwrites() {
        let name = format!(
            "qingdock-build-info-{}-{}.json",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .unwrap()
                .as_nanos()
        );
        let path = std::env::temp_dir().join(name);
        write_new(&path).unwrap();
        let data = std::fs::read(&path).unwrap();
        let second = write_new(&path).unwrap_err();
        let unchanged = std::fs::read(&path).unwrap();
        std::fs::remove_file(&path).unwrap();
        assert_eq!(second.kind(), std::io::ErrorKind::AlreadyExists);
        assert_eq!(data, unchanged);
        let record: serde_json::Value = serde_json::from_slice(&data).unwrap();
        assert_eq!(record["version"], VERSION);
        assert!(label().starts_with(&format!("v{VERSION} · ")));
        if let Some(sha) = COMMIT {
            assert_eq!(record["commit"], sha);
            assert!(label().ends_with(&sha[..8]));
        } else {
            assert!(record["commit"].is_null());
            assert!(label().ends_with("本地构建"));
        }
    }
}
