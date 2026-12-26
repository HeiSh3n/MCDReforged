//! Translation support. Port of `mcdreforged/translation/` and `mcdreforged/utils/translation_utils.py`.

pub mod language_fallback_handler;
pub mod translation_manager;
pub mod translation_text;
pub mod translator;

use std::collections::HashMap;

use serde_json::Value;

use language_fallback_handler::LanguageFallbackHandler;

use crate::utils::pyformat::repr_str;
use crate::utils::yaml_data_storage::YamlMap;

/// Select a translation for given language based on a language -> text mapping.
/// If there is none, try the fallback languages given by the fallback handler
pub fn translate_from_dict<'a, T>(
    translations: &'a HashMap<String, T>,
    language: &str,
    fallback_handler: &LanguageFallbackHandler,
) -> Option<&'a T> {
    translations
        .get(language)
        .or_else(|| fallback_handler.get_fallbacks(language).iter().find_map(|fallback| translations.get(fallback)))
}

/// key -> (language -> text)
pub type TranslationStorage = HashMap<String, HashMap<String, String>>;

/// Flatten a nested translation mapping into pairs of (key, text): `{a: {b: text}}` is `a.b`, and the key `.` stands for its parent
pub fn unpack_nest_translation(translation: &YamlMap) -> Result<Vec<(String, String)>, String> {
    fn traverse(mapping: &YamlMap, path: &str, result: &mut Vec<(String, String)>) -> Result<(), String> {
        for (key, value) in mapping {
            let current_path = match (key.as_str(), path) {
                (".", _) => path.to_string(),
                (_, "") => key.clone(),
                _ => format!("{path}.{key}"),
            };
            match value {
                Value::String(text) => result.push((current_path, text.clone())),
                Value::Object(mapping) => traverse(mapping, &current_path, result)?,
                other => return Err(format!("bad value type at {}, should be str or dict: {other}", repr_str(&current_path))),
            }
        }
        Ok(())
    }

    let mut result = Vec::new();
    traverse(translation, "", &mut result)?;
    Ok(result)
}

pub fn update_storage(storage: &mut TranslationStorage, language: &str, mapping: &YamlMap) -> Result<(), String> {
    for (key, value) in unpack_nest_translation(mapping)? {
        storage.entry(key).or_default().insert(language.to_string(), value);
    }
    Ok(())
}

pub fn extend_storage(translations: &mut TranslationStorage, other: &TranslationStorage) {
    for (key, lang_dict) in other {
        translations.entry(key.clone()).or_default().extend(lang_dict.clone());
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn nested_translations() {
        let mapping = json!({"a": {".": "root", "b": "x", "c": {"d": "y"}}, "e": "z"});
        let unpacked = unpack_nest_translation(mapping.as_object().unwrap()).unwrap();
        let expected = [("a", "root"), ("a.b", "x"), ("a.c.d", "y"), ("e", "z")];
        assert_eq!(unpacked, expected.map(|(key, text)| (key.to_string(), text.to_string())));
        assert!(unpack_nest_translation(json!({"a": {"b": 1}}).as_object().unwrap()).unwrap_err().contains("'a.b'"));

        let mut storage = TranslationStorage::new();
        update_storage(&mut storage, "en_us", mapping.as_object().unwrap()).unwrap();
        let other = TranslationStorage::from([("e".to_string(), HashMap::from([("zh_cn".to_string(), "Z".to_string())]))]);
        extend_storage(&mut storage, &other);
        assert_eq!(storage["e"], HashMap::from([("en_us".to_string(), "z".to_string()), ("zh_cn".to_string(), "Z".to_string())]));
    }
}
