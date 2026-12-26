//! Port of `mcdreforged/plugin/si/_simple_config_handler.py`.

use std::path::{Path, PathBuf};
use std::{fmt, fs, io};

use serde::Serialize;
use serde_json::Value;

use crate::utils::pyformat::repr_str;
use crate::utils::yaml_data_storage::parse_yaml;
use crate::utils::{encoding_utils, file_utils};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum FileFormat {
    Json,
    Yaml,
}

impl FileFormat {
    const DEFAULT: Self = Self::Json;

    fn extension(self) -> &'static str {
        match self {
            Self::Json => "json",
            Self::Yaml => "yml",
        }
    }

    fn guess(file_name: &str) -> Result<Self, String> {
        let base_name = Path::new(file_name).file_name().and_then(|name| name.to_str()).unwrap_or(file_name);
        match base_name.rsplit('.').next() {
            Some("json") => Ok(Self::Json),
            Some("yml" | "yaml") => Ok(Self::Yaml),
            _ => Err(format!("cannot detect file format from file path {}", repr_str(file_name))),
        }
    }
}

/// What loading or saving a config file fails with
#[derive(Debug)]
pub enum ConfigError {
    /// The file cannot be read or written
    Io(io::Error),
    /// The content of the file cannot be decoded or parsed
    Other(String),
}

impl fmt::Display for ConfigError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Io(error) => error.fmt(f),
            Self::Other(message) => f.write_str(message),
        }
    }
}

impl std::error::Error for ConfigError {}

pub struct SimpleConfigHandler {
    file_path: PathBuf,
    file_format: FileFormat,
}

impl SimpleConfigHandler {
    /// It is an error if the file format is not given, and the file name does not tell it
    pub fn new(file_name: Option<&str>, file_format: Option<FileFormat>, parent_dir: impl AsRef<Path>) -> Result<Self, String> {
        let (file_name, file_format) = match (file_name, file_format) {
            // default file name example: "config.json"
            (None, file_format) => {
                let file_format = file_format.unwrap_or(FileFormat::DEFAULT);
                (format!("config.{}", file_format.extension()), file_format)
            }
            (Some(file_name), Some(file_format)) => (file_name.to_string(), file_format),
            (Some(file_name), None) => (file_name.to_string(), FileFormat::guess(file_name)?),
        };
        Ok(Self { file_path: parent_dir.as_ref().join(file_name), file_format })
    }

    pub fn file_path(&self) -> &Path {
        &self.file_path
    }

    pub fn load(&self, encoding: &str) -> Result<Value, ConfigError> {
        let data = fs::read(&self.file_path).map_err(ConfigError::Io)?;
        let text = encoding_utils::decode(&data, encoding).map_err(ConfigError::Other)?;
        match self.file_format {
            FileFormat::Json => serde_json::from_str(&text).map_err(|e| ConfigError::Other(e.to_string())),
            FileFormat::Yaml => parse_yaml(&text).map_err(ConfigError::Other),
        }
    }

    pub fn save(&self, data: &Value, encoding: &str) -> Result<(), ConfigError> {
        let text = match self.file_format {
            FileFormat::Json => {
                // config file should be nicely readable, so here come the indent and non-ascii chars
                let mut content = Vec::new();
                let mut serializer =
                    serde_json::Serializer::with_formatter(&mut content, serde_json::ser::PrettyFormatter::with_indent(b"    "));
                data.serialize(&mut serializer).map_err(|e| ConfigError::Other(e.to_string()))?;
                String::from_utf8(content).map_err(|e| ConfigError::Other(e.to_string()))?
            }
            // block style for yaml
            FileFormat::Yaml => serde_yaml_ng::to_string(data).map_err(|e| ConfigError::Other(e.to_string()))?,
        };
        let content = encoding_utils::encode(&text, encoding).map_err(ConfigError::Other)?;
        if let Some(parent) = self.file_path.parent() {
            fs::create_dir_all(parent).map_err(ConfigError::Io)?;
        }
        file_utils::safe_write(&self.file_path, &content).map_err(ConfigError::Io)
    }
}

#[cfg(test)]
mod tests {
    use serde_json::json;

    use super::*;
    use crate::utils::yaml_data_storage::tests::TempDir;

    #[test]
    fn formats() {
        let dir = TempDir::new("simple_config_handler");
        let data = json!({"name": "测试", "list": [1, 2.5, null], "nested": {"flag": true}});

        let json_handler = SimpleConfigHandler::new(None, None, &dir.0).unwrap();
        assert_eq!(json_handler.file_path(), dir.0.join("config.json"));
        assert!(matches!(json_handler.load("utf8"), Err(ConfigError::Io(_))));
        json_handler.save(&data, "utf8").unwrap();
        assert_eq!(json_handler.load("utf8").unwrap(), data);
        let text = fs::read_to_string(dir.0.join("config.json")).unwrap();
        assert!(text.starts_with("{\n    \"name\": \"测试\",\n    \"list\": [\n        1,"), "{text}");

        let yaml_handler = SimpleConfigHandler::new(Some("sub/my.yaml"), None, &dir.0).unwrap();
        yaml_handler.save(&data, "gbk").unwrap();
        assert_eq!(yaml_handler.load("gbk").unwrap(), data);
        assert!(matches!(yaml_handler.load("utf8"), Err(ConfigError::Other(_))));
        assert_eq!(SimpleConfigHandler::new(None, Some(FileFormat::Yaml), &dir.0).unwrap().file_path(), dir.0.join("config.yml"));

        assert_eq!(
            SimpleConfigHandler::new(Some("config.txt"), None, &dir.0).err().unwrap(),
            "cannot detect file format from file path 'config.txt'"
        );
        fs::write(dir.0.join("config.json"), "{oops").unwrap();
        assert!(matches!(json_handler.load("utf8"), Err(ConfigError::Other(_))));
    }
}
