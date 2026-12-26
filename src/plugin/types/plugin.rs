//! Single plugin. Port of `mcdreforged/plugin/type/plugin.py`, with the interfaces of
//! `mcdreforged/plugin/type/regular_plugin.py` and `mcdreforged/plugin/type/builtin_plugin.py`.

use std::any::Any;
use std::fmt;
use std::path::PathBuf;
use std::sync::{Arc, Mutex, RwLock, Weak};

use super::common::{PluginState, PluginType};
use crate::command::builder::nodes::Literal;
use crate::handler::server_handler::ServerHandler;
use crate::info_reactor::info_filter::InfoFilter;
use crate::logging::DebugOption;
use crate::mcdr_server::ServerHandle;
use crate::plugin::meta::metadata::Metadata;
use crate::plugin::meta::version::Version;
use crate::plugin::plugin_event::{EventArg, EventListener, PluginEvent};
use crate::plugin::plugin_registry::{HelpMessage, PluginRegistry};
use crate::plugin::si::plugin_server_interface::PluginServerInterface;
use crate::utils::exception::{IllegalStateError, MetadataNotSet};
use crate::utils::future::TaskError;
use crate::utils::yaml_data_storage::YamlMap;

pub type PluginRef = Arc<dyn AbstractPlugin>;

/// If the two are the same plugin instance
pub fn same_plugin(a: &PluginRef, b: &PluginRef) -> bool {
    std::ptr::addr_eq(Arc::as_ptr(a), Arc::as_ptr(b))
}

/// What a plugin operation fails with
#[derive(Debug, Clone)]
pub enum PluginError {
    /// The plugin is not in a state that allows the operation
    IllegalState(IllegalStateError),
    /// Port of `RequirementCheckFailure`
    RequirementCheckFailure(String),
    IllegalPluginStructure(String),
    Other(TaskError),
}

impl fmt::Display for PluginError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::IllegalState(error) => error.fmt(f),
            Self::RequirementCheckFailure(message) | Self::IllegalPluginStructure(message) => f.write_str(message),
            Self::Other(error) => error.fmt(f),
        }
    }
}

impl std::error::Error for PluginError {}

impl From<IllegalStateError> for PluginError {
    fn from(error: IllegalStateError) -> Self {
        Self::IllegalState(error)
    }
}

pub type PluginResult<T = ()> = Result<T, PluginError>;

/// What all plugins have
pub struct PluginBase {
    pub mcdr_server: ServerHandle,
    this: Weak<dyn AbstractPlugin>,
    state: Mutex<PluginState>,
    pub plugin_registry: PluginRegistry,
    metadata: RwLock<Option<Arc<Metadata>>>,
    pub server_interface: Arc<PluginServerInterface>,
}

impl PluginBase {
    /// `this`: the plugin that this is the base of. Create the plugin with [`Arc::new_cyclic`] to have it
    pub fn new(mcdr_server: &ServerHandle, this: Weak<dyn AbstractPlugin>) -> Self {
        Self {
            mcdr_server: mcdr_server.clone(),
            this: this.clone(),
            state: Mutex::new(PluginState::Uninitialized),
            plugin_registry: PluginRegistry::default(),
            metadata: RwLock::new(None),
            server_interface: Arc::new(PluginServerInterface::new(mcdr_server.clone(), this)),
        }
    }

    /// The plugin that this is the base of
    pub fn plugin(&self) -> PluginRef {
        self.this.upgrade().expect("the plugin is alive")
    }
}

