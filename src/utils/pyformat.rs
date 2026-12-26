//! A small subset of python's `str.format`, enough for the translation formatter strings:
//! `{}`, `{0}`, `{name}`, `{!r}` / `{!s}` conversions and the `{{` / `}}` escapes.

/// How a value shows up under python's `str()` and `repr()`
pub trait PyDisplay {
    fn py_str(&self) -> String;
    fn py_repr(&self) -> String {
        self.py_str()
    }
}

impl PyDisplay for String {
    fn py_str(&self) -> String {
        self.clone()
    }
    fn py_repr(&self) -> String {
        repr_str(self)
    }
}

impl PyDisplay for &str {
    fn py_str(&self) -> String {
        self.to_string()
    }
    fn py_repr(&self) -> String {
        repr_str(self)
    }
}

/// `repr()` of a python str
pub fn repr_str(text: &str) -> String {
    let quote = if text.contains('\'') && !text.contains('"') { '"' } else { '\'' };
    let mut result = String::with_capacity(text.len() + 2);
    result.push(quote);
    for ch in text.chars() {
        match ch {
            '\\' => result.push_str("\\\\"),
            '\n' => result.push_str("\\n"),
            '\r' => result.push_str("\\r"),
            '\t' => result.push_str("\\t"),
            c if c == quote => {
                result.push('\\');
                result.push(c);
            }
            c if (c as u32) < 0x20 || c as u32 == 0x7f => result.push_str(&format!("\\x{:02x}", c as u32)),
            c => result.push(c),
        }
    }
    result.push(quote);
    result
}

/// `repr()` of a python bytes
pub fn repr_bytes(data: &[u8]) -> String {
    let quote = if data.contains(&b'\'') && !data.contains(&b'"') { '"' } else { '\'' };
    let mut result = format!("b{quote}");
    for &byte in data {
        match byte {
            b'\\' => result.push_str("\\\\"),
            b'\t' => result.push_str("\\t"),
            b'\n' => result.push_str("\\n"),
            b'\r' => result.push_str("\\r"),
            _ if char::from(byte) == quote => {
                result.push('\\');
                result.push(quote);
            }
            0x20..=0x7e => result.push(char::from(byte)),
            _ => result.push_str(&format!("\\x{byte:02x}")),
        }
    }
    result.push(quote);
    result
}

/// `str()` of a python float
pub fn str_float(value: f64) -> String {
    if value.is_finite() && value.fract() == 0.0 && value.abs() < 1e16 {
        format!("{value:.1}")
    } else if value.is_nan() {
        "nan".to_string()
    } else if value.is_infinite() {
        if value > 0.0 { "inf" } else { "-inf" }.to_string()
    } else {
        value.to_string()
    }
}

/// `repr()` of the python object that the json value stands for
pub fn repr_json(value: &serde_json::Value) -> String {
    use serde_json::Value;
    match value {
        Value::Null => "None".to_string(),
        Value::Bool(b) => if *b { "True" } else { "False" }.to_string(),
        Value::Number(n) => match n.as_f64() {
            Some(f) if n.is_f64() => str_float(f),
            _ => n.to_string(),
        },
        Value::String(s) => repr_str(s),
        Value::Array(items) => format!("[{}]", items.iter().map(repr_json).collect::<Vec<_>>().join(", ")),
        Value::Object(map) => {
            let items: Vec<String> = map.iter().map(|(key, value)| format!("{}: {}", repr_str(key), repr_json(value))).collect();
            format!("{{{}}}", items.join(", "))
        }
    }
}

