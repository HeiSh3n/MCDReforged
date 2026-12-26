//! The resource files that are built into MCDR. Port of `mcdreforged/utils/resources_utils.py`.

use super::yaml_data_storage::{parse_yaml_map, YamlMap};

pub const DEFAULT_CONFIG: &str = include_str!("../../resources/default_config.yml");
pub const DEFAULT_PERMISSION: &str = include_str!("../../resources/default_permission.yml");

/// The built-in language files, as pairs of (language, yaml text)
pub const LANGUAGES: [(&str, &str); 3] = [
    ("en_us", include_str!("../../resources/lang/en_us.yml")),
    ("zh_cn", include_str!("../../resources/lang/zh_cn.yml")),
    ("zh_tw", include_str!("../../resources/lang/zh_tw.yml")),
];

/// Get a resource file by its path, e.g. `resources/default_config.yml`
pub fn get_data(path: &str) -> Option<&'static [u8]> {
    let path = path.strip_prefix('/').unwrap_or(path);
    let text = match path {
        "resources/default_config.yml" => DEFAULT_CONFIG,
        "resources/default_permission.yml" => DEFAULT_PERMISSION,
        _ => {
            let language = path.strip_prefix("resources/lang/")?.strip_suffix(".yml")?;
            LANGUAGES.iter().find(|(name, _)| *name == language)?.1
        }
    };
    Some(text.as_bytes())
}

pub fn get_yaml(path: &str) -> Result<YamlMap, String> {
    let data = get_data(path).ok_or_else(|| format!("resource file {path:?} not found"))?;
    // Replace CRLF or yaml loader will load extra lines
    let text = String::from_utf8_lossy(data).replace("\r\n", "\n");
    parse_yaml_map(&text)
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Port of `tests/test_resources_util.py`
    #[test]
    fn get_config() {
        assert!(get_data("resources/default_config.yml").is_some());
        assert!(get_data("/resources/default_config.yml").is_some());
        assert!(get_data("resources/lang/zh_cn.yml").is_some());
        assert!(get_data("resources/nope.yml").is_none());
        assert!(get_yaml("resources/default_permission.yml").unwrap().contains_key("default_level"));
    }
}