pub trait AbstractPlugin: Send + Sync + 'static {
    fn base(&self) -> &PluginBase;

    /// The name of the class of the plugin in upstream, like `SoloPlugin`
    fn class_name(&self) -> &'static str;

    fn get_type(&self) -> PluginType;

    fn get_fallback_metadata_id(&self) -> String;

    fn as_any(&self) -> &dyn Any;

    /// The plugin as a regular plugin, if it is one
    fn as_regular(self: Arc<Self>) -> Option<Arc<dyn RegularPlugin>> {
        None
    }

    /// Open a file inside the plugin. Only a plugin that is made of multiple files has files inside
    fn open_bundled_file(&self, _relative_file_path: &str) -> std::io::Result<Box<dyn std::io::Read + Send>> {
        Err(std::io::Error::new(
            std::io::ErrorKind::NotFound,
            format!("Only packed plugin supported this API, found plugin type: {}", self.class_name()),
        ))
    }

    fn create_repr_fields(&self) -> Vec<(&'static str, String)> {
        vec![("state", self.state().to_string())]
    }

    // --------------
    //   Life Cycle
    // --------------

    //  load -> ready -> unload -> remove
    //            ^        /
    //             \      v
    //              reload

    /// The first operation to the plugin, read some basic information
    fn load(&self) -> PluginResult;

    /// The plugin is ready to be fully loaded. It's ready to handle its entrypoint module
    fn ready(&self) -> PluginResult;

    /// Reload the plugin. Notes: invoke [`Self::unload`] before invoking this method
    fn reload(&self) -> PluginResult;

    /// Unload the plugin. Due to plugin unload / reload
    fn unload(&self) -> PluginResult;

    /// The last operation to the plugin. Notes: invoke [`Self::unload`] before invoking this method
    fn remove(&self) -> PluginResult;

    // --------------
    //   Information
    // --------------

    fn is_builtin(&self) -> bool {
        self.get_type() == PluginType::Builtin
    }

    fn is_regular(&self) -> bool {
        !self.is_builtin()
    }

    fn get_metadata(&self) -> Result<Arc<Metadata>, MetadataNotSet> {
        self.base().metadata.read().unwrap().clone().ok_or_else(|| {
            MetadataNotSet(format!("Meta data of plugin {} is not loaded. Plugin state = {}", self.repr(), self.state()))
        })
    }

    fn set_metadata(&self, metadata: Metadata) {
        *self.base().metadata.write().unwrap() = Some(Arc::new(metadata));
        self.base().server_interface.on_plugin_metadata_set();
    }

    /// The id of the plugin, if its metadata has been loaded
    fn try_get_id(&self) -> Option<String> {
        self.base().metadata.read().unwrap().as_ref().map(|metadata| metadata.id.clone())
    }

    /// The id of the plugin. It panics if the metadata of the plugin has not been loaded, see [`Self::try_get_id`]
    fn get_id(&self) -> String {
        self.get_metadata().unwrap_or_else(|e| panic!("{e}")).id.clone()
    }

    /// It panics if the metadata of the plugin has not been loaded
    fn get_version(&self) -> Version {
        self.get_metadata().unwrap_or_else(|e| panic!("{e}")).version.clone()
    }

    /// It panics if the metadata of the plugin has not been loaded
    fn get_meta_name(&self) -> String {
        self.get_metadata().unwrap_or_else(|e| panic!("{e}")).name.clone()
    }

    /// The identifier of the plugin, or its [`Self::repr`] if its metadata has not been loaded
    fn get_name(&self) -> String {
        self.get_identifier().unwrap_or_else(|_| self.repr())
    }

    /// `plugin_id@version`
    fn get_identifier(&self) -> Result<String, MetadataNotSet> {
        self.get_metadata().map(|metadata| format!("{}@{}", metadata.id, metadata.version))
    }

    fn repr(&self) -> String {
        let fields: Vec<String> = self.create_repr_fields().into_iter().map(|(key, value)| format!("{key}={value}")).collect();
        format!("{}({})", self.class_name(), fields.join(", "))
    }

    // ----------------
    //   Plugin State
    // ----------------

    fn state(&self) -> PluginState {
        *self.base().state.lock().unwrap()
    }

    fn set_state(&self, state: PluginState) {
        *self.base().state.lock().unwrap() = state;
    }

    fn in_states(&self, states: &[PluginState]) -> bool {
        states.contains(&self.state())
    }

    fn assert_state(&self, states: &[PluginState], extra_message: Option<&str>) -> Result<(), IllegalStateError> {
        if self.in_states(states) {
            return Ok(());
        }
        let expected: Vec<String> = states.iter().map(ToString::to_string).collect();
        let mut msg =
            format!("{} state assertion failed, excepts [{}] but founded {}.", self.repr(), expected.join(", "), self.state());
        if let Some(extra_message) = extra_message {
            msg.push(' ');
            msg.push_str(extra_message);
        }
        Err(IllegalStateError(msg))
    }

    // -------------------
    //   Plugin Registry
    // -------------------

    fn assert_allow_to_register(&self, target: &str) -> Result<(), IllegalStateError> {
        self.assert_state(
            &[PluginState::Loaded, PluginState::Ready],
            Some(&format!("Only plugin in loaded or ready state is allowed to register {target}")),
        )
    }

    fn register_event_listener(&self, event: &PluginEvent, listener: EventListener) -> Result<(), IllegalStateError> {
        self.assert_allow_to_register("listener")?;
        let message = format!("{listener} is registered for {event}");
        self.base().plugin_registry.register_event_listener(&event.id, listener);
        self.base().mcdr_server.get().logger.mdebug(message, Some(DebugOption::Plugin));
        Ok(())
    }

    fn register_command(&self, node: Literal, allow_duplicates: bool) -> Result<(), IllegalStateError> {
        self.assert_allow_to_register("command")?;
        let message = format!("{} registered command with root node {}", self.get_name(), *node);
        self.base().plugin_registry.register_command(self.base().plugin(), node, allow_duplicates);
        self.base().mcdr_server.get().logger.mdebug(message, Some(DebugOption::Plugin));
        Ok(())
    }

    fn register_help_message(&self, help_message: HelpMessage) -> Result<(), IllegalStateError> {
        self.assert_allow_to_register("help message")?;
        let message = format!("{} registered help message {help_message}", self.get_name());
        self.base().plugin_registry.register_help_message(help_message);
        self.base().mcdr_server.get().logger.mdebug(message, Some(DebugOption::Plugin));
        Ok(())
    }

    /// It is an error as well if the mapping is not a valid translation mapping
    fn register_translation(&self, language: &str, mapping: &YamlMap) -> Result<(), IllegalStateError> {
        self.assert_allow_to_register("translation")?;
        let server = self.base().mcdr_server.get();
        self.base()
            .plugin_registry
            .register_translation(language, mapping, &server.plugin_manager.registry_storage)
            .map_err(IllegalStateError)?;
        server.logger.mdebug(
            format!("{} registered translation for {language} with at least {} entries", self.get_name(), mapping.len()),
            Some(DebugOption::Plugin),
        );
        Ok(())
    }

    fn register_server_handler(&self, server_handler: Arc<dyn ServerHandler>) -> Result<(), IllegalStateError> {
        self.assert_allow_to_register("server_handler")?;
        self.base().plugin_registry.register_server_handler(server_handler);
        Ok(())
    }

    fn register_info_filter(&self, info_filter: Arc<dyn InfoFilter>) -> Result<(), IllegalStateError> {
        self.assert_allow_to_register("info_filter")?;
        self.base().plugin_registry.register_info_filter(self.base().plugin(), info_filter);
        Ok(())
    }

    // -------------------
    //    Plugin Events
    // -------------------

    /// Directly dispatch an event towards this plugin.
    /// Not suggested to invoke directly in general case since it doesn't have priority control
    fn receive_event(&self, event: &PluginEvent, args: &[EventArg]) -> Result<(), IllegalStateError> {
        self.assert_state(&[PluginState::Ready], Some("Only plugin in READY state is allowed to receive events"))?;
        let server = self.base().mcdr_server.get();
        server.logger.mdebug(format!("{} directly received {event}", self.get_name()), Some(DebugOption::Plugin));
        for listener in self.base().plugin_registry.get_event_listeners(&event.id) {
            if let Err(e) = server.plugin_manager.trigger_listener(&listener, args).result(None) {
                server.logger.exception(
                    format!("Direct listener triggering failed, plugin {}, event {event}, listener {listener}", self.get_name()),
                    e,
                );
            }
        }
        Ok(())
    }
}

