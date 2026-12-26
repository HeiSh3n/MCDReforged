//! MCDR config file stuffs. Port of `mcdreforged/mcdr_config.py`.

use std::io;
use std::path::PathBuf;
use std::sync::{Arc, RwLock};

use indexmap::IndexMap;
use serde::{Deserialize, Serialize};
use serde_json::Value;

use crate::constants::{core, env::ENV_DISABLE_TELEMETRY};
use crate::logging::DebugOption;
use crate::utils::pyformat::repr_str;
use crate::utils::resources_utils;
use crate::utils::yaml_data_storage::{LoadError, YamlDataStorage, YamlMap};

pub const CONFIG_SCHEMA_VERSION: u32 = 1;

/// A single str, or a list of str
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(untagged, expecting = "expected a string or a list of strings")]
pub enum StrOrList {
    Str(String),
    List(Vec<String>),
}

/// The environment variables for the server process: a list of `KEY=value`, or a mapping
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(untagged, expecting = "expected a list of strings or a mapping of strings")]
pub enum Environment {
    List(Vec<String>),
    Dict(IndexMap<String, String>),
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct RconConfig {
    pub enable: bool,
    pub address: Option<String>,
    pub port: Option<u16>,
    pub password: Option<String>,
}

impl Default for RconConfig {
    fn default() -> Self {
        Self { enable: false, address: Some("127.0.0.1".into()), port: Some(25575), password: Some("password".into()) }
    }
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct MCDReforgedConfig {
    // --------- Basic Configuration ---------
    pub language: String,

    // --------- Server Configuration ---------
    pub working_directory: String,
    pub start_command: StrOrList,
    pub handler: String,
    pub encoding: Option<String>,
    pub decoding: Option<StrOrList>,
    pub environment: Option<Environment>,
    pub environment_inherit: bool,
    pub rcon: RconConfig,

    // --------- Plugin Configuration ---------
    pub plugin_directories: Vec<String>,
    pub catalogue_meta_cache_ttl: i64,
    pub catalogue_meta_fetch_timeout: f64,
    pub catalogue_meta_url: Option<String>,
    pub plugin_download_url: Option<String>,
    pub plugin_download_timeout: f64,
    pub plugin_pip_install_extra_args: Option<String>,

    // --------- Misc Configuration ---------
    pub check_update: bool,
    pub advanced_console: bool,
    pub http_proxy: Option<String>,
    pub https_proxy: Option<String>,
    pub telemetry: bool,

    // --------- Advanced Configuration ---------
    pub disable_console_thread: bool,
    pub disable_console_color: bool,
    pub custom_handlers: Option<Vec<String>>,
    pub custom_info_reactors: Option<Vec<String>>,
    pub watchdog_threshold: i64,
    pub handler_detection: bool,

    // --------- Debug Configuration ---------
    pub debug: IndexMap<String, bool>,
    pub write_server_output_to_log_file: bool,
}

impl Default for MCDReforgedConfig {
    fn default() -> Self {
        Self {
            language: core::DEFAULT_LANGUAGE.into(),
            working_directory: "server".into(),
            start_command: StrOrList::Str("echo Hello world from MCDReforged".into()),
            handler: "vanilla_handler".into(),
            encoding: Some("utf8".into()),
            decoding: Some(StrOrList::Str("utf8".into())),
            environment: None,
            environment_inherit: true,
            rcon: RconConfig::default(),
            plugin_directories: vec!["plugins".into()],
            catalogue_meta_cache_ttl: 20 * 60, // 20min
            catalogue_meta_fetch_timeout: 15.0,
            catalogue_meta_url: None,
            plugin_download_url: None,
            plugin_download_timeout: 15.0,
            plugin_pip_install_extra_args: None,
            check_update: true,
            advanced_console: true,
            http_proxy: None,
            https_proxy: None,
            telemetry: !ENV_DISABLE_TELEMETRY.is_true(),
            disable_console_thread: false,
            disable_console_color: false,
            custom_handlers: None,
            custom_info_reactors: None,
            watchdog_threshold: 10,
            handler_detection: true,
            debug: DebugOption::ALL_OPTIONS.iter().map(|option| (option.name().to_string(), false)).collect(),
            write_server_output_to_log_file: false,
        }
    }
}

impl MCDReforgedConfig {
    pub fn is_debug_on(&self) -> bool {
        self.debug.values().any(|value| *value)
    }

