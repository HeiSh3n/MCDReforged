//! Information of a plugin. Port of `mcdreforged/plugin/meta/metadata.py` and `mcdreforged/plugin/meta/schema.py`.

use std::collections::HashMap;
use std::sync::LazyLock;

use indexmap::IndexMap;
use regex::Regex;
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};

use super::version::{Version, VersionRequirement};
use crate::constants::plugin as plugin_constant;
use crate::logging::MCDReforgedLogger;
use crate::minecraft::rtext::{MessageText, RTextBase};
use crate::translation::language_fallback_handler::LanguageFallbackHandler;
use crate::translation::translate_from_dict;
use crate::translation::translation_text::{get_mcdr_language, RTextMCDRTranslation};
use crate::utils::pyformat::{repr_json, repr_str};
use crate::utils::yaml_data_storage::YamlMap;

// --------------------
//   schema.py
// --------------------

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Person {
    /// Name of the person
    pub name: String,
    /// Email of the person
    #[serde(default)]
    pub email: Option<String>,
    /// Homepage of the person
    #[serde(default)]
    pub homepage: Option<String>,
}

impl Person {
    pub fn new(name: impl Into<String>) -> Self {
        Self { name: name.into(), email: None, homepage: None }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Default, Serialize, Deserialize)]
pub struct PluginLinks {
    /// Homepage of the plugin
    #[serde(default)]
    pub homepage: Option<String>,
    /// Source repository of the plugin
    #[serde(default)]
    pub source: Option<String>,
    /// Documentation page of the plugin
    #[serde(default)]
    pub documentation: Option<String>,
    /// Issue page of the plugin
    #[serde(default)]
    pub issues: Option<String>,
}

fn regex(pattern: &str) -> Regex {
    Regex::new(pattern).expect("valid regex")
}

fn join_regex(segment: &str, sep: &str) -> Regex {
    regex(&format!("^({segment})(({sep})({segment}))*$"))
}

static PLUGIN_ID: LazyLock<Regex> = LazyLock::new(|| regex(r"^[a-z][a-z0-9_]{0,63}$"));
static PLUGIN_VERSION: LazyLock<Regex> = LazyLock::new(|| regex(r"^\d+(\.\d+)*(?:[-+][0-9A-Za-z]*(?:\.[0-9A-Za-z]+)*)*$"));
static PLUGIN_VERSION_REQUIREMENT: LazyLock<Regex> =
    LazyLock::new(|| join_regex(r"(?:<=|>=|<|>|==|=|\^|~)?[\dxX*]+(\.[\dxX*]+)*(?:[-+][0-9A-Za-z]*(?:\.[0-9A-Za-z]+)*)*", " "));
static ENTRY_POINT: LazyLock<Regex> = LazyLock::new(|| join_regex(r"[a-z][a-z0-9_]{0,63}[a-zA-Z0-9_-]*", r"\."));

fn py_type_name(value: &Value) -> &'static str {
    match value {
        Value::Null => "NoneType",
        Value::Bool(_) => "bool",
        Value::Number(number) if number.is_f64() => "float",
        Value::Number(_) => "int",
        Value::String(_) => "str",
        Value::Array(_) => "list",
        Value::Object(_) => "dict",
    }
}

/// The validator of the content of `mcdreforged.plugin.json`. Port of `PluginMetadataJsonModel`.
///
/// Upstream validates with pydantic, so the text of the errors is not the same
pub struct PluginMetadataJsonModel;

