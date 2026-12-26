//! Minecraft text click events. Port of `mcdreforged/minecraft/rtext/click_event.py`.

use serde_json::{json, Value};

use super::schema::{as_object, get_key, get_str, JsonMap, RTextError, RTextJsonFormat};
use crate::utils::json_utils;

/// Minecraft text click event actions
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum RClickAction {
    /// Fill the chat bar with given text
    SuggestCommand,
    /// Run the given text as command
    RunCommand,
    /// Open given url
    OpenUrl,
    /// Open file from given path
    OpenFile,
    /// Copy given text to clipboard (Minecraft 1.15+)
    CopyToClipboard,
    /// Change to the specified page of the current book
    ChangePage,
    /// Open specified dialog (Minecraft 1.21.6+)
    ShowDialog,
    /// Send a custom event to the server (Minecraft 1.21.6+)
    Custom,
}

/// The historical alias
pub type RAction = RClickAction;

impl RClickAction {
    pub const ALL: [RClickAction; 8] = [
        Self::SuggestCommand,
        Self::RunCommand,
        Self::OpenUrl,
        Self::OpenFile,
        Self::CopyToClipboard,
        Self::ChangePage,
        Self::ShowDialog,
        Self::Custom,
    ];

    pub fn name(self) -> &'static str {
        match self {
            Self::SuggestCommand => "suggest_command",
            Self::RunCommand => "run_command",
            Self::OpenUrl => "open_url",
            Self::OpenFile => "open_file",
            Self::CopyToClipboard => "copy_to_clipboard",
            Self::ChangePage => "change_page",
            Self::ShowDialog => "show_dialog",
            Self::Custom => "custom",
        }
    }

    pub fn from_name(name: &str) -> Option<Self> {
        Self::ALL.into_iter().find(|a| a.name() == name)
    }

    /// The json key of the value, for those actions whose click event contains only 1 value
    fn single_value_key(self, json_format: RTextJsonFormat) -> Option<&'static str> {
        let new = json_format == RTextJsonFormat::V1_21_5;
        Some(match self {
            Self::SuggestCommand | Self::RunCommand if new => "command",
            Self::OpenUrl if new => "url",
            Self::OpenFile if new => "path",
            Self::ChangePage if new => "page",
            Self::ShowDialog if new => "dialog",
            Self::Custom => return None,
            _ => "value",
        })
    }
}

/// Minecraft click event component
#[derive(Debug, Clone, PartialEq)]
pub enum RClickEvent {
    SuggestCommand {
        command: String,
    },
    RunCommand {
        command: String,
    },
    OpenUrl {
        url: String,
    },
    OpenFile {
        path: String,
    },
    CopyToClipboard {
        value: String,
    },
    ChangePage {
        page: i64,
    },
    /// `dialog` is either a dialog identifier string, e.g. `minecraft:server_links`, or a full dialog description object
    ShowDialog {
        dialog: Value,
    },
    Custom {
        id: String,
        payload: Option<Value>,
    },
}

fn check_str_or_object(value: &Value, what: &str) -> Result<Value, RTextError> {
    if value.is_string() || value.is_object() {
        Ok(value.clone())
    } else {
        Err(RTextError::Type(format!("{what} should be a string or an object, got {value}")))
    }
}

impl RClickEvent {
    pub fn suggest_command(command: impl Into<String>) -> Self {
        Self::SuggestCommand { command: command.into() }
    }

    pub fn run_command(command: impl Into<String>) -> Self {
        Self::RunCommand { command: command.into() }
    }

    pub fn open_url(url: impl Into<String>) -> Self {
        Self::OpenUrl { url: url.into() }
    }

    pub fn open_file(path: impl Into<String>) -> Self {
        Self::OpenFile { path: path.into() }
    }

    pub fn copy_to_clipboard(value: impl Into<String>) -> Self {
        Self::CopyToClipboard { value: value.into() }
    }

