//! The plugins that are python code. Port of `mcdreforged/plugin/type/`: `regular_plugin.py`, `solo_plugin.py`,
//! `multi_file_plugin.py`, `packed_plugin.py` and `directory_plugin.py`.
//!
//! The classes of upstream are one struct here, with the type of the plugin in it

use std::any::Any;
use std::fs;
use std::io::{self, Cursor, Read};
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex, Weak};
use std::time::{SystemTime, UNIX_EPOCH};

use pyo3::exceptions::PyTypeError;
use pyo3::prelude::*;
use serde_json::Value;
use zip::result::ZipError;
use zip::ZipArchive;

use super::convert::py_to_value;
use super::runtime::{helper, ContextGuard};
use super::server_interface::{event_listener, release_plugin};
use super::PythonError;
use crate::constants::plugin as plugin_constant;
use crate::logging::{DebugOption, MCDReforgedLogger};
use crate::mcdr_server::ServerHandle;
use crate::plugin::installer::downloader::sha256_hex;
use crate::plugin::meta::metadata::{Metadata, MetadataOwner, RequirementsFileMode};
use crate::plugin::plugin_event::{EventListener, MCDRPluginEvents, PluginEvent};
use crate::plugin::plugin_manager::PluginManager;
use crate::plugin::plugin_registry::DEFAULT_LISTENER_PRIORITY;
use crate::plugin::types::common::{PluginState, PluginType};
use crate::plugin::types::plugin::{AbstractPlugin, ModuleInstance, PluginBase, PluginError, PluginResult, RegularPlugin};
use crate::utils::exception::IllegalStateError;
use crate::utils::future::task_error;
use crate::utils::{os_utils, string_utils};

type Zip = ZipArchive<Cursor<Vec<u8>>>;

fn other(error: impl std::fmt::Display) -> PluginError {
    PluginError::Other(task_error(error.to_string()))
}

fn python_error(error: PyErr) -> PluginError {
    PluginError::Other(Arc::new(PythonError(error)))
}

/// Port of `LinkedDirectoryPluginJsonModel`
struct LinkedDirectoryPluginMeta {
    /// The path to a directory where the actual directory plugin is to be loaded
    target: PathBuf,
    /// Skip package legality checks
    skip_package_legality_check: bool,
}

impl LinkedDirectoryPluginMeta {
    fn read(link_file: &Path) -> Result<Self, String> {
        let invalid = |message: &str| format!("Invalid linked directory plugin file {}: {message}", link_file.display());
        let content = fs::read(link_file).map_err(|error| invalid(&error.to_string()))?;
        let data: Value = serde_json::from_slice(&content).map_err(|error| invalid(&error.to_string()))?;
        let target = data.get("target").and_then(Value::as_str).ok_or_else(|| invalid("field target should be a string"))?;
        let skip_package_legality_check = match data.get("skip_package_legality_check") {
            None => false,
            Some(Value::Bool(value)) => *value,
            Some(_) => return Err(invalid("field skip_package_legality_check should be a bool")),
        };
        Ok(Self { target: PathBuf::from(target), skip_package_legality_check })
    }
}

/// The names of what is in the zip file
fn zip_file_names(zip_file: &Zip) -> io::Result<Vec<String>> {
    zip_file.file_names().map(|name| Ok(name.map_err(io::Error::other)?.into_owned())).collect()
}

/// If the name of a python file at the root of a plugin is one that can be imported: `^[A-Za-z_](?!_)[A-Za-z0-9_]*$`
fn is_importable_file_stem(stem: &str) -> bool {
    let bytes = stem.as_bytes();
    let first_ok = bytes.first().is_some_and(|c| c.is_ascii_alphabetic() || *c == b'_');
    first_ok && bytes.get(1) != Some(&b'_') && bytes.iter().all(|c| c.is_ascii_alphanumeric() || *c == b'_')
}

