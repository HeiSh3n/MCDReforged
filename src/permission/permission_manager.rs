//! Permission control things. Port of `mcdreforged/permission/permission_manager.py`.

use std::collections::BTreeSet;
use std::io;
use std::path::PathBuf;

use serde_json::Value;

use super::permission_level::{PermissionLevel, PermissionLevelItem, PermissionParam};
use crate::fmt_args;
use crate::logging::{DebugOption, MCDReforgedLogger};
use crate::translation::translator::Translator;
use crate::utils::resources_utils;
use crate::utils::yaml_data_storage::{LoadError, YamlDataStorage, YamlMap};

pub const DEFAULT_PERMISSION_RESOURCE_PATH: &str = "resources/default_permission.yml";

fn pre_save(data: &mut YamlMap) {
    for name in PermissionLevel::NAMES {
        if let Some(Value::Array(players)) = data.get_mut(name) {
            // Deduplicate the permission data
            let mut seen: Vec<Value> = Vec::new();
            players.retain(|player| {
                let is_new = !seen.contains(player);
                if is_new {
                    seen.push(player.clone());
                }
                is_new
            });
            // Change empty list to None for nicer look in the .yml file
            if players.is_empty() {
                data.insert(name.to_string(), Value::Null);
            }
        }
    }
}

/// What the permission file should look like. Port of `PermissionConfigModel`
fn validate(data: &YamlMap) -> Result<(), String> {
    match data.get("default_level") {
        None | Some(Value::String(_)) => {}
        Some(other) => return Err(format!("default_level: should be a string, found {other}")),
    }
    for name in PermissionLevel::NAMES {
        match data.get(name) {
            None | Some(Value::Null) => {}
            Some(Value::Array(players)) if players.iter().all(Value::is_string) => {}
            Some(other) => return Err(format!("{name}: should be a list of strings, found {other}")),
        }
    }
    Ok(())
}

pub struct PermissionManager {
    logger: MCDReforgedLogger,
    pub storage: YamlDataStorage,
    tr: Translator,
}

impl PermissionManager {
    pub fn new(permission_file_path: impl Into<PathBuf>) -> Self {
        Self {
            logger: MCDReforgedLogger::get(),
            storage: YamlDataStorage::new(permission_file_path, resources_utils::DEFAULT_PERMISSION).with_pre_save(pre_save),
            tr: Translator::internal("permission_manager"),
        }
    }

    // --------------
    // File Operating
    // --------------

    /// Load the permission file from disk
    pub fn load_permission_file(&self, allowed_missing_file: bool) -> Result<(), LoadError> {
        self.storage.read_config(allowed_missing_file, true)?;
        validate(&self.storage.to_dict()).map_err(|e| LoadError::Value(format!("permission validation failed: {e}")))
    }

    pub fn file_presents(&self) -> bool {
        self.storage.file_presents()
    }

    pub fn save_default(&self) -> io::Result<()> {
        self.storage.save_default(|_| {})
    }

    #[track_caller]
    fn save(&self) {
        if let Err(e) = self.storage.save() {
            self.logger.exception(format!("Failed to save the permission file {:?}", self.storage.file_path()), e);
        }
    }

    // ---------------------
    // Permission processing
    // ---------------------

    /// Return the default permission level
    pub fn get_default_permission_level(&self) -> String {
        match self.storage.get("default_level") {
            Some(Value::String(level)) => level,
            _ => "user".to_string(),
        }
    }

    /// Set default permission level. A message will be informed using server logger
    pub fn set_default_permission_level(&self, level: PermissionLevelItem) {
        self.storage.set("default_level", Value::String(level.name.to_string()));
        self.save();
        self.logger.info(self.tr.tr("set_default_permission_level.done", fmt_args![level.name]));
    }

    fn with_group<T>(&self, level: PermissionLevelItem, func: impl FnOnce(&mut Vec<Value>) -> T) -> T {
        self.storage.with_data(|data| {
            let group = data.entry(level.name).or_insert(Value::Null);
            if !group.is_array() {
                *group = Value::Array(Vec::new());
            }
            func(group.as_array_mut().expect("just set to an array"))
        })
    }

    /// Return the list of the player who has the given permission level. Example return value: `["Steve", "Alex"]`
    pub fn get_permission_group_list(&self, value: impl Into<PermissionParam>) -> Result<Vec<String>, String> {
        let level = PermissionLevel::from_value(value)?;
        Ok(self.with_group(level, |group| group.iter().filter_map(|player| player.as_str().map(str::to_string)).collect()))
    }

    /// Add a new player with the given permission level, or with the default level if it is not given.
    /// Then save the permission data to file.
    /// Returns the permission of the player after operation done
    pub fn add_player(&self, player: &str, level_name: Option<&str>) -> Result<i32, String> {
        let level_name = level_name.map(str::to_string).unwrap_or_else(|| self.get_default_permission_level());
        let level = PermissionLevel::from_value(level_name.as_str())?; // validity check
        self.with_group(level, |group| group.push(Value::String(player.to_string())));
        self.logger.mdebug(format!("Added player {player} with permission level {level_name}"), Some(DebugOption::Permission));
        self.save();
        Ok(level.level)
    }

    /// Remove a player from data. If the player has multiple permission level, remove them all.
    /// And then save the permission data to file
    pub fn remove_player(&self, player: &str) {
        for level in PermissionLevel::INSTANCES {
            self.with_group(level, |group| group.retain(|value| value.as_str() != Some(player)));
        }
        self.logger.mdebug(format!("Removed player {player}"), Some(DebugOption::Permission));
        self.save();
    }

