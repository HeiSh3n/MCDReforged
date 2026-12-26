//! Minecraft text hover events. Port of `mcdreforged/minecraft/rtext/hover_event.py`.

use std::fmt;

use serde_json::{json, Value};

use super::schema::{as_object, get_key, get_str, JsonMap, RTextError, RTextJsonFormat};
use super::text::RTextBase;
use crate::utils::json_utils;

/// Minecraft text hover event actions
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum RHoverAction {
    /// Show hover text
    ShowText,
    /// Show entity information
    ShowEntity,
    /// Show item information
    ShowItem,
}

impl RHoverAction {
    pub const ALL: [RHoverAction; 3] = [Self::ShowText, Self::ShowEntity, Self::ShowItem];

    pub fn name(self) -> &'static str {
        match self {
            Self::ShowText => "show_text",
            Self::ShowEntity => "show_entity",
            Self::ShowItem => "show_item",
        }
    }

    pub fn from_name(name: &str) -> Option<Self> {
        Self::ALL.into_iter().find(|a| a.name() == name)
    }
}

/// A 128-bit UUID, displayed in the canonical `8-4-4-4-12` hex form
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub struct Uuid(pub u128);

impl Uuid {
    /// Accepts what python's `uuid.UUID(str)` accepts: hex digits with optional hyphens, braces and `urn:uuid:` prefix
    pub fn parse(text: &str) -> Result<Self, RTextError> {
        let hex = text.replace("urn:", "").replace("uuid:", "");
        let hex = hex.trim_matches(|c| c == '{' || c == '}').replace('-', "");
        if hex.len() != 32 || !hex.bytes().all(|c| c.is_ascii_hexdigit()) {
            return Err(RTextError::Value(format!("badly formed hexadecimal UUID string {text:?}")));
        }
        Ok(Self(u128::from_str_radix(&hex, 16).unwrap()))
    }
}

impl fmt::Display for Uuid {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        let hex = format!("{:032x}", self.0);
        write!(f, "{}-{}-{}-{}-{}", &hex[..8], &hex[8..12], &hex[12..16], &hex[16..20], &hex[20..])
    }
}

/// The custom name of the entity in a [`RHoverEvent::Entity`]
#[derive(Debug, Clone, PartialEq)]
pub enum RHoverEntityName {
    Str(String),
    Text(Box<RTextBase>),
}

/// Minecraft hover event component
#[derive(Debug, Clone, PartialEq)]
pub enum RHoverEvent {
    /// For [`RHoverAction::ShowText`]
    Text { text: Box<RTextBase> },
    /// For [`RHoverAction::ShowEntity`]. `id` is the entity type identifier, e.g. `minecraft:creeper`
    Entity { id: String, uuid: Uuid, name: Option<RHoverEntityName> },
    /// For [`RHoverAction::ShowItem`]. `id` is the item type identifier, e.g. `minecraft:stone`.
    /// `components` is the extra NBT tag / item components information of the item stack
    Item { id: String, count: Option<i64>, components: Option<JsonMap> },
}

fn deserialize_uuid(value: &Value) -> Result<Uuid, RTextError> {
    match value {
        Value::String(s) => Uuid::parse(s),
        Value::Array(parts) => {
            if parts.len() != 4 {
                return Err(RTextError::Value(format!("list-like UUID should have exactly 4 elements, got {}", parts.len())));
            }
            let mut result = 0u128;
            for part in parts {
                let int = part
                    .as_i64()
                    .or_else(|| part.as_str().and_then(|s| s.trim().parse().ok()))
                    .ok_or_else(|| RTextError::Value(format!("Invalid UUID element {part}")))?;
                // Minecraft stores the 4 parts as signed 32-bit ints, so keep the low 32 bits only
                result = (result << 32) | (int as u32) as u128;
            }
            Ok(Uuid(result))
        }
        _ => Err(RTextError::Type(format!("Unsupported UUID value {value}"))),
    }
}

fn deserialize_name(value: Option<&Value>) -> Result<Option<RHoverEntityName>, RTextError> {
    Ok(match value {
        None | Some(Value::Null) => None,
        Some(Value::String(s)) => Some(RHoverEntityName::Str(s.clone())),
        Some(value) => Some(RHoverEntityName::Text(Box::new(RTextBase::from_json_object(value, None)?))),
    })
}

fn loads(obj: &JsonMap, key: &str) -> Result<Value, RTextError> {
    serde_json::from_str(get_str(obj, key)?).map_err(|e| RTextError::Value(format!("Invalid json in {key:?}: {e}")))
}