/// A plugin of python: a solo plugin, a packed plugin, a directory plugin or a linked directory plugin
pub struct PythonPlugin {
    base: PluginBase,
    plugin_type: PluginType,
    file_path: PathBuf,
    file_modify_time: Mutex<Option<SystemTime>>,
    entry_module_instance: Mutex<Option<Arc<Py<PyAny>>>>,
    old_entry_module_instance: Mutex<Option<Arc<Py<PyAny>>>>,
    /// What gets registered while the plugin is being loaded. It is registered when the plugin is ready
    decorated_event_listeners: Mutex<Vec<(PluginEvent, EventListener)>>,
    /// The content of the file of a packed plugin
    zip_file_cache: Mutex<Option<Zip>>,
    file_sha256: Mutex<Option<String>>,
    /// What the link file of a linked directory plugin says
    link: Mutex<Option<LinkedDirectoryPluginMeta>>,
}

impl PythonPlugin {
    pub fn create(mcdr_server: &ServerHandle, file_path: &Path, plugin_type: PluginType) -> PluginResult<Arc<Self>> {
        let link = match plugin_type {
            PluginType::LinkedDirectory => Some(LinkedDirectoryPluginMeta::read(&Self::link_file_of(file_path)).map_err(other)?),
            _ => None,
        };
        Ok(Arc::new_cyclic(|this: &Weak<Self>| Self {
            base: PluginBase::new(mcdr_server, this.clone()),
            plugin_type,
            file_path: file_path.to_path_buf(),
            file_modify_time: Mutex::new(None),
            entry_module_instance: Mutex::new(None),
            old_entry_module_instance: Mutex::new(None),
            decorated_event_listeners: Mutex::default(),
            zip_file_cache: Mutex::new(None),
            file_sha256: Mutex::new(None),
            link: Mutex::new(link),
        }))
    }

    fn link_file_of(file_path: &Path) -> PathBuf {
        file_path.join(plugin_constant::LINK_DIRECTORY_PLUGIN_FILE_NAME)
    }

    fn logger(&self) -> MCDReforgedLogger {
        self.base.mcdr_server.get().logger.clone()
    }

    fn is_solo(&self) -> bool {
        self.plugin_type == PluginType::Solo
    }

    fn is_packed(&self) -> bool {
        self.plugin_type == PluginType::Packed
    }

    fn is_directory(&self) -> bool {
        matches!(self.plugin_type, PluginType::Directory | PluginType::LinkedDirectory)
    }

    fn link_target(&self) -> Option<PathBuf> {
        self.link.lock().unwrap().as_ref().map(|link| link.target.clone())
    }

    /// Where the files of a multi file plugin are
    fn file_root(&self) -> PathBuf {
        self.link_target().unwrap_or_else(|| self.file_path.clone())
    }

    fn module_search_path(&self) -> String {
        self.file_root().display().to_string()
    }

    /// The name of the module of a solo plugin
    fn solo_module_name(&self) -> String {
        format!("MCDR_SOLO_PLUGIN@{}", self.file_path.display())
    }

    fn calculate_file_modify_time(&self) -> Option<SystemTime> {
        if self.is_directory() || !self.file_exists() {
            return None;
        }
        fs::metadata(&self.file_path).and_then(|metadata| metadata.modified()).ok()
    }

    fn pretty_file_modify_time(&self) -> String {
        let Some(modify_time) = *self.file_modify_time.lock().unwrap() else {
            return "None".to_string();
        };
        let timestamp = modify_time.duration_since(UNIX_EPOCH).map(|duration| duration.as_secs_f64()).unwrap_or_default();
        os_utils::format_time("%Y-%m-%d %H:%M:%S", timestamp).unwrap_or_else(|| timestamp.to_string())
    }

    // ---------------------------
    //   The files of the plugin
    // ---------------------------

    fn with_zip<T>(&self, func: impl FnOnce(&mut Zip) -> io::Result<T>) -> io::Result<T> {
        let mut cache = self.zip_file_cache.lock().unwrap();
        if cache.is_none() {
            *cache = Some(ZipArchive::new(Cursor::new(fs::read(&self.file_path)?)).map_err(io::Error::other)?);
        }
        func(cache.as_mut().expect("it is there now"))
    }

