//! The interface for plugins to interact with the server. Port of `mcdreforged/plugin/si/server_interface.py`.

use std::path::{Path, PathBuf};
use std::sync::{Arc, RwLock, Weak};
use std::thread;
use std::time::Duration;

use indexmap::IndexMap;
use serde_json::Value;

use super::plugin_server_interface::PluginServerInterface;
use crate::command::command_source::{
    CommandSource, ConsoleCommandSource, PlayerCommandSource, PluginCommandSource, ReplyOptions,
};
use crate::executor::background_thread_executor::BackgroundThreadExecutor;
use crate::info_reactor::info::Info;
use crate::info_reactor::server_information::ServerInformation;
use crate::logging::{DebugOption, MCDReforgedLogger};
use crate::mcdr_server::{ServerHandle, TranslateArgs};
use crate::mcdr_state::MCDReforgedFlag;
use crate::minecraft::rtext::{FmtArg, MessageText};
use crate::permission::permission_level::{PermissionLevel, PermissionParam};
use crate::plugin::meta::metadata::Metadata;
use crate::plugin::operation_result::{PluginOperationResult, PluginResultType};
use crate::plugin::plugin_event::{EventArg, MCDRPluginEvents, PluginEvent};
use crate::plugin::plugin_factory;
use crate::plugin::plugin_manager::{DispatchEventPolicy, ManipulateArgs, PluginManager};
use crate::plugin::types::common::PluginType;
use crate::plugin::types::plugin::{AbstractPlugin, ModuleInstance, RegularPlugin};
use crate::preference::{InvalidPreferenceSource, PreferenceItem, PreferenceSource};
use crate::process::server_process_manager::get_process_tree_pids;
use crate::translation::translation_manager::TranslateError;
use crate::translation::translation_text::{RTextMCDRTranslation, TranslateFunc};
use crate::translation::translator::Translator;
use crate::utils::exception::IllegalCallError;
use crate::utils::future::{Future, TaskError};
use crate::utils::misc_utils;
use crate::utils::pyformat::repr_str;
use crate::utils::yaml_data_storage::YamlMap;

/// For singleton instance storage
static GLOBAL_INSTANCE: RwLock<Option<Weak<ServerInterface>>> = RwLock::new(None);

/// Whose permission level [`ServerInterface::get_permission_level`] queries
#[derive(Clone, Copy)]
pub enum PermissionTarget<'a> {
    /// The name of a player
    Player(&'a str),
    /// An info that is from a user
    Info(&'a Info),
    CommandSource(&'a dyn CommandSource),
}

impl<'a> From<&'a str> for PermissionTarget<'a> {
    fn from(player: &'a str) -> Self {
        Self::Player(player)
    }
}

impl<'a> From<&'a Info> for PermissionTarget<'a> {
    fn from(info: &'a Info) -> Self {
        Self::Info(info)
    }
}

impl<'a> From<&'a dyn CommandSource> for PermissionTarget<'a> {
    fn from(source: &'a dyn CommandSource) -> Self {
        Self::CommandSource(source)
    }
}

/// What [`ServerInterface::manipulate_plugins`] does
#[derive(Debug, Clone, Default)]
pub struct PluginManipulation {
    /// File paths of the plugins to load
    pub load: Vec<PathBuf>,
    /// IDs of the plugins to unload
    pub unload: Vec<String>,
    /// IDs of the plugins to reload
    pub reload: Vec<String>,
    /// File paths of the disabled plugins to enable
    pub enable: Vec<PathBuf>,
    /// IDs of the plugins to disable
    pub disable: Vec<String>,
}

/// ServerInterface is the interface with lots of API for plugins to interact with the server.
/// Its subclass [`PluginServerInterface`] contains extra APIs for plugins to control the plugin itself
///
/// It's recommended to use `server` as variable name of the ServerInterface.
/// This is widely used in this document
pub struct ServerInterface {
    pub(crate) mcdr_server: ServerHandle,
    pub(crate) tr: Translator,
    /// The plugin that this is the server interface of, if this is in a [`PluginServerInterface`]
    plugin: Option<Weak<dyn AbstractPlugin>>,
    logger_for_plugin: RwLock<MCDReforgedLogger>,
}

impl ServerInterface {
    /// An identifier field for you to check if the object you are accessing is the real ServerInterface or another ServerInterface
    pub const MCDR: bool = true;

    pub(super) fn create(mcdr_server: ServerHandle, plugin: Option<Weak<dyn AbstractPlugin>>) -> Self {
        Self {
            mcdr_server,
            tr: Translator::internal("server_interface"),
            plugin,
            logger_for_plugin: RwLock::new(MCDReforgedLogger::get()),
        }
    }