    /// Build the config from its data. The types have to match exactly, nothing gets converted
    pub fn from_dict(data: YamlMap) -> Result<Self, String> {
        serde_path_to_error::deserialize(Value::Object(data)).map_err(|e| match e.path().to_string().as_str() {
            "." => e.inner().to_string(),
            path => format!("{path}: {}", e.inner()),
        })
    }

    pub fn to_dict(&self) -> YamlMap {
        match serde_json::to_value(self) {
            Ok(Value::Object(data)) => data,
            other => unreachable!("the config is always a mapping: {other:?}"),
        }
    }
}

pub struct MCDReforgedConfigManager {
    storage: YamlDataStorage,
    config: RwLock<Arc<MCDReforgedConfig>>,
}

impl MCDReforgedConfigManager {
    pub const DEFAULT_CONFIG_RESOURCE_PATH: &'static str = "resources/default_config.yml";

    pub fn new(config_file_path: impl Into<PathBuf>) -> Self {
        Self {
            storage: YamlDataStorage::new(config_file_path, resources_utils::DEFAULT_CONFIG),
            config: RwLock::new(Arc::new(MCDReforgedConfig::default())),
        }
    }

    pub fn get_config(&self) -> Arc<MCDReforgedConfig> {
        self.config.read().unwrap().clone()
    }

    /// Load the config file. Returns if any option is missing in the file; those get filled with the default values and saved
    pub fn load(&self, allowed_missing_file: bool) -> Result<bool, LoadError> {
        let has_missing = self.storage.read_config(allowed_missing_file, false)?;
        let config = MCDReforgedConfig::from_dict(self.storage.to_dict())
            .map_err(|e| LoadError::Value(format!("config deserialization failed: {e}")))?;
        *self.config.write().unwrap() = Arc::new(config);
        if has_missing {
            self.save().map_err(LoadError::Io)?;
        }
        Ok(has_missing)
    }

    pub fn save(&self) -> io::Result<()> {
        let data = self.get_config().to_dict();
        self.storage.merge_from_dict(&data);
        self.storage.save()
    }

    pub fn save_default(&self) -> io::Result<()> {
        self.storage.save_default(|config| {
            if ENV_DISABLE_TELEMETRY.is_true() {
                config.insert("telemetry".into(), Value::Bool(false));
            }
        })
    }

    pub fn file_presents(&self) -> bool {
        self.storage.file_presents()
    }

