//! Port of `mcdreforged/utils/string_utils.py`.

use std::sync::LazyLock;

use regex::Regex;

use super::json_utils;

static MINECRAFT_COLOR_CODE: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"§[a-z0-9]").unwrap());
static CONSOLE_COLOR_CODE: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"\x1b\[(\d+(;\d+)*)?m").unwrap());
static HUMP_NAME: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"([a-z]|\d)([A-Z])").unwrap());

/// Notes: like upstream, it cuts the text at the last occurrence of the suffix, wherever it is
pub fn remove_suffix<'a>(text: &'a str, suffix: &str) -> &'a str {
    match text.rfind(suffix) {
        Some(pos) => &text[..pos],
        None => text,
    }
}

pub fn remove_prefix<'a>(text: &'a str, prefix: &str) -> &'a str {
    text.strip_prefix(prefix).unwrap_or(text)
}

pub fn clean_minecraft_color_code(text: &str) -> String {
    MINECRAFT_COLOR_CODE.replace_all(text, "").into_owned()
}

pub fn clean_console_color_code(text: &str) -> String {
    CONSOLE_COLOR_CODE.replace_all(text, "").into_owned()
}

/// ThisIsAnHumpName -> this_is_an_hump_name
pub fn hump_to_underline(name: &str) -> String {
    HUMP_NAME.replace_all(name, "${1}_${2}").to_lowercase()
}

/// If all the characters of the text are printable, like python's `str.isprintable`
pub fn is_printable(text: &str) -> bool {
    // ponytail: approximates python's str.isprintable(), which also rejects the invisible format characters (category Cf).
    // Use the unicode general category if that ever matters
    text.chars().all(|c| c == ' ' || !(c.is_control() || c.is_whitespace()))
}

pub fn auto_quotes(text: &str) -> String {
    if text.contains(' ') {
        json_utils::dumps_py(&serde_json::Value::String(text.to_string()), true)
    } else {
        text.to_string()
    }
}
/// Port of `tests/test_string_utils.py`
#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn clean_console() {
        for (expected, text) in [
            ("fooo bar", "fooo bar"),
            ("\x1bm bar", "\x1bm bar"),
            ("\x1b[xm bar", "\x1b[xm bar"),
            ("\x1b[1;;m bar", "\x1b[1;;m bar"),
            (" bar", "\x1b[m bar"),
            ("aa", "aa\x1b[7m"),
            ("bb", "bb\x1b[22m"),
            ("cc", "cc\x1b[23123;222m"),
            ("dd", "dd\x1b[1;23123;222m"),
            ("ee", "ee\x1b[38;2;255;255;85m"),
        ] {
            assert_eq!(expected, clean_console_color_code(text));
        }
    }

    #[test]
    fn clean_minecraft() {
        assert_eq!("fooo bar", clean_minecraft_color_code("fooo bar"));
        assert_eq!("bc", clean_minecraft_color_code("§abc"));
        assert_eq!("§§zzzz7", clean_minecraft_color_code("§§§azz§bzz§77"));
    }

    #[test]
    fn hump() {
        assert_eq!("the_other_class", hump_to_underline("TheOtherClass"));
        assert_eq!("my_class", hump_to_underline("MyClass"));
        assert_eq!("my_c1ass", hump_to_underline("MyC1ass"));
        assert_eq!("abcd", hump_to_underline("ABCD"));
        assert_eq!("abcd", hump_to_underline("abcd"));
    }

    #[test]
    fn misc() {
        assert_eq!("a.b", remove_suffix("a.b.py", ".py"));
        assert_eq!("b", remove_prefix("#b", "#"));
        assert_eq!("abc", auto_quotes("abc"));
        assert_eq!("\"a b\"", auto_quotes("a b"));
    }
}