    /// Create the server interface of MCDR, the singleton one. It should only occur during the construction of MCDR
    pub(crate) fn new(mcdr_server: ServerHandle) -> Arc<Self> {
        let server_interface = Arc::new(Self::create(mcdr_server, None));
        let mut global_instance = GLOBAL_INSTANCE.write().unwrap();
        if global_instance.as_ref().is_some_and(|instance| instance.strong_count() > 0) {
            MCDReforgedLogger::get().warning("Double assigning the singleton instance in ServerInterface");
        }
        *global_instance = Some(Arc::downgrade(&server_interface));
        server_interface
    }

    pub(super) fn set_logger_for_plugin(&self, logger: MCDReforgedLogger) {
        *self.logger_for_plugin.write().unwrap() = logger;
    }

    fn plugin_manager(&self) -> PluginManagerRef {
        PluginManagerRef(self.mcdr_server.get())
    }

    /// A nice logger for you to log message to the console
    pub fn logger(&self) -> MCDReforgedLogger {
        if self.plugin.is_some() {
            return self.logger_for_plugin.read().unwrap().clone();
        }
        if let Some(plugin_id) = PluginManager::get_plugin_in_current_context().and_then(|plugin| plugin.try_get_id()) {
            return MCDReforgedLogger::for_plugin(&plugin_id);
        }
        self.mcdr_server.get().logger.clone()
    }

    // ------------------------
    //    Instance Getters
    // ------------------------

    /// A class method, for plugins to get a ServerInterface instance anywhere as long as MCDR is running
    pub fn get_instance() -> Option<Arc<ServerInterface>> {
        GLOBAL_INSTANCE.read().unwrap().as_ref()?.upgrade()
    }

    /// Return the ServerInterface instance
    pub fn as_basic_server_interface(&self) -> Arc<ServerInterface> {
        Self::si()
    }

    /// Return the PluginServerInterface instance for the plugin in the current context.
    /// It is the one of the plugin that this server interface belongs to, or of the plugin that the current thread is working for
    pub fn as_plugin_server_interface(&self) -> Option<Arc<PluginServerInterface>> {
        let plugin = match &self.plugin {
            Some(plugin) => plugin.upgrade(),
            None => PluginManager::get_plugin_in_current_context(),
        };
        plugin.map(|plugin| plugin.base().server_interface.clone())
    }

    /// Get the ServerInterface instance. It panics if MCDR is not running
    pub fn si() -> Arc<ServerInterface> {
        Self::get_instance().expect("get ServerInterface failed, MCDR is not running")
    }

    /// Get the ServerInterface instance. It is `None` if MCDR is not running
    pub fn si_opt() -> Option<Arc<ServerInterface>> {
        Self::get_instance()
    }

    /// Get the PluginServerInterface instance of the plugin in the current context.
    /// It panics if MCDR is not running, or if there is no plugin in the current context
    pub fn psi() -> Arc<PluginServerInterface> {
        Self::si().as_plugin_server_interface().unwrap_or_else(|| {
            panic!(
                "get PluginServerInterface failed, current thread {} does not contain enough plugin context",
                thread::current().name().unwrap_or("<unnamed>")
            )
        })
    }

    /// Get the PluginServerInterface instance of the plugin in the current context, if there is one
    pub fn psi_opt() -> Option<Arc<PluginServerInterface>> {
        Self::get_instance()?.as_plugin_server_interface()
    }

    // ------------------------
    //          Utils
    // ------------------------

    /// Return a translated text corresponded to the translation key and format the text with given args.
    /// If the translation key is not recognized, the return value will be the translation key itself
    pub fn tr(&self, translation_key: &str, args: Vec<FmtArg>) -> MessageText {
        self.tr_with(translation_key, &args, &[], None)
    }

    /// Like [`Self::tr`], with the keyword args to format the text with, and the language to translate to.
    /// The language is the one that MCDR is using if it is not given
    pub fn tr_with(
        &self,
        translation_key: &str,
        args: &[FmtArg],
        kwargs: &[(String, FmtArg)],
        language: Option<&str>,
    ) -> MessageText {
        let options = TranslateArgs { language, ..Default::default() };
        self.mcdr_server
            .get()
            .translate(translation_key, args, kwargs, options)
            .unwrap_or_else(|_| MessageText::Str(translation_key.to_string()))
    }