    /// Change the values of the config in memory. An example key: `rcon.port`
    pub fn set_values(&self, changes: &[(&str, Value)]) -> Result<(), String> {
        let mut config = self.config.write().unwrap();
        let mut data = Value::Object(config.to_dict());
        for (keys, value) in changes {
            let keys: Vec<&str> = keys.split('.').collect();
            let mut obj = &mut data;
            for (i, key) in keys.iter().enumerate() {
                if key.starts_with('_') {
                    return Err(format!("Bad key to modify: {} at index {i}", repr_str(key)));
                }
                let unknown = || format!("Unknown config key: {} at index {i}", repr_str(key));
                obj = obj.as_object_mut().ok_or_else(unknown)?.get_mut(*key).ok_or_else(unknown)?;
            }
            *obj = value.clone();
        }
        let Value::Object(data) = data else { unreachable!() };
        *config = Arc::new(MCDReforgedConfig::from_dict(data)?);
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::utils::json_utils::py_eq;
    use crate::utils::yaml_data_storage::parse_yaml_map;
    use crate::utils::yaml_data_storage::tests::TempDir;
    use serde_json::json;

    /// Port of `tests/test_default_config.py`
    #[test]
    fn default_config_consistency() {
        assert!(resources_utils::get_data(MCDReforgedConfigManager::DEFAULT_CONFIG_RESOURCE_PATH).is_some());
        let data = resources_utils::get_data(&format!("/{}", MCDReforgedConfigManager::DEFAULT_CONFIG_RESOURCE_PATH)).unwrap();
        let yaml_config = parse_yaml_map(std::str::from_utf8(data).unwrap()).unwrap();
        let default_config = MCDReforgedConfig::default().to_dict();

        // value equality
        assert!(
            py_eq(&Value::Object(default_config.clone()), &Value::Object(yaml_config.clone())),
            "{default_config:?}\n{yaml_config:?}"
        );

        // key order equality
        fn check_keys(a: &YamlMap, b: &YamlMap, key_path: &str) {
            assert_eq!(a.keys().collect::<Vec<_>>(), b.keys().collect::<Vec<_>>(), "key_path={key_path}");
            for (key, value) in a {
                if let (Value::Object(value), Some(Value::Object(other))) = (value, b.get(key)) {
                    check_keys(value, other, &format!("{key_path}.{key}"));
                }
            }
        }
        check_keys(&default_config, &yaml_config, "");
    }

    #[test]
    fn strict_types() {
        let with = |key: &str, value: Value| {
            let mut data = MCDReforgedConfig::default().to_dict();
            data.insert(key.into(), value);
            MCDReforgedConfig::from_dict(data)
        };
        assert_eq!(
            with("start_command", json!(["java", "-jar"])).unwrap().start_command,
            StrOrList::List(vec!["java".into(), "-jar".into()])
        );
        assert_eq!(with("catalogue_meta_fetch_timeout", json!(3)).unwrap().catalogue_meta_fetch_timeout, 3.0);
        assert_eq!(
            with("environment", json!({"B": "1", "A": "2"})).unwrap().environment,
            Some(Environment::Dict(IndexMap::from([("B".to_string(), "1".to_string()), ("A".to_string(), "2".to_string())])))
        );
        assert!(with("check_update", json!("true")).unwrap_err().starts_with("check_update: "));
        assert!(with("watchdog_threshold", json!(1.5)).is_err());
        assert!(with("language", json!(1)).is_err());
        assert!(with("rcon", json!({"port": "25575"})).unwrap_err().starts_with("rcon.port: "));
        assert!(with("start_command", json!(1)).unwrap_err().contains("a string or a list of strings"));
    }

    #[test]
    fn manager() {
        let dir = TempDir::new("config_manager");
        let path = dir.0.join("config.yml");
        let manager = MCDReforgedConfigManager::new(&path);
        assert!(!manager.file_presents());
        assert!(matches!(manager.load(false), Err(LoadError::FileNotFound)));

        manager.save_default().unwrap();
        let default_text = resources_utils::DEFAULT_CONFIG.replace("\r\n", "\n");
        assert_eq!(std::fs::read_to_string(&path).unwrap(), default_text);
        assert!(!manager.load(false).unwrap());
        assert_eq!(*manager.get_config(), MCDReforgedConfig::default());

        // a user's config file: an option changed, an option missing
        let users_text = default_text.replace("language: en_us", "language: zh_cn").replace("handler_detection: true\n", "");
        std::fs::write(&path, &users_text).unwrap();
        assert!(manager.load(false).unwrap());
        assert_eq!(manager.get_config().language, "zh_cn");
        assert_eq!(
            std::fs::read_to_string(&path).unwrap().trim_end(),
            format!("{}\nhandler_detection: true", users_text.trim_end())
        );

        manager.set_values(&[("rcon.port", json!(25580)), ("check_update", json!(false))]).unwrap();
        assert_eq!(manager.get_config().rcon.port, Some(25580));
        assert!(!manager.get_config().check_update);
        assert_eq!(manager.set_values(&[("_x", json!(1))]).unwrap_err(), "Bad key to modify: '_x' at index 0");
        assert_eq!(manager.set_values(&[("rcon.nope", json!(1))]).unwrap_err(), "Unknown config key: 'nope' at index 1");
        assert!(manager.set_values(&[("rcon.port", json!("x"))]).is_err());
        assert_eq!(manager.get_config().rcon.port, Some(25580));

        manager.save().unwrap();
        let saved = std::fs::read_to_string(&path).unwrap();
        assert!(
            saved.contains("  port: 25580\n") && saved.contains("check_update: false\n") && saved.contains("language: zh_cn\n"),
            "{saved}"
        );
        assert_eq!(
            saved.lines().filter(|line| line.trim_start().starts_with('#')).count(),
            default_text.lines().filter(|line| line.trim_start().starts_with('#')).count()
        );

        std::fs::write(&path, users_text.replace("check_update: true", "check_update: yes please")).unwrap();
        let error = manager.load(false).unwrap_err();
        assert!(
            matches!(&error, LoadError::Value(message) if message.starts_with("config deserialization failed: check_update: ")),
            "{error}"
        );
    }
}
