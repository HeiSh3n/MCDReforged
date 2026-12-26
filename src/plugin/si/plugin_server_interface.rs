//! Port of `mcdreforged/plugin/si/plugin_server_interface.py`.

use std::io::{self, Read};
use std::ops::Deref;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Weak};

use serde_json::Value;

use super::server_interface::ServerInterface;
use super::simple_config_handler::{ConfigError, FileFormat, SimpleConfigHandler};
use crate::command::builder::nodes::Literal;
use crate::command::command_source::CommandSource;
use crate::constants::plugin as plugin_constant;
use crate::fmt_args;
use crate::handler::ServerHandler;
use crate::info_reactor::info_filter::InfoFilter;
use crate::logging::{Level, MCDReforgedLogger};
use crate::mcdr_server::ServerHandle;
use crate::minecraft::rtext::{MessageText, RTextBase};
use crate::plugin::meta::metadata::Metadata;
use crate::plugin::plugin_event::{EventCallback, EventListener, PluginEvent};
use crate::plugin::plugin_registry::{HelpMessage, DEFAULT_LISTENER_PRIORITY};
use crate::plugin::types::plugin::{AbstractPlugin, PluginRef};
use crate::utils::exception::{IllegalStateError, MetadataNotSet};
use crate::utils::pyformat::repr_json;
use crate::utils::yaml_data_storage::YamlMap;

/// What to do if the config file cannot be loaded
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum FailurePolicy {
    /// MCDR will discard the bad config file and regenerate the config with the default value
    #[default]
    Regen,
    /// The error of the loading is what the caller gets
    Raise,
}

/// The arguments of [`PluginServerInterface::load_config_simple`]
pub struct LoadConfigOptions<'a> {
    /// The name of the config file. If it's not specified, MCDR will use `config.json` or `config.yml` by the file format
    pub file_name: Option<&'a str>,
    /// A dict contains the default config. It's required when the config file is missing, or exception will be risen
    pub default_config: Option<&'a YamlMap>,
    /// If true, the parent directory of file operating is the data folder of the plugin, otherwise the working directory of MCDR
    pub in_data_folder: bool,
    /// If logging messages in console about config loading
    pub echo_in_console: bool,
    /// The command source for replying logging messages
    pub source_to_reply: Option<&'a dyn CommandSource>,
    /// The encoding method to read the config file
    pub encoding: &'a str,
    /// The syntax format of the config file. If it's not specified, MCDR will try to detect the format from the file name
    pub file_format: Option<FileFormat>,
    pub failure_policy: FailurePolicy,
    /// A callback function that processes the data read from the config file.
    /// It should return true if the data is changed and needs to be saved
    pub data_processor: Option<&'a dyn Fn(&mut Value) -> bool>,
}

impl Default for LoadConfigOptions<'_> {
    fn default() -> Self {
        Self {
            file_name: None,
            default_config: None,
            in_data_folder: true,
            echo_in_console: true,
            source_to_reply: None,
            encoding: "utf8",
            file_format: None,
            failure_policy: FailurePolicy::default(),
            data_processor: None,
        }
    }
}

/// The arguments of [`PluginServerInterface::save_config_simple`]
#[derive(Debug, Clone, Copy)]
pub struct SaveConfigOptions<'a> {
    /// The name of the config file. If it's not specified, MCDR will use `config.json` or `config.yml` by the file format
    pub file_name: Option<&'a str>,
    /// If true, the parent directory of file operating is the data folder of the plugin, otherwise the working directory of MCDR
    pub in_data_folder: bool,
    /// The encoding method to write the config file
    pub encoding: &'a str,
    /// The syntax format of the config file. If it's not specified, MCDR will try to detect the format from the file name
    pub file_format: Option<FileFormat>,
}

impl Default for SaveConfigOptions<'_> {
    fn default() -> Self {
        Self { file_name: None, in_data_folder: true, encoding: "utf8", file_format: None }
    }
}

/// Derived from [`ServerInterface`], PluginServerInterface adds the ability for plugins to control the plugin itself
/// on the basis of ServerInterface
pub struct PluginServerInterface {
    server_interface: ServerInterface,
    plugin: Weak<dyn AbstractPlugin>,
}

impl Deref for PluginServerInterface {
    type Target = ServerInterface;

    fn deref(&self) -> &ServerInterface {
        &self.server_interface
    }
}