    /// Return a [`RTextMCDRTranslation`] component, that only translates itself right before displaying or serializing.
    /// Using this method instead of [`Self::tr`] allows you to display your texts in the language of whom reads them
    pub fn rtr(&self, translation_key: &str, args: Vec<FmtArg>) -> RTextMCDRTranslation {
        let mcdr_server = self.mcdr_server.clone();
        // not that necessary tbh, just in case the translation of this differs from the one of the singleton somehow
        let translate: TranslateFunc = Arc::new(move |key, args, kwargs, language| {
            let Some(server) = mcdr_server.upgrade() else {
                return MessageText::Str(key.to_string());
            };
            let options = TranslateArgs { language: Some(language), ..Default::default() };
            server.translate(key, args, kwargs, options).unwrap_or_else(|_| MessageText::Str(key.to_string()))
        });
        RTextMCDRTranslation::new(translation_key, args, Vec::new()).set_translator(translate)
    }

    /// Check if the given translation exists
    ///
    /// * `language`: the language to check. The language of MCDR if it is not given
    /// * `no_auto_fallback`: do not fall back to other languages
    pub fn has_translation(&self, translation_key: &str, language: Option<&str>, no_auto_fallback: bool) -> bool {
        let options =
            TranslateArgs { language, allow_failure: false, fallback_language: if no_auto_fallback { Some(None) } else { None } };
        // a translation that cannot be formatted without its args does exist
        !matches!(self.mcdr_server.get().translate(translation_key, &[], &[], options), Err(TranslateError::KeyNotFound(_)))
    }

    // ------------------------
    //      Server Control
    // ------------------------

    /// Start the server. Return true if the server process starts successfully.
    /// It is false if the server is running or being started by other plugin
    pub fn start(&self) -> bool {
        self.mcdr_server.get().start_server()
    }

    /// Soft shutting down the server by sending the correct stop command to the server
    ///
    /// This option will not stop MCDR. MCDR will keep running unless [`Self::exit`] is invoked
    ///
    /// Return if the action succeeded. It's false if the server is stopped
    pub fn stop(&self) -> bool {
        let server = self.mcdr_server.get();
        server.remove_flag(MCDReforgedFlag::EXIT_AFTER_STOP);
        server.stop(false)
    }

    /// Kill the entire server process group. A hard shutting down
    ///
    /// MCDR will keep running unless [`Self::exit`] is invoked
    ///
    /// Return if the action succeeded. It's false if the server is stopped
    pub fn kill(&self) -> bool {
        self.mcdr_server.get().stop(true)
    }

    /// Wait until the server is stopped
    ///
    /// Do not call it on the task executor thread, or the watchdog will warn you
    pub fn wait_until_stop(&self) {
        self.mcdr_server.get().wait_while_server_running();
    }

    /// Wait until the server is able to start. In other words, wait until the server is stopped
    pub fn wait_for_start(&self) {
        self.wait_until_stop();
    }

    /// Restart the server
    ///
    /// It will first soft stop the server and then wait until the server is stopped, then start the server up
    ///
    /// Return if the action succeeded. It's false if the server is not running when invoking this
    pub fn restart(&self) -> bool {
        if !self.stop() {
            return false;
        }
        self.wait_for_start();
        self.start()
    }

    /// Soft stop the server and exit MCDR
    ///
    /// Return if the action succeeded. It's false if the server is stopped
    pub fn stop_exit(&self) -> bool {
        let server = self.mcdr_server.get();
        let ok = server.stop(false);
        if ok {
            server.add_flag(MCDReforgedFlag::EXIT_AFTER_STOP);
        }
        ok
    }

    /// Exit MCDR when the server is stopped
    ///
    /// Basically it's the same to invoking [`Self::set_exit_after_stop_flag`] with true, but with an extra server not running check
    ///
    /// Return if the action succeeded. It's false if the server is running
    pub fn exit(&self) -> bool {
        let server = self.mcdr_server.get();
        if server.is_server_running() {
            return false;
        }
        server.add_flag(MCDReforgedFlag::EXIT_AFTER_STOP);
        true
    }

    /// Set the flag that indicating if MCDR should exit when the server has stopped
    ///
    /// If set to true, after the server stops MCDR will exit, otherwise (set to false) MCDR will just keep running
    ///
    /// The flag will be set to true every time when the server starts
    ///
    /// The flag value will be displayed by the `!!MCDR status` command
    pub fn set_exit_after_stop_flag(&self, flag_value: bool) {
        let server = self.mcdr_server.get();
        if flag_value {
            server.add_flag(MCDReforgedFlag::EXIT_AFTER_STOP);
        } else {
            server.remove_flag(MCDReforgedFlag::EXIT_AFTER_STOP);
        }
    }

    /// Return if the server is running
    pub fn is_server_running(&self) -> bool {
        self.mcdr_server.get().is_server_running()
    }

    /// Return if the server has started up
    pub fn is_server_startup(&self) -> bool {
        self.mcdr_server.get().is_server_startup()
    }

