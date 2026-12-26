//! The translation text component used in MCDR. Port of `mcdreforged/translation/translation_text.py`.

use std::cell::RefCell;
use std::collections::HashMap;
use std::fmt;
use std::sync::{Arc, RwLock};

use super::language_fallback_handler::LanguageFallbackHandler;
use super::translate_from_dict;
use crate::constants::core;
use crate::minecraft::rtext::text::PostProcess;
use crate::minecraft::rtext::{FmtArg, MessageText, RTextBase};

/// `(translation_key, args, kwargs, language) -> translated text`
pub type TranslateFunc = Arc<dyn Fn(&str, &[FmtArg], &[(String, FmtArg)], &str) -> MessageText + Send + Sync>;

/// What a running MCDR provides for the translation texts: its translating method and its language
#[derive(Clone)]
pub struct GlobalTranslation {
    pub translate: TranslateFunc,
    pub language: Arc<dyn Fn() -> String + Send + Sync>,
}

static GLOBAL_TRANSLATION: RwLock<Option<GlobalTranslation>> = RwLock::new(None);

thread_local! {
    static LANGUAGE_CONTEXT: RefCell<Vec<String>> = const { RefCell::new(Vec::new()) };
}

/// Called by MCDR on startup, so translation texts can be translated. Pass `None` to unset it
pub fn set_global_translation(global: Option<GlobalTranslation>) {
    *GLOBAL_TRANSLATION.write().unwrap() = global;
}

/// The language MCDR is using, or the default language if MCDR is not running
pub fn get_mcdr_language() -> String {
    let global = GLOBAL_TRANSLATION.read().unwrap().clone();
    match global {
        Some(global) => (global.language)(),
        None => core::DEFAULT_LANGUAGE.to_string(),
    }
}

/// Translate right now with what the running MCDR provides, in the language of MCDR.
/// The result is the translation key itself if MCDR is not running
pub fn translate(translation_key: &str, args: &[FmtArg], kwargs: &[(String, FmtArg)]) -> MessageText {
    let global = GLOBAL_TRANSLATION.read().unwrap().clone();
    match global {
        Some(global) => (global.translate)(translation_key, args, kwargs, &(global.language)()),
        None => MessageText::Str(translation_key.to_string()),
    }
}

/// Start a language context on the current thread without a guard: it lasts until [`pop_language_context`]
pub(crate) fn push_language_context(language: String) {
    LANGUAGE_CONTEXT.with_borrow_mut(|stack| stack.push(language));
}

/// End the language context that [`push_language_context`] started
pub(crate) fn pop_language_context() {
    LANGUAGE_CONTEXT.with_borrow_mut(|stack| stack.pop());
}

/// See [`RTextMCDRTranslation::language_context`]
pub struct LanguageContext(());

impl Drop for LanguageContext {
    fn drop(&mut self) {
        LANGUAGE_CONTEXT.with_borrow_mut(|stack| stack.pop());
    }
}

/// The translation text component used in MCDR, which is translated at the moment it gets displayed.
///
/// When MCDR is running, it uses the translating method of MCDR, and the language of MCDR as the default language
#[derive(Clone)]
pub struct RTextMCDRTranslation {
    pub translation_key: String,
    pub args: Vec<FmtArg>,
    pub kwargs: Vec<(String, FmtArg)>,
    tr_func: TranslateFunc,
    post_process: Vec<PostProcess>,
}

impl RTextMCDRTranslation {
    pub fn new(translation_key: impl Into<String>, args: Vec<FmtArg>, kwargs: Vec<(String, FmtArg)>) -> Self {
        let translation_key = translation_key.into();
        let global = GLOBAL_TRANSLATION.read().unwrap().clone();
        let tr_func: TranslateFunc = match global {
            Some(global) => global.translate,
            None => Arc::new(|key, _, _, _| MessageText::RText(RTextBase::from(key))),
        };
        Self { translation_key, args, kwargs, tr_func, post_process: Vec::new() }
    }

    pub fn set_translator(mut self, translate_function: TranslateFunc) -> Self {
        self.tr_func = translate_function;
        self
    }

    /// Create a translation text from a language -> text mapping
    pub fn from_translation_dict(translation_dict: HashMap<String, MessageText>) -> Self {
        Self::new("", Vec::new(), Vec::new()).set_translator(Arc::new(move |key, _, _, language| {
            translate_from_dict(&translation_dict, language, &LanguageFallbackHandler::auto())
                .cloned()
                .unwrap_or_else(|| MessageText::Str(key.to_string()))
        }))
    }

    /// Create a context where all [`RTextMCDRTranslation`] in the current thread will use the given language to translate within.
    /// The context ends when the returned guard is dropped
    ///
    /// MCDR automatically applies this context with user's preferred language right before sending messages to a player or the console
    #[must_use = "the language context ends as soon as the guard is dropped"]
    pub fn language_context(language: impl Into<String>) -> LanguageContext {
        LANGUAGE_CONTEXT.with_borrow_mut(|stack| stack.push(language.into()));
        LanguageContext(())
    }

    pub(crate) fn push_post_process(&mut self, post_process: PostProcess) {
        self.post_process.push(post_process);
    }

    /// The translation operation happens here
    pub fn get_translated_text(&self) -> RTextBase {
        let language = LANGUAGE_CONTEXT.with_borrow(|stack| stack.last().cloned()).unwrap_or_else(get_mcdr_language);
        let mut text = (self.tr_func)(&self.translation_key, &self.args, &self.kwargs, &language).into_rtext();
        for post_process in &self.post_process {
            post_process.apply(&mut text);
        }
        text
    }
}

impl fmt::Debug for RTextMCDRTranslation {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("RTextMCDRTranslation")
            .field("translation_key", &self.translation_key)
            .field("args", &self.args)
            .field("kwargs", &self.kwargs)
            .finish()
    }
}

impl PartialEq for RTextMCDRTranslation {
    fn eq(&self, other: &Self) -> bool {
        self.get_translated_text() == other.get_translated_text()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::minecraft::rtext::{RColor, RTextBuilder};

    #[test]
    fn translation_dict_and_language_context() {
        let dict = HashMap::from([("en_us".to_string(), "hello".into()), ("zh_cn".to_string(), "你好".into())]);
        let text = RTextMCDRTranslation::from_translation_dict(dict).color(RColor::Red);
        assert_eq!(text.to_plain_text(), "hello");
        {
            let _context = RTextMCDRTranslation::language_context("zh_cn");
            assert_eq!(text.to_plain_text(), "你好");
            assert_eq!(text.to_legacy_text(), "§c你好§r");
            let _inner = RTextMCDRTranslation::language_context("zh_tw"); // falls back to zh_cn
            assert_eq!(text.to_plain_text(), "你好");
        }
        let _context = RTextMCDRTranslation::language_context("fr_fr"); // falls back to en_us
        assert_eq!(text.to_json_str(), r#"{"text":"hello","color":"red"}"#);
    }

    #[test]
    fn untranslated() {
        let text: RTextBase = RTextMCDRTranslation::new("some.key", vec![], vec![]).into();
        assert_eq!(text.to_plain_text(), "some.key");
    }
}