    /// Read a file of a multi file plugin
    fn open_file(&self, file_path: &str) -> io::Result<Vec<u8>> {
        if !self.is_packed() {
            return fs::read(self.file_root().join(file_path));
        }
        self.with_zip(|zip_file| {
            let mut content = Vec::new();
            match zip_file.by_name(&file_path.replace('\\', "/")) {
                Ok(mut file) => file.read_to_end(&mut content)?,
                Err(ZipError::FileNotFound) => return Err(io::Error::new(io::ErrorKind::NotFound, file_path.to_string())),
                Err(error) => return Err(io::Error::other(error)),
            };
            Ok(content)
        })
    }

    /// The names of what is in a directory of a multi file plugin
    fn list_directory(&self, directory_name: &str) -> io::Result<Vec<String>> {
        if !self.is_packed() {
            let entries = fs::read_dir(self.file_root().join(directory_name))?;
            return entries.map(|entry| Ok(entry?.file_name().to_string_lossy().into_owned())).collect();
        }
        let directory_name = format!("{}/", directory_name.replace('\\', "/").trim_end_matches('/'));
        self.with_zip(|zip_file| {
            let names = zip_file_names(zip_file)?;
            let names = names.iter().filter_map(|name| {
                let file_name = name.strip_prefix(&directory_name)?;
                (!file_name.is_empty() && !file_name.trim_end_matches('/').contains('/')).then(|| file_name.to_string())
            });
            Ok(names.collect())
        })
    }

    fn check_dir_legality(&self) -> PluginResult {
        let plugin_id = self.get_id();
        let illegal = |message: String| Err(PluginError::IllegalPluginStructure(message));
        if self.is_packed() {
            let names = self.with_zip(|zip_file| zip_file_names(zip_file)).map_err(other)?;
            for file_name in &names {
                let name = file_name.trim_end_matches('/');
                if name.contains('/') {
                    continue; // not at root
                }
                if file_name.ends_with('/') {
                    let is_module = names.contains(&format!("{name}/__init__.py"));
                    if is_module && name != plugin_id {
                        return illegal(format!("Packed plugin cannot contain other package: found package {name}"));
                    }
                } else if let Some(module_name) = name.strip_suffix(".py") {
                    if module_name != plugin_id && is_importable_file_stem(module_name) {
                        return illegal(format!(
                            "Packed plugin cannot contain other module: found module {module_name} at {name}"
                        ));
                    }
                }
            }
            return Ok(());
        }

        if self.link.lock().unwrap().as_ref().is_some_and(|link| link.skip_package_legality_check) {
            return Ok(());
        }
        let file_root = self.file_root();
        for entry in fs::read_dir(&file_root).map_err(other)? {
            let path = entry.map_err(other)?.path();
            let name = path.file_name().unwrap_or_default().to_string_lossy().into_owned();
            if path.is_dir() {
                let is_module = path.join("__init__.py").is_file();
                if is_module && name != plugin_id {
                    return illegal(format!(
                        "Directory plugin cannot contain other package: found package {name} at {}",
                        path.display()
                    ));
                }
            } else if let Some(stem) = name.strip_suffix(".py") {
                if stem != plugin_id && is_importable_file_stem(stem) {
                    return illegal(format!(
                        "Directory plugin cannot contain other module: found module {stem} at {}",
                        path.display()
                    ));
                }
            }
        }
        Ok(())
    }