    /// Set new permission level of the player.
    /// Basically it will remove the player first, then add the player with given permission level.
    /// Then save the permission data to file
    pub fn set_permission_level(&self, player: &str, new_level: PermissionLevelItem) {
        self.remove_player(player);
        self.add_player(player, Some(new_level.name)).expect("the name of a permission level is always valid");
        self.logger.info(self.tr.tr("set_permission_level.done", fmt_args![player, new_level.name]));
    }

    /// Add player if it's not in permission data
    pub fn touch_player(&self, player: &str) -> Result<(), String> {
        self.get_player_permission_level(player).map(|_| ())
    }

    /// The permission level of the player, or `None` if the player is not in the permission data.
    /// If the player is in multiple permission level group it will return the highest one.
    ///
    /// It is `get_player_permission_level(player, auto_add=False)` of upstream
    pub fn query_player_permission_level(&self, player: &str) -> Option<i32> {
        // high -> low
        PermissionLevel::INSTANCES
            .into_iter()
            .rev()
            .find(|level| self.with_group(*level, |group| group.iter().any(|value| value.as_str() == Some(player))))
            .map(|level| level.level)
    }

    /// The permission level of the player. If the player is not in the permission data, it gets added with the default level.
    /// That fails if the default level in the permission file is not a valid one
    pub fn get_player_permission_level(&self, player: &str) -> Result<i32, String> {
        match self.query_player_permission_level(player) {
            Some(level) => Ok(level),
            None => self.add_player(player, None),
        }
    }

    pub fn get_players(&self) -> BTreeSet<String> {
        PermissionLevel::INSTANCES
            .into_iter()
            .flat_map(|level| {
                self.with_group(level, |group| {
                    group.iter().filter_map(|player| player.as_str().map(str::to_string)).collect::<Vec<_>>()
                })
            })
            .collect()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::utils::yaml_data_storage::tests::TempDir;
    use std::fs;

    #[test]
    fn permissions() {
        let dir = TempDir::new("permission_manager");
        let path = dir.0.join("permission.yml");
        let manager = PermissionManager::new(&path);
        assert!(matches!(manager.load_permission_file(false), Err(LoadError::FileNotFound)));
        manager.save_default().unwrap();
        let default_text = resources_utils::DEFAULT_PERMISSION.replace("\r\n", "\n");
        assert_eq!(fs::read_to_string(&path).unwrap(), default_text);
        manager.load_permission_file(false).unwrap();

        assert_eq!(manager.get_default_permission_level(), "user");
        assert_eq!(manager.query_player_permission_level("Steve"), None);
        assert_eq!(manager.get_player_permission_level("Steve"), Ok(PermissionLevel::USER));
        assert_eq!(manager.add_player("Alex", Some("admin")), Ok(PermissionLevel::ADMIN));
        assert_eq!(manager.add_player("Alex", Some("helper")), Ok(PermissionLevel::HELPER));
        assert_eq!(manager.add_player("Alex", Some("admin")), Ok(PermissionLevel::ADMIN));
        assert!(manager.add_player("Bob", Some("king")).is_err());
        assert_eq!(manager.query_player_permission_level("Alex"), Some(PermissionLevel::ADMIN), "the highest one");
        assert_eq!(manager.get_permission_group_list("admin").unwrap(), ["Alex"], "deduplicated on save");
        assert_eq!(manager.get_permission_group_list(1).unwrap(), ["Steve"]);
        assert_eq!(manager.get_players(), BTreeSet::from(["Alex".to_string(), "Steve".to_string()]));

        let text = fs::read_to_string(&path).unwrap();
        assert!(text.contains("admin:\n  - Alex\nhelper:\n  - Alex\nuser:\n  - Steve\nguest:\n"), "{text}");
        assert_eq!(
            text.lines().filter(|line| line.starts_with('#')).count(),
            default_text.lines().filter(|line| line.starts_with('#')).count()
        );

        manager.set_permission_level("Alex", PermissionLevel::from_value("owner").unwrap());
        assert_eq!(manager.query_player_permission_level("Alex"), Some(PermissionLevel::OWNER));
        manager.remove_player("Steve");
        assert_eq!(manager.query_player_permission_level("Steve"), None);
        manager.set_default_permission_level(PermissionLevel::from_value(0).unwrap());
        manager.touch_player("Steve").unwrap();
        let text = fs::read_to_string(&path).unwrap();
        assert!(
            text.contains("default_level: guest\n")
                && text.contains("owner:\n  - Alex\nadmin:\nhelper:\nuser:\nguest:\n  - Steve\n"),
            "{text}"
        );

        // what is saved is what gets loaded
        let reloaded = PermissionManager::new(&path);
        reloaded.load_permission_file(false).unwrap();
        assert_eq!(reloaded.query_player_permission_level("Alex"), Some(PermissionLevel::OWNER));
        assert_eq!(reloaded.query_player_permission_level("Steve"), Some(PermissionLevel::GUEST));

        fs::write(&path, "default_level: user\nowner: Alex\n").unwrap();
        let error = reloaded.load_permission_file(false).unwrap_err();
        assert!(
            matches!(&error, LoadError::Value(message) if message.starts_with("permission validation failed: owner: ")),
            "{error}"
        );
    }
}
