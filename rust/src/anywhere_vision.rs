//! One-shot Anywhere vision wire request. Input/activation consent remains
//! with the future owned Home/Super Panel/Document action, not this type.
//! The model declaration says this endpoint can consume PNG, not that the
//! user consented to sending any image. No path, generic URL, history, or
//! reusable turn buffer is accepted.
use crate::{
    anywhere_wic::NormalizedPng,
    core::{Provider, Res, Settings, VisionTarget},
    host_input::MAX_TEXT_BYTES,
};
use serde::Serialize;
use std::sync::Arc;

const DATA_PREFIX: &str = "data:image/png;base64,";
const ALPHABET: &[u8; 64] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789+/";
const MAX_BODY_BYTES: usize = 6 * 1024 * 1024;

/// No Clone, Debug, or public body fields. Each prepared value is consumed by
/// the WinHTTP send boundary and cannot be retargeted to a different provider.
pub(crate) struct PreparedVision {
    target: VisionTarget,
    question: String,
    system: Option<String>,
    image: Arc<NormalizedPng>,
}

impl PreparedVision {
    /// Invoke only after a deliberate current Send, or an explicitly
    /// disclosed Direct result activation, has been verified by the UI
    /// broker. The complete visible question is the user text, not a locator;
    /// do not apply legacy keyword/alias parsing at this boundary.
    pub(crate) fn for_explicit_send(
        selected: &VisionTarget,
        live: &Settings,
        disk: &Settings,
        exact_question: String,
        exact_system_prompt: Option<String>,
        image: Arc<NormalizedPng>,
    ) -> Res<Self> {
        let id = &selected.provider().id;
        if live.vision_target(id).as_ref() != Some(selected)
            || disk.vision_target(id).as_ref() != Some(selected)
        {
            return Err("图片连接或配置已改变，请重新选择。".into());
        }
        if !valid_text(&exact_question) || exact_question.trim().is_empty() {
            return Err("请填写有效的图片提问正文。".into());
        }
        if exact_system_prompt
            .as_deref()
            .is_some_and(|text| !valid_text(text))
        {
            return Err("预设提示词无效或过长。".into());
        }
        Ok(Self {
            target: selected.clone(),
            question: exact_question,
            system: exact_system_prompt,
            image,
        })
    }

    pub(crate) fn provider(&self) -> &Provider {
        self.target.provider()
    }
    pub(crate) fn question(&self) -> &str {
        &self.question
    }

    pub(crate) fn into_wire(self) -> Res<(Provider, Vec<u8>)> {
        let Self {
            target,
            question,
            system,
            image,
        } = self;
        let provider = target.into_provider();
        let bytes = image.encoded();
        let uri_len = DATA_PREFIX.len() + bytes.len().div_ceil(3) * 4;
        let text_len =
            provider.model.len() + question.len() + system.as_deref().map_or(0, str::len);
        // A UTF-8 byte may expand to at most six bytes in JSON. Classify the
        // bound before a large allocation, and check the resulting length.
        if uri_len + 6 * text_len + 512 > MAX_BODY_BYTES {
            return Err("图片与正文组合超过请求大小限制。".into());
        }
        let mut uri = String::with_capacity(uri_len);
        uri.push_str(DATA_PREFIX);
        for chunk in bytes.chunks(3) {
            let a = chunk[0];
            let b = chunk.get(1).copied().unwrap_or(0);
            let c = chunk.get(2).copied().unwrap_or(0);
            uri.push(ALPHABET[usize::from(a >> 2)] as char);
            uri.push(ALPHABET[usize::from((a & 3) << 4 | b >> 4)] as char);
            uri.push(if chunk.len() > 1 {
                ALPHABET[usize::from((b & 15) << 2 | c >> 6)] as char
            } else {
                '='
            });
            uri.push(if chunk.len() > 2 {
                ALPHABET[usize::from(c & 63)] as char
            } else {
                '='
            });
        }
        drop(image);
        let mut messages = Vec::with_capacity(2);
        if let Some(text) = system.as_deref() {
            messages.push(Message::System {
                role: "system",
                content: text,
            });
        }
        messages.push(Message::User {
            role: "user",
            content: [
                UserPart::Text { text: &question },
                UserPart::ImageUrl {
                    image_url: ImageUrl { url: &uri },
                },
            ],
        });
        let mut body = Vec::with_capacity(uri_len + text_len + 512);
        serde_json::to_writer(
            &mut body,
            &Request {
                model: &provider.model,
                stream: true,
                messages,
            },
        )
        .map_err(|_| "无法准备图片请求。".to_owned())?;
        if body.len() > MAX_BODY_BYTES {
            return Err("图片与正文组合超过请求大小限制。".into());
        }
        Ok((provider, body))
    }
}

fn valid_text(text: &str) -> bool {
    text.len() <= MAX_TEXT_BYTES && !text.contains('\0')
}

#[derive(Serialize)]
struct Request<'a> {
    model: &'a str,
    stream: bool,
    messages: Vec<Message<'a>>,
}

#[derive(Serialize)]
#[serde(untagged)]
enum Message<'a> {
    System {
        role: &'static str,
        content: &'a str,
    },
    User {
        role: &'static str,
        content: [UserPart<'a>; 2],
    },
}

#[derive(Serialize)]
#[serde(tag = "type", rename_all = "snake_case")]
enum UserPart<'a> {
    Text { text: &'a str },
    ImageUrl { image_url: ImageUrl<'a> },
}

#[derive(Serialize)]
struct ImageUrl<'a> {
    url: &'a str,
}

#[cfg(test)]
pub(crate) fn fixture_profile(url: &str) -> Settings {
    use crate::core::{VisionConnection, VisionMode};
    let mut settings = Settings::default();
    let p = &mut settings.providers[0];
    p.url = url.into();
    p.model = "ordinary-fixture-name".into(); // authority, not a model-name heuristic.
    settings.vision_connections = vec![VisionConnection {
        provider_id: p.id.clone(),
        endpoint: p.url.clone(),
        model: p.model.clone(),
        mode: VisionMode::OpenAiChatPng,
    }];
    settings
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::anywhere_wic::{normalize_png, PNG_FIXTURE};

    #[test]
    fn stale_model_or_disk_revocation_does_not_prepare_vision() {
        let live = fixture_profile("http://127.0.0.1:3456/v1/chat/completions");
        let selected = live.vision_target("local").unwrap();
        let mut disk = live.clone();
        let picture = || Arc::new(normalize_png(PNG_FIXTURE.to_vec()).unwrap());
        disk.vision_connections.clear();
        assert!(PreparedVision::for_explicit_send(
            &selected,
            &live,
            &disk,
            "文字".into(),
            None,
            picture()
        )
        .is_err());
        disk = live.clone();
        disk.providers[0].model = "moved".into();
        disk.vision_connections[0].model = "moved".into();
        assert!(PreparedVision::for_explicit_send(
            &selected,
            &live,
            &disk,
            "文字".into(),
            None,
            picture()
        )
        .is_err());
        assert!(PreparedVision::for_explicit_send(
            &selected,
            &live,
            &live,
            "\0异常".into(),
            None,
            picture()
        )
        .is_err());
    }
}
