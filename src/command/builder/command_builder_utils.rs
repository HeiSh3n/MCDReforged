//! Port of `mcdreforged/command/builder/command_builder_utils.py`.

/// The char to divide elements in a command string —— space
pub const DIVIDER: char = ' ';

/// Remove the element divider prefix of the given text. It's usually used before taking the next element in the command str
///
/// ```
/// use mcdreforged::command::builder::command_builder_utils::remove_divider_prefix;
/// assert_eq!(remove_divider_prefix("foo bar"), "foo bar");
/// assert_eq!(remove_divider_prefix("  foo bar"), "foo bar");
/// ```
pub fn remove_divider_prefix(text: &str) -> &str {
    text.trim_start_matches(DIVIDER)
}

/// Get an element from the remaining input, which should not start with [`DIVIDER`]
///
/// ```
/// use mcdreforged::command::builder::command_builder_utils::get_element;
/// assert_eq!(get_element("foo bar"), "foo");
/// assert_eq!(get_element("foo   bar"), "foo");
/// assert_eq!(get_element("fooooo"), "fooooo");
/// assert_eq!(get_element(" foo"), "");
/// ```
pub fn get_element(text: &str) -> &str {
    text.split(DIVIDER).next().unwrap_or("")
}

/// Python allows a single underscore between two digits of a number
fn strip_underscores(text: &str) -> Option<String> {
    let bytes = text.as_bytes();
    let is_digit = |index: usize| bytes.get(index).is_some_and(u8::is_ascii_digit);
    let misplaced = |index: usize| index == 0 || !is_digit(index - 1) || !is_digit(index + 1);
    if (0..bytes.len()).any(|index| bytes[index] == b'_' && misplaced(index)) {
        return None;
    }
    Some(text.replace('_', ""))
}

/// Python's `int(text)`, for the values that fit in 64 bits
pub fn py_int(text: &str) -> Option<i64> {
    let text = strip_underscores(text.trim())?;
    let digits = text.strip_prefix(['+', '-']).unwrap_or(&text);
    if digits.is_empty() || !digits.bytes().all(|c| c.is_ascii_digit()) {
        return None;
    }
    text.parse().ok()
}

/// Python's `float(text)`
pub fn py_float(text: &str) -> Option<f64> {
    // other than the underscores, rust reads the same forms: "1e5", ".8", "5.", "inf", "nan" and so on
    strip_underscores(text.trim())?.parse().ok()
}

/// Get an int from the remaining input, which should not start with [`DIVIDER`].
/// Returns the pair of (value, bytes read). The value is `None` if parsing failed
///
/// ```
/// use mcdreforged::command::builder::command_builder_utils::get_int;
/// assert_eq!(get_int("1234 abc"), (Some(1234), 4));
/// assert_eq!(get_int("foo bar"), (None, 3));
/// assert_eq!(get_int(" 1234 abc"), (None, 0));
/// ```
pub fn get_int(text: &str) -> (Option<i64>, usize) {
    let arg = get_element(text);
    (py_int(arg), arg.len())
}

/// Get a float from the remaining input, which should not start with [`DIVIDER`].
/// Returns the pair of (value, bytes read). The value is `None` if parsing failed
///
/// ```
/// use mcdreforged::command::builder::command_builder_utils::get_float;
/// assert_eq!(get_float("123.4 abc"), (Some(123.4), 5));
/// assert_eq!(get_float("foo bar"), (None, 3));
/// assert_eq!(get_float(" 123.4 abc"), (None, 0));
/// ```
pub fn get_float(text: &str) -> (Option<f64>, usize) {
    let arg = get_element(text);
    (py_float(arg), arg.len())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn python_numbers() {
        assert_eq!(py_int("+12"), Some(12));
        assert_eq!(py_int("-0012"), Some(-12));
        assert_eq!(py_int("1_000"), Some(1000));
        for bad in ["", "-", "1__0", "_1", "1_", "0x10", "1.0", "1e3", "١"] {
            assert_eq!(py_int(bad), None, "{bad}");
        }
        assert_eq!(py_float("1_0.5"), Some(10.5));
        assert_eq!(py_float("-.5e1"), Some(-5.0));
        assert_eq!(py_float("5."), Some(5.0));
        assert_eq!(py_float("INF"), Some(f64::INFINITY));
        assert!(py_float("nan").unwrap().is_nan());
        for bad in ["", ".", "e5", "1e", "1.2.3", "--1", "0x1p3", "1_.5"] {
            assert_eq!(py_float(bad), None, "{bad}");
        }
    }
}
