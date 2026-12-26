//! Yaml files that MCDR reads and writes back. Port of `mcdreforged/utils/yaml_data_storage.py`.
//!
//! Upstream edits the files with `ruamel.yaml`, which keeps the comments in them. Here the data is read with a plain
//! yaml parser, and changes are written back by editing the original text, so the comments and the formatting stay.

use std::fmt;
use std::path::{Path, PathBuf};
use std::str::FromStr;
use std::sync::Mutex;
use std::{fs, io};

use serde_json::Value;

use super::{file_utils, json_utils, pyformat};
use crate::logging::MCDReforgedLogger;

pub type YamlMap = serde_json::Map<String, Value>;

/// Why a data file cannot be loaded
#[derive(Debug)]
pub enum LoadError {
    /// The file does not exist, and that is not allowed
    FileNotFound,
    /// The file cannot be read
    Io(io::Error),
    /// The file is not a valid yaml
    Yaml(String),
    /// The content of the file is not acceptable
    Value(String),
}

impl LoadError {
    /// The name of the python exception that upstream reports for this
    pub fn type_name(&self) -> &'static str {
        match self {
            Self::FileNotFound => "FileNotFoundError",
            Self::Io(_) => "OSError",
            Self::Yaml(_) => "YAMLError",
            Self::Value(_) => "ValueError",
        }
    }
}

impl fmt::Display for LoadError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::FileNotFound => f.write_str("file not found"),
            Self::Io(e) => write!(f, "{e}"),
            Self::Yaml(message) | Self::Value(message) => f.write_str(message),
        }
    }
}

impl std::error::Error for LoadError {}

/// Parse a yaml text into a json value
pub fn parse_yaml(text: &str) -> Result<Value, String> {
    serde_yaml_ng::from_str::<Value>(text).map_err(|e| e.to_string())
}

/// Parse a yaml text whose root is a mapping. An empty document is an empty mapping
pub fn parse_yaml_map(text: &str) -> Result<YamlMap, String> {
    match parse_yaml(text)? {
        Value::Object(map) => Ok(map),
        Value::Null => Ok(YamlMap::new()),
        other => Err(format!("the root of the yaml should be a mapping, but found {other}")),
    }
}

/// Dump the data as a plain yaml text, without any comment
pub fn dump_yaml(data: &YamlMap) -> String {
    serde_yaml_ng::to_string(data).expect("a json value is always serializable")
}

/// The yaml editor writes a null as `null`, while an empty value looks nicer in the file
const NULL_PLACEHOLDER: &str = "__MCDR_YAML_NULL_VALUE__";

fn set_value(mapping: &yaml_edit::Mapping, key: &str, value: &Value) -> Result<(), String> {
    match value {
        Value::Null => mapping.set(key, NULL_PLACEHOLDER),
        Value::Bool(b) => mapping.set(key, *b),
        Value::Number(n) if n.is_i64() => mapping.set(key, n.as_i64().unwrap()),
        Value::Number(n) => mapping.set(key, n.as_f64().ok_or("unsupported number")?),
        Value::String(s) => mapping.set(key, s.as_str()),
        Value::Array(_) | Value::Object(_) => {
            // go through a yaml text, so the key order of a mapping stays
            let text = serde_yaml_ng::to_string(value).map_err(|e| e.to_string())?;
            let doc = yaml_edit::Document::from_str(&text).map_err(|e| e.to_string())?;
            match (doc.as_mapping(), doc.as_sequence()) {
                (Some(node), _) => mapping.set(key, node),
                (_, Some(node)) => mapping.set(key, node),
                _ => return Err(format!("cannot build a yaml node for {value}")),
            }
        }
    }
    Ok(())
}

fn apply_changes(mapping: &yaml_edit::Mapping, old: &YamlMap, new: &YamlMap) -> Result<(), String> {
    for key in old.keys().filter(|key| !new.contains_key(*key)) {
        mapping.remove(key.as_str());
    }
    for (key, value) in new {
        match (old.get(key), value) {
            (Some(old_value), _) if old_value == value => {}
            (Some(Value::Object(old_value)), Value::Object(value)) if !old_value.is_empty() => {
                let sub_mapping = mapping.get_mapping(key.as_str()).ok_or_else(|| format!("{key:?} is not a block mapping"))?;
                apply_changes(&sub_mapping, old_value, value)?;
            }
            _ => set_value(mapping, key, value)?,
        }
    }
    Ok(())
}