    /// Return if MCDR's rcon is running
    pub fn is_rcon_running(&self) -> bool {
        self.mcdr_server.get().rcon_manager.is_running()
    }

    /// Return the pid of the server process
    ///
    /// Notes the process with this pid is a bash process, which is the parent process of real server process you might be interested in
    pub fn get_server_pid(&self) -> Option<u32> {
        self.mcdr_server.get().process_manager.get_pid()
    }

    /// Return a list of pid of all processes in the server's process group. It is empty if the server is stopped or the pid query failed
    pub fn get_server_pid_all(&self) -> Vec<u32> {
        self.get_server_pid().map(get_process_tree_pids).unwrap_or_default()
    }

    /// Return a [`ServerInformation`] object indicating the information of the current server, interred from the output of the server.
    /// The return value is a copy
    pub fn get_server_information(&self) -> ServerInformation {
        self.mcdr_server.get().server_information.lock().unwrap().clone()
    }

    // ------------------------
    //     Text Interaction
    // ------------------------

    /// Execute a server command by sending the command content to server's standard input stream
    pub fn execute(&self, text: &str) {
        self.execute_with(text, None);
    }

    /// Like [`Self::execute`]. `encoding`: the encoding method for the text.
    /// Leave it `None` to use the encoding method from the configuration of MCDR
    pub fn execute_with(&self, text: &str, encoding: Option<&str>) {
        self.logger().mdebug(format!("Sending command {}", repr_str(text)), Some(DebugOption::Plugin));
        if let Err(e) = self.mcdr_server.get().send_with(text, "\n", encoding) {
            self.logger().error(format!("Failed to send command {}: {e}", repr_str(text)));
        }
    }

    /// Use command like `/tellraw` to send the message to the specific player
    ///
    /// * `player`: The name of the player you want to tell
    /// * `text`: The message you want to send to the player
    /// * `encoding`: The encoding method for the text
    pub fn tell(&self, player: &str, text: impl Into<MessageText>, encoding: Option<&str>) {
        let server = self.mcdr_server.get();
        let text = text.into();
        let command = {
            let _context = RTextMCDRTranslation::language_context(server.preference_manager.get_preferred_language(player));
            server.server_handler_manager.get_current_handler().get_send_message_command(
                player,
                &text,
                &self.get_server_information(),
            )
        };
        if let Some(command) = command {
            self.execute_with(&command, encoding);
        }
    }

    /// Use command like `/tellraw @a` to broadcast the message in game
    pub fn say(&self, text: impl Into<MessageText>, encoding: Option<&str>) {
        let server = self.mcdr_server.get();
        let command = server
            .server_handler_manager
            .get_current_handler()
            .get_broadcast_message_command(&text.into(), &self.get_server_information());
        if let Some(command) = command {
            self.execute_with(&command, encoding);
        }
    }

    /// Broadcast the message in game and to the console
    ///
    /// If the server is not running, send the message to console only
    pub fn broadcast(&self, text: impl Into<MessageText>, encoding: Option<&str>) {
        let text = text.into();
        if self.is_server_running() {
            self.say(text.clone(), encoding);
        }
        let _context =
            RTextMCDRTranslation::language_context(self.mcdr_server.get().preference_manager.get_console_preference().language);
        misc_utils::print_text_to_console(&self.logger(), &text.into_rtext());
    }

    /// Reply to the source of the Info
    ///
    /// If the Info is from a player, then use tell to reply the player;
    /// if the Info is from the console, then use the logger of MCDR to output to the console;
    /// in the rest of the situations, the Info is not from a user, and it is an [`IllegalCallError`]
    pub fn reply(&self, info: &Info, text: impl Into<MessageText>, options: ReplyOptions) -> Result<(), IllegalCallError> {
        let source = info.get_command_source().ok_or_else(|| IllegalCallError::new("Cannot reply to the given info instance"))?;
        source.reply_with(text.into(), options);
        Ok(())
    }

    // ------------------------
    //      Plugin Queries
    // ------------------------

    /// Return the metadata of the specified plugin, or `None` if the plugin doesn't exist
    pub fn get_plugin_metadata(&self, plugin_id: &str) -> Option<Arc<Metadata>> {
        self.plugin_manager().get_plugin_from_id(plugin_id)?.get_metadata().ok()
    }

    /// Return the type of the specified plugin, or `None` if the plugin doesn't exist
    pub fn get_plugin_type(&self, plugin_id: &str) -> Option<PluginType> {
        Some(self.plugin_manager().get_plugin_from_id(plugin_id)?.get_type())
    }