    fn check_requirements(&self) -> PluginResult {
        let metadata = self.get_metadata().map_err(other)?;
        let requirements_file = &metadata.requirements_file;
        let (mode, Some(requirements_path)) = (requirements_file.mode(), requirements_file.path()) else {
            return Ok(());
        };
        if mode == RequirementsFileMode::Disabled {
            return Ok(());
        }
        let content = match self.open_file(requirements_path) {
            Ok(content) => content,
            Err(error) if error.kind() == io::ErrorKind::NotFound => {
                if mode == RequirementsFileMode::Auto {
                    return Ok(());
                }
                let message = format!("Requirements file {requirements_path} not found");
                return Err(PluginError::IllegalPluginStructure(message));
            }
            Err(error) => return Err(other(error)),
        };
        let requirements = String::from_utf8(content).map_err(other)?;
        let (failure, warnings) = Python::attach(|py| -> PyResult<(Option<String>, Vec<String>)> {
            helper(py)?.call_method1("check_requirements", (requirements,))?.extract()
        })
        .map_err(python_error)?;
        for warning in warnings {
            self.logger().warning(warning);
        }
        failure.map_or(Ok(()), |message| Err(PluginError::RequirementCheckFailure(message)))
    }

    // ---------------------
    //   The entry module
    // ---------------------

    fn import_entrypoint_module(&self, py: Python<'_>) -> PyResult<Py<PyAny>> {
        let helper = helper(py)?;
        if self.is_solo() {
            if !self.file_path.is_file() {
                let message = format!("Source path {} of {} is not a file", self.file_path.display(), self.get_name());
                return Err(PyTypeError::new_err(message));
            }
            let module = helper.call_method1("import_solo", (self.solo_module_name(), self.file_path.display().to_string()))?;
            return Ok(module.unbind());
        }

        let metadata = self.get_metadata().map_err(|error| PyTypeError::new_err(error.0))?;
        let module = helper.call_method1("import_entrypoint", (metadata.entrypoint.as_str(),))?;
        let module_file: Option<String> = module.getattr("__file__").and_then(|file| file.extract()).unwrap_or(None);
        let logger = self.logger();
        match module_file {
            Some(module_file) => {
                let absolute = |path: &Path| std::path::absolute(path).unwrap_or_else(|_| path.to_path_buf());
                let (module_path, file_root) = (absolute(Path::new(&module_file)), absolute(&self.file_root()));
                if !module_path.starts_with(&file_root) {
                    let name = self.get_name();
                    logger.warning(format!("Suspicious entrypoint module path for plugin {name}, package name conflict?"));
                    logger.warning(format!("- Plugin file root: {}", file_root.display()));
                    logger.warning(format!("- Loaded entrypoint path: {}", module_path.display()));
                }
            }
            None => logger.warning(format!(
                "Suspicious entrypoint module {} for plugin {}, it may be an implicit package?",
                module.getattr("__name__")?.str()?,
                self.get_name()
            )),
        }
        Ok(module.unbind())
    }

    fn load_entry_instance(&self) -> PluginResult {
        if self.is_packed() {
            *self.file_sha256.lock().unwrap() = fs::read(&self.file_path).ok().map(|content| sha256_hex(&content));
        }
        let old = self.entry_module_instance.lock().unwrap().clone();
        *self.old_entry_module_instance.lock().unwrap() = old;
        let module = PluginManager::with_plugin_context(&self.base.plugin(), || {
            Python::attach(|py| {
                let _context = ContextGuard::enter(py)?;
                self.import_entrypoint_module(py)
            })
        });
        *self.entry_module_instance.lock().unwrap() = Some(Arc::new(module.map_err(python_error)?));
        Ok(())
    }

    fn register_default_listeners(&self) -> PluginResult {
        let module = self.entry_module_instance.lock().unwrap().clone();
        let mut listeners = Python::attach(|py| -> PyResult<Vec<(PluginEvent, EventListener)>> {
            let mut listeners = Vec::new();
            let Some(module) = &module else { return Ok(listeners) };
            for event in MCDRPluginEvents::get_event_list() {
                let Some(method_name) = event.default_method_name() else { continue };
                if let Ok(func) = module.bind(py).getattr(method_name) {
                    if func.is_callable() {
                        listeners.push((event, event_listener(self.base.plugin(), &func, DEFAULT_LISTENER_PRIORITY)?));
                    }
                }
            }
            Ok(listeners)
        })
        .map_err(python_error)?;
        listeners.append(&mut self.decorated_event_listeners.lock().unwrap());
        for (event, listener) in listeners {
            self.register_event_listener(&event, listener)?;
        }
        Ok(())
    }