impl PluginMetadataJsonModel {
    /// Check the fields of the plugin metadata json, and return the fields that the model knows, without the null ones.
    /// The only null field that is kept is `requirements_file`, where a null means that it is disabled
    pub fn validate(data: &Value) -> Result<YamlMap, String> {
        let Value::Object(data) = data else {
            return Err(format!(
                "1 validation error for PluginMetadataJsonModel\n  Input should be an object, found {}",
                py_type_name(data)
            ));
        };
        let mut errors: Vec<String> = Vec::new();
        let mut result = YamlMap::new();
        let mut fail = |field: &str, message: String| errors.push(format!("{field}\n  {message}"));

        let string_check = |value: &Value, pattern: Option<&Regex>| -> Result<(), String> {
            match (value, pattern) {
                (Value::String(text), Some(pattern)) if !pattern.is_match(text) => {
                    Err(format!("String should match pattern '{}', found {}", pattern.as_str(), repr_str(text)))
                }
                (Value::String(_), _) => Ok(()),
                _ => Err(format!("Input should be a valid string, found {}", py_type_name(value))),
            }
        };
        let person_check = |value: &Value| -> Result<(), String> {
            match value {
                Value::String(_) => Ok(()),
                Value::Object(_) => {
                    serde_json::from_value::<Person>(value.clone()).map(drop).map_err(|e| format!("Invalid person: {e}"))
                }
                _ => Err(format!("Input should be a valid string or person, found {}", py_type_name(value))),
            }
        };

        type Check<'a> = &'a dyn Fn(&Value) -> Result<(), String>;
        let id_check: Check = &|value| string_check(value, Some(&PLUGIN_ID));
        let version_check: Check = &|value| string_check(value, Some(&PLUGIN_VERSION));
        let str_check: Check = &|value| string_check(value, None);
        let entrypoint_check: Check = &|value| string_check(value, Some(&ENTRY_POINT));
        let schema_version_check: Check = &|value| match value {
            Value::Number(number) if number.is_i64() || number.is_u64() => Ok(()),
            _ => Err(format!("Input should be a valid integer, found {}", py_type_name(value))),
        };
        let description_check: Check = &|value| match value {
            Value::String(_) => Ok(()),
            Value::Object(translations) if translations.values().all(Value::is_string) => Ok(()),
            _ => Err("Input should be a string, or a mapping from language to string".to_string()),
        };
        let author_check: Check = &|value| match value {
            Value::String(_) => Ok(()),
            Value::Array(names) if names.iter().all(Value::is_string) => Ok(()),
            _ => Err("Input should be a string or a list of string".to_string()),
        };
        let person_list_check: Check = &|value| match value {
            Value::Array(persons) => persons.iter().try_for_each(person_check),
            _ => person_check(value),
        };
        let links_check: Check =
            &|value| serde_json::from_value::<PluginLinks>(value.clone()).map(drop).map_err(|e| format!("Invalid links: {e}"));
        let dependencies_check: Check = &|value| {
            let Value::Object(dependencies) = value else {
                return Err(format!("Input should be a valid dictionary, found {}", py_type_name(value)));
            };
            for (plugin_id, requirement) in dependencies {
                string_check(&Value::String(plugin_id.clone()), Some(&PLUGIN_ID))?;
                string_check(requirement, Some(&PLUGIN_VERSION_REQUIREMENT))?;
            }
            Ok(())
        };
        let resources_check: Check = &|value| match value {
            Value::Array(resources) if resources.iter().all(Value::is_string) => Ok(()),
            _ => Err("Input should be a list of string".to_string()),
        };

        // (field, required, check)
        let fields: [(&str, bool, Check); 16] = [
            ("schema_version", false, schema_version_check),
            ("id", true, id_check),
            ("version", true, version_check),
            ("name", false, str_check),
            ("description", false, description_check),
            ("author", false, author_check),
            ("authors", false, person_list_check),
            ("maintainers", false, person_list_check),
            ("link", false, str_check),
            ("links", false, links_check),
            ("license", false, str_check),
            ("dependencies", false, dependencies_check),
            ("requirements_file", false, str_check),
            ("entrypoint", false, entrypoint_check),
            ("archive_name", false, str_check),
            ("resources", false, resources_check),
        ];
        for (field, required, check) in fields {
            match data.get(field) {
                None if required => fail(field, "Field required".to_string()),
                None => {}
                Some(Value::Null) if required || field == "schema_version" || field == "dependencies" => {
                    fail(field, "Input should not be null".to_string())
                }
                Some(Value::Null) => {
                    if field == "requirements_file" {
                        result.insert(field.to_string(), Value::Null);
                    }
                }
                Some(value) => match check(value) {
                    Ok(()) => drop(result.insert(field.to_string(), value.clone())),
                    Err(message) => fail(field, message),
                },
            }
        }

        if errors.is_empty() {
            Ok(result)
        } else {
            let plural = if errors.len() == 1 { "" } else { "s" };
            Err(format!("{} validation error{plural} for PluginMetadataJsonModel\n{}", errors.len(), errors.join("\n")))
        }
    }
}

// --------------------
//   metadata.py
// --------------------