impl PluginServerInterface {
    pub(crate) fn new(mcdr_server: ServerHandle, plugin: Weak<dyn AbstractPlugin>) -> Self {
        Self { server_interface: ServerInterface::create(mcdr_server, Some(plugin.clone())), plugin }
    }

    pub(crate) fn plugin(&self) -> PluginRef {
        self.plugin.upgrade().expect("the plugin is alive")
    }

    // -----------------------
    //     Not public APIs
    // -----------------------

    pub(crate) fn on_plugin_metadata_set(&self) {
        self.server_interface.set_logger_for_plugin(MCDReforgedLogger::for_plugin(&self.plugin().get_id()));
    }

    /// The logger of the plugin starts over when the plugin gets loaded
    pub fn reset_on_load(&self) {
        let logger = self.logger();
        if logger.plugin_id().is_some() {
            logger.set_level(Level::Info);
        }
    }

    // ------------------------
    //     Plugin Registry
    // ------------------------

    /// Register an event listener for the current plugin
    ///
    /// * `event`: The id of the event, or a [`PluginEvent`] instance. It indicates the target event for the plugin to listen
    /// * `callback`: The callback listener method for the event
    /// * `priority`: The priority of the listener. It will be set to the default value `1000` if it's not specified
    ///
    /// It is an error if the plugin is not in the state that allows to register
    pub fn register_event_listener(
        &self,
        event: impl Into<PluginEvent>,
        callback: EventCallback,
        priority: Option<i32>,
    ) -> Result<(), IllegalStateError> {
        let plugin = self.plugin();
        let listener = EventListener::new(plugin.clone(), callback, priority.unwrap_or(DEFAULT_LISTENER_PRIORITY));
        plugin.register_event_listener(&event.into(), listener)
    }

    /// Register a command for the current plugin
    ///
    /// * `root_node`: the root node of your command tree. It should be a [`Literal`] node
    /// * `allow_duplicates`: If set to false (default), a warning will be printed if duplicated command root node is found.
    ///   If set to true, the warning will not be printed
    pub fn register_command(&self, root_node: Literal, allow_duplicates: bool) -> Result<(), IllegalStateError> {
        self.plugin().register_command(root_node, allow_duplicates)
    }

    /// Register a help message for the current plugin, which is used in `!!help` command
    ///
    /// * `prefix`: The help command of your plugin. When player click on the displayed message it will suggest this prefix
    ///   parameter to the player. It's recommend to set it to the entry command of your plugin
    /// * `message`: A neat command description. For a mapping from language to description,
    ///   make the message with `RTextMCDRTranslation::from_translation_dict`
    /// * `permission`: The minimum permission level for the user to see this help message.
    ///   With default permission (`PermissionLevel::MINIMUM_LEVEL`), anyone can see this message
    pub fn register_help_message(
        &self,
        prefix: &str,
        message: impl Into<RTextBase>,
        permission: i32,
    ) -> Result<(), IllegalStateError> {
        let plugin = self.plugin();
        plugin.register_help_message(HelpMessage::new(plugin.clone(), prefix, message, permission))
    }

    /// Register a translation mapping for a specific language for the current plugin
    ///
    /// * `language`: The language of this translation, e.g. `"en_us"`
    /// * `mapping`: A dict which maps translation keys into translated text.
    ///   The translation key could be expressed as node name which under root node or the path of a nested node
    pub fn register_translation(&self, language: &str, mapping: &YamlMap) -> Result<(), IllegalStateError> {
        self.plugin().register_translation(language, mapping)
    }

    /// Register a plugin-provided server handler
    ///
    /// The server handler will override the configured server handler of MCDR, within the lifecycle of the current plugin
    ///
    /// If multiple plugins provide server handler, only the first provided handler will be used
    pub fn register_server_handler(&self, server_handler: Arc<dyn ServerHandler>) -> Result<(), IllegalStateError> {
        self.plugin().register_server_handler(server_handler)
    }

    /// Register an info filter, which can be used to discard some unwanted server output
    ///
    /// For the same info object, once any filter returns false, the info object will be discarded immediately
    pub fn register_info_filter(&self, info_filter: Arc<dyn InfoFilter>) -> Result<(), IllegalStateError> {
        self.plugin().register_info_filter(info_filter)
    }

    // ------------------------
    //      Plugin Utils
    // ------------------------

    /// Return the metadata of the plugin itself
    pub fn get_self_metadata(&self) -> Result<Arc<Metadata>, MetadataNotSet> {
        self.plugin().get_metadata()
    }