    /// Return the file path of the specified plugin, or `None` if the plugin doesn't exist
    ///
    /// Notes: the plugin must be a regular plugin
    pub fn get_plugin_file_path(&self, plugin_id: &str) -> Option<String> {
        Some(self.plugin_manager().get_regular_plugin_from_id(plugin_id)?.file_path().display().to_string())
    }

    /// Return if the file of the specified plugin has changed since it was loaded, or `None` if the plugin doesn't exist
    ///
    /// Notes: the plugin must be a regular plugin
    pub fn is_plugin_file_changed(&self, plugin_id: &str) -> Option<bool> {
        Some(self.plugin_manager().get_regular_plugin_from_id(plugin_id)?.file_changed())
    }

    /// Return the entrypoint module instance of the specified plugin, or `None` if the plugin doesn't exist
    ///
    /// If the target plugin is a solo plugin and it needs to react to events from MCDR, it's recommended to use the dispatch
    /// of an event rather than calling the event listener of the target plugin directly
    pub fn get_plugin_instance(&self, plugin_id: &str) -> Option<ModuleInstance> {
        self.plugin_manager().get_regular_plugin_from_id(plugin_id)?.entry_module_instance()
    }

    /// Return a list containing all **loaded** plugin id like `["my_plugin", "another_plugin"]`
    pub fn get_plugin_list(&self) -> Vec<String> {
        self.plugin_manager().get_regular_plugins().iter().map(|plugin| plugin.get_id()).collect()
    }

    fn get_files_in_plugin_directories(&self) -> Vec<PathBuf> {
        let mut result = Vec::new();
        for plugin_directory in self.plugin_manager().plugin_directories() {
            if let Ok(entries) = std::fs::read_dir(plugin_directory) {
                let mut paths: Vec<PathBuf> = entries.filter_map(|entry| Some(entry.ok()?.path())).collect();
                paths.sort();
                result.extend(paths);
            }
        }
        result
    }

    fn path_strings(paths: impl Iterator<Item = PathBuf>) -> Vec<String> {
        paths.map(|path| path.display().to_string()).collect()
    }

    /// Return a list containing all **unloaded** plugin file path like `["plugins/MyPlugin.mcdr"]`
    pub fn get_unloaded_plugin_list(&self) -> Vec<String> {
        let plugin_manager = self.plugin_manager();
        let predicate =
            |file_path: &PathBuf| !plugin_manager.contains_plugin_file(file_path) && plugin_factory::is_plugin(file_path);
        Self::path_strings(self.get_files_in_plugin_directories().into_iter().filter(predicate))
    }

    /// Return a list containing all **disabled** plugin file path like `["plugins/MyPlugin.mcdr.disabled"]`
    pub fn get_disabled_plugin_list(&self) -> Vec<String> {
        Self::path_strings(
            self.get_files_in_plugin_directories().into_iter().filter(|path| plugin_factory::is_disabled_plugin(path)),
        )
    }

    /// Return a dict containing metadatas of all loaded plugin with (plugin_id, metadata) as (key, value)
    pub fn get_all_metadata(&self) -> IndexMap<String, Arc<Metadata>> {
        let plugins = self.plugin_manager().get_all_plugins();
        plugins.iter().filter_map(|plugin| plugin.get_metadata().ok()).map(|metadata| (metadata.id.clone(), metadata)).collect()
    }

    // ------------------------
    //     Plugin Operations
    // ------------------------

    // Notes: All plugin manipulation will trigger a dependency check, which might cause unwanted plugin operations

    fn not_loaded_regular_plugin_manipulate(
        &self,
        plugin_file_path: &Path,
        handler: impl FnOnce(&PluginManager, &Path) -> Result<Future<PluginOperationResult>, String>,
    ) -> Result<bool, String> {
        self.plugin_operation_thread_check()?;
        let future = handler(&self.plugin_manager(), plugin_file_path)?;
        Ok(if future.done() {
            // the operations are always loading a plugin
            future.result(None).is_ok_and(|result| result.get_if_success(PluginResultType::Load))
        } else {
            false // TODO handle unknown result caused by chained sync plugin operation
        })
    }

    fn existed_regular_plugin_manipulate(
        &self,
        plugin_id: &str,
        handler: impl FnOnce(&PluginManager, Arc<dyn RegularPlugin>) -> Result<Future<PluginOperationResult>, String>,
        result_type: PluginResultType,
    ) -> Result<Option<bool>, String> {
        self.plugin_operation_thread_check()?;
        let plugin_manager = self.plugin_manager();
        let Some(plugin) = plugin_manager.get_regular_plugin_from_id(plugin_id) else {
            return Ok(None);
        };
        let future = handler(&plugin_manager, plugin)?;
        Ok(if future.done() { future.result(None).ok().map(|result| result.get_if_success(result_type)) } else { None })
    }