impl fmt::Display for dyn AbstractPlugin {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.get_name())
    }
}

impl fmt::Debug for dyn AbstractPlugin {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.repr())
    }
}

/// The entrypoint module instance of a regular plugin, which is a python module
pub type ModuleInstance = Arc<dyn Any + Send + Sync>;

/// A plugin that is loaded from a file or a directory: what is not a builtin plugin.
/// Port of the interface of `RegularPlugin`
pub trait RegularPlugin: AbstractPlugin {
    /// The path of the file or the directory of the plugin
    fn file_path(&self) -> PathBuf;

    fn file_exists(&self) -> bool;

    /// If the plugin file has been changed since the plugin was loaded
    fn file_changed(&self) -> bool;

    fn entry_module_instance(&self) -> Option<ModuleInstance>;

    /// The entry module instance of the plugin before the last reload
    fn old_entry_module_instance(&self) -> Option<ModuleInstance>;

    /// The sha256 of the file of the plugin, as hex. `None` if the file cannot be read. It is for the packed plugins
    fn get_file_sha256(&self) -> Option<String> {
        let content = std::fs::read(self.file_path()).ok()?;
        Some(crate::plugin::installer::downloader::sha256_hex(&content))
    }

    /// Let go of the file of the plugin, so that it can be moved away
    fn release_file_occupation(&self) {}
}

impl fmt::Display for dyn RegularPlugin {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.get_name())
    }
}