    /// Return a unified data directory path for the current plugin
    ///
    /// The path of the folder will be `"config/plugin_id"/` where `plugin_id` is the id of the current plugin.
    /// If the directory does not exist, create it
    pub fn get_data_folder(&self) -> io::Result<PathBuf> {
        let plugin_data_folder = Path::new(plugin_constant::PLUGIN_CONFIG_DIRECTORY).join(self.plugin().get_id());
        if !plugin_data_folder.is_dir() {
            std::fs::create_dir_all(&plugin_data_folder)?;
        }
        Ok(plugin_data_folder)
    }

    /// Open a file inside the plugin with readonly binary mode
    ///
    /// `relative_file_path`: The related file path in your plugin to the file you want to open.
    /// It is an error if the plugin is not a multi file plugin (that is, a solo plugin)
    pub fn open_bundled_file(&self, relative_file_path: &str) -> io::Result<Box<dyn Read + Send>> {
        self.plugin().open_bundled_file(relative_file_path)
    }

    fn config_handler(
        &self,
        file_name: Option<&str>,
        file_format: Option<FileFormat>,
        in_data_folder: bool,
    ) -> Result<SimpleConfigHandler, ConfigError> {
        let parent_dir = if in_data_folder { self.get_data_folder().map_err(ConfigError::Io)? } else { PathBuf::from(".") };
        SimpleConfigHandler::new(file_name, file_format, parent_dir).map_err(ConfigError::Other)
    }

    /// A simple method to load a dict or a list type config from a json or yaml file
    ///
    /// Default config is supported. Missing key-values in the loaded config object will be filled using the default config
    ///
    /// Loading the config into a `Serializable` or a pydantic model is what the python API of this method adds on top of this
    ///
    /// See [`LoadConfigOptions`] for the arguments. It is an error if the config file cannot be loaded,
    /// and there is no default config to regenerate it with, or the failure policy says not to
    pub fn load_config_simple(&self, options: LoadConfigOptions) -> Result<Value, ConfigError> {
        let config_handler = self.config_handler(options.file_name, options.file_format, options.in_data_folder)?;

        let log = |msg: MessageText| {
            if let Some(source) = options.source_to_reply {
                source.reply(msg.clone());
            }
            // don't do double-echo if the source is a console command source
            if options.echo_in_console && !options.source_to_reply.is_some_and(|source| source.is_console()) {
                self.logger().info(msg);
            }
        };

        let mut needs_save = false;
        let read_data = match config_handler.load(options.encoding) {
            Ok(mut read_data) => {
                if let Some(data_processor) = options.data_processor {
                    needs_save |= data_processor(&mut read_data);
                }
                Some(read_data)
            }
            Err(e) => {
                // non file-read error, raise it
                if options.failure_policy == FailurePolicy::Raise && !matches!(e, ConfigError::Io(_)) {
                    return Err(e);
                }
                // no default config and cannot read config file, raise the error
                if options.default_config.is_none() {
                    return Err(e);
                }
                needs_save = true;
                log(self.tr.tr("load_config_simple.failed", fmt_args![e.to_string()]));
                None
            }
        };

        let result_config = match (read_data, options.default_config) {
            // read failed, use default
            (None, default_config) => Value::Object(default_config.expect("default_config cannot be None").clone()),
            (Some(Value::Object(read_data)), Some(default_config)) => {
                // Notes: support level-1 nesting only
                // constructing the result config based on the given default config
                let mut result_config = read_data;
                for (key, value) in default_config {
                    if !result_config.contains_key(key) {
                        result_config.insert(key.clone(), value.clone());
                        log(self.tr.tr("load_config_simple.key_missed", fmt_args![key, repr_json(value)]));
                        needs_save = true;
                    }
                }
                // remove unexpected keys
                result_config.retain(|key, _| default_config.contains_key(key));
                Value::Object(result_config)
            }
            (Some(read_data), _) => read_data,
        };

        log(self.tr.tr("load_config_simple.succeed", fmt_args![]));
        if needs_save {
            let save_options = SaveConfigOptions {
                file_name: options.file_name,
                in_data_folder: options.in_data_folder,
                file_format: options.file_format,
                ..Default::default()
            };
            self.save_config_simple(&result_config, save_options)?;
        }
        Ok(result_config)
    }

    /// A simple method to save your dict or list type config to a json or yaml file
    pub fn save_config_simple(&self, config: &Value, options: SaveConfigOptions) -> Result<(), ConfigError> {
        self.config_handler(options.file_name, options.file_format, options.in_data_folder)?.save(config, options.encoding)
    }
}