/// Make the yaml text represent the given data, keeping its comments and formatting as much as possible.
/// If the text cannot be edited into the given data, the result is a plain dump of the data
pub fn update_yaml_text(text: &str, data: &YamlMap) -> String {
    let Ok(old) = parse_yaml_map(text) else { return dump_yaml(data) };
    if &old == data {
        return text.to_string();
    }
    let edit = || -> Result<String, String> {
        let doc = yaml_edit::Document::from_str(text).map_err(|e| e.to_string())?;
        let mapping = doc.as_mapping().ok_or("the root is not a mapping")?;
        apply_changes(&mapping, &old, data)?;
        Ok(doc.to_string().replace(&format!(" {NULL_PLACEHOLDER}"), ""))
    };
    match edit() {
        // The editor is only trusted after its output is checked
        Ok(edited) if parse_yaml_map(&edited).as_ref() == Ok(data) => edited,
        _ => dump_yaml(data),
    }
}

struct State {
    /// The yaml text that the data is based on
    text: String,
    data: YamlMap,
}

/// A yaml data file, with a default file that provides the missing entries
pub struct YamlDataStorage {
    file_path: PathBuf,
    default_text: String,
    pre_save: fn(&mut YamlMap),
    state: Mutex<State>,
}

impl YamlDataStorage {
    pub fn new(file_path: impl Into<PathBuf>, default_text: &str) -> Self {
        Self {
            file_path: file_path.into(),
            // Replace CRLF or the yaml loader will load extra lines
            default_text: default_text.replace("\r\n", "\n"),
            pre_save: |_| {},
            state: Mutex::new(State { text: String::new(), data: YamlMap::new() }),
        }
    }

    /// Set a function that tidies up the data right before it gets saved
    pub fn with_pre_save(mut self, pre_save: fn(&mut YamlMap)) -> Self {
        self.pre_save = pre_save;
        self
    }

    pub fn file_path(&self) -> &Path {
        &self.file_path
    }

    pub fn get(&self, option: &str) -> Option<Value> {
        self.state.lock().unwrap().data.get(option).cloned()
    }

    pub fn set(&self, option: &str, value: Value) {
        self.state.lock().unwrap().data.insert(option.to_string(), value);
    }

    /// Read or change the data with the lock held
    pub fn with_data<T>(&self, func: impl FnOnce(&mut YamlMap) -> T) -> T {
        func(&mut self.state.lock().unwrap().data)
    }

    pub fn to_dict(&self) -> YamlMap {
        self.state.lock().unwrap().data.clone()
    }

    pub fn file_presents(&self) -> bool {
        self.file_path.is_file()
    }

    pub fn get_default_yaml(&self) -> YamlMap {
        parse_yaml_map(&self.default_text).expect("the default data file is a valid yaml")
    }

    /// Read the data file, and fill the missing entries with the default values.
    ///
    /// If `allowed_missing_file` is true, a missing data file is treated as an empty one, otherwise it is an error.
    /// Returns if there is any missing data entry. If there is and `save_on_missing` is true, the file gets saved
    pub fn read_config(&self, allowed_missing_file: bool, save_on_missing: bool) -> Result<bool, LoadError> {
        let (text, users_data) = if self.file_presents() {
            let text = fs::read_to_string(&self.file_path).map_err(LoadError::Io)?;
            let users_data = parse_yaml(&text).map_err(LoadError::Yaml)?;
            (text, users_data)
        } else if allowed_missing_file {
            (String::new(), Value::Null)
        } else {
            return Err(LoadError::FileNotFound);
        };
        let (data, text) = match users_data {
            // start from the default file if there is nothing from the user, so the comments in it are kept
            Value::Object(users_data) if !users_data.is_empty() => (users_data, text),
            _ => (YamlMap::new(), self.default_text.clone()),
        };
        let (fixed_result, has_missing) = Self::fix(&self.get_default_yaml(), data, "");
        *self.state.lock().unwrap() = State { text, data: fixed_result };
        if has_missing && save_on_missing {
            self.save().map_err(LoadError::Io)?;
        }
        Ok(has_missing)
    }

