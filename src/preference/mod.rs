//! Port of `mcdreforged/preference/preference_manager.py`.

use std::fmt;
use std::path::{Path, PathBuf};
use std::sync::Mutex;
use std::{fs, io};

use indexmap::IndexMap;
use serde::{Deserialize, Serialize};

use crate::command::command_source::CommandSource;
use crate::constants::{core, plugin};
use crate::logging::MCDReforgedLogger;
use crate::translation::translation_text::get_mcdr_language;
use crate::utils::file_utils;

/// The preference of a user
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct PreferenceItem {
    pub language: String,
}

impl PreferenceItem {
    /// The preference for whom has not set one: the language of MCDR
    pub fn default_preference() -> Self {
        Self { language: get_mcdr_language() }
    }
}

/// The command source is not one that has a preference: it is not a player, nor the console
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct InvalidPreferenceSource(pub String);

impl fmt::Display for InvalidPreferenceSource {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "Unsupported object type during preference querying: {}", self.0)
    }
}

impl std::error::Error for InvalidPreferenceSource {}

pub const CONSOLE_ALIAS: &str = "#@MCDR_Console@#";

/// `config/mcdreforged/preferences.json`
pub fn preference_file_path() -> PathBuf {
    Path::new(plugin::PLUGIN_CONFIG_DIRECTORY).join(core::PACKAGE_NAME).join("preferences.json")
}

/// Whose preference it is: a player given by name, or a command source
#[derive(Clone, Copy)]
pub enum PreferenceSource<'a> {
    Name(&'a str),
    Source(&'a dyn CommandSource),
}

impl<'a> From<&'a str> for PreferenceSource<'a> {
    fn from(name: &'a str) -> Self {
        Self::Name(name)
    }
}

impl<'a> From<&'a dyn CommandSource> for PreferenceSource<'a> {
    fn from(source: &'a dyn CommandSource) -> Self {
        Self::Source(source)
    }
}

impl PreferenceSource<'_> {
    /// The name that the preference is stored with. `None` if the command source is not a player, nor the console
    pub fn name(&self) -> Option<String> {
        match self {
            Self::Name(name) => Some(name.to_string()),
            Self::Source(source) if source.is_console() => Some(CONSOLE_ALIAS.to_string()),
            Self::Source(source) => source.player().filter(|_| source.is_player()).map(str::to_string),
        }
    }

    fn strict_name(&self) -> Result<String, InvalidPreferenceSource> {
        self.name().ok_or_else(|| match self {
            Self::Source(source) => InvalidPreferenceSource(source.to_string()),
            Self::Name(name) => InvalidPreferenceSource(name.to_string()),
        })
    }
}

type PreferenceStorage = IndexMap<String, PreferenceItem>;

pub struct PreferenceManager {
    logger: MCDReforgedLogger,
    preferences: Mutex<PreferenceStorage>,
    store_file_path: PathBuf,
}

impl Default for PreferenceManager {
    fn default() -> Self {
        Self::new(preference_file_path())
    }
}

impl PreferenceManager {
    pub fn new(store_file_path: impl Into<PathBuf>) -> Self {
        Self { logger: MCDReforgedLogger::get(), preferences: Mutex::default(), store_file_path: store_file_path.into() }
    }

    pub fn load_preferences(&self) {
        let loaded = fs::read_to_string(&self.store_file_path)
            .and_then(|text| serde_json::from_str::<PreferenceStorage>(&text).map_err(io::Error::other));
        let mut preferences = self.preferences.lock().unwrap();
        match loaded {
            Ok(loaded) => *preferences = loaded,
            Err(e) => {
                if e.kind() != io::ErrorKind::NotFound {
                    self.logger.exception("Failed to load preference file", e);
                }
                preferences.clear();
                self.save_preferences(&preferences);
            }
        }
    }

    fn save_preferences(&self, preferences: &PreferenceStorage) {
        let save = || -> io::Result<()> {
            if let Some(parent) = self.store_file_path.parent() {
                fs::create_dir_all(parent)?;
            }
            // the same look as python's `json.dump(indent=4, ensure_ascii=False)`
            let mut content = Vec::new();
            let mut serializer =
                serde_json::Serializer::with_formatter(&mut content, serde_json::ser::PrettyFormatter::with_indent(b"    "));
            preferences.serialize(&mut serializer).map_err(io::Error::other)?;
            file_utils::safe_write(&self.store_file_path, &content)
        };
        if let Err(e) = save() {
            self.logger.exception("Failed to save preference file", e);
        }
    }