    /// The PLUGIN_LOADED and PLUGIN_UNLOADED event listeners during plugin manipulation
    /// are required to be triggered serially. The listener callback might be an async function,
    /// meaning that we need to be on the non-AsyncTaskExecutor thread to blockingly invoke it.
    fn plugin_operation_thread_check(&self) -> Result<(), String> {
        if self.is_on_async_executor_thread() {
            return Err(format!(
                "You can not perform plugin operations directly on the {} thread",
                thread::current().name().unwrap_or("<unnamed>")
            ));
        }
        Ok(())
    }

    /// Load a plugin from the given file path
    ///
    /// Return if the plugin gets loaded successfully.
    /// It is an error if it is called on the async task executor thread, or if the path is not in a plugin directory of MCDR
    pub fn load_plugin(&self, plugin_file_path: impl AsRef<Path>) -> Result<bool, String> {
        self.not_loaded_regular_plugin_manipulate(plugin_file_path.as_ref(), PluginManager::load_plugin)
    }

    /// Enable an unloaded plugin from the given path
    ///
    /// Return if the plugin gets enabled successfully
    pub fn enable_plugin(&self, plugin_file_path: impl AsRef<Path>) -> Result<bool, String> {
        self.not_loaded_regular_plugin_manipulate(plugin_file_path.as_ref(), PluginManager::enable_plugin)
    }

    /// Reload a plugin specified by plugin id
    ///
    /// Return a bool indicating if the plugin gets reloaded successfully, or `None` if plugin not found
    pub fn reload_plugin(&self, plugin_id: &str) -> Result<Option<bool>, String> {
        self.existed_regular_plugin_manipulate(plugin_id, PluginManager::reload_plugin, PluginResultType::Reload)
    }

    /// Unload a plugin specified by plugin id
    ///
    /// Return a bool indicating if the plugin gets unloaded successfully, or `None` if plugin not found
    pub fn unload_plugin(&self, plugin_id: &str) -> Result<Option<bool>, String> {
        self.existed_regular_plugin_manipulate(plugin_id, PluginManager::unload_plugin, PluginResultType::Unload)
    }

    /// Disable an unloaded plugin from the given path
    ///
    /// Return a bool indicating if the plugin gets disabled successfully, or `None` if plugin not found
    pub fn disable_plugin(&self, plugin_id: &str) -> Result<Option<bool>, String> {
        self.existed_regular_plugin_manipulate(plugin_id, PluginManager::disable_plugin, PluginResultType::Unload)
    }

    /// Reload all plugins, load all new plugins and then unload all removed plugins
    pub fn refresh_all_plugins(&self) -> Result<(), String> {
        self.plugin_operation_thread_check()?;
        self.plugin_manager().refresh_all_plugins();
        Ok(())
    }

    /// Reload all **changed** plugins, load all new plugins and then unload all removed plugins
    pub fn refresh_changed_plugins(&self) -> Result<(), String> {
        self.plugin_operation_thread_check()?;
        self.plugin_manager().refresh_changed_plugins();
        Ok(())
    }

    /// A highly-customizable plugin manipulate API that provides fine-grain control on what to manipulate
    ///
    /// Example usages:
    ///
    /// ```ignore
    /// let ok = server.manipulate_plugins(PluginManipulation { reload: vec!["my_plugin".into()], ..Default::default() })?;
    /// ```
    ///
    /// Returns if all the given operations have succeeded. It is false as well if this is a chained plugin operation,
    /// whose result is not known yet
    pub fn manipulate_plugins(&self, manipulation: PluginManipulation) -> Result<bool, String> {
        self.plugin_operation_thread_check()?;
        let plugin_manager = self.plugin_manager();
        let map_to_regular = |plugin_ids: Vec<String>| -> Vec<Arc<dyn RegularPlugin>> {
            let mut plugins = Vec::new();
            for plugin_id in plugin_ids {
                match plugin_manager.get_regular_plugin_from_id(&plugin_id) {
                    Some(plugin) => plugins.push(plugin),
                    None => self.logger().warning(format!("Skipping not-exist regular plugin with ID {plugin_id}")),
                }
            }
            plugins
        };
        let future = plugin_manager.manipulate_plugins(ManipulateArgs {
            load: manipulation.load,
            unload: map_to_regular(manipulation.unload),
            reload: map_to_regular(manipulation.reload),
            enable: manipulation.enable,
            disable: map_to_regular(manipulation.disable),
            ..Default::default()
        })?;
        if !future.done() {
            return Ok(false); // chained sync plugin operation
        }
        Ok(future.result(None).is_ok_and(|por| {
            por.load_result.is_success_or_empty()
                && por.reload_result.is_success_or_empty()
                && por.unload_result.is_success_or_empty()
        }))
    }

