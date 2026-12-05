use std::collections::HashMap;
use std::sync::OnceLock;

use serde::Deserialize;

#[derive(Debug, Clone, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct LanguageMeta {
    pub code: String,
    pub native_name: String,
    #[allow(dead_code)]
    pub rtl: bool,
}

#[derive(Debug, Deserialize)]
struct LocalesBundle {
    languages: Vec<LanguageMeta>,
    strings: HashMap<String, HashMap<String, String>>,
}

static BUNDLE: OnceLock<LocalesBundle> = OnceLock::new();

fn bundle() -> &'static LocalesBundle {
    BUNDLE.get_or_init(|| {
        let raw = include_str!("../../protocol/locales.json");
        serde_json::from_str(raw).expect("valid embedded protocol/locales.json")
    })
}

pub fn supported_languages() -> &'static [LanguageMeta] {
    &bundle().languages
}

pub fn resolve_language(saved: Option<&str>) -> String {
    let b = bundle();
    if let Some(code) = saved {
        if b.strings.contains_key(code) {
            return code.to_string();
        }
    }
    if let Ok(lang_env) = std::env::var("LANG") {
        let short = lang_env
            .to_lowercase()
            .split(['_', '-', '.'])
            .next()
            .unwrap_or("")
            .to_string();
        if b.strings.contains_key(&short) {
            return short;
        }
    }
    "ru".to_string()
}

pub fn tr(lang: &str, key: &str) -> String {
    let b = bundle();
    if let Some(dict) = b.strings.get(lang) {
        if let Some(val) = dict.get(key) {
            return val.clone();
        }
    }
    if let Some(en) = b.strings.get("en") {
        if let Some(val) = en.get(key) {
            return val.clone();
        }
    }
    key.to_string()
}

pub fn tr_vars(lang: &str, key: &str, vars: &[(&str, String)]) -> String {
    let mut text = tr(lang, key);
    for (k, v) in vars {
        text = text.replace(&format!("{{{k}}}"), v);
    }
    text
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn embeds_all_20_languages_and_viewport_keys() {
        assert_eq!(supported_languages().len(), 20);
        assert_eq!(tr("ru", "viewFitHeight"), "По высоте");
        assert_eq!(tr("en", "viewFitHeight"), "Fit Height");
        assert_eq!(
            tr_vars("ru", "btnSpanMonitors", &[("count", "2".to_string())]),
            "На 2 монитора"
        );
    }
}