fn normalize_requirements_file_path(path: &str) -> Result<String, String> {
    let posix_path = path.replace('\\', "/");
    let has_windows_drive = {
        let mut chars = path.chars();
        matches!((chars.next(), chars.next()), (Some(letter), Some(':')) if letter.is_ascii_alphabetic())
    };
    let parts: Vec<&str> = posix_path.split('/').filter(|part| !part.is_empty() && *part != ".").collect();
    if path.contains('\0') || has_windows_drive || posix_path.starts_with('/') || parts.contains(&"..") {
        return Err(format!("requirements_file must be a relative path inside the plugin, found {}", repr_str(path)));
    }
    if parts.is_empty() {
        return Err(format!("requirements_file must be a non-empty file path, found {}", repr_str(path)));
    }
    Ok(parts.join("/"))
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum RequirementsFileMode {
    Auto,
    Disabled,
    Required,
}

impl RequirementsFileMode {
    pub fn value(self) -> &'static str {
        match self {
            Self::Auto => "auto",
            Self::Disabled => "disabled",
            Self::Required => "required",
        }
    }
}

/// The declared handling strategy for a multi-file plugin's Python requirements file
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub struct RequirementsFileSpec {
    mode: RequirementsFileMode,
    path: Option<String>,
}

impl RequirementsFileSpec {
    pub fn mode(&self) -> RequirementsFileMode {
        self.mode
    }

    pub fn path(&self) -> Option<&str> {
        self.path.as_deref()
    }

    pub fn auto() -> Self {
        Self { mode: RequirementsFileMode::Auto, path: Some(plugin_constant::PLUGIN_REQUIREMENTS_FILE.to_string()) }
    }

    pub fn disabled() -> Self {
        Self { mode: RequirementsFileMode::Disabled, path: None }
    }

    /// It is an error if the path is not a relative path inside the plugin
    pub fn required(path: &str) -> Result<Self, String> {
        Ok(Self { mode: RequirementsFileMode::Required, path: Some(normalize_requirements_file_path(path)?) })
    }

    /// `declared`: if the field is given. A given `None` disables it
    pub fn from_declaration(value: Option<&str>, declared: bool) -> Result<Self, String> {
        match (declared, value) {
            (false, _) => Ok(Self::auto()),
            (true, None) => Ok(Self::disabled()),
            (true, Some(path)) => Self::required(path),
        }
    }
}

/// The description of a plugin: a text, or a mapping from language to description
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Description {
    Text(String),
    Translations(IndexMap<String, String>),
}

/// What the metadata is created for: the plugin that this metadata is belonged to
#[derive(Debug, Clone)]
pub struct MetadataOwner {
    /// The `repr()` of the plugin, used in the warnings
    pub plugin_repr: String,
    /// The plugin id to use if the metadata has no valid one
    pub fallback_id: String,
}

/// The metadata of a MCDR plugin
#[derive(Debug, Clone, PartialEq)]
pub struct Metadata {
    /// The id of the plugin. Should match regexp `[a-z][a-z0-9_]{0,63}`
    pub id: String,
    /// The version of the plugin, in a less restrictive semver format
    pub version: Version,
    /// The name of the plugin
    pub name: String,
    /// The description of the plugin
    pub description: Option<Description>,
    /// The authors of the plugin
    pub authors: Option<Vec<Person>>,
    /// The maintainers of the plugin
    pub maintainers: Option<Vec<Person>>,
    /// The links related to the plugin
    pub links: Option<PluginLinks>,
    /// The license of the plugin
    pub license: Option<String>,
    /// The dependencies the plugin relies on: the id of the dependent plugin -> the version requirement of it
    pub dependencies: IndexMap<String, VersionRequirement>,
    /// The definition of the Python requirements file inside the multi-file plugin
    pub requirements_file: RequirementsFileSpec,
    /// The entrypoint module of the plugin. The entrypoint should be import-able
    pub entrypoint: String,
    /// used in MCDR CLI only
    pub archive_name: Option<String>,
    /// used in MCDR CLI only
    pub resources: Option<Vec<String>>,
}

pub static PLUGIN_ID_REGEX_OLD: LazyLock<Regex> = LazyLock::new(|| regex(r"^[a-z0-9_]{1,64}$"));
pub static PLUGIN_ID_REGEX: LazyLock<Regex> = LazyLock::new(|| regex(r"^[a-z][a-z0-9_]{0,63}$"));
pub const FALLBACK_VERSION: &str = "0.0.0";

fn type_error(expected: &str, value: &Value) -> String {
    format!("Except type {expected}, but found type <class '{}'>", py_type_name(value))
}

