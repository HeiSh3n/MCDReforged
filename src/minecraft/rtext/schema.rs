//! Port of `mcdreforged/minecraft/rtext/schema.py`, plus the error type shared by the json (de)serializers.

use std::fmt;

use serde_json::Value;

/// Define the serialization format of RText components for different Minecraft versions
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Default)]
pub enum RTextJsonFormat {
    /// For Minecraft `[1.7, 1.21.5)`
    #[default]
    V1_7,
    /// For Minecraft `[1.21.5, ~)`
    V1_21_5,
}

impl RTextJsonFormat {
    pub fn click_event_key(self) -> &'static str {
        match self {
            Self::V1_7 => "clickEvent",
            Self::V1_21_5 => "click_event",
        }
    }

    pub fn hover_event_key(self) -> &'static str {
        match self {
            Self::V1_7 => "hoverEvent",
            Self::V1_21_5 => "hover_event",
        }
    }

    pub fn guess(text_obj: &serde_json::Map<String, Value>) -> Self {
        let new = Self::V1_21_5;
        if text_obj.contains_key(new.click_event_key()) || text_obj.contains_key(new.hover_event_key()) {
            new
        } else {
            Self::default()
        }
    }
}

/// What went wrong when building a text component from json.
/// The variants mirror the Python exception types upstream raises, since some callers only tolerate missing keys
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum RTextError {
    /// A required key is missing (`KeyError`)
    Key(String),
    /// A value is malformed (`ValueError`)
    Value(String),
    /// A value has the wrong type (`TypeError`)
    Type(String),
}

impl fmt::Display for RTextError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Key(key) => write!(f, "missing key {key:?}"),
            Self::Value(msg) | Self::Type(msg) => f.write_str(msg),
        }
    }
}

impl std::error::Error for RTextError {}

pub(crate) type JsonMap = serde_json::Map<String, Value>;

pub(crate) fn as_object<'a>(value: &'a Value, what: &str) -> Result<&'a JsonMap, RTextError> {
    value.as_object().ok_or_else(|| RTextError::Type(format!("{what} should be a json object, got {value}")))
}

pub(crate) fn get_key<'a>(obj: &'a JsonMap, key: &str) -> Result<&'a Value, RTextError> {
    obj.get(key).ok_or_else(|| RTextError::Key(key.to_string()))
}

pub(crate) fn get_str<'a>(obj: &'a JsonMap, key: &str) -> Result<&'a str, RTextError> {
    let value = get_key(obj, key)?;
    value.as_str().ok_or_else(|| RTextError::Type(format!("{key:?} should be a string, got {value}")))
}