    pub fn get_default_preference(&self) -> PreferenceItem {
        PreferenceItem::default_preference()
    }

    /// The preference of the player or the command source. It is the default preference if there is none,
    /// which gets stored if `auto_add` is true
    pub fn get_preference<'a>(&self, obj: impl Into<PreferenceSource<'a>>, auto_add: bool) -> PreferenceItem {
        let name = obj.into().name();
        let mut preferences = self.preferences.lock().unwrap();
        if let Some(pref) = name.as_ref().and_then(|name| preferences.get(name)) {
            return pref.clone();
        }
        let pref = self.get_default_preference();
        if let (true, Some(name)) = (auto_add, name) {
            preferences.insert(name, pref.clone());
            self.save_preferences(&preferences);
        }
        pref
    }

    /// Like [`Self::get_preference`]. It is an error if the command source is not one that has a preference
    pub fn get_preference_strict<'a>(
        &self,
        obj: impl Into<PreferenceSource<'a>>,
        auto_add: bool,
    ) -> Result<PreferenceItem, InvalidPreferenceSource> {
        let obj = obj.into();
        obj.strict_name()?;
        Ok(self.get_preference(obj, auto_add))
    }

    pub fn get_console_preference(&self) -> PreferenceItem {
        self.get_preference(CONSOLE_ALIAS, false)
    }

    pub fn set_preference<'a>(
        &self,
        obj: impl Into<PreferenceSource<'a>>,
        pref: PreferenceItem,
    ) -> Result<(), InvalidPreferenceSource> {
        let name = obj.into().strict_name()?;
        let mut preferences = self.preferences.lock().unwrap();
        preferences.insert(name, pref);
        self.save_preferences(&preferences);
        Ok(())
    }

    pub fn get_preferred_language<'a>(&self, obj: impl Into<PreferenceSource<'a>>) -> String {
        self.get_preference(obj, false).language
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::command::builder::tests::TestCommandSource;
    use crate::utils::yaml_data_storage::tests::TempDir;

    #[test]
    fn preferences() {
        let dir = TempDir::new("preference_manager");
        let path = dir.0.join("config").join("mcdreforged").join("preferences.json");
        let manager = PreferenceManager::new(&path);
        manager.load_preferences();
        assert_eq!(fs::read_to_string(&path).unwrap(), "{}");

        assert_eq!(manager.get_preference("Steve", false).language, "en_us");
        assert_eq!(fs::read_to_string(&path).unwrap(), "{}");
        assert_eq!(manager.get_preference("Steve", true).language, "en_us");
        manager.set_preference("Alex", PreferenceItem { language: "zh_cn".into() }).unwrap();
        assert_eq!(
            fs::read_to_string(&path).unwrap(),
            "{\n    \"Steve\": {\n        \"language\": \"en_us\"\n    },\n    \"Alex\": {\n        \"language\": \"zh_cn\"\n    }\n}"
        );
        assert_eq!(manager.get_preferred_language("Alex"), "zh_cn");
        assert_eq!(manager.get_console_preference().language, "en_us");

        let source: &dyn CommandSource = &TestCommandSource;
        assert_eq!(manager.get_preference(source, true).language, "en_us");
        assert!(manager.get_preference_strict(source, false).is_err());
        assert!(manager.set_preference(source, PreferenceItem { language: "zh_cn".into() }).is_err());

        let reloaded = PreferenceManager::new(&path);
        reloaded.load_preferences();
        assert_eq!(reloaded.get_preferred_language("Alex"), "zh_cn");

        // a broken file gets reset
        fs::write(&path, "{\"Alex\": {\"language\": \"zh_cn\", \"extra\": 1}}").unwrap();
        reloaded.load_preferences();
        assert_eq!(reloaded.get_preferred_language("Alex"), "en_us");
        assert_eq!(fs::read_to_string(&path).unwrap(), "{}");
    }
}