    fn register_default_translation(&self) {
        let Ok(file_list) = self.list_directory(plugin_constant::PLUGIN_TRANSLATION_FILES_PATH) else {
            return;
        };
        for file_name in file_list {
            let file_path = Path::new(plugin_constant::PLUGIN_TRANSLATION_FILES_PATH).join(&file_name).display().to_string();
            let load = || -> Result<(), String> {
                let (language, file_extension) = file_name.rsplit_once('.').ok_or("not enough values to unpack")?;
                let content = self.open_file(&file_path).map_err(|error| error.to_string())?;
                let translations: Value = match file_extension {
                    "json" => serde_json::from_slice(&content).map_err(|error| error.to_string())?,
                    "yml" | "yaml" => serde_yaml_ng::from_slice(&content).map_err(|error| error.to_string())?,
                    _ => {
                        let message = format!("Skipping unknown translation file {file_path} in {}", self.repr());
                        self.logger().mdebug(message, Some(DebugOption::Plugin));
                        return Ok(());
                    }
                };
                let Value::Object(translations) = translations else {
                    return Err("the translation file should be a mapping".to_string());
                };
                self.register_translation(language, &translations).map_err(|error| error.0)
            };
            if let Err(error) = load() {
                let message = format!("Fail to load default translation from file {file_path} in {}", self.repr());
                self.logger().exception(message, task_error(error));
            }
        }
    }

    // --------------
    //   Life Cycle
    // --------------

    fn reset(&self) {
        *self.file_modify_time.lock().unwrap() = self.calculate_file_modify_time();
        self.base.plugin_registry.clear();
        self.base.server_interface.reset_on_load();
        self.decorated_event_listeners.lock().unwrap().clear();
        *self.zip_file_cache.lock().unwrap() = None;
    }

    fn metadata_owner(&self) -> MetadataOwner {
        MetadataOwner { plugin_repr: self.repr(), fallback_id: self.get_fallback_metadata_id() }
    }

    fn on_load(&self) -> PluginResult {
        if self.plugin_type == PluginType::LinkedDirectory {
            let link = LinkedDirectoryPluginMeta::read(&Self::link_file_of(&self.file_path)).map_err(other)?;
            *self.link.lock().unwrap() = Some(link);
        }
        self.reset();

        if self.is_solo() {
            self.load_entry_instance()?;
            let module = self.entry_module_instance.lock().unwrap().clone().expect("the entry module is loaded");
            let meta_dict = Python::attach(|py| match module.bind(py).getattr("PLUGIN_METADATA") {
                Ok(meta_dict) => py_to_value(&meta_dict),
                Err(_) => Ok(Value::Object(Default::default())),
            })
            .map_err(python_error)?;
            let Value::Object(meta_dict) = meta_dict else {
                return Err(other("PLUGIN_METADATA should be a dict"));
            };
            self.set_metadata(Metadata::create(&meta_dict, Some(&self.metadata_owner())).map_err(other)?);
            return Ok(());
        }

        let meta_json_buf = self.open_file(plugin_constant::PLUGIN_META_FILE).map_err(|error| match error.kind() {
            io::ErrorKind::NotFound => {
                PluginError::IllegalPluginStructure(format!("Metadata file {} not found", plugin_constant::PLUGIN_META_FILE))
            }
            _ => other(error),
        })?;
        let data: Value = serde_json::from_slice(&meta_json_buf).map_err(other)?;
        let metadata = Metadata::from_json(&data, Some(&self.metadata_owner())).map_err(other)?;
        let latest_schema_version = u64::from(plugin_constant::PLUGIN_METADATA_SCHEMA_VERSION);
        if let Some(schema_version) = data.get("schema_version").and_then(Value::as_u64).filter(|v| *v > latest_schema_version) {
            self.logger().warning(format!(
                "Plugin metadata schema version {schema_version} is newer than the latest supported version {latest_schema_version}, parsing known fields only"
            ));
        }
        self.set_metadata(metadata);
        self.check_requirements()?;
        self.check_dir_legality()
    }