    pub fn action(&self) -> RClickAction {
        match self {
            Self::SuggestCommand { .. } => RClickAction::SuggestCommand,
            Self::RunCommand { .. } => RClickAction::RunCommand,
            Self::OpenUrl { .. } => RClickAction::OpenUrl,
            Self::OpenFile { .. } => RClickAction::OpenFile,
            Self::CopyToClipboard { .. } => RClickAction::CopyToClipboard,
            Self::ChangePage { .. } => RClickAction::ChangePage,
            Self::ShowDialog { .. } => RClickAction::ShowDialog,
            Self::Custom { .. } => RClickAction::Custom,
        }
    }

    /// Create the click event of a single-value action from its value.
    /// Port of `RClickEventSingleValue.from_json_value`, used by `set_click_event(action, value)`
    pub fn from_action_value(action: RClickAction, value: &Value) -> Result<Self, RTextError> {
        let string =
            || value.as_str().map(str::to_string).ok_or_else(|| RTextError::Type(format!("Except a string, but found {value}")));
        Ok(match action {
            RClickAction::SuggestCommand => Self::SuggestCommand { command: string()? },
            RClickAction::RunCommand => Self::RunCommand { command: string()? },
            RClickAction::OpenUrl => Self::OpenUrl { url: string()? },
            RClickAction::OpenFile => Self::OpenFile { path: string()? },
            RClickAction::CopyToClipboard => Self::CopyToClipboard { value: string()? },
            RClickAction::ChangePage => {
                // like python `int(v)`, for int / float / str
                let page = match value {
                    Value::Number(n) => n.as_i64().or_else(|| n.as_f64().map(|f| f as i64)),
                    Value::String(s) => s.trim().parse().ok(),
                    Value::Bool(b) => Some(*b as i64),
                    _ => return Err(RTextError::Type(format!("Cannot convert {value} to a page number"))),
                };
                Self::ChangePage { page: page.ok_or_else(|| RTextError::Value(format!("Invalid page number {value}")))? }
            }
            RClickAction::ShowDialog => Self::ShowDialog { dialog: check_str_or_object(value, "dialog")? },
            RClickAction::Custom => {
                return Err(RTextError::Type(format!("Unsupported action type {} for a single value", action.name())))
            }
        })
    }

    /// Serialize itself into a json object
    pub fn to_json_object(&self, json_format: RTextJsonFormat) -> Value {
        let new = json_format == RTextJsonFormat::V1_21_5;
        let mut obj = JsonMap::new();
        obj.insert("action".into(), self.action().name().into());
        let value = match self {
            Self::SuggestCommand { command } | Self::RunCommand { command } => json!(command),
            Self::OpenUrl { url } => json!(url),
            Self::OpenFile { path } => json!(path),
            Self::CopyToClipboard { value } => json!(value),
            Self::ChangePage { page } => {
                if new {
                    json!(page)
                } else {
                    json!(page.to_string())
                }
            }
            // The V1_7 format does not support dialogs, so give the server something safe: a str
            Self::ShowDialog { dialog } if !new && !dialog.is_string() => json!(json_utils::dumps_py(dialog, false)),
            Self::ShowDialog { dialog } => dialog.clone(),
            Self::Custom { id, payload } => {
                // introduced in mc1.21.6, so the format does not matter
                obj.insert("id".into(), json!(id));
                if let Some(payload) = payload {
                    obj.insert("payload".into(), payload.clone());
                }
                return Value::Object(obj);
            }
        };
        obj.insert(self.action().single_value_key(json_format).unwrap().into(), value);
        Value::Object(obj)
    }