fn optional_str(data: &YamlMap, key: &str) -> Result<Option<String>, String> {
    match data.get(key) {
        None | Some(Value::Null) => Ok(None),
        Some(Value::String(text)) => Ok(Some(text.clone())),
        Some(other) => Err(type_error("(None, <class 'str'>)", other)),
    }
}

/// What python's `str()` gives
fn py_str(value: &Value) -> String {
    match value {
        Value::String(text) => text.clone(),
        other => repr_json(other),
    }
}

fn normalize_person_list(value: Option<&Value>) -> Result<Vec<Person>, String> {
    let items: Vec<&Value> = match value {
        None | Some(Value::Null) => return Ok(Vec::new()),
        Some(Value::Array(items)) => items.iter().collect(),
        Some(item) => vec![item],
    };
    items
        .into_iter()
        .map(|item| match item {
            Value::String(name) => Ok(Person::new(name)),
            Value::Object(_) => {
                serde_json::from_value::<Person>(item.clone()).map_err(|e| format!("Invalid person {}: {e}", repr_json(item)))
            }
            other => Err(format!("Invalid person item type {}, expected str, dict, or Person", py_type_name(other))),
        })
        .collect()
}

fn normalize_legacy_authors(value: Option<&Value>) -> Result<Vec<Person>, String> {
    match value {
        None | Some(Value::Null) => Ok(Vec::new()),
        Some(Value::String(name)) => Ok(vec![Person::new(name)]),
        Some(Value::Array(names)) => Ok(names.iter().map(|name| Person::new(py_str(name))).collect()),
        Some(other) => Err(type_error("<class 'list'>", other)),
    }
}

impl Metadata {
    /// Create the metadata from the validated content of a `mcdreforged.plugin.json`
    pub fn from_json(data: &Value, owner: Option<&MetadataOwner>) -> Result<Self, String> {
        Self::create(&PluginMetadataJsonModel::validate(data)?, owner)
    }

