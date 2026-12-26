//! Port of `mcdreforged/plugin/plugin_factory.py`.
//!
//! Creating the plugin of a path is what [`PluginRuntime`](super::plugin_runtime::PluginRuntime) does

use std::path::Path;

use super::types::common::PluginType;
use crate::constants::plugin as plugin_constant;
use crate::utils::{file_utils, string_utils};

/// What kind of plugin the path is. `None` if it is not a plugin
pub fn get_plugin_type_from_path(file_path: impl AsRef<Path>, allow_disabled: bool) -> Option<PluginType> {
    let file_path = file_path.as_ref();
    let file_name = file_path.file_name()?.to_string_lossy().into_owned();
    let is_disabled = file_name.ends_with(plugin_constant::DISABLED_PLUGIN_FILE_SUFFIX);
    if file_path.is_file() {
        let name = if is_disabled && allow_disabled {
            string_utils::remove_suffix(&file_name, plugin_constant::DISABLED_PLUGIN_FILE_SUFFIX)
        } else {
            &file_name
        };
        let suffix = file_utils::get_file_suffix(name);
        if suffix == plugin_constant::SOLO_PLUGIN_FILE_SUFFIX {
            return Some(PluginType::Solo); // .py
        }
        if plugin_constant::PACKED_PLUGIN_FILE_SUFFIXES.contains(&suffix.as_str()) {
            return Some(PluginType::Packed); // .mcdr, .pyz
        }
    } else if file_path.is_dir() && (allow_disabled || !is_disabled) {
        // directory plugins are not valid python modules
        if !file_path.join("__init__.py").is_file() {
            if file_path.join(plugin_constant::PLUGIN_META_FILE).is_file() {
                return Some(PluginType::Directory);
            } else if file_path.join(plugin_constant::LINK_DIRECTORY_PLUGIN_FILE_NAME).is_file() {
                return Some(PluginType::LinkedDirectory);
            }
        }
    }
    None
}

pub fn is_plugin(file_path: impl AsRef<Path>) -> bool {
    get_plugin_type_from_path(file_path, false).is_some()
}

pub fn is_disabled_plugin(file_path: impl AsRef<Path>) -> bool {
    let file_path = file_path.as_ref();
    get_plugin_type_from_path(file_path, false).is_none() && get_plugin_type_from_path(file_path, true).is_some()
}

#[cfg(test)]
mod tests {
    use std::fs;

    use super::*;
    use crate::utils::yaml_data_storage::tests::TempDir;

    #[test]
    fn plugin_types() {
        let dir = TempDir::new("plugin_factory");
        let touch = |name: &str| {
            let path = dir.0.join(name);
            fs::create_dir_all(path.parent().unwrap()).unwrap();
            fs::write(&path, "").unwrap();
            path
        };
        assert_eq!(get_plugin_type_from_path(touch("a.py"), false), Some(PluginType::Solo));
        assert_eq!(get_plugin_type_from_path(touch("b.mcdr"), false), Some(PluginType::Packed));
        assert_eq!(get_plugin_type_from_path(touch("c.pyz"), false), Some(PluginType::Packed));
        assert_eq!(get_plugin_type_from_path(touch("d.txt"), true), None);
        assert_eq!(get_plugin_type_from_path(dir.0.join("missing.py"), true), None);

        let disabled = touch("e.py.disabled");
        assert!(!is_plugin(&disabled) && is_disabled_plugin(&disabled));
        assert!(is_plugin(dir.0.join("a.py")) && !is_disabled_plugin(dir.0.join("a.py")));

        touch("dir_plugin/mcdreforged.plugin.json");
        touch("linked/mcdreforged.linked_directory_plugin.json");
        touch("package/mcdreforged.plugin.json");
        touch("package/__init__.py");
        touch("off.disabled/mcdreforged.plugin.json");
        assert_eq!(get_plugin_type_from_path(dir.0.join("dir_plugin"), false), Some(PluginType::Directory));
        assert_eq!(get_plugin_type_from_path(dir.0.join("linked"), false), Some(PluginType::LinkedDirectory));
        assert_eq!(get_plugin_type_from_path(dir.0.join("package"), true), None);
        assert!(is_disabled_plugin(dir.0.join("off.disabled")));
    }
}