    /// Dispatch an event to all loaded plugins
    ///
    /// The event will be immediately dispatch if it's on the task executor thread, or gets enqueued if it's on other thread
    ///
    /// * `event`: The event to dispatch. It cannot be an event of MCDR itself
    /// * `args`: The argument that will be used to invoke the event listeners. A server interface is prepended to them
    /// * `on_executor_thread`: If the event is dispatched in new tasks of the task executor thread.
    ///   Otherwise the listeners are called right now, on the current thread
    pub fn dispatch_event(&self, event: &PluginEvent, args: Vec<EventArg>, on_executor_thread: bool) -> Result<(), String> {
        if MCDRPluginEvents::contains_id(&event.id) {
            return Err(format!("Cannot dispatch event with already exists event id {}", event.id));
        }
        let dispatch_policy =
            if on_executor_thread { DispatchEventPolicy::AlwaysNewTask } else { DispatchEventPolicy::DirectlyInvoke };
        self.plugin_manager().dispatch_event_with(event, args, dispatch_policy, false).map_err(|e| e.to_string())
    }

    // ------------------------
    //      Configuration
    // ------------------------

    /// Return the current language MCDR is using
    pub fn get_mcdr_language(&self) -> String {
        self.mcdr_server.get().translation_manager.language()
    }

    /// Return the current config of MCDR as a dict
    pub fn get_mcdr_config(&self) -> YamlMap {
        self.mcdr_server.get().config().to_dict()
    }

    /// Modify the configuration of MCDR
    ///
    /// The modification will be written to the disk and take effect immediately
    ///
    /// Example usages:
    ///
    /// ```ignore
    /// server.modify_mcdr_config(&[("language", json!("zh_cn"))])?;
    /// server.modify_mcdr_config(&[("debug.command", json!(true))])?;
    /// ```
    ///
    /// `changes`: the key is the path to the config value, joined with `.`; the value is the config value to set
    pub fn modify_mcdr_config(&self, changes: &[(&str, Value)]) -> Result<(), String> {
        let server = self.mcdr_server.get();
        server.config_manager.set_values(changes)?;
        server.config_manager.save().map_err(|e| e.to_string())?;
        server.on_config_changed(false);
        Ok(())
    }

    /// Reload the configuration of MCDR from its config file, and apply it
    ///
    /// `log`: if the changes are logged to the console
    pub fn reload_config_file(&self, log: bool) -> Result<(), String> {
        self.mcdr_server.get().load_config(true, log).map_err(|e| e.to_string())
    }

    // ------------------------
    //       Permission
    // ------------------------

