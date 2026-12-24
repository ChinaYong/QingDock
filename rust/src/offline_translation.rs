use crate::core::{PickTranslationEngine, Settings};

pub(crate) fn selected(settings: &Settings) -> bool {
    settings.auto_translate
        && settings.pick_translation_engine() == PickTranslationEngine::OfflineMachine
        && matches!(
            settings
                .target_language
                .trim()
                .to_ascii_lowercase()
                .as_str(),
            "zh" | "zh-cn" | "zh_cn" | "zh-hans" | "zh_hans"
        )
}

pub(crate) fn supports_source(text: &str) -> bool {
    let text = text.trim();
    if text
        .chars()
        .any(|c| c.is_control() && !matches!(c, '\r' | '\n' | '\t'))
    {
        return false;
    }
    if !text
        .chars()
        .all(|c| !c.is_alphabetic() || c.is_ascii_alphabetic() || matches!(c as u32, 0xc0..=0x24f))
    {
        return false;
    }
    let language = whatlang::detect(text);
    if text.bytes().all(|c| c.is_ascii_alphabetic()) {
        // Individual words and abbreviations often don't give the detector
        // enough evidence. Keep the panel's existing short-term rules.
        return !language
            .is_some_and(|info| info.is_reliable() && info.lang() != whatlang::Lang::Eng);
    }
    language.is_some_and(|info| info.lang() == whatlang::Lang::Eng)
}

#[cfg(windows)]
pub(crate) use worker::{translate, Pack};

#[cfg(windows)]
mod worker {
    use std::io::{Read, Write};
    use std::os::windows::process::CommandExt;
    use std::path::{Path, PathBuf};
    use std::process::{Command, Stdio};
    use std::thread;
    use std::time::{Duration, Instant};
    use windows_sys::Win32::System::Threading::CREATE_NO_WINDOW;

    const MAX_REPLY: u64 = 32 * 1024;

    #[derive(Clone)]
    pub(crate) struct Pack(PathBuf);

    impl Pack {
        pub(crate) fn installed(app_dir: &Path) -> Option<Self> {
            let pack = Self(app_dir.join("offline-translation"));
            pack.available().then_some(pack)
        }

        pub(crate) fn available(&self) -> bool {
            [
                "python.exe",
                "python313._pth",
                "model/model.bin",
                "model/sentencepiece.model",
            ]
            .iter()
            .all(|path| self.0.join(path).is_file())
        }
    }

    pub(crate) fn translate(pack: &Pack, text: &str, current: impl Fn() -> bool) -> Option<String> {
        if !current() {
            return None;
        }
        let mut child = Command::new(pack.0.join("python.exe"))
            .current_dir(&pack.0)
            .args([
                "-I",
                "-S",
                "-B",
                "-c",
                include_str!("offline_translation.py"),
            ])
            .creation_flags(CREATE_NO_WINDOW)
            .env_clear()
            .envs(std::env::var_os("SystemRoot").map(|value| ("SystemRoot", value)))
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::null())
            .spawn()
            .ok()?;

        let mut stdin = child.stdin.take().expect("piped translation stdin");
        let stdout = child.stdout.take().expect("piped translation stdout");
        let deadline = Instant::now() + Duration::from_secs(15);
        let reply = thread::scope(|scope| {
            let writer = scope.spawn(move || stdin.write_all(text.as_bytes()));
            let reader = scope.spawn(move || {
                let mut bytes = Vec::new();
                stdout.take(MAX_REPLY + 1).read_to_end(&mut bytes)?;
                Ok::<_, std::io::Error>(bytes)
            });
            let completed = loop {
                if !current() || Instant::now() >= deadline {
                    break false;
                }
                match child.try_wait() {
                    Ok(Some(status)) => break status.success(),
                    Err(_) => break false,
                    Ok(None) => thread::sleep(Duration::from_millis(20)),
                }
            };
            if !completed {
                let _ = child.kill();
                let _ = child.wait();
                return None;
            }
            writer.join().ok()?.ok()?;
            reader.join().ok()?.ok()
        })?;
        if reply.len() as u64 > MAX_REPLY {
            return None;
        }
        let reply = String::from_utf8(reply).ok()?;
        // The model can return a brand name or acronym unchanged. Show a
        // translation only when it actually contains Chinese text.
        (reply
            .chars()
            .any(|c| matches!(c as u32, 0x3400..=0x9fff | 0x20000..=0x323af))
            && current())
        .then_some(reply)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn offline_panel_uses_the_simplified_chinese_pair_when_selected() {
        let mut settings = Settings::default();
        assert!(!selected(&settings));
        settings.select_translation_provider("saved-ai".into());
        assert!(!selected(&settings));
        settings.pick_translation_engine = Some(PickTranslationEngine::OfflineMachine);
        settings.target_language = "zh-TW".into();
        assert!(!selected(&settings));
        settings.target_language = "zh-Hans".into();
        assert!(selected(&settings));
        settings.auto_translate = false;
        assert!(!selected(&settings));
    }

    #[test]
    fn offline_panel_keeps_english_and_excludes_other_scripts_and_prose() {
        for text in [
            "translation",
            "CPU",
            "The quick brown fox jumps over the lazy dog.",
        ] {
            assert!(supports_source(text), "{text}");
        }
        for text in [
            "已经是中文",
            "日本語の例です",
            "This is 中文",
            "Le renard brun et rapide saute par-dessus le chien paresseux.",
            "hello\0world",
        ] {
            assert!(!supports_source(text), "{text}");
        }
    }

    #[cfg(windows)]
    #[test]
    #[ignore = "requires a packaged Windows x64 language pack"]
    fn packaged_model_translates_in_the_worker_and_stops_on_cancellation() {
        use std::cell::Cell;
        let root = std::env::var_os("QINGDOCK_TEST_OFFLINE_PACK").expect("pack's parent directory");
        let pack = Pack::installed(std::path::Path::new(&root)).expect("installed pack");
        let source = "Please save your work before you close this window.";
        let reply = translate(&pack, source, || true).expect("translation");
        assert!(reply.contains("窗口") && reply.contains("保存") && !reply.contains('▁'));

        let polls = Cell::new(0);
        let cancelled = translate(&pack, source, || {
            polls.set(polls.get() + 1);
            polls.get() == 1
        });
        assert!(cancelled.is_none() && polls.get() >= 2);
    }
}