    /// Create the metadata from a dict with information of the plugin.
    ///
    /// `owner`: the plugin which this metadata is belonged to. With it, a missing or invalid plugin id falls back to the one it gives,
    /// and what is ignored in the metadata gets warned
    pub fn create(data: &YamlMap, owner: Option<&MetadataOwner>) -> Result<Self, String> {
        let plugin_name_text = owner.map_or_else(|| "None".to_string(), |owner| owner.plugin_repr.clone());
        let warn = |message: String| {
            if owner.is_some() {
                MCDReforgedLogger::get().warning(message);
            }
        };

        let id = {
            let use_fallback_id_reason = match data.get("id") {
                Some(Value::String(plugin_id)) if PLUGIN_ID_REGEX.is_match(plugin_id) => None,
                None | Some(Value::Null) => Some(format!("Plugin ID of {plugin_name_text} not found")),
                Some(plugin_id) => Some(format!("Plugin ID {} of {plugin_name_text} is invalid", repr_json(plugin_id))),
            };
            match (use_fallback_id_reason, owner) {
                (None, _) => data["id"].as_str().unwrap_or_default().to_string(),
                (Some(reason), Some(owner)) => {
                    warn(format!("{reason}, use fallback id {} instead", owner.fallback_id));
                    owner.fallback_id.clone()
                }
                (Some(_), None) => return Err("Plugin id not found in metadata".to_string()),
            }
        };

        let name = match data.get("name") {
            None => id.clone(),
            Some(Value::String(name)) => name.clone(),
            Some(other) => return Err(type_error("<class 'str'>", other)),
        };

        let description = match data.get("description") {
            None | Some(Value::Null) => None,
            Some(Value::String(text)) => Some(Description::Text(text.clone())),
            Some(Value::Object(translations)) => Some(Description::Translations(
                translations.iter().map(|(language, text)| (language.clone(), py_str(text))).collect(),
            )),
            Some(other) => return Err(type_error("(None, <class 'str'>, <class 'dict'>)", other)),
        };

        let maintainers = Some(normalize_person_list(data.get("maintainers"))?).filter(|persons| !persons.is_empty());
        let mut authors = normalize_person_list(data.get("authors"))?;
        authors.extend(normalize_legacy_authors(data.get("author"))?);
        let authors = Some(authors).filter(|persons| !persons.is_empty());

        let mut links = match data.get("links") {
            None | Some(Value::Null) => None,
            Some(value @ Value::Object(_)) => {
                Some(serde_json::from_value::<PluginLinks>(value.clone()).map_err(|e| format!("Invalid links: {e}"))?)
            }
            Some(other) => return Err(type_error("(None, <class 'PluginLinks'>)", other)),
        };
        if let Some(legacy_link) = optional_str(data, "link")? {
            let links = links.get_or_insert_with(PluginLinks::default);
            if links.homepage.is_none() {
                links.homepage = Some(legacy_link);
            }
        }

        let fallback_version = || Version::new(FALLBACK_VERSION).expect("valid fallback version");
        let version = match data.get("version") {
            None | Some(Value::Null) => {
                warn(format!("{plugin_name_text} doesn't specific a version, use fallback version {FALLBACK_VERSION}"));
                fallback_version()
            }
            Some(Value::String(version_str)) => Version::parse(version_str, false).unwrap_or_else(|e| {
                warn(format!(
                    "Version {} of {plugin_name_text} is invalid ({e}), ignore and use fallback version instead {FALLBACK_VERSION}",
                    repr_str(version_str)
                ));
                fallback_version()
            }),
            Some(other) => return Err(type_error("<class 'str'>", other)),
        };

        let mut dependencies = IndexMap::new();
        match data.get("dependencies") {
            None => {}
            Some(Value::Object(raw_dependencies)) => {
                for (plugin_id, requirement) in raw_dependencies {
                    let parsed = match requirement {
                        Value::String(requirement) => VersionRequirement::new(requirement).map_err(|e| e.to_string()),
                        other => Err(type_error("<class 'str'>", other)),
                    };
                    match parsed {
                        Ok(requirement) => drop(dependencies.insert(plugin_id.clone(), requirement)),
                        Err(e) => warn(format!(
                            "Dependency \"{plugin_id}: {}\" of {plugin_name_text} is invalid ({e}), ignore",
                            py_str(requirement)
                        )),
                    }
                }
            }
            Some(other) => return Err(type_error("<class 'dict'>", other)),
        }

        let entrypoint = match data.get("entrypoint") {
            None => id.clone(),
            Some(Value::String(entrypoint)) => entrypoint.clone(),
            Some(other) => return Err(type_error("<class 'str'>", other)),
        };
        // entrypoint module should be inside the plugin module
        if entrypoint != id && !entrypoint.starts_with(&format!("{id}.")) {
            return Err(format!("Invalid entry point {} for plugin id {}", repr_str(&entrypoint), repr_str(&id)));
        }

        let resources = match data.get("resources") {
            None => Vec::new(),
            Some(Value::Array(resources)) => resources.iter().map(py_str).collect(),
            Some(other) => return Err(type_error("<class 'list'>", other)),
        };

        let requirements_file = RequirementsFileSpec::from_declaration(
            optional_str(data, "requirements_file")?.as_deref(),
            data.contains_key("requirements_file"),
        )?;

        Ok(Self {
            id,
            version,
            name,
            description,
            authors,
            maintainers,
            links,
            license: optional_str(data, "license")?,
            dependencies,
            requirements_file,
            entrypoint,
            archive_name: optional_str(data, "archive_name")?,
            resources: Some(resources),
        })
    }

    /// The author names of the plugin
    #[deprecated(note = "Use authors instead")]
    pub fn author(&self) -> Option<Vec<String>> {
        self.authors.as_ref().map(|authors| authors.iter().map(|person| person.name.clone()).collect())
    }

    /// The homepage of the plugin
    #[deprecated(note = "Use links instead")]
    pub fn link(&self) -> Option<&str> {
        self.links.as_ref()?.homepage.as_deref()
    }

    /// Return a translated plugin description in str.
    ///
    /// `lang`: Optional, the language to translate to. When not specified it will use the language of MCDR
    pub fn get_description(&self, lang: Option<&str>) -> Option<String> {
        match self.description.as_ref()? {
            Description::Text(text) => Some(text.clone()),
            Description::Translations(translations) => {
                let language = lang.map_or_else(get_mcdr_language, str::to_string);
                let translations: HashMap<String, String> = translations.iter().map(|(k, v)| (k.clone(), v.clone())).collect();
                translate_from_dict(&translations, &language, &LanguageFallbackHandler::auto()).cloned()
            }
        }
    }