    /// Returns the pair of (fixed result, has missing)
    fn fix(default_data: &YamlMap, users_data: YamlMap, key_path: &str) -> (YamlMap, bool) {
        let mut result = users_data;
        let mut has_missing = false;
        for (key, default_value) in default_data {
            let current_key_path = if key_path.is_empty() { key.clone() } else { format!("{key_path}.{key}") };
            match (result.get_mut(key), default_value) {
                // the key presents in user's data, dive deeper
                (Some(Value::Object(users_value)), Value::Object(default_value)) => {
                    let (fixed, missing) = Self::fix(default_value, std::mem::take(users_value), &current_key_path);
                    *users_value = fixed;
                    has_missing |= missing;
                }
                (Some(users_value), Value::Object(_)) => {
                    *users_value = default_value.clone();
                    has_missing = true;
                }
                // use the value in user's data
                (Some(_), _) => {}
                // missing config key
                (None, _) => {
                    result.insert(key.clone(), default_value.clone());
                    has_missing = true;
                    MCDReforgedLogger::get().warning(format!(
                        "Option {} missing, use default value {}",
                        pyformat::repr_str(&current_key_path),
                        pyformat::repr_json(default_value)
                    ));
                }
            }
        }
        (result, has_missing)
    }

    fn write(&self, text: &str) -> io::Result<()> {
        if fs::read(&self.file_path).is_ok_and(|existing| existing == text.as_bytes()) {
            return Ok(()); // no changes, no need to write
        }
        file_utils::safe_write(&self.file_path, text.as_bytes())
    }

    pub fn save(&self) -> io::Result<()> {
        let mut state = self.state.lock().unwrap();
        (self.pre_save)(&mut state.data);
        let text = update_yaml_text(&state.text, &state.data);
        self.write(&text)?;
        state.text = text;
        Ok(())
    }

    /// Write the default data file. The processor can make changes to the default data before that
    pub fn save_default(&self, config_processor: impl FnOnce(&mut YamlMap)) -> io::Result<()> {
        let mut data = self.get_default_yaml();
        config_processor(&mut data);
        (self.pre_save)(&mut data);
        self.write(&update_yaml_text(&self.default_text, &data))
    }

    /// Update the values of `dst` with the values of `src`. Does not add new keys
    pub fn merge_dict(src: &YamlMap, dst: &mut YamlMap) {
        for (key, value) in src {
            match (value, dst.get_mut(key)) {
                (Value::Object(value), Some(Value::Object(old_value))) => Self::merge_dict(value, old_value),
                (_, Some(old_value)) if !json_utils::py_eq(old_value, value) => *old_value = value.clone(),
                _ => {}
            }
        }
    }

    pub fn merge_from_dict(&self, data: &YamlMap) {
        Self::merge_dict(data, &mut self.state.lock().unwrap().data);
    }
}

#[cfg(test)]
pub(crate) mod tests {
    use super::*;
    use serde_json::json;

    pub(crate) const DEFAULT_CONFIG: &str = include_str!("../../resources/default_config.yml");
    pub(crate) const DEFAULT_PERMISSION: &str = include_str!("../../resources/default_permission.yml");

    /// A fresh directory for a test, removed when dropped
    pub(crate) struct TempDir(pub PathBuf);

    impl TempDir {
        pub(crate) fn new(name: &str) -> Self {
            let path = std::env::temp_dir().join(format!("mcdr_test_{name}_{}", std::process::id()));
            let _ = fs::remove_dir_all(&path);
            fs::create_dir_all(&path).unwrap();
            Self(path)
        }
    }

    impl Drop for TempDir {
        fn drop(&mut self) {
            let _ = fs::remove_dir_all(&self.0);
        }
    }