    /// Deserialize a json object to a click event component
    pub fn from_json_object(click_event: &Value, json_format: RTextJsonFormat) -> Result<Self, RTextError> {
        let obj = as_object(click_event, "click event")?;
        let action = get_str(obj, "action")?;
        let action =
            RClickAction::from_name(action).ok_or_else(|| RTextError::Value(format!("Unknown click event action {action:?}")))?;
        match action.single_value_key(json_format) {
            Some(key) => Self::from_action_value(action, get_key(obj, key)?),
            None => Ok(Self::Custom {
                id: get_str(obj, "id")?.to_string(),
                payload: match obj.get("payload") {
                    None | Some(Value::Null) => None,
                    Some(payload) => Some(check_str_or_object(payload, "payload")?),
                },
            }),
        }
    }
}

/// Port of `tests/rtext/test_click_event.py`
#[cfg(test)]
mod tests {
    use super::*;
    use RTextJsonFormat::{V1_21_5, V1_7};

    fn test_one(click_event: RClickEvent, json_1_7: Option<Value>, json_1_21_5: Value) {
        match &json_1_7 {
            Some(js) => assert_eq!(&click_event.to_json_object(V1_7), js),
            None => drop(click_event.to_json_object(V1_7)), // just don't crash
        }
        assert_eq!(click_event.to_json_object(V1_21_5), json_1_21_5);

        if let Some(js) = &json_1_7 {
            assert_eq!(RClickEvent::from_json_object(js, V1_7).unwrap(), click_event);
        }
        assert_eq!(RClickEvent::from_json_object(&json_1_21_5, V1_21_5).unwrap(), click_event);
    }

    #[test]
    fn single_value_events() {
        let event = RClickEvent::suggest_command("/say foo");
        assert_eq!(event.action(), RClickAction::SuggestCommand);
        test_one(
            event,
            Some(json!({"action": "suggest_command", "value": "/say foo"})),
            json!({"action": "suggest_command", "command": "/say foo"}),
        );
        test_one(
            RClickEvent::run_command("/say bar"),
            Some(json!({"action": "run_command", "value": "/say bar"})),
            json!({"action": "run_command", "command": "/say bar"}),
        );
        test_one(
            RClickEvent::open_url("https://github.com"),
            Some(json!({"action": "open_url", "value": "https://github.com"})),
            json!({"action": "open_url", "url": "https://github.com"}),
        );
        test_one(
            RClickEvent::open_file("/foo/bar"),
            Some(json!({"action": "open_file", "value": "/foo/bar"})),
            json!({"action": "open_file", "path": "/foo/bar"}),
        );
        test_one(
            RClickEvent::copy_to_clipboard("foo bar"),
            Some(json!({"action": "copy_to_clipboard", "value": "foo bar"})),
            json!({"action": "copy_to_clipboard", "value": "foo bar"}),
        );
        test_one(
            RClickEvent::ChangePage { page: 123 },
            Some(json!({"action": "change_page", "value": "123"})),
            json!({"action": "change_page", "page": 123}),
        );
    }

    #[test]
    fn show_dialog() {
        let event = RClickEvent::ShowDialog { dialog: json!({"foo": "bar"}) };
        assert_eq!(event.to_json_object(V1_7), json!({"action": "show_dialog", "value": "{\"foo\": \"bar\"}"}));
        test_one(event, None, json!({"action": "show_dialog", "dialog": {"foo": "bar"}}));
    }

    #[test]
    fn custom() {
        test_one(
            RClickEvent::Custom { id: "foo:bar".into(), payload: Some(json!({"abc": "123"})) },
            None,
            json!({"action": "custom", "id": "foo:bar", "payload": {"abc": "123"}}),
        );
        assert!(RClickEvent::from_action_value(RClickAction::Custom, &json!("x")).is_err());
    }

    #[test]
    fn errors() {
        assert!(matches!(RClickEvent::from_json_object(&json!({}), V1_7), Err(RTextError::Key(_))));
        assert!(matches!(RClickEvent::from_json_object(&json!({"action": "nope"}), V1_7), Err(RTextError::Value(_))));
        assert!(matches!(
            RClickEvent::from_json_object(&json!({"action": "open_url", "value": 1}), V1_7),
            Err(RTextError::Type(_))
        ));
    }
}