    fn do_load(&self) -> PluginResult {
        self.set_state(PluginState::Loading);
        self.on_load()?;
        self.set_state(PluginState::Loaded);
        Ok(())
    }

    fn on_ready(&self) -> PluginResult {
        if self.is_solo() {
            return self.register_default_listeners();
        }
        let search_path = self.module_search_path();
        Python::attach(|py| helper(py)?.call_method1("add_search_path", (search_path,)).map(drop)).map_err(python_error)?;
        match self.load_entry_instance() {
            Err(error) => self.logger().exception(format!("Fail to load the entry point of {}", self.get_name()), error),
            Ok(()) => self.register_default_listeners()?,
        }
        self.register_default_translation();
        Ok(())
    }

    fn on_unload(&self) {
        let logger = self.logger();
        // the modules of the plugin
        let own_modules = match self.is_solo() {
            true => Some((self.solo_module_name(), false)),
            false => self.try_get_id().map(|plugin_id| (plugin_id, true)),
        };
        let search_path = self.module_search_path();
        let result = Python::attach(|py| -> PyResult<()> {
            let helper = helper(py)?;
            if let Some(own_modules) = own_modules {
                let (ok_list, failed_list): (Vec<String>, Vec<String>) =
                    helper.call_method1("remove_modules", own_modules)?.extract()?;
                let message = format!(
                    "Removed plugin-own modules for {} for unload, ok: {ok_list:?}, failed: {failed_list:?}",
                    self.repr()
                );
                logger.mdebug(message, Some(DebugOption::Plugin));
            }
            if !self.is_solo() && !helper.call_method1("remove_search_path", (search_path.as_str(),))?.is_truthy()? {
                logger.debug(format!("Fail to remove path {search_path:?} in sys.path for {}", self.get_name()));
            }
            if self.is_packed() {
                helper.call_method1("clean_zip_caches", (self.file_path.display().to_string(), search_path.as_str()))?;
            }
            Ok(())
        });
        if let Err(error) = result {
            logger.exception(format!("Fail to clean the python modules of {}", self.get_name()), PythonError(error));
        }
        if self.is_packed() {
            self.release_file_occupation();
        }
        // the python objects that are kept for the plugin
        if let Some(plugin_id) = self.try_get_id() {
            release_plugin(&plugin_id);
        }
    }
}

impl AbstractPlugin for PythonPlugin {
    fn base(&self) -> &PluginBase {
        &self.base
    }