    /// Return a translated plugin description as a text component. `None` if there is no description
    pub fn get_description_rtext(&self) -> Option<RTextBase> {
        Some(match self.description.as_ref()? {
            Description::Text(text) => RTextBase::from(text.as_str()),
            Description::Translations(translations) => RTextBase::from(RTextMCDRTranslation::from_translation_dict(
                translations.iter().map(|(language, text)| (language.clone(), MessageText::Str(text.clone()))).collect(),
            )),
        })
    }

    /// Create a dict present of this metadata object
    pub fn to_dict(&self) -> YamlMap {
        let person_list_to_json = |persons: &Option<Vec<Person>>| json!(persons);
        let mut result = YamlMap::new();
        // Fields for all plugins
        result.insert("id".into(), json!(self.id));
        result.insert("version".into(), json!(self.version.to_string()));
        result.insert("name".into(), json!(self.name));
        result.insert(
            "description".into(),
            match &self.description {
                None => Value::Null,
                Some(Description::Text(text)) => json!(text),
                Some(Description::Translations(translations)) => json!(translations),
            },
        );
        result.insert("authors".into(), person_list_to_json(&self.authors));
        result.insert("maintainers".into(), person_list_to_json(&self.maintainers));
        result.insert("links".into(), json!(self.links));
        result.insert("license".into(), json!(self.license));
        result.insert(
            "dependencies".into(),
            Value::Object(
                self.dependencies
                    .iter()
                    .map(|(plugin_id, requirement)| (plugin_id.clone(), json!(requirement.to_string())))
                    .collect(),
            ),
        );
        // Fields for packed plugins
        result.insert("entrypoint".into(), json!(self.entrypoint));
        result.insert("archive_name".into(), json!(self.archive_name));
        result.insert("resources".into(), json!(self.resources));
        match self.requirements_file.mode {
            RequirementsFileMode::Auto => {}
            RequirementsFileMode::Disabled => drop(result.insert("requirements_file".into(), Value::Null)),
            RequirementsFileMode::Required => drop(result.insert("requirements_file".into(), json!(self.requirements_file.path))),
        }
        result
    }
}

#[cfg(test)]
#[allow(deprecated)]
mod tests {
    //! Port of the metadata part of `tests/plugin/test_metadata.py`

    use super::*;

    fn make_json_model(extra: Value) -> Result<Metadata, String> {
        let mut data = json!({"id": "test_plugin", "version": "1.2.3"});
        data.as_object_mut().unwrap().extend(extra.as_object().unwrap().clone());
        Metadata::from_json(&data, None)
    }

    fn dict(value: Value) -> YamlMap {
        value.as_object().unwrap().clone()
    }

    #[test]
    fn sample() {
        let metadata = Metadata::create(
            &dict(json!({
                "id": "example_plugin",
                "version": "1.0.0",
                "name": "Sample Plugin",
                "description": {"en_us": "Sample plugin for MCDR"},
                "author": ["Fallen_Breath"],
                "link": "https://github.com/MCDReforged/MCDReforged",
                "dependencies": {"mcdreforged": ">=1.0.0"},
                "entrypoint": "example_plugin.entry",
                "archive_name": "MyExamplePlugin-v{version}",
                "resources": ["my_resource_folder", "another_resource_file"],
            })),
            None,
        )
        .unwrap();
        assert_eq!(metadata.id, "example_plugin");
        assert_eq!(metadata.version.to_string(), "1.0.0");
        assert_eq!(metadata.get_description(Some("zh_cn")).as_deref(), Some("Sample plugin for MCDR"));
        assert_eq!(metadata.get_description_rtext().unwrap().to_plain_text(), "Sample plugin for MCDR");
        assert_eq!(metadata.author(), Some(vec!["Fallen_Breath".to_string()]));
        assert_eq!(metadata.link(), Some("https://github.com/MCDReforged/MCDReforged"));
        assert!(metadata.dependencies["mcdreforged"].accept_str("2.0.0").unwrap());
        assert_eq!(metadata.resources.as_ref().unwrap().len(), 2);
        assert_eq!(Metadata::create(&metadata.to_dict(), None).unwrap(), metadata);
    }

    #[test]
    fn schema_version_is_only_used_during_parsing() {
        let metadata = make_json_model(json!({})).unwrap();
        assert!(!metadata.to_dict().contains_key("schema_version"));
        make_json_model(json!({"schema_version": plugin_constant::PLUGIN_METADATA_SCHEMA_VERSION})).unwrap();
        make_json_model(json!({"schema_version": plugin_constant::PLUGIN_METADATA_SCHEMA_VERSION + 1})).unwrap();
        assert!(make_json_model(json!({"schema_version": "1"})).is_err());
    }

