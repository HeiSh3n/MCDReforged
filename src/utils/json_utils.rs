//! Json dumping that matches the output of python's `json.dumps`.

use std::io;

use serde::Serialize;
use serde_json::ser::{CompactFormatter, Formatter};
use serde_json::Value;

/// `json.dumps(obj, ensure_ascii=False, separators=(',', ':'))`
pub fn dumps_compact(value: &Value) -> String {
    serde_json::to_string(value).expect("a json value is always serializable")
}

/// `json.dumps(obj, ensure_ascii=ensure_ascii)`, i.e. with the default `", "` and `": "` separators
pub fn dumps_py(value: &Value, ensure_ascii: bool) -> String {
    let mut buf = Vec::new();
    let mut serializer = serde_json::Serializer::with_formatter(&mut buf, PyFormatter { ensure_ascii });
    value.serialize(&mut serializer).expect("a json value is always serializable");
    String::from_utf8(buf).expect("json output is utf8")
}

struct PyFormatter {
    ensure_ascii: bool,
}

impl Formatter for PyFormatter {
    fn begin_array_value<W: ?Sized + io::Write>(&mut self, writer: &mut W, first: bool) -> io::Result<()> {
        if first {
            Ok(())
        } else {
            writer.write_all(b", ")
        }
    }

    fn begin_object_key<W: ?Sized + io::Write>(&mut self, writer: &mut W, first: bool) -> io::Result<()> {
        if first {
            Ok(())
        } else {
            writer.write_all(b", ")
        }
    }

    fn begin_object_value<W: ?Sized + io::Write>(&mut self, writer: &mut W) -> io::Result<()> {
        writer.write_all(b": ")
    }

    fn write_string_fragment<W: ?Sized + io::Write>(&mut self, writer: &mut W, fragment: &str) -> io::Result<()> {
        if !self.ensure_ascii || fragment.is_ascii() {
            return CompactFormatter.write_string_fragment(writer, fragment);
        }
        for ch in fragment.chars() {
            if ch.is_ascii() {
                writer.write_all(&[ch as u8])?;
            } else {
                for unit in ch.encode_utf16(&mut [0; 2]) {
                    write!(writer, "\\u{unit:04x}")?;
                }
            }
        }
        Ok(())
    }
}

/// Python truthiness of a json value
pub fn is_truthy(value: &Value) -> bool {
    match value {
        Value::Null => false,
        Value::Bool(b) => *b,
        Value::Number(n) => n.as_f64() != Some(0.0),
        Value::String(s) => !s.is_empty(),
        Value::Array(a) => !a.is_empty(),
        Value::Object(o) => !o.is_empty(),
    }
}

/// If the two json values are equal in the way python compares them, where `1 == 1.0`
pub fn py_eq(a: &Value, b: &Value) -> bool {
    match (a, b) {
        (Value::Number(a), Value::Number(b)) => a == b || a.as_f64() == b.as_f64(),
        (Value::Array(a), Value::Array(b)) => a.len() == b.len() && a.iter().zip(b).all(|(a, b)| py_eq(a, b)),
        (Value::Object(a), Value::Object(b)) => {
            a.len() == b.len() && a.iter().all(|(key, a)| b.get(key).is_some_and(|b| py_eq(a, b)))
        }
        _ => a == b,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn dumps() {
        let value = json!({"a": [1, "二", true], "b": {"c": null}});
        assert_eq!(dumps_compact(&value), r#"{"a":[1,"二",true],"b":{"c":null}}"#);
        assert_eq!(dumps_py(&value, false), r#"{"a": [1, "二", true], "b": {"c": null}}"#);
        assert_eq!(dumps_py(&value, true), r#"{"a": [1, "\u4e8c", true], "b": {"c": null}}"#);
        assert_eq!(dumps_py(&json!("😀\n"), true), r#""\ud83d\ude00\n""#);
    }
}