    /// Return an int indicating permission level number the given object has
    ///
    /// The object could be a str indicating the name of a player, an [`Info`] instance or a command source.
    /// It is an error if the info is not from a user, or the permission of the player cannot be queried
    pub fn get_permission_level<'a>(&self, obj: impl Into<PermissionTarget<'a>>) -> Result<i32, String> {
        match obj.into() {
            PermissionTarget::Info(info) => match info.get_command_source() {
                Some(source) => Ok(source.get_permission_level()),
                None => Err("The Info instance is not from a user".to_string()),
            },
            PermissionTarget::CommandSource(source) => Ok(source.get_permission_level()),
            PermissionTarget::Player(player) => self.mcdr_server.get().permission_manager.get_player_permission_level(player),
        }
    }

    /// Set the permission level of the given player
    ///
    /// * `player`: The name of the player that you want to set his/her permission level
    /// * `value`: The target permission level you want to set the player to. It can be an int or a str as long as
    ///   it's related to the permission level. Available examples: `1`, `"1"`, `"user"`
    pub fn set_permission_level(&self, player: &str, value: impl Into<PermissionParam>) -> Result<(), String> {
        let level = PermissionLevel::get_level(value)
            .ok_or_else(|| "Parameter level needs to be a permission related value".to_string())?;
        self.mcdr_server.get().permission_manager.set_permission_level(player, level);
        Ok(())
    }

    /// Reload the permission file of MCDR
    pub fn reload_permission_file(&self) -> Result<(), String> {
        self.mcdr_server.get().permission_manager.load_permission_file(true).map_err(|e| e.to_string())
    }

    // ------------------------
    //         Command
    // ------------------------

    /// Return a simple plugin command source for e.g. command execution
    ///
    /// It's not player or console, it has maximum permission level, it uses the logger of MCDR for replying.
    /// If this is the server interface of a plugin, the command source stands for that plugin
    pub fn get_plugin_command_source(&self) -> Arc<PluginCommandSource> {
        let plugin = self.plugin.as_ref().and_then(Weak::upgrade);
        Arc::new(PluginCommandSource::new(&self.mcdr_server.get(), plugin))
    }

    /// Return a player command source for e.g. command execution
    ///
    /// The command source does not come from what the player said, so its info has an empty content
    pub fn get_player_command_source(&self, player: &str) -> Arc<PlayerCommandSource> {
        PlayerCommandSource::of_player(&self.mcdr_server.get(), player)
    }

    /// Return a console command source for e.g. command execution
    pub fn get_console_command_source(&self) -> Arc<ConsoleCommandSource> {
        ConsoleCommandSource::of_console(&self.mcdr_server.get())
    }

    /// Execute a single command using the command system of MCDR
    ///
    /// * `command`: The command you want to execute
    /// * `source`: The command source that is used to execute the command.
    ///   If it's not specified, MCDR will use [`Self::get_plugin_command_source`] to get a fallback command source
    pub fn execute_command(&self, command: &str, source: Option<Arc<dyn CommandSource>>) {
        let source = source.unwrap_or_else(|| self.get_plugin_command_source());
        self.mcdr_server.get().command_manager.execute_command(command, source);
    }

    // ------------------------
    //        Preference
    // ------------------------

    /// Return the MCDR preference of the given object. The object can be a str indicating the name of a player,
    /// or a command source. For command source, only player and console command sources are supported
    pub fn get_preference<'a>(&self, obj: impl Into<PreferenceSource<'a>>) -> Result<PreferenceItem, InvalidPreferenceSource> {
        self.mcdr_server.get().preference_manager.get_preference_strict(obj, false)
    }

    /// Return the default MCDR preference
    pub fn get_default_preference(&self) -> PreferenceItem {
        self.mcdr_server.get().preference_manager.get_default_preference()
    }

    /// Set the MCDR preference of the given object. The object can be a str indicating the name of a player,
    /// or a command source. For command source, only player and console command sources are supported
    pub fn set_preference<'a>(
        &self,
        obj: impl Into<PreferenceSource<'a>>,
        preference: PreferenceItem,
    ) -> Result<(), InvalidPreferenceSource> {
        self.mcdr_server.get().preference_manager.set_preference(obj, preference)
    }

    // ------------------------
    //           Misc
    // ------------------------

    /// Return if the current thread is the task executor thread
    ///
    /// Task executor thread is the main thread to parse messages and trigger listeners where some ServerInterface APIs
    /// are required to be invoked on
    pub fn is_on_executor_thread(&self) -> bool {
        self.mcdr_server.get().task_executor().is_on_thread()
    }

    /// Return if the current thread is the async task executor thread
    ///
    /// Async task executor thread is the thread where the async event listeners and the async command callbacks run
    pub fn is_on_async_executor_thread(&self) -> bool {
        self.mcdr_server.get().async_task_executor.is_on_thread()
    }

    /// Send command to the server through rcon connection
    ///
    /// Return the result that server returned from rcon. Return `None` if rcon is not running or rcon query failed
    pub fn rcon_query(&self, command: &str) -> Option<String> {
        self.mcdr_server.get().rcon_manager.send_command(command)
    }

    /// Schedule a callback task to be run in task executor thread
    ///
    /// * `callable`: The callable object to be run. It should accept 0 parameter
    /// * `block`: If blocks until the callable finished execution
    /// * `timeout`: The timeout of the blocking operation if `block` is true
    ///
    /// Returns a future object representing the task. You can use it to get the return value of the callable
    pub fn schedule_task<T: Send + 'static>(
        &self,
        callable: impl FnOnce() -> T + Send + 'static,
        block: bool,
        timeout: Option<Duration>,
    ) -> Future<T> {
        let future = self.mcdr_server.get().task_executor().submit(callable);
        if block {
            future.wait(timeout);
        }
        future
    }

    /// Like [`Self::schedule_task`], for a task to be run in the async task executor thread.
    /// It is what scheduling a coroutine does in upstream
    pub fn schedule_async_task<T: Send + 'static>(
        &self,
        callable: impl FnOnce() -> Result<T, TaskError> + Send + 'static,
        block: bool,
        timeout: Option<Duration>,
    ) -> Future<T> {
        let future = self.mcdr_server.get().async_task_executor.submit(callable, None);
        if block {
            future.wait(timeout);
        }
        future
    }
}

/// The plugin manager of the server, with the server kept alive
struct PluginManagerRef(Arc<crate::mcdr_server::MCDReforgedServer>);

impl std::ops::Deref for PluginManagerRef {
    type Target = PluginManager;

    fn deref(&self) -> &PluginManager {
        &self.0.plugin_manager
    }
}
