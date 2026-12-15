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

    #[test]
    fn all_referenced_translation_keys_exist_in_locales() {
        fn extract_keys_after(src: &str, prefix: &str, out: &mut Vec<String>) {
            let mut rest = src;
            while let Some(pos) = rest.find(prefix) {
                rest = &rest[pos + prefix.len()..];
                let trimmed = rest.trim_start();
                if let Some(after_q) = trimmed.strip_prefix('"') {
                    if let Some(end_q) = after_q.find('"') {
                        out.push(after_q[..end_q].to_string());
                    }
                }
            }
        }

        let b = bundle();
        let ru = b.strings.get("ru").expect("ru dict");
        let en = b.strings.get("en").expect("en dict");

        let app_src = include_str!("app.rs");
        let rtc_src = include_str!("webrtc_session.rs");
        let mut keys = Vec::new();
        for src in [app_src, rtc_src] {
            for pat in [".t(", ".tv(", "tr(&", "tr_vars(&"] {
                if pat.ends_with('&') {
                    // Handle tr(&self.lang, "key") / tr(&cfg.lang, "key") / tr_vars(&..., "key", ...)
                    let mut rest = src;
                    while let Some(pos) = rest.find(pat) {
                        rest = &rest[pos + pat.len()..];
                        if let Some(comma) = rest.find(',') {
                            let after_comma = rest[comma + 1..].trim_start();
                            if let Some(after_q) = after_comma.strip_prefix('"') {
                                if let Some(end_q) = after_q.find('"') {
                                    keys.push(after_q[..end_q].to_string());
                                }
                            }
                        }
                    }
                } else {
                    extract_keys_after(src, pat, &mut keys);
                }
            }
        }
        // Check explicit viewport array keys and preset keys
        for extra in [
            "viewFit",
            "viewFitHeight",
            "viewActual",
            "viewSmart",
            "resPresetAuto",
            "resPresetOriginal",
            "permGranted",
            "permMissing",
        ] {
            keys.push(extra.to_string());
        }
        keys.sort();
        keys.dedup();
        assert!(!keys.is_empty());
        for k in &keys {
            assert!(ru.contains_key(k), "Missing 'ru' locale key: {k}");
            assert!(en.contains_key(k), "Missing 'en' locale key: {k}");
        }
    }

    #[test]
    fn all_20_languages_have_complete_non_empty_translations() {
        let b = bundle();
        assert_eq!(b.languages.len(), 20);
        let en = b.strings.get("en").expect("en dict");
        for lang_meta in &b.languages {
            let dict = b
                .strings
                .get(&lang_meta.code)
                .unwrap_or_else(|| panic!("Missing dict for language {}", lang_meta.code));
            assert_eq!(
                dict.len(),
                en.len(),
                "Language '{}' key count {} != 'en' key count {}",
                lang_meta.code,
                dict.len(),
                en.len()
            );
            for key in en.keys() {
                let val = dict.get(key).unwrap_or_else(|| {
                    panic!("Language '{}' missing key '{}'", lang_meta.code, key)
                });
                assert!(
                    !val.trim().is_empty(),
                    "Language '{}' has empty translation for key '{}'",
                    lang_meta.code,
                    key
                );
            }
        }
        for required in [
            "modeTouchpad",
            "modeDirectTouch",
            "modeHandPan",
            "btnCursorFollow",
            "btnRightClickShort",
            "btnMiddleClickShort",
            "btnKeyboard",
            "titleMonitors",
            "titleStreamQuality",
            "hintKeyboardInput",
            "toastPressBackAgain",
            "captureStopped",
            "androidRestrictedHint",
            "btnTrustedDevices",
            "btnRotateScreen",
            "titleAndroidNav",
            "toastFileSent",
            "lblTurnServer",
            "lblTurnUser",
            "lblTurnPass",
        ] {
            assert!(en.contains_key(required), "Missing key in locales.json: {required}");
        }
    }
}