    #[test]
    fn structured_person_fields_are_normalized_to_lists() {
        let cases = [
            json!("Alice"),
            json!({"name": "Alice", "email": "alice@example.com"}),
            json!(["Alice", {"name": "Bob", "homepage": "https://example.com/bob"}]),
        ];
        for authors in cases {
            let metadata = make_json_model(json!({"authors": authors, "maintainers": authors})).unwrap();
            let expected = if authors.is_array() { 2 } else { 1 };
            assert_eq!(metadata.authors.unwrap().len(), expected);
            assert_eq!(metadata.maintainers.unwrap().len(), expected);
        }
    }

    #[test]
    fn new_metadata_fields_survive_conversion() {
        let metadata = make_json_model(json!({
            "authors": {"name": "Alice", "email": "alice@example.com"},
            "maintainers": ["Bob", {"name": "Carol"}],
            "links": {
                "homepage": "https://example.com",
                "source": "https://example.com/source",
                "documentation": "https://example.com/docs",
                "issues": "https://example.com/issues",
            },
            "license": "LGPL-3.0-only",
            "requirements_file": "config/runtime-requirements.txt",
        }))
        .unwrap();

        assert_eq!(metadata.license.as_deref(), Some("LGPL-3.0-only"));
        assert_eq!(
            Value::Object(metadata.to_dict()),
            json!({
                "id": "test_plugin",
                "version": "1.2.3",
                "name": "test_plugin",
                "description": null,
                "authors": [{"name": "Alice", "email": "alice@example.com", "homepage": null}],
                "maintainers": [
                    {"name": "Bob", "email": null, "homepage": null},
                    {"name": "Carol", "email": null, "homepage": null},
                ],
                "links": {
                    "homepage": "https://example.com",
                    "source": "https://example.com/source",
                    "documentation": "https://example.com/docs",
                    "issues": "https://example.com/issues",
                },
                "license": "LGPL-3.0-only",
                "dependencies": {},
                "requirements_file": "config/runtime-requirements.txt",
                "entrypoint": "test_plugin",
                "archive_name": null,
                "resources": [],
            })
        );
    }

    #[test]
    fn unknown_fields_remain_ignored() {
        let data = json!({"id": "test_plugin", "version": "1.2.3", "unknown_field": {"anything": true}});
        assert!(!PluginMetadataJsonModel::validate(&data).unwrap().contains_key("unknown_field"));
    }

    #[test]
    fn single_file_dict_remains_looser_than_json_model() {
        let metadata = Metadata::create(&dict(json!({"id": "test_plugin", "version": "1.2.3", "author": [123]})), None).unwrap();
        assert_eq!(metadata.author(), Some(vec!["123".to_string()]));
        assert_eq!(metadata.authors, Some(vec![Person::new("123")]));

        assert!(make_json_model(json!({"author": [123]})).is_err());
        let error =
            Metadata::create(&dict(json!({"id": "test_plugin", "version": "1.2.3", "authors": [123]})), None).unwrap_err();
        assert!(error.contains("Invalid person item type int"), "{error}");
    }

    #[test]
    fn legacy_fields_are_merged_into_canonical_runtime_fields() {
        let metadata = make_json_model(json!({
            "author": ["Legacy Alice", "Legacy Bob"],
            "authors": ["New Carol", {"name": "New Dave", "email": "dave@example.com"}],
            "link": "https://legacy.example.com",
            "links": {"source": "https://example.com/source"},
        }))
        .unwrap();

        let names = ["New Carol", "New Dave", "Legacy Alice", "Legacy Bob"].map(str::to_string).to_vec();
        assert_eq!(metadata.authors.as_ref().unwrap().iter().map(|person| person.name.clone()).collect::<Vec<_>>(), names);
        assert_eq!(metadata.author(), Some(names));
        let links = metadata.links.as_ref().unwrap();
        assert_eq!(links.homepage.as_deref(), Some("https://legacy.example.com"));
        assert_eq!(links.source.as_deref(), Some("https://example.com/source"));
        assert_eq!(metadata.link(), Some("https://legacy.example.com"));
        assert!(!metadata.to_dict().contains_key("author") && !metadata.to_dict().contains_key("link"));
    }

