//! Port of `mcdreforged/translation/translator.py`.

use super::translation_text::{self, RTextMCDRTranslation};
use crate::minecraft::rtext::{FmtArg, MessageText};

/// Build the argument list of a translation: `fmt_args![name, 3]`
#[macro_export]
macro_rules! fmt_args {
    ($($arg:expr),* $(,)?) => {
        ::std::vec::Vec::<$crate::minecraft::rtext::FmtArg>::from([$($crate::minecraft::rtext::FmtArg::from($arg)),*])
    };
}

/// Translates the keys under a key prefix, with what the running MCDR provides
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Translator {
    pub key_prefix: String,
}

impl Translator {
    pub fn new(key_prefix: impl Into<String>) -> Self {
        let key_prefix = key_prefix.into();
        assert!(!key_prefix.starts_with('.') && !key_prefix.ends_with('.'), "bad key prefix {key_prefix:?}");
        Self { key_prefix }
    }

    /// The translator for a part of MCDR itself. Port of `MCDReforgedServer.create_internal_translator`
    pub fn internal(part: &str) -> Self {
        Self::new(format!("mcdreforged.{part}").trim_end_matches('.'))
    }

    pub fn create_child(&self, sub_key: &str) -> Self {
        Self::new(format!("{}.{sub_key}", self.key_prefix))
    }

    fn translation_key(&self, key: &str) -> String {
        format!("{}.{key}", self.key_prefix)
    }

    /// Translate right now, with the language that MCDR is using
    pub fn tr(&self, key: &str, args: Vec<FmtArg>) -> MessageText {
        translation_text::translate(&self.translation_key(key), &args, &[])
    }

    /// Create a translation text, which gets translated at the moment it is displayed
    pub fn rtr(&self, key: &str, args: Vec<FmtArg>) -> RTextMCDRTranslation {
        RTextMCDRTranslation::new(self.translation_key(key), args, Vec::new())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn keys() {
        let translator = Translator::internal("mcdr_server");
        assert_eq!(translator.key_prefix, "mcdreforged.mcdr_server");
        assert_eq!(Translator::internal("").key_prefix, "mcdreforged");
        assert_eq!(
            translator.create_child("start").rtr("done", fmt_args![1, "a"]).translation_key,
            "mcdreforged.mcdr_server.start.done"
        );
    }
}
