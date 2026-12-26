//! Translation support. Port of `mcdreforged/translation/translation_manager.py`.

use std::collections::{HashMap, HashSet};
use std::fmt;
use std::sync::RwLock;

use super::language_fallback_handler::LanguageFallbackHandler;
use super::{translate_from_dict, update_storage, TranslationStorage};
use crate::constants::core;
use crate::logging::MCDReforgedLogger;
use crate::minecraft::rtext::{FmtArg, MessageText, RTextBase};
use crate::utils::pyformat::{self, repr_str};
use crate::utils::resources_utils;
use crate::utils::yaml_data_storage::parse_yaml_map;

/// Why a text cannot be translated
#[derive(Debug, Clone, PartialEq)]
pub enum TranslateError {
    /// The translation key is not recognized, and failures are not allowed. A `KeyError` in upstream
    KeyNotFound(String),
    /// The args cannot be applied to the translated text. A `ValueError` in upstream
    Format(String),
}

impl fmt::Display for TranslateError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::KeyNotFound(message) | Self::Format(message) => f.write_str(message),
        }
    }
}

impl std::error::Error for TranslateError {}

/// The optional arguments of [`TranslationManager::translate`]
#[derive(Clone)]
pub struct TranslateOptions<'a> {
    /// If false, an unrecognized translation key is an error. Otherwise, the key itself is the result
    pub allow_failure: bool,
    /// The language to translate to. `None` for the language that MCDR is using
    pub language: Option<&'a str>,
    pub fallback_handler: LanguageFallbackHandler,
    /// The translations from plugins, for the keys that MCDR itself does not have
    pub plugin_translations: Option<&'a TranslationStorage>,
}

impl Default for TranslateOptions<'_> {
    fn default() -> Self {
        Self { allow_failure: true, language: None, fallback_handler: LanguageFallbackHandler::auto(), plugin_translations: None }
    }
}

pub struct TranslationManager {
    logger: MCDReforgedLogger,
    language: RwLock<String>,
    pub translations: RwLock<TranslationStorage>,
    available_languages: RwLock<HashSet<String>>,
}

impl Default for TranslationManager {
    fn default() -> Self {
        Self::new()
    }
}

impl TranslationManager {
    pub fn new() -> Self {
        Self {
            logger: MCDReforgedLogger::get(),
            language: RwLock::new(core::DEFAULT_LANGUAGE.to_string()),
            translations: RwLock::new(HashMap::new()),
            available_languages: RwLock::new(HashSet::new()),
        }
    }

    pub fn language(&self) -> String {
        self.language.read().unwrap().clone()
    }

    pub fn available_languages(&self) -> HashSet<String> {
        self.available_languages.read().unwrap().clone()
    }

    pub fn load_translations(&self) {
        let mut translations = self.translations.write().unwrap();
        let mut available_languages = self.available_languages.write().unwrap();
        translations.clear();
        available_languages.clear();
        for (language, text) in resources_utils::LANGUAGES {
            let loaded = parse_yaml_map(&text.replace("\r\n", "\n")).and_then(|mapping| {
                update_storage(&mut translations, language, &mapping)?;
                Ok(mapping.len())
            });
            match loaded {
                Ok(count) => {
                    available_languages.insert(language.to_string());
                    self.logger.mdebug(format!("Loaded translation for {language} with {count} entries"), None);
                }
                Err(e) => self.logger.exception(format!("Failed to load language {language}"), e),
            }
        }
    }

    pub fn set_language(&self, language: &str) {
        *self.language.write().unwrap() = language.to_string();
        if !self.available_languages.read().unwrap().contains(language) {
            self.logger.warning(format!("Setting language to {language} with 0 available translation"));
        }
    }

    /// The text of the key in the language, which is what the args get applied to. `None` if there is no translation of the key
    pub fn translation_formatter(&self, key: &str, options: &TranslateOptions) -> Option<String> {
        let language = options.language.map(str::to_string).unwrap_or_else(|| self.language());
        let lookup = |storage: &TranslationStorage| -> Option<String> {
            translate_from_dict(storage.get(key)?, &language, &options.fallback_handler).cloned()
        };
        let formatter = lookup(&self.translations.read().unwrap()).or_else(|| lookup(options.plugin_translations?))?;
        Some(formatter.trim_matches(['\n', '\r']).to_string())
    }