    fn class_name(&self) -> &'static str {
        match self.plugin_type {
            PluginType::Solo => "SoloPlugin",
            PluginType::Packed => "PackedPlugin",
            PluginType::LinkedDirectory => "LinkedDirectoryPlugin",
            _ => "DirectoryPlugin",
        }
    }

    fn get_type(&self) -> PluginType {
        self.plugin_type
    }

    fn get_fallback_metadata_id(&self) -> String {
        let file_name = self.file_path.file_name().unwrap_or_default().to_string_lossy().to_lowercase();
        let file_name = string_utils::remove_suffix(&file_name, plugin_constant::SOLO_PLUGIN_FILE_SUFFIX);
        file_name.chars().map(|c| if c.is_ascii_lowercase() || c.is_ascii_digit() { c } else { '_' }).collect()
    }

    fn as_any(&self) -> &dyn Any {
        self
    }

    fn as_regular(self: Arc<Self>) -> Option<Arc<dyn RegularPlugin>> {
        Some(self)
    }

    fn open_bundled_file(&self, relative_file_path: &str) -> io::Result<Box<dyn Read + Send>> {
        if self.is_solo() {
            let message = format!("Only packed plugin supported this API, found plugin type: {}", self.class_name());
            return Err(io::Error::new(io::ErrorKind::NotFound, message));
        }
        Ok(Box::new(Cursor::new(self.open_file(relative_file_path)?)))
    }

    fn create_repr_fields(&self) -> Vec<(&'static str, String)> {
        let mut fields =
            vec![("state", self.state().to_string()), ("path", format!("{:?}", self.file_path.display().to_string()))];
        if let Some(target) = self.link_target() {
            fields.push(("target", format!("{:?}", target.display().to_string())));
        }
        fields
    }

    fn load(&self) -> PluginResult {
        self.assert_state(&[PluginState::Uninitialized], None)?;
        self.do_load()?;
        let message = format!(
            "{} {} loaded from {}, file modify time = {}",
            self.class_name(),
            self.get_name(),
            self.file_path.display(),
            self.pretty_file_modify_time()
        );
        self.logger().mdebug(message, Some(DebugOption::Plugin));
        Ok(())
    }

    fn ready(&self) -> PluginResult {
        self.assert_state(&[PluginState::Loaded], None)?;
        self.on_ready()?;
        self.set_state(PluginState::Ready);
        Ok(())
    }

    fn reload(&self) -> PluginResult {
        self.assert_state(&[PluginState::Unloading], None)?;
        self.do_load()?;
        let message =
            format!("{} {} reloaded, file modify time = {}", self.class_name(), self.get_name(), self.pretty_file_modify_time());
        self.logger().debug(message);
        Ok(())
    }

    fn unload(&self) -> PluginResult {
        self.assert_state(&[PluginState::Loading, PluginState::Loaded, PluginState::Ready], None)?;
        self.on_unload();
        self.set_state(PluginState::Unloading);
        Ok(())
    }

    fn remove(&self) -> PluginResult {
        self.assert_state(&[PluginState::Unloading], None)?;
        self.set_state(PluginState::Unloaded);
        Ok(())
    }

    /// What a plugin registers while it is being loaded, with the decorator, is registered when it is ready
    fn register_event_listener(&self, event: &PluginEvent, listener: EventListener) -> Result<(), IllegalStateError> {
        if self.in_states(&[PluginState::Loading]) {
            self.decorated_event_listeners.lock().unwrap().push((event.clone(), listener));
            return Ok(());
        }
        self.assert_allow_to_register("listener")?;
        let message = format!("{listener} is registered for {event}");
        self.base.plugin_registry.register_event_listener(&event.id, listener);
        self.logger().mdebug(message, Some(DebugOption::Plugin));
        Ok(())
    }
}

impl RegularPlugin for PythonPlugin {
    fn file_path(&self) -> PathBuf {
        self.file_path.clone()
    }

    fn file_exists(&self) -> bool {
        match self.plugin_type {
            PluginType::Directory => self.file_path.is_dir(),
            PluginType::LinkedDirectory => Self::link_file_of(&self.file_path).is_file() && self.file_root().is_dir(),
            _ => self.file_path.is_file(),
        }
    }

    fn file_changed(&self) -> bool {
        self.is_directory() || self.calculate_file_modify_time() != *self.file_modify_time.lock().unwrap()
    }

    fn entry_module_instance(&self) -> Option<ModuleInstance> {
        self.entry_module_instance.lock().unwrap().clone().map(|module| module as ModuleInstance)
    }

    fn old_entry_module_instance(&self) -> Option<ModuleInstance> {
        self.old_entry_module_instance.lock().unwrap().clone().map(|module| module as ModuleInstance)
    }

    fn get_file_sha256(&self) -> Option<String> {
        let cached = self.file_sha256.lock().unwrap().clone();
        cached.or_else(|| fs::read(&self.file_path).ok().map(|content| sha256_hex(&content)))
    }

    fn release_file_occupation(&self) {
        *self.zip_file_cache.lock().unwrap() = None;
        let result = Python::attach(|py| helper(py)?.call_method0("release_file_occupation").map(drop));
        if let Err(error) = result {
            self.logger().exception("Fail to clean the importlib internal path cache", PythonError(error));
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn importable_file_stems() {
        for stem in ["a", "my_plugin", "_x", "A1"] {
            assert!(is_importable_file_stem(stem), "{stem}");
        }
        for stem in ["", "1a", "__main__", "a-b", "a.b", "__init__"] {
            assert!(!is_importable_file_stem(stem), "{stem}");
        }
    }
}