/// `fmt.format(*args, **kwargs)`
pub fn format<A: PyDisplay>(fmt: &str, args: &[A], kwargs: &[(String, A)]) -> Result<String, String> {
    let mut result = String::with_capacity(fmt.len());
    let mut chars = fmt.chars().peekable();
    let mut auto_index = 0usize;
    let mut numbering: Option<bool> = None; // Some(true) for automatic field numbering, Some(false) for manual
    while let Some(ch) = chars.next() {
        match ch {
            '{' if chars.peek() == Some(&'{') => {
                chars.next();
                result.push('{');
            }
            '}' if chars.peek() == Some(&'}') => {
                chars.next();
                result.push('}');
            }
            '}' => return Err("Single '}' encountered in format string".into()),
            '{' => {
                let mut field = String::new();
                loop {
                    match chars.next() {
                        Some('}') => break,
                        Some('{') => return Err("unexpected '{' in field name".into()),
                        Some(c) => field.push(c),
                        None => return Err("Single '{' encountered in format string".into()),
                    }
                }
                // ponytail: no format spec ("{:>5}") or attribute / index access ("{0.name}"), no built-in translation uses them.
                // Add a spec parser here if a rust-side caller ever needs one
                let (field, spec) = field.split_once(':').unwrap_or((&field, ""));
                if !spec.is_empty() {
                    return Err(format!("format spec {spec:?} is not supported"));
                }
                let (name, conversion) = field.split_once('!').unwrap_or((field, "s"));
                let value = if name.is_empty() || name.bytes().all(|c| c.is_ascii_digit()) {
                    let index = if name.is_empty() {
                        if numbering == Some(false) {
                            return Err("cannot switch from manual field specification to automatic field numbering".into());
                        }
                        numbering = Some(true);
                        auto_index += 1;
                        auto_index - 1
                    } else {
                        if numbering == Some(true) {
                            return Err("cannot switch from automatic field numbering to manual field specification".into());
                        }
                        numbering = Some(false);
                        name.parse::<usize>().map_err(|e| e.to_string())?
                    };
                    args.get(index).ok_or_else(|| format!("Replacement index {index} out of range for positional args tuple"))?
                } else {
                    if name.contains('.') || name.contains('[') {
                        return Err(format!("field name {name:?} is not supported"));
                    }
                    &kwargs.iter().find(|(k, _)| k == name).ok_or_else(|| format!("KeyError: {}", repr_str(name)))?.1
                };
                match conversion {
                    "s" => result.push_str(&value.py_str()),
                    "r" | "a" => result.push_str(&value.py_repr()),
                    other => return Err(format!("Unknown conversion specifier {other}")),
                }
            }
            c => result.push(c),
        }
    }
    Ok(result)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn fmt(f: &str, args: &[&str], kwargs: &[(&str, &str)]) -> Result<String, String> {
        let kwargs: Vec<(String, &str)> = kwargs.iter().map(|(k, v)| (k.to_string(), *v)).collect();
        format(f, args, &kwargs)
    }

    #[test]
    fn formatting() {
        assert_eq!(fmt("a={},b={},c={c}", &["1", "2"], &[("c", "3")]).unwrap(), "a=1,b=2,c=3");
        assert_eq!(fmt("{1}{0}{1}", &["a", "b"], &[]).unwrap(), "bab");
        assert_eq!(fmt("{{}} {!r}", &["it's"], &[]).unwrap(), "{} \"it's\"");
        assert_eq!(fmt("{!r}", &["a\nb"], &[]).unwrap(), "'a\\nb'");
        assert!(fmt("{}", &[], &[]).is_err());
        assert!(fmt("{x}", &[], &[]).is_err());
        assert!(fmt("{} {0}", &["a"], &[]).is_err());
        assert!(fmt("}", &[], &[]).is_err());
        assert!(fmt("{", &[], &[]).is_err());
    }

    #[test]
    fn bytes() {
        assert_eq!(repr_bytes(b"abc\r\n"), r"b'abc\r\n'");
        assert_eq!(repr_bytes(&[0xc4, 0xe3, b'\\', b'\'']), r#"b"\xc4\xe3\\'""#);
        assert_eq!(repr_bytes(b"'\""), r#"b'\'"'"#);
    }

    #[test]
    fn floats() {
        assert_eq!(str_float(1.0), "1.0");
        assert_eq!(str_float(1.5), "1.5");
        assert_eq!(str_float(-0.25), "-0.25");
        let value = serde_json::json!({"a": [1, 1.0, true, null, "it's"]});
        assert_eq!(repr_json(&value), "{'a': [1, 1.0, True, None, \"it's\"]}");
    }
}
