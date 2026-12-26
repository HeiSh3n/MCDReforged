//! Port of `mcdreforged/translation/language_fallback_handler.py`.

use std::collections::HashMap;

use crate::constants::core;

#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct LanguageFallbackHandler {
    pub default_fallback: Option<String>,
    pub preferred_fallbacks: HashMap<String, Vec<String>>,
}

impl LanguageFallbackHandler {
    pub fn get_fallbacks(&self, language: &str) -> Vec<String> {
        let mut fallbacks = self.preferred_fallbacks.get(language).cloned().unwrap_or_default();
        fallbacks.extend(self.default_fallback.clone());
        fallbacks
    }

    /// No fallback
    pub fn none() -> Self {
        Self::default()
    }

    /// Fallback to the given language
    pub fn specified(language: impl Into<String>) -> Self {
        Self { default_fallback: Some(language.into()), preferred_fallbacks: HashMap::new() }
    }

    /// Fallback to the default language, and between the Chinese variants
    pub fn auto() -> Self {
        Self {
            default_fallback: Some(core::DEFAULT_LANGUAGE.to_string()),
            // hardcoding is ok for this
            preferred_fallbacks: HashMap::from([
                ("zh_tw".to_string(), vec!["zh_cn".to_string()]),
                ("zh_cn".to_string(), vec!["zh_tw".to_string()]),
            ]),
        }
    }
}
