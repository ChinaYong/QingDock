use crate::core::{PickTranslationEngine, Res, Settings};
use serde::Deserialize;

const ENDPOINT: &str = "https://api.cognitive.microsofttranslator.com/translate";

#[derive(Clone, PartialEq, Eq)]
pub(crate) struct Translation {
    pub(crate) target: String,
    region: String,
}

impl Translation {
    pub(crate) fn from_settings(settings: &Settings) -> Option<Self> {
        if !settings.auto_translate
            || settings.pick_translation_engine() != PickTranslationEngine::OnlineMachine
            || !settings.azure_auto_translation_allowed()
        {
            return None;
        }
        Some(Self {
            target: language(&settings.target_language)?,
            region: region(&settings.azure_translator_region).ok()?,
        })
    }

    pub(crate) fn request(&self, text: &str) -> Res<(url::Url, Vec<u8>)> {
        let mut url = endpoint()?;
        url.query_pairs_mut()
            .append_pair("api-version", "3.0")
            .append_pair("to", &self.target);
        let body = serde_json::to_vec(&[serde_json::json!({ "Text": text })])
            .map_err(|_| "无法编码本次译文请求。")?;
        Ok((url, body))
    }

    pub(crate) fn headers(&self, key: &str) -> String {
        let mut headers = format!("Content-Type: application/json\r\nAccept: application/json\r\nOcp-Apim-Subscription-Key: {key}\r\n");
        if !self.region.is_empty() {
            headers.push_str("Ocp-Apim-Subscription-Region: ");
            headers.push_str(&self.region);
            headers.push_str("\r\n");
        }
        headers
    }

    pub(crate) fn decode(&self, raw: &[u8]) -> Res<Option<String>> {
        let response: Vec<ResultItem> =
            serde_json::from_slice(raw).map_err(|_| "微软 Translator 返回无效译文。")?;
        let [item] = response.as_slice() else {
            return Err("微软 Translator 返回异常数量的结果。".into());
        };
        if item
            .detected_language
            .as_ref()
            .is_some_and(|detected| language(&detected.language).as_ref() == Some(&self.target))
        {
            return Ok(None);
        }
        let [result] = item.translations.as_slice() else {
            return Err("微软 Translator 返回异常数量的译文。".into());
        };
        if language(&result.to).as_ref() != Some(&self.target) {
            return Err("微软 Translator 返回的译向与请求不一致。".into());
        }
        let result = result.text.trim();
        Ok((!result.is_empty() && !result.contains('\0')).then(|| result.to_owned()))
    }
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct ResultItem {
    detected_language: Option<DetectedLanguage>,
    translations: Vec<TranslatedText>,
}

#[derive(Deserialize)]
struct DetectedLanguage {
    language: String,
}

#[derive(Deserialize)]
struct TranslatedText {
    text: String,
    to: String,
}

fn endpoint() -> Res<url::Url> {
    url::Url::parse(ENDPOINT).map_err(|_| "微软 Translator 地址无效。".into())
}

#[cfg(windows)]
pub(crate) fn credential_target(scope: &std::path::Path) -> Res<String> {
    crate::credentials::target_for_endpoint_in(
        scope,
        "azure-translator",
        &endpoint()?,
        crate::credentials::Namespace::MachineTranslation,
    )
}

pub(crate) fn region(value: &str) -> Res<String> {
    let value = value.trim();
    if value.len() > 48
        || !value
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || b == b'-')
    {
        return Err("微软 Translator 区域只能包含字母、数字或连字符，例如 eastasia。".into());
    }
    Ok(value.to_ascii_lowercase())
}

fn language(value: &str) -> Option<String> {
    let value = value.trim().replace('_', "-").to_ascii_lowercase();
    match value.as_str() {
        "zh" | "zh-cn" | "zh-sg" | "zh-hans" => Some("zh-Hans".into()),
        "zh-tw" | "zh-hk" | "zh-mo" | "zh-hant" => Some("zh-Hant".into()),
        "en-us" | "en-gb" => Some("en".into()),
        _ => {
            let primary = value.split('-').next()?;
            ((2..=3).contains(&primary.len())
                && primary.bytes().all(|b| b.is_ascii_alphabetic())
                && value.len() <= 24
                && value.split('-').all(|part| {
                    !part.is_empty() && part.bytes().all(|b| b.is_ascii_alphanumeric())
                }))
            .then_some(value)
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn online_translation_requires_its_own_approval_and_current_engine() {
        let mut settings = Settings::default();
        assert_eq!(
            settings.pick_translation_engine(),
            PickTranslationEngine::OnlineMachine
        );
        assert!(Translation::from_settings(&settings).is_none());
        settings.approved_azure_auto_translation_region = Some(String::new());
        assert!(Translation::from_settings(&settings).is_some());
        settings.select_translation_provider("saved-ai".into());
        assert_eq!(
            settings.pick_translation_engine(),
            PickTranslationEngine::Ai
        );
        assert!(Translation::from_settings(&settings).is_none());
        settings.pick_translation_engine = Some(PickTranslationEngine::OnlineMachine);
        assert!(Translation::from_settings(&settings).is_some());
        settings.azure_translator_region = "eastasia".into();
        assert!(Translation::from_settings(&settings).is_none());
    }

    #[test]
    fn azure_request_keeps_text_in_json_and_validates_source_and_target_languages() {
        let settings = Settings {
            azure_translator_region: "eastasia".into(),
            approved_azure_auto_translation_region: Some("eastasia".into()),
            ..Settings::default()
        };
        let request = Translation::from_settings(&settings).unwrap();
        let text = " A quoted \"word\".\nThen another line.";
        let (url, body) = request.request(text).unwrap();
        assert_eq!(
            url.as_str(),
            "https://api.cognitive.microsofttranslator.com/translate?api-version=3.0&to=zh-Hans"
        );
        assert_eq!(
            serde_json::from_slice::<serde_json::Value>(&body).unwrap()[0]["Text"],
            text
        );
        let headers = request.headers("test-key");
        assert!(headers.contains("Ocp-Apim-Subscription-Region: eastasia\r\n"));
        assert!(region("eastasia\r\nspoof-header").is_err());
        let translated = r#"[{"detectedLanguage":{"language":"en"},"translations":[{"to":"zh-Hans","text":"你好"}]}]"#;
        assert_eq!(
            request.decode(translated.as_bytes()).unwrap().as_deref(),
            Some("你好")
        );
        let wrong_target = translated.replace("zh-Hans", "ja");
        assert!(request.decode(wrong_target.as_bytes()).is_err());
        let same_language = translated.replace("\"en\"", "\"zh-Hans\"");
        assert_eq!(request.decode(same_language.as_bytes()).unwrap(), None);
    }
}