    fn comments(text: &str) -> Vec<&str> {
        text.lines().filter(|line| line.trim_start().starts_with('#')).collect()
    }

    #[test]
    fn edit_keeps_comments() {
        let default = DEFAULT_CONFIG.replace("\r\n", "\n");
        let mut data = parse_yaml_map(&default).unwrap();
        let user_text =
            default.replace("handler_detection: true\n", "").replace("language: en_us", "language: zh_cn   # my language");
        data.insert("language".into(), json!("zh_cn"));
        data.insert("start_command".into(), json!(["java", "-jar", "server.jar"]));
        data.insert("check_update".into(), json!(false));
        data["rcon"]["port"] = json!(25580);

        let edited = update_yaml_text(&user_text, &data);
        assert_eq!(parse_yaml_map(&edited).unwrap(), data);
        assert_eq!(comments(&edited), comments(&default));
        assert!(edited.contains("language: zh_cn   # my language\n"));
        assert!(edited.contains("start_command:\n  - java\n  - -jar\n  - server.jar\n"));
        assert!(edited.contains("  port: 25580\n"));
        assert!(edited.trim_end().ends_with("handler_detection: true"), "the missing option should be added at the end");
        // nothing to change, nothing changed
        assert_eq!(update_yaml_text(&edited, &data), edited);
    }

    #[test]
    fn edit_lists_and_nulls() {
        let text = DEFAULT_PERMISSION.replace("\r\n", "\n");
        let mut data = parse_yaml_map(&text).unwrap();
        data.insert("owner".into(), json!(["Steve", "Alex"]));
        let text1 = update_yaml_text(&text, &data);
        assert!(text1.contains("owner:\n  - Steve\n  - Alex\nadmin:\n"), "{text1}");
        data.insert("owner".into(), Value::Null);
        let text2 = update_yaml_text(&text1, &data);
        assert!(text2.contains("default_level: user\n\nowner:\nadmin:\n"), "{text2}");
        assert_eq!(comments(&text2), comments(&text));
    }

    #[test]
    fn broken_text_falls_back_to_plain_dump() {
        let data = parse_yaml_map("a: 1").unwrap();
        assert_eq!(update_yaml_text("a: [1, 2", &data), "a: 1\n");
        assert_eq!(update_yaml_text("- 1\n- 2\n", &data), "a: 1\n");
    }

    #[test]
    fn storage() {
        let dir = TempDir::new("yaml_storage");
        let path = dir.0.join("config.yml");
        let storage = YamlDataStorage::new(&path, "# the comment\na: 1\nb:\n  c: 2\n  d: 3\n");

        assert!(matches!(storage.read_config(false, true), Err(LoadError::FileNotFound)));
        assert!(storage.read_config(true, true).unwrap());
        assert_eq!(fs::read_to_string(&path).unwrap(), "# the comment\na: 1\nb:\n  c: 2\n  d: 3\n");

        fs::write(&path, "# mine\nb:\n  c: 20 # twenty\nextra: x\n").unwrap();
        assert!(storage.read_config(false, true).unwrap());
        assert_eq!(Value::Object(storage.to_dict()), json!({"b": {"c": 20, "d": 3}, "extra": "x", "a": 1}));
        assert_eq!(fs::read_to_string(&path).unwrap(), "# mine\nb:\n  c: 20 # twenty\n  d: 3\nextra: x\na: 1\n");
        assert!(!storage.read_config(false, true).unwrap());

        storage.merge_from_dict(json!({"a": 5, "b": {"c": 20, "new": 1}, "other": 2}).as_object().unwrap());
        storage.save().unwrap();
        assert_eq!(fs::read_to_string(&path).unwrap(), "# mine\nb:\n  c: 20 # twenty\n  d: 3\nextra: x\na: 5\n");

        fs::write(&path, "a: [1").unwrap();
        assert!(matches!(storage.read_config(false, true), Err(LoadError::Yaml(_))));

        storage.save_default(|data| drop(data.insert("a".into(), json!(7)))).unwrap();
        assert_eq!(fs::read_to_string(&path).unwrap(), "# the comment\na: 7\nb:\n  c: 2\n  d: 3\n");
    }
}