    /// Translate the key and apply the args to the translated text.
    /// If there is any text component in the args, the result is a text component, otherwise it is a str
    pub fn translate(
        &self,
        key: &str,
        args: &[FmtArg],
        kwargs: &[(String, FmtArg)],
        options: TranslateOptions,
    ) -> Result<MessageText, TranslateError> {
        let language = options.language.map(str::to_string).unwrap_or_else(|| self.language());

        // Translating
        let translated_formatter = self.translation_formatter(key, &options);

        // Check if there's any rtext inside args and kwargs
        let use_rtext = args.iter().chain(kwargs.iter().map(|(_, value)| value)).any(|arg| matches!(arg, FmtArg::RText(_)));

        // Processing
        match translated_formatter {
            Some(translated_formatter) => {
                let translated_formatter = translated_formatter.trim_matches(['\n', '\r']);
                let result = if use_rtext {
                    RTextBase::format(translated_formatter, args, kwargs).map(MessageText::RText)
                } else {
                    pyformat::format(translated_formatter, args, kwargs).map(MessageText::Str)
                };
                result.map_err(|e| {
                    TranslateError::Format(format!(
                        "Failed to apply args {args:?} and kwargs {kwargs:?} to translated_text {translated_formatter}: {e}"
                    ))
                })
            }
            None if !options.allow_failure => Err(TranslateError::KeyNotFound(format!(
                "Translation key {} not found with language {language}, fallback_language {:?}",
                repr_str(key),
                options.fallback_handler
            ))),
            None => {
                self.logger.error(format!("Error translate text {} to language {language}", repr_str(key)));
                Ok(if use_rtext { MessageText::RText(RTextBase::from(key)) } else { MessageText::Str(key.to_string()) })
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::minecraft::rtext::RText;

    /// Port of `tests/test_translation.py`
    #[test]
    fn same_key_order() {
        let keys: Vec<(&str, Vec<String>)> = resources_utils::LANGUAGES
            .iter()
            .map(|(language, text)| (*language, parse_yaml_map(text).unwrap().keys().cloned().collect()))
            .collect();
        let (base_lang, base_keys) = &keys[0];
        for (test_lang, test_lang_keys) in &keys {
            assert_eq!(
                base_keys, test_lang_keys,
                "keys in base language {base_lang} are not the same as test language {test_lang}"
            );
        }
    }

    #[test]
    fn translation_formatting() {
        let manager = TranslationManager::new();
        *manager.language.write().unwrap() = "test_lang".to_string();
        let formatter = HashMap::from([("test_lang".to_string(), "A {0} bb {c} {1}zzz".to_string())]);
        manager.translations.write().unwrap().insert("key1".to_string(), formatter);
        let tr = |args: Vec<FmtArg>, kwargs: Vec<(&str, FmtArg)>| {
            let kwargs: Vec<(String, FmtArg)> = kwargs.into_iter().map(|(key, value)| (key.to_string(), value)).collect();
            let options = TranslateOptions {
                allow_failure: false,
                fallback_handler: LanguageFallbackHandler::none(),
                ..Default::default()
            };
            manager.translate("key1", &args, &kwargs, options).unwrap()
        };

        let expected = MessageText::Str("A X bb Z Yzzz".to_string());
        assert_eq!(tr(vec!["X".into(), "Y".into()], vec![("c", "Z".into())]), expected);
        assert_eq!(tr(vec!["X".into(), "Y".into(), "dummy".into()], vec![("c", "Z".into())]), expected);
        assert_eq!(tr(vec!["X".into(), "Y".into()], vec![("c", "Z".into()), ("dummy", "dummy".into())]), expected);

        let rtext = tr(vec!["X".into(), RTextBase::from(RText::new("Y")).into()], vec![("c", "Z".into())]);
        let MessageText::RText(rtext) = rtext else { panic!("should be a text component: {rtext:?}") };
        assert_eq!(rtext.to_plain_text(), "A X bb Z Yzzz");
        assert_eq!(rtext.to_json_object().as_array().unwrap().len(), 4);

        let rtext =
            tr(vec!["X".into(), RTextBase::from(RText::new("Y")).into()], vec![("c", RTextBase::from(RText::new("Z")).into())]);
        assert!(matches!(rtext, MessageText::RText(_)));
        assert_eq!(rtext.to_plain_text(), "A X bb Z Yzzz");
    }

    #[test]
    fn builtin_translations() {
        let manager = TranslationManager::new();
        manager.load_translations();
        assert_eq!(manager.available_languages(), HashSet::from(["en_us".to_string(), "zh_cn".to_string(), "zh_tw".to_string()]));

        let tr = |key: &str, options: TranslateOptions| manager.translate(key, &["MCDR".into(), "1.0".into()], &[], options);
        let english = tr("mcdreforged.mcdr_server.on_mcdr_start.starting", TranslateOptions::default()).unwrap().to_plain_text();
        assert!(english.contains("MCDR") && english.contains("1.0"), "{english}");
        let chinese = tr(
            "mcdreforged.mcdr_server.on_mcdr_start.starting",
            TranslateOptions { language: Some("zh_cn"), ..Default::default() },
        );
        assert_ne!(chinese.unwrap().to_plain_text(), english);
        // an unknown language falls back to the default language
        let fallback = tr(
            "mcdreforged.mcdr_server.on_mcdr_start.starting",
            TranslateOptions { language: Some("xx_xx"), ..Default::default() },
        );
        assert_eq!(fallback.unwrap().to_plain_text(), english);

        let plugin_translations: TranslationStorage =
            HashMap::from([("my_plugin.hello".to_string(), HashMap::from([("en_us".to_string(), "hello {}\n".to_string())]))]);
        let options =
            TranslateOptions { allow_failure: false, plugin_translations: Some(&plugin_translations), ..Default::default() };
        assert_eq!(tr("my_plugin.hello", options.clone()).unwrap(), MessageText::Str("hello MCDR".to_string()));
        assert!(matches!(tr("my_plugin.nope", options), Err(TranslateError::KeyNotFound(_))));
    }
}