fn optional<T>(obj: &JsonMap, key: &str, what: &str, getter: impl Fn(&Value) -> Option<T>) -> Result<Option<T>, RTextError> {
    match obj.get(key) {
        None | Some(Value::Null) => Ok(None),
        Some(value) => getter(value).map(Some).ok_or_else(|| RTextError::Type(format!("{key:?} should be {what}, got {value}"))),
    }
}

impl RHoverEvent {
    pub fn text(text: impl Into<RTextBase>) -> Self {
        Self::Text { text: Box::new(text.into()) }
    }

    pub fn action(&self) -> RHoverAction {
        match self {
            Self::Text { .. } => RHoverAction::ShowText,
            Self::Entity { .. } => RHoverAction::ShowEntity,
            Self::Item { .. } => RHoverAction::ShowItem,
        }
    }

    /// Serialize itself into a json object
    pub fn to_json_object(&self, json_format: RTextJsonFormat) -> Value {
        let new = json_format == RTextJsonFormat::V1_21_5;
        let mut obj = JsonMap::new();
        obj.insert("action".into(), self.action().name().into());
        match self {
            Self::Text { text } => {
                obj.insert("value".into(), text.to_json_object_with(json_format));
            }
            Self::Entity { id, uuid, name } => {
                let name_value = name.as_ref().map(|name| match name {
                    RHoverEntityName::Str(s) => json!(s),
                    RHoverEntityName::Text(text) => text.to_json_object_with(json_format),
                });
                if new {
                    obj.insert("id".into(), json!(id));
                    obj.insert("uuid".into(), json!(uuid.to_string()));
                    if let Some(name_value) = name_value {
                        obj.insert("name".into(), name_value);
                    }
                } else {
                    let mut data = JsonMap::new();
                    data.insert("type".into(), json!(id));
                    data.insert("id".into(), json!(uuid.to_string()));
                    if let Some(name_value) = name_value {
                        data.insert("name".into(), json!(json_utils::dumps_py(&name_value, false)));
                    }
                    obj.insert("value".into(), json!(json_utils::dumps_py(&Value::Object(data), false)));
                }
            }
            Self::Item { id, count, components } => {
                let (count_key, components_key) = if new { ("count", "components") } else { ("Count", "tag") };
                let mut data = JsonMap::new();
                data.insert("id".into(), json!(id));
                if let Some(count) = count {
                    data.insert(count_key.into(), json!(count));
                }
                if let Some(components) = components {
                    data.insert(components_key.into(), Value::Object(components.clone()));
                }
                if new {
                    obj.extend(data);
                } else {
                    obj.insert("value".into(), json!(json_utils::dumps_py(&Value::Object(data), false)));
                }
            }
        }
        Value::Object(obj)
    }

    /// Deserialize a json object to a hover event component
    pub fn from_json_object(hover_event: &Value, json_format: RTextJsonFormat) -> Result<Self, RTextError> {
        let obj = as_object(hover_event, "hover event")?;
        let action = get_str(obj, "action")?;
        let action =
            RHoverAction::from_name(action).ok_or_else(|| RTextError::Value(format!("Unknown hover event action {action:?}")))?;
        let new = json_format == RTextJsonFormat::V1_21_5;

        // For the V1_7 format: mc1.16+ uses the structured "contents", older versions use a json string in "value"
        let legacy_data = |parse_name: bool| -> Result<JsonMap, RTextError> {
            if let Some(contents) = obj.get("contents") {
                return as_object(contents, "contents").cloned();
            }
            let mut data = as_object(&loads(obj, "value")?, "value")?.clone();
            if parse_name && data.contains_key("name") {
                let name = loads(&data, "name")?;
                data.insert("name".into(), name);
            }
            Ok(data)
        };

        match action {
            RHoverAction::ShowText => {
                let text_obj = match obj.get("value") {
                    Some(value) => value,
                    None if !new => get_key(obj, "contents")?,
                    None => return Err(RTextError::Key("value".into())),
                };
                Ok(Self::Text { text: Box::new(RTextBase::from_json_object(text_obj, None)?) })
            }
            RHoverAction::ShowEntity => {
                let (data, id_key, uuid_key) = if new { (obj.clone(), "id", "uuid") } else { (legacy_data(true)?, "type", "id") };
                Ok(Self::Entity {
                    id: get_str(&data, id_key)?.to_string(),
                    uuid: deserialize_uuid(get_key(&data, uuid_key)?)?,
                    name: deserialize_name(data.get("name"))?,
                })
            }
            RHoverAction::ShowItem => {
                let (data, count_key, components_key) =
                    if new { (obj.clone(), "count", "components") } else { (legacy_data(false)?, "Count", "tag") };
                Ok(Self::Item {
                    id: get_str(&data, "id")?.to_string(),
                    count: optional(&data, count_key, "an integer", Value::as_i64)?,
                    components: optional(&data, components_key, "an object", |v| v.as_object().cloned())?,
                })
            }
        }
    }
}