    #[test]
    fn new_link_homepage_wins_over_legacy_link() {
        let metadata = make_json_model(json!({
            "link": "https://legacy.example.com",
            "links": {"homepage": "https://new.example.com", "source": "https://example.com/source"},
        }))
        .unwrap();
        assert_eq!(metadata.links.as_ref().unwrap().homepage.as_deref(), Some("https://new.example.com"));
        assert_eq!(metadata.link(), Some("https://new.example.com"));
    }

    #[test]
    fn requirements_file_three_states_round_trip() {
        let cases = [
            (json!({}), RequirementsFileMode::Auto, Some(plugin_constant::PLUGIN_REQUIREMENTS_FILE), None),
            (json!({"requirements_file": null}), RequirementsFileMode::Disabled, None, Some(Value::Null)),
            (
                json!({"requirements_file": "requirements.txt"}),
                RequirementsFileMode::Required,
                Some("requirements.txt"),
                Some(json!("requirements.txt")),
            ),
            (
                json!({"requirements_file": "deps/runtime.txt"}),
                RequirementsFileMode::Required,
                Some("deps/runtime.txt"),
                Some(json!("deps/runtime.txt")),
            ),
        ];
        for (raw, mode, path, dict_value) in cases {
            let metadata = make_json_model(raw).unwrap();
            assert_eq!(metadata.requirements_file.mode(), mode);
            assert_eq!(metadata.requirements_file.path(), path);

            let dumped = metadata.to_dict();
            assert_eq!(dumped.get("requirements_file"), dict_value.as_ref());
            assert_eq!(Metadata::create(&dumped, None).unwrap().requirements_file, metadata.requirements_file);
        }
    }

    #[test]
    fn requirements_file_path_is_normalized() {
        for (raw_path, normalized_path) in
            [("./deps//runtime.txt", "deps/runtime.txt"), (r"deps\runtime.txt", "deps/runtime.txt")]
        {
            let metadata = make_json_model(json!({"requirements_file": raw_path})).unwrap();
            assert_eq!(metadata.requirements_file.path(), Some(normalized_path));
        }
    }

    #[test]
    fn requirements_file_path_must_stay_inside_plugin() {
        let paths = [
            "",
            ".",
            "..",
            "../requirements.txt",
            "deps/../requirements.txt",
            "/requirements.txt",
            r"\requirements.txt",
            r"C:\requirements.txt",
            r"C:requirements.txt",
            r"\\server\share\requirements.txt",
        ];
        for path in paths {
            let error = make_json_model(json!({"requirements_file": path})).unwrap_err();
            assert!(error.contains("requirements_file must be"), "{path:?}: {error}");
        }
    }

    #[test]
    fn json_model_validation() {
        assert!(make_json_model(json!({"id": "Bad-Id"})).unwrap_err().contains("id\n"));
        assert!(make_json_model(json!({"version": "v1"})).is_err());
        assert!(make_json_model(json!({"dependencies": {"other": ">=1.0 <2"}})).is_ok());
        assert!(make_json_model(json!({"dependencies": {"other": "latest"}})).is_err());
        assert!(make_json_model(json!({"entrypoint": "test_plugin.entry"})).is_ok());
        assert!(make_json_model(json!({"entrypoint": "other"})).unwrap_err().contains("Invalid entry point"));
        assert!(make_json_model(json!({"name": null, "entrypoint": null, "resources": null})).is_ok());
        let error = Metadata::from_json(&json!({}), None).unwrap_err();
        assert!(error.starts_with("2 validation errors for PluginMetadataJsonModel"), "{error}");
    }

    #[test]
    fn fallbacks_with_owner() {
        let owner = MetadataOwner { plugin_repr: "SoloPlugin(test.py)".to_string(), fallback_id: "test".to_string() };
        let data = dict(json!({"id": "Not Valid", "version": "nope", "dependencies": {"a": "what", "b": ">=1"}}));
        assert_eq!(Metadata::create(&data, None).unwrap_err(), "Plugin id not found in metadata");
        let metadata = Metadata::create(&data, Some(&owner)).unwrap();
        assert_eq!((metadata.id.as_str(), metadata.name.as_str(), metadata.entrypoint.as_str()), ("test", "test", "test"));
        assert_eq!(metadata.version.to_string(), FALLBACK_VERSION);
        assert_eq!(metadata.dependencies.keys().collect::<Vec<_>>(), ["b"]);
        assert_eq!(metadata.get_description(None), None);
        assert!(metadata.get_description_rtext().is_none());
    }
}