/// Port of `tests/rtext/test_hover_event.py`
#[cfg(test)]
mod tests {
    use super::*;
    use crate::minecraft::rtext::{RColor, RText, RTextBuilder};
    use RTextJsonFormat::{V1_21_5, V1_7};

    fn test_one(hover_event: RHoverEvent, json_1_7: Value, json_1_16: Value, json_1_21_5: Value) {
        assert_eq!(hover_event.to_json_object(V1_7), json_1_7);
        assert_eq!(hover_event.to_json_object(V1_21_5), json_1_21_5);

        assert_eq!(RHoverEvent::from_json_object(&json_1_7, V1_7).unwrap(), hover_event);
        assert_eq!(RHoverEvent::from_json_object(&json_1_16, V1_7).unwrap(), hover_event);
        assert_eq!(RHoverEvent::from_json_object(&json_1_21_5, V1_21_5).unwrap(), hover_event);
    }

    #[test]
    fn hover_text() {
        let event = RHoverEvent::text(RText::new("foo").color(RColor::Red));
        assert_eq!(event.action(), RHoverAction::ShowText);
        test_one(
            event,
            json!({"action": "show_text", "value": {"text": "foo", "color": "red"}}),
            json!({"action": "show_text", "contents": {"text": "foo", "color": "red"}}),
            json!({"action": "show_text", "value": {"text": "foo", "color": "red"}}),
        );
    }

    #[test]
    fn hover_entity() {
        let uuid = "b3e0f8a7-b92a-4289-90cd-af12256aabfa";
        let event = RHoverEvent::Entity {
            id: "minecraft:creeper".into(),
            uuid: Uuid::parse(uuid).unwrap(),
            name: Some(RHoverEntityName::Text(Box::new(RText::new("custom name").into()))),
        };
        assert_eq!(event.action(), RHoverAction::ShowEntity);
        test_one(
            event,
            json!({
                "action": "show_entity",
                "value": r#"{"type": "minecraft:creeper", "id": "b3e0f8a7-b92a-4289-90cd-af12256aabfa", "name": "{\"text\": \"custom name\"}"}"#,
            }),
            json!({
                "action": "show_entity",
                "contents": {"type": "minecraft:creeper", "id": uuid, "name": {"text": "custom name"}},
            }),
            json!({"action": "show_entity", "id": "minecraft:creeper", "uuid": uuid, "name": {"text": "custom name"}}),
        );

        let u = Uuid::parse("5ab563fa-4b92-406f-b2c4-2910cf6ee403").unwrap();
        let part = |shift: u32| ((u.0 >> shift) & 0xFFFFFFFF) as u64;
        for uuid_value in
            [json!(u.to_string()), json!(u.to_string().replace('-', "")), json!([part(96), part(64), part(32), part(0)])]
        {
            let js = json!({"action": "show_entity", "id": "minecraft:creeper", "uuid": uuid_value});
            match RHoverEvent::from_json_object(&js, V1_21_5).unwrap() {
                RHoverEvent::Entity { uuid, .. } => assert_eq!(uuid, u),
                other => panic!("{other:?}"),
            }
        }
    }

    #[test]
    fn hover_item() {
        let components = json!({"Damage": 3}).as_object().unwrap().clone();
        let event = RHoverEvent::Item { id: "minecraft:trident".into(), count: Some(10), components: Some(components) };
        assert_eq!(event.action(), RHoverAction::ShowItem);
        test_one(
            event,
            json!({"action": "show_item", "value": r#"{"id": "minecraft:trident", "Count": 10, "tag": {"Damage": 3}}"#}),
            json!({"action": "show_item", "contents": {"id": "minecraft:trident", "Count": 10, "tag": {"Damage": 3}}}),
            json!({"action": "show_item", "id": "minecraft:trident", "count": 10, "components": {"Damage": 3}}),
        );
    }
}
