//! The core of MCDR. Port of `mcdreforged/mcdr_server.py` and `mcdreforged/mcdr_server_args.py`.

use std::fmt;
use std::panic::{catch_unwind, AssertUnwindSafe};
use std::path::{Path, PathBuf};
use std::sync::{Arc, Condvar, Mutex, Once, RwLock, Weak};
use std::time::Duration;

use crate::command::command_manager::CommandManager;
use crate::constants::core;
use crate::executor::background_thread_executor::{start_executor, BackgroundThreadExecutor};
use crate::executor::console_handler::ConsoleHandler;
use crate::executor::task_executor_async::AsyncTaskExecutor;
use crate::executor::task_executor_sync::SyncTaskExecutor;
use crate::executor::telemetry_reporter::TelemetryReporterScheduler;
use crate::executor::update_helper::UpdateHelper;
use crate::executor::watchdog::WatchDog;
use crate::fmt_args;
use crate::handler::abstract_server_handler;
use crate::handler::server_handler_manager::ServerHandlerManager;
use crate::info_reactor::info_reactor_manager::InfoReactorManager;
use crate::info_reactor::server_information::ServerInformation;
use crate::logging::{DebugOption, MCColorFormatControl, MCDReforgedLogger};
use crate::mcdr_config::{MCDReforgedConfig, MCDReforgedConfigManager, StrOrList};
use crate::mcdr_state::{MCDReforgedFlag, MCDReforgedState, ServerState};
use crate::minecraft::rcon::rcon_manager::RconManager;
use crate::minecraft::rtext::{FmtArg, MessageText};
use crate::permission::permission_manager::PermissionManager;
use crate::plugin::plugin_event::MCDRPluginEvents;
use crate::plugin::plugin_manager::{DispatchEventPolicy, PluginManager};
use crate::plugin::plugin_runtime::PluginRuntime;
use crate::plugin::si::server_interface::ServerInterface;
use crate::preference::PreferenceManager;
use crate::process::server_process_manager::{ServerProcessManager, StartArguments};
use crate::translation::language_fallback_handler::LanguageFallbackHandler;
use crate::translation::translation_manager::{TranslateError, TranslateOptions, TranslationManager};
use crate::translation::translation_text::{set_global_translation, GlobalTranslation};
use crate::translation::translator::Translator;
use crate::utils::collection_utils::unique_list;
use crate::utils::exception::{IllegalStateError, ServerStartError};
use crate::utils::misc_utils::{self, panic_message};
use crate::utils::pyformat::{repr_bytes, repr_str};
use crate::utils::yaml_data_storage::LoadError;
use crate::utils::{encoding_utils, file_utils, os_utils, request_utils};

/// The arguments to create a [`MCDReforgedServer`] with
#[derive(Clone)]
pub struct MCDReforgedServerArgs {
    /// If set to true, MCDR will only generate the default configuration and permission files
    pub generate_default_only: bool,
    pub initialize_environment: bool,
    pub auto_init: bool,
    pub no_server_start: bool,
    pub config_file_path: PathBuf,
    pub permission_file_path: PathBuf,
    /// What runs the python plugins. Without it, MCDR runs with its builtin plugin only
    pub plugin_runtime: Option<Arc<dyn PluginRuntime>>,
}

impl Default for MCDReforgedServerArgs {
    fn default() -> Self {
        Self {
            generate_default_only: false,
            initialize_environment: false,
            auto_init: false,
            no_server_start: false,
            config_file_path: PathBuf::from(core::CONFIG_FILE_PATH),
            permission_file_path: PathBuf::from(core::PERMISSION_FILE_PATH),
            plugin_runtime: None,
        }
    }
}

/// A reference to the [`MCDReforgedServer`], for what belongs to it
#[derive(Clone)]
pub struct ServerHandle(Weak<MCDReforgedServer>);

impl ServerHandle {
    /// The server. It panics if the server is gone, which never happens while what holds the handle is in use
    pub fn get(&self) -> Arc<MCDReforgedServer> {
        self.0.upgrade().expect("the MCDReforgedServer is alive")
    }

    pub fn upgrade(&self) -> Option<Arc<MCDReforgedServer>> {
        self.0.upgrade()
    }
}

/// How [`MCDReforgedServer::translate`] translates
#[derive(Debug, Clone, Copy)]
pub struct TranslateArgs<'a> {
    /// Specific language to be used in this translation, or the language that MCDR is using will be used
    pub language: Option<&'a str>,
    /// The language to fall back to. `None`: by the language itself, and the default language.
    /// `Some(None)`: no fallback. `Some(Some(language))`: the given one
    pub fallback_language: Option<Option<&'a str>>,
    /// If set to false, a failed translation is an error. Otherwise it is logged, and the translation key is the result
    pub allow_failure: bool,
}

impl Default for TranslateArgs<'_> {
    fn default() -> Self {
        Self { language: None, fallback_language: None, allow_failure: true }
    }
}

/// Why [`MCDReforgedServer::run_mcdr`] cannot run
#[derive(Debug)]
pub enum RunError {
    IllegalState(IllegalStateError),
    ServerStart(ServerStartError),
}

impl RunError {
    /// The name of the python exception that upstream raises for this
    pub fn type_name(&self) -> &'static str {
        match self {
            Self::IllegalState(_) => "IllegalStateError",
            Self::ServerStart(_) => "ServerStartError",
        }
    }
}

impl fmt::Display for RunError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::IllegalState(error) => error.fmt(f),
            Self::ServerStart(error) => error.fmt(f),
        }
    }
}

impl std::error::Error for RunError {}

type ConfigLoadedCallback = Arc<dyn Fn(&MCDReforgedConfig, bool) + Send + Sync>;

enum Received {
    Line(String),
    DecodeError,
    ServerProcessStopped,
}

/// The server that receives the interrupt signals of the process
static SIGNAL_TARGET: RwLock<Option<Weak<MCDReforgedServer>>> = RwLock::new(None);
static SIGNAL_HANDLER: Once = Once::new();
static SIGNAL_CALLBACK_LOCK: Mutex<()> = Mutex::new(());

pub struct MCDReforgedServer {
    this: Weak<MCDReforgedServer>,
    mcdr_state: Mutex<MCDReforgedState>,
    server_state: Mutex<ServerState>,
    server_state_cv: Condvar,
    pub server_information: Mutex<ServerInformation>,
    flags: Mutex<MCDReforgedFlag>,
    /// to prevent multiple start_server() call
    starting_server_lock: Mutex<()>,
    no_server_start: bool,
    /// to prevent multiple stop() call
    stop_lock: Mutex<()>,
    config_change_lock: Mutex<()>,
    config_changed_callbacks: Mutex<Vec<ConfigLoadedCallback>>,

    // will be assigned in on_config_changed()
    encoding_method: RwLock<Option<String>>,
    decoding_method: RwLock<Vec<String>>,

    plugin_runtime: RwLock<Option<Arc<dyn PluginRuntime>>>,

    // --- Constructing fields --- //
    pub logger: MCDReforgedLogger,
    pub process_manager: ServerProcessManager,
    pub config_manager: MCDReforgedConfigManager,
    pub permission_manager: PermissionManager,
    pub basic_server_interface: Arc<ServerInterface>,
    task_executor: RwLock<Arc<SyncTaskExecutor>>,
    pub async_task_executor: Arc<AsyncTaskExecutor>,
    pub console_handler: Arc<ConsoleHandler>,
    pub watch_dog: Arc<WatchDog>,
    pub update_helper: Arc<UpdateHelper>,
    pub telemetry_reporter_scheduler: Arc<TelemetryReporterScheduler>,
    pub translation_manager: TranslationManager,
    pub rcon_manager: RconManager,
    pub server_handler_manager: ServerHandlerManager,
    pub reactor_manager: InfoReactorManager,
    pub command_manager: CommandManager,
    pub plugin_manager: PluginManager,
    pub preference_manager: PreferenceManager,
    tr: Translator,
}

impl MCDReforgedServer {
    /// Create MCDR. If its environment is in place, it is [initialized](Self::is_initialized) and ready to [run](Self::run_mcdr)
    pub fn new(args: MCDReforgedServerArgs) -> Arc<Self> {
        let server = Arc::new_cyclic(|this: &Weak<Self>| {
            let handle = ServerHandle(this.clone());
            Self {
                this: this.clone(),
                mcdr_state: Mutex::new(MCDReforgedState::Initializing),
                server_state: Mutex::new(ServerState::Stopped),
                server_state_cv: Condvar::new(),
                server_information: Mutex::default(),
                flags: Mutex::new(MCDReforgedFlag::NONE),
                starting_server_lock: Mutex::new(()),
                no_server_start: args.no_server_start,
                stop_lock: Mutex::new(()),
                config_change_lock: Mutex::new(()),
                config_changed_callbacks: Mutex::default(),
                encoding_method: RwLock::new(None),
                decoding_method: RwLock::default(),
                plugin_runtime: RwLock::new(args.plugin_runtime.clone()),

                logger: MCDReforgedLogger::get(),
                process_manager: ServerProcessManager::new(),
                config_manager: MCDReforgedConfigManager::new(&args.config_file_path),
                permission_manager: PermissionManager::new(&args.permission_file_path),
                basic_server_interface: ServerInterface::new(handle.clone()),
                task_executor: RwLock::new(SyncTaskExecutor::new(handle.clone())),
                async_task_executor: AsyncTaskExecutor::new(),
                console_handler: ConsoleHandler::new(handle.clone()),
                watch_dog: WatchDog::new(handle.clone()),
                update_helper: UpdateHelper::new(handle.clone()),
                telemetry_reporter_scheduler: TelemetryReporterScheduler::new(handle.clone()),
                translation_manager: TranslationManager::new(),
                rcon_manager: RconManager::new(),
                server_handler_manager: ServerHandlerManager::new(handle.clone()),
                reactor_manager: InfoReactorManager::new(handle.clone()),
                command_manager: CommandManager::new(handle.clone()),
                plugin_manager: PluginManager::new(handle),
                preference_manager: PreferenceManager::default(),
                tr: Translator::internal("mcdr_server"),
            }
        });
        server.initialize(&args);
        server
    }

    fn initialize(self: &Arc<Self>, args: &MCDReforgedServerArgs) {
        let callback = |func: fn(&MCDReforgedServer, &MCDReforgedConfig, bool)| -> ConfigLoadedCallback {
            let handle = self.handle();
            Arc::new(move |config, log| {
                if let Some(server) = handle.upgrade() {
                    func(&server, config, log);
                }
            })
        };
        self.add_config_changed_callback(callback(|server, config, log| {
            server.server_handler_manager.on_mcdr_config_loaded(config, log)
        }));
        self.add_config_changed_callback(callback(|server, config, log| {
            server.reactor_manager.on_mcdr_config_loaded(config, log)
        }));
        self.add_config_changed_callback(callback(|server, config, log| {
            server.plugin_manager.on_mcdr_config_loaded(config, log)
        }));
        self.add_config_changed_callback(callback(|server, config, log| {
            server.telemetry_reporter_scheduler.on_mcdr_config_loaded(config, log)
        }));
        self.install_global_translation();

        // --- Input arguments "generate_default_only" processing --- //
        if args.generate_default_only {
            self.save_default_files(true, true);
            return;
        }

        // --- Initialize fields instance --- //
        self.translation_manager.load_translations(); // translations are used for logging, so load them first
        if args.initialize_environment || args.auto_init {
            // Prepare config / permission files if they're missing
            let config_missing = !self.config_manager.file_presents();
            self.save_default_files(config_missing, !self.permission_manager.file_presents());
            if config_missing {
                // create server/ folder
                if let Err(e) = file_utils::touch_directory(&self.config().working_directory) {
                    self.logger.exception("Failed to create the working directory of the server", e);
                }
            }
        }

        // Check if there's any file missing
        // If there's any, MCDR environment might not be probably setup
        let mut file_missing = false;
        let mut load = |kind: &str, result: Result<(), LoadError>, file_path: &Path| -> bool {
            let file_path = repr_str(&file_path.display().to_string());
            match result {
                Ok(()) => true,
                Err(LoadError::FileNotFound) => {
                    let mut title = kind.to_string();
                    title[..1].make_ascii_uppercase();
                    self.logger.error(format!("{title} file {file_path} is missing"));
                    file_missing = true;
                    false
                }
                Err(e) => {
                    self.logger.error(format!("Failed to load {kind} file {file_path}: {}", e.type_name()));
                    for line in e.to_string().lines() {
                        self.logger.error(line);
                    }
                    false
                }
            }
        };

        // load_config: config, language, handlers, plugin directories, reactors, handlers
        // load_permission_file: permission
        // config change will lead to creating plugin folders
        let loading_success =
            load("configuration", self.load_config(false, !args.initialize_environment), &args.config_file_path)
                && load("permission", self.permission_manager.load_permission_file(false), &args.permission_file_path);
        if file_missing {
            self.on_file_missing();
            return;
        }
        if !loading_success {
            return;
        }

        // MCDR environment has been set up, so continue creating default folders and loading stuffs
        MCDReforgedLogger::unset_file();
        if let Err(e) = MCDReforgedLogger::set_file(core::LOGGING_FILE) {
            // will create logs/ folder
            self.logger.exception(format!("Failed to open the log file {}", core::LOGGING_FILE), e);
        }
        PluginManager::touch_directory(); // will create config/ folder

        // --- Done --- //
        self.set_mcdr_state(MCDReforgedState::Initialized);
    }

    fn save_default_files(&self, config: bool, permission: bool) {
        if config {
            if let Err(e) = self.config_manager.save_default() {
                self.logger.exception("Failed to save the default configuration file", e);
            }
        }
        if permission {
            if let Err(e) = self.permission_manager.save_default() {
                self.logger.exception("Failed to save the default permission file", e);
            }
        }
    }

    fn on_file_missing(&self) {
        let cwd = std::env::current_dir().map(|path| path.display().to_string()).unwrap_or_default();
        self.logger.info(format!("Looks like MCDR is not initialized at current directory {cwd}"));
        self.logger.info(format!("Use command \"{} init\" to initialize MCDR first", core::CLI_COMMAND));
        self.logger.info("See document https://docs.mcdreforged.com/en/latest/quick_start.html#start-up");
    }

    /// The handle of this server, for what belongs to it
    pub fn handle(&self) -> ServerHandle {
        ServerHandle(self.this.clone())
    }

    pub fn config(&self) -> Arc<MCDReforgedConfig> {
        self.config_manager.get_config()
    }

    /// What runs the python plugins, if there is one
    pub fn plugin_runtime(&self) -> Option<Arc<dyn PluginRuntime>> {
        self.plugin_runtime.read().unwrap().clone()
    }

    /// The lines of the stack of the thread of the executor.
    /// It is what the thread is doing in python, in the code of a plugin: rust cannot tell what else a thread does
    pub fn executor_thread_stack(&self, executor: &dyn BackgroundThreadExecutor) -> Vec<String> {
        if let Some(lines) = executor.get_thread_stack() {
            return lines;
        }
        let name = executor.get_name();
        let stacks = self.plugin_runtime().map(|runtime| runtime.thread_stacks()).unwrap_or_default();
        stacks.into_iter().find(|stack| stack.native && stack.name == name).map(|stack| stack.lines).unwrap_or_default()
    }

    // --------------------------
    //         Translate
    // --------------------------

    pub fn get_language(&self) -> String {
        self.translation_manager.language()
    }

    pub fn translate(
        &self,
        translation_key: &str,
        args: &[FmtArg],
        kwargs: &[(String, FmtArg)],
        options: TranslateArgs,
    ) -> Result<MessageText, TranslateError> {
        let plugin_translations = self.plugin_manager.registry_storage.translations();
        self.translation_manager.translate(translation_key, args, kwargs, Self::translate_options(options, &plugin_translations))
    }

    /// The text of the translation key in the language, which is what the args get applied to.
    /// `None` if there is no translation of the key
    pub fn translation_formatter(&self, translation_key: &str, options: TranslateArgs) -> Option<String> {
        let plugin_translations = self.plugin_manager.registry_storage.translations();
        self.translation_manager.translation_formatter(translation_key, &Self::translate_options(options, &plugin_translations))
    }

    fn translate_options<'a>(
        options: TranslateArgs<'a>,
        plugin_translations: &'a crate::translation::TranslationStorage,
    ) -> TranslateOptions<'a> {
        let fallback_handler = match options.fallback_language {
            None => LanguageFallbackHandler::auto(),
            Some(None) => LanguageFallbackHandler::none(),
            Some(Some(language)) => LanguageFallbackHandler::specified(language),
        };
        TranslateOptions {
            allow_failure: options.allow_failure,
            language: options.language,
            fallback_handler,
            plugin_translations: Some(plugin_translations),
        }
    }

    /// Make the translation texts of the process translate with this server
    fn install_global_translation(&self) {
        let (translate_handle, language_handle) = (self.handle(), self.handle());
        set_global_translation(Some(GlobalTranslation {
            translate: Arc::new(move |translation_key, args, kwargs, language| {
                let Some(server) = translate_handle.upgrade() else {
                    return MessageText::Str(translation_key.to_string());
                };
                let options = TranslateArgs { language: Some(language), ..Default::default() };
                server.translate(translation_key, args, kwargs, options).unwrap_or_else(|e| {
                    server.logger.error(e);
                    MessageText::Str(translation_key.to_string())
                })
            }),
            language: Arc::new(move || {
                language_handle.upgrade().map_or_else(|| core::DEFAULT_LANGUAGE.to_string(), |server| server.get_language())
            }),
        }));
    }

    pub fn create_internal_translator(&self, part: &str) -> Translator {
        Translator::internal(part)
    }

    // --------------------------
    //          Loaders
    // --------------------------

    pub fn load_config(&self, allowed_missing_file: bool, log: bool) -> Result<(), LoadError> {
        let has_missing = self.config_manager.load(allowed_missing_file)?;
        // load the language before warning missing config to make sure translation is available
        self.on_config_changed(log);
        if log && has_missing {
            let message = self.translate("mcdreforged.config.missing_config", &[], &[], TranslateArgs::default());
            for line in message.map(|message| message.to_plain_text()).unwrap_or_default().lines() {
                self.logger.warning(line);
            }
        }
        Ok(())
    }

    pub fn on_config_changed(&self, log: bool) {
        let _lock = self.config_change_lock.lock().unwrap();
        let config = self.config();

        // update log settings first
        MCColorFormatControl::set_console_color_disabled(config.disable_console_color);
        self.logger.set_debug_options(config.debug.iter().map(|(key, value)| (key.as_str(), *value)));

        // set language second, so mcdr can log with the expected language
        self.translation_manager.set_language(&config.language);
        if log {
            self.logger.info(self.tr.tr("on_config_changed.language_set", fmt_args![&config.language]));
        }

        if log && config.is_debug_on() {
            self.logger.info(self.tr.tr("on_config_changed.debug_mode_on", fmt_args![]));
        }

        // applying other mcdr-scope stuffs
        let or_preferred = |encoding: Option<&String>| -> String {
            encoding.filter(|encoding| !encoding.is_empty()).cloned().unwrap_or_else(encoding_utils::get_preferred_encoding)
        };
        let encoding_method = or_preferred(config.encoding.as_ref());
        let decoding_method = unique_list(match &config.decoding {
            Some(StrOrList::List(decoding)) => decoding.clone(),
            Some(StrOrList::Str(decoding)) => vec![or_preferred(Some(decoding))],
            None => vec![or_preferred(None)],
        });
        if log {
            self.logger.info(
                self.tr.tr("on_config_changed.encoding_decoding_set", fmt_args![&encoding_method, decoding_method.join(",")]),
            );
        }
        *self.encoding_method.write().unwrap() = Some(encoding_method);
        *self.decoding_method.write().unwrap() = decoding_method;

        request_utils::set_proxies(config.http_proxy.as_deref(), config.https_proxy.as_deref());
        self.connect_rcon();

        // trigger general config-changed callbacks
        let callbacks = self.config_changed_callbacks.lock().unwrap().clone();
        for callback in callbacks {
            callback(&config, log);
        }
    }

    pub fn add_config_changed_callback(&self, callback: ConfigLoadedCallback) {
        self.config_changed_callbacks.lock().unwrap().push(callback);
    }

    pub fn load_plugins(&self) {
        let future = self.plugin_manager.refresh_all_plugins();
        match future.result(None) {
            Ok(result) => misc_utils::print_text_to_console(&self.logger, &result.to_rtext(self, true)),
            Err(e) => self.logger.exception("Failed to load the plugins", e),
        }
    }

    pub fn on_plugin_registry_changed(&self) {
        let reg = &self.plugin_manager.registry_storage;
        self.command_manager.register_commands(reg.command_roots());
        self.server_handler_manager.set_plugin_provided_server_handler_holder(reg.server_handler_holder());
        self.reactor_manager.set_info_filters(reg.info_filters());
    }

    // ---------------------------
    //      General Setters
    // ---------------------------
    // for field read-only access, simply use directly reference
    // but for field writing operation, use setters

    pub fn task_executor(&self) -> Arc<SyncTaskExecutor> {
        self.task_executor.read().unwrap().clone()
    }

    pub fn set_task_executor(&self, new_task_executor: Arc<SyncTaskExecutor>) {
        *self.task_executor.write().unwrap() = new_task_executor;
    }

    // ---------------------------
    //   State Getters / Setters
    // ---------------------------

    pub fn is_server_running(&self) -> bool {
        self.server_in_state(&[ServerState::Running, ServerState::Stopping])
    }

    // Flags

    fn has_flag(&self, flag: MCDReforgedFlag) -> bool {
        self.flags.lock().unwrap().contains(flag)
    }

    pub fn is_server_startup(&self) -> bool {
        self.has_flag(MCDReforgedFlag::SERVER_STARTUP)
    }

    pub fn is_server_rcon_ready(&self) -> bool {
        self.has_flag(MCDReforgedFlag::SERVER_RCON_READY)
    }

    pub fn is_interrupt(&self) -> bool {
        self.has_flag(MCDReforgedFlag::INTERRUPT)
    }

    pub fn is_mcdr_exit(&self) -> bool {
        self.mcdr_in_state(&[MCDReforgedState::Stopped])
    }

    pub fn is_mcdr_about_to_exit(&self) -> bool {
        self.mcdr_in_state(&[MCDReforgedState::PreStopped, MCDReforgedState::Stopped])
    }

    pub fn should_exit_after_stop(&self) -> bool {
        self.has_flag(MCDReforgedFlag::EXIT_AFTER_STOP)
    }

    pub fn add_flag(&self, flag: MCDReforgedFlag) {
        self.flags.lock().unwrap().insert(flag);
        self.logger.mdebug(format!("Added MCDReforgedFlag {flag}"), Some(DebugOption::Mcdr));
    }

    pub fn remove_flag(&self, flag: MCDReforgedFlag) {
        self.flags.lock().unwrap().remove(flag);
        self.logger.mdebug(format!("Removed MCDReforgedFlag {flag}"), Some(DebugOption::Mcdr));
    }

    // State

    pub fn server_state(&self) -> ServerState {
        *self.server_state.lock().unwrap()
    }

    pub fn mcdr_state(&self) -> MCDReforgedState {
        *self.mcdr_state.lock().unwrap()
    }

    pub fn server_in_state(&self, states: &[ServerState]) -> bool {
        self.server_state().in_state(states)
    }

    pub fn mcdr_in_state(&self, states: &[MCDReforgedState]) -> bool {
        self.mcdr_state().in_state(states)
    }

    pub fn is_initialized(&self) -> bool {
        self.mcdr_in_state(&[MCDReforgedState::Initialized])
    }

    pub fn set_server_state(&self, state: ServerState) {
        *self.server_state.lock().unwrap() = state;
        self.logger.mdebug(format!("Server state has set to {state}"), Some(DebugOption::Mcdr));
        self.server_state_cv.notify_all();
    }

    pub fn set_mcdr_state(&self, state: MCDReforgedState) {
        *self.mcdr_state.lock().unwrap() = state;
        self.logger.mdebug(format!("MCDR state has set to {state}"), Some(DebugOption::Mcdr));
    }

    /// Wait for a change of the server state, for the given time at most
    fn wait_server_state_change(&self, timeout: Duration) {
        let server_state = self.server_state.lock().unwrap();
        drop(self.server_state_cv.wait_timeout(server_state, timeout).unwrap());
    }

    /// Wait until the server is stopped
    pub fn wait_while_server_running(&self) {
        while self.is_server_running() {
            self.wait_server_state_change(Duration::from_millis(100));
        }
    }

    pub fn should_keep_looping(&self) -> bool {
        if self.server_in_state(&[ServerState::Stopped]) {
            if self.is_interrupt() {
                return false; // if interrupted and stopped
            }
            if self.should_exit_after_stop() {
                return false; // natural server stop, or server_interface.exit() by plugin
            }
            return true;
        }
        !self.is_mcdr_exit()
    }

    // --------------------------
    //      Server Controls
    // --------------------------

    pub fn start_server(&self) -> bool {
        let _lock = self.starting_server_lock.lock().unwrap();
        if self.is_interrupt() {
            self.logger.warning(self.tr.tr("start_server.already_interrupted", fmt_args![]));
            return false;
        }
        if self.is_server_running() {
            self.logger.warning(self.tr.tr("start_server.start_twice", fmt_args![]));
            return false;
        }
        if self.is_mcdr_about_to_exit() {
            self.logger.warning(self.tr.tr("start_server.about_to_exit", fmt_args![]));
            return false;
        }

        let config = self.config();
        let cwd = PathBuf::from(&config.working_directory);
        if !cwd.is_dir() {
            self.logger.error(self.tr.tr("start_server.cwd_not_existed", fmt_args![cwd.display().to_string()]));
            return false;
        }

        self.on_server_start_pre();
        let start_args = StartArguments {
            args: config.start_command.clone(),
            cwd,
            env: misc_utils::prepare_subprocess_environment(config.environment.as_ref(), config.environment_inherit),
        };
        let command_repr = match &start_args.args {
            StrOrList::Str(command) => repr_str(command),
            StrOrList::List(command) => format!("[{}]", command.iter().map(|arg| repr_str(arg)).collect::<Vec<_>>().join(", ")),
        };
        self.logger.info(self.tr.tr("start_server.starting", fmt_args![command_repr]));
        match self.process_manager.start(&start_args) {
            Err(e) => {
                self.logger.exception(self.tr.tr("start_server.start_fail", fmt_args![]), e);
                false
            }
            Ok(()) => {
                self.on_server_start_post();
                true
            }
        }
    }

    fn kill_server(&self) {
        if self.process_manager.is_alive() {
            self.logger.info(self.tr.tr("kill_server.killing", fmt_args![]));
            self.process_manager.kill_process_tree(false);
        } else {
            self.logger.warning("Try to kill the server when the server process has already been terminated");
        }
    }

    /// Returns if this is the first interrupt
    pub fn interrupt(&self) -> bool {
        let first_interrupt = !self.is_interrupt();
        self.logger.info(self.tr.tr(if first_interrupt { "interrupt.soft" } else { "interrupt.hard" }, fmt_args![]));
        if self.is_server_running() {
            self.stop(!first_interrupt);
        }
        self.add_flag(MCDReforgedFlag::INTERRUPT);
        first_interrupt
    }

    /// Stop the server. `forced`: kill the server process, instead of telling the server to stop.
    /// Returns if the server is running
    pub fn stop(&self, forced: bool) -> bool {
        let _lock = self.stop_lock.lock().unwrap();
        if !self.is_server_running() {
            self.logger.warning(self.tr.tr("stop.stop_when_stopped", fmt_args![]));
            return false;
        }
        self.set_server_state(ServerState::Stopping);
        let mut forced = forced;
        if !forced {
            let stop_command = self.server_handler_manager.get_current_handler().get_stop_command();
            self.logger.mdebug(format!("Sending command {} to the server", repr_str(&stop_command)), Some(DebugOption::Process));
            if self.send_with(&stop_command, "\n", None).is_err() {
                self.logger.error(self.tr.tr("stop.stop_fail", fmt_args![]));
                forced = true;
            }
        }
        if forced {
            self.kill_server();
        }
        true
    }

    // --------------------------
    //      Server Logics
    // --------------------------

    fn on_server_start_pre(&self) {
        // we might be on the task executor thread, so we cannot use policy=always_new_task with block=True, or self-join will happen
        let _ = self.plugin_manager.dispatch_event_with(
            &MCDRPluginEvents::SERVER_START_PRE,
            vec![],
            DispatchEventPolicy::EnsureOnThread,
            true,
        );
    }

    fn on_server_start_post(&self) {
        self.set_server_state(ServerState::Running);
        // Set after server state is set to RUNNING, or MCDR might have a chance to exit if the server is started by other thread
        self.add_flag(MCDReforgedFlag::EXIT_AFTER_STOP);
        let pid = self.process_manager.get_pid().map_or_else(|| "None".to_string(), |pid| pid.to_string());
        self.logger.info(self.tr.tr("start_server.pid_info", fmt_args![pid]));
        self.reactor_manager.on_server_start();
        self.plugin_manager.dispatch_event(&MCDRPluginEvents::SERVER_START, vec![]);
    }

    fn on_server_stop(&self) {
        let return_code = self.process_manager.get_return_code();
        match return_code {
            Some(return_code) if return_code < 0 => {
                self.logger.info(self.tr.tr(
                    "on_server_stop.show_return_code_signal",
                    fmt_args![return_code, os_utils::get_signal_name(-return_code)],
                ))
            }
            Some(return_code) => self.logger.info(self.tr.tr("on_server_stop.show_return_code", fmt_args![return_code])),
            None => self.logger.info(self.tr.tr("on_server_stop.show_return_code", fmt_args!["None"])),
        }
        if let Err(e) = self.process_manager.reset() {
            self.logger.exception("Failed to reset the server process manager", e);
        }
        self.set_server_state(ServerState::Stopped);
        self.remove_flag(MCDReforgedFlag::SERVER_STARTUP | MCDReforgedFlag::SERVER_RCON_READY); // removes this two
        self.reactor_manager.on_server_stop();
        if self.is_interrupt() {
            self.logger.info(self.tr.tr("on_server_stop.user_interrupted", fmt_args![]));
        } else {
            self.logger.info(self.tr.tr("on_server_stop.server_stop", fmt_args![]));
        }

        let _ = self.plugin_manager.dispatch_event_with(
            &MCDRPluginEvents::SERVER_STOP,
            vec![return_code.into()],
            DispatchEventPolicy::AlwaysNewTask,
            true,
        );
    }

    /// Send a text to the standard input stream of the server. The error of it is logged
    pub fn send(&self, text: &str) {
        if let Err(e) = self.send_with(text, "\n", None) {
            self.logger.error(format!("Failed to send {} to the server: {e}", repr_str(text)));
        }
    }

    /// Send a text to the standard input stream of the server
    ///
    /// * `ending`: what is appended to the text
    /// * `encoding`: the encoding method for the text. The one of the configuration if it is not given
    ///
    /// It is an error if the text cannot be encoded, or cannot be written to the server
    pub fn send_with(&self, text: &str, ending: &str, encoding: Option<&str>) -> Result<(), String> {
        let configured_encoding = self.encoding_method.read().unwrap().clone();
        let encoding = encoding.or(configured_encoding.as_deref()).unwrap_or("utf8");
        let encoded_text = encoding_utils::encode(&format!("{text}{ending}"), encoding)?;
        if self.is_server_running() {
            self.process_manager.write(&encoded_text).map_err(|e| e.to_string())
        } else {
            self.logger.warning(self.tr.tr("send.send_when_stopped", fmt_args![]));
            let text_repr = if text.chars().count() <= 32 {
                repr_str(text)
            } else {
                format!("{}...", repr_str(&text.chars().take(32).collect::<String>()))
            };
            self.logger.warning(self.tr.tr("send.send_when_stopped.text", fmt_args![text_repr]));
            Ok(())
        }
    }

    fn receive(&self) -> Received {
        let Some(server_output) = self.process_manager.read_line() else {
            return Received::ServerProcessStopped;
        };

        let line_buf = server_output.line;
        let mut errors = Vec::new();
        for encoding in self.decoding_method.read().unwrap().iter() {
            match encoding_utils::decode(&line_buf, encoding) {
                Ok(line_text) => return Received::Line(line_text.trim_matches(['\n', '\r']).to_string()),
                Err(e) => errors.push(format!("{}: {}", repr_str(encoding), repr_str(&e))),
            }
        }
        self.logger
            .error(self.tr.tr("receive.decode_fail", fmt_args![repr_bytes(&line_buf), format!("{{{}}}", errors.join(", "))]));
        Received::DecodeError
    }

    fn tick(&self) {
        let text = match self.receive() {
            Received::Line(text) => text,
            Received::DecodeError => return,
            Received::ServerProcessStopped => {
                self.on_server_stop();
                return;
            }
        };

        // TODO: make use of the is_stdout of the server output
        let handler = self.server_handler_manager.get_current_handler();
        let text = handler.pre_parse_server_stdout(&text);

        let info = match handler.parse_server_stdout(&text) {
            Ok(info) => {
                // formatting the info is costly
                if self.logger.should_log_debug(Some(DebugOption::Handler)) {
                    self.logger.mdebug_no_check(format!("Parsed text from server stdout: {info:?}"));
                }
                info
            }
            Err(e) => {
                if self.logger.should_log_debug(Some(DebugOption::Handler)) {
                    self.logger.mdebug_no_check(format!(
                        "Fail to parse text {} from stdout of the server, using raw handler",
                        repr_str(&text)
                    ));
                    self.logger.mdebug_no_check(format!("    {e}"));
                }
                let basic_handler = self.server_handler_manager.get_basic_handler();
                basic_handler
                    .parse_server_stdout(&text)
                    .unwrap_or_else(|_| abstract_server_handler::get_server_stdout_raw_result(&text))
            }
        };
        self.server_handler_manager.detect_text(&text);

        self.reactor_manager.put_info(info);
    }

    fn on_mcdr_start(self: &Arc<Self>) -> Result<(), ServerStartError> {
        self.logger.info(self.tr.tr("on_mcdr_start.starting", fmt_args![core::NAME, core::VERSION]));
        self.register_signal_handler();
        let started = self
            .watch_dog
            .start()
            .and_then(|()| self.telemetry_reporter_scheduler.start())
            .and_then(|()| start_executor(&self.task_executor()))
            .and_then(|()| start_executor(&self.async_task_executor));
        if let Err(e) = started {
            self.logger.exception("Failed to start the executor threads", e);
            return Err(ServerStartError::default());
        }
        self.preference_manager.load_preferences();
        self.plugin_manager.register_builtin_plugins();
        let server = self.clone();
        self.task_executor().submit(move || server.load_plugins()).wait(None);
        self.plugin_manager.dispatch_event(&MCDRPluginEvents::MCDR_START, vec![]);
        if self.config().disable_console_thread {
            self.logger.info(self.tr.tr("on_mcdr_start.console_disabled", fmt_args![]));
        } else if let Err(e) = start_executor(&self.console_handler) {
            self.logger.exception("Failed to start the console thread", e);
        }
        if self.no_server_start {
            self.logger.info("Server start skipped");
        } else if !self.start_server() {
            return Err(ServerStartError::default());
        }
        if let Err(e) = start_executor(&self.update_helper) {
            self.logger.exception("Failed to start the update helper thread", e);
        }
        if self.config().handler_detection {
            self.server_handler_manager.start_handler_detection();
        }
        self.set_mcdr_state(MCDReforgedState::Running);
        Ok(())
    }

    /// Interrupt MCDR when the process is told to stop: ctrl-c, or a graceful termination
    fn register_signal_handler(&self) {
        *SIGNAL_TARGET.write().unwrap() = Some(self.this.clone());
        SIGNAL_HANDLER.call_once(|| {
            let callback = || {
                let Some(server) = SIGNAL_TARGET.read().unwrap().as_ref().and_then(Weak::upgrade) else {
                    return;
                };
                let Ok(_lock) = SIGNAL_CALLBACK_LOCK.try_lock() else {
                    server
                        .logger
                        .mdebug("Received an interrupt signal, do_callback_lock not acquired, skip", Some(DebugOption::Mcdr));
                    return;
                };
                server.logger.warning("Received an interrupt signal, interrupting MCDR");
                server.interrupt();
            };
            if let Err(e) = ctrlc::set_handler(callback) {
                MCDReforgedLogger::get().exception("Failed to register the signal handler", e);
            }
        });
    }

    fn join_executor(&self, executor: &dyn BackgroundThreadExecutor) {
        if executor.executor_thread().thread().is_none() {
            return; // not started
        }
        let wait_sec = if self.is_interrupt() { 10 } else { 1800 };
        for i in 0..wait_sec {
            if executor.join(Some(Duration::from_secs(1))) {
                return;
            }
            let sec = i + 1;
            if [10, 30, 60, 120, 300, 600, 1800].contains(&sec) {
                self.logger.warning(format!("{} is still alive after {sec} seconds, stack trace:", executor.get_name()));
                for line in self.executor_thread_stack(executor) {
                    self.logger.warning(line);
                }
            }
        }
        self.logger.warning(format!("No more waiting after {wait_sec} seconds, exit anyway"));
    }

    fn on_mcdr_stop(&self) {
        let stop = || {
            self.set_mcdr_state(MCDReforgedState::PreStopped);
            self.logger.info(self.tr.tr("on_mcdr_stop.info", fmt_args![]));

            {
                let _pause = self.watch_dog.pausing(); // it's ok for plugins to take some time
                self.plugin_manager.dispatch_event(&MCDRPluginEvents::MCDR_STOP, vec![]);
                self.plugin_manager.dispatch_event(&MCDRPluginEvents::PLUGIN_UNLOADED, vec![]);

                let task_executor = self.task_executor();
                task_executor.soft_stop();
                self.join_executor(&*task_executor);

                // Stop the async executor after the sync task executor, for best effort on processing all submitted tasks
                self.async_task_executor.stop();
                self.join_executor(&*self.async_task_executor);
                if let Some(runtime) = self.plugin_runtime() {
                    runtime.stop();
                }

                self.watch_dog.stop();
                self.join_executor(&*self.watch_dog);
            }

            self.console_handler.stop();
            self.update_helper.stop();
            self.telemetry_reporter_scheduler.stop();
            self.logger.info(self.tr.tr("on_mcdr_stop.bye", fmt_args![]));
        };
        if let Err(payload) = catch_unwind(AssertUnwindSafe(stop)) {
            self.logger.exception(self.tr.tr("on_mcdr_stop.stop_error", fmt_args![]), panic_message(payload));
        }
        self.set_mcdr_state(MCDReforgedState::Stopped);
    }

    /// Run MCDR until it stops. It can only be done once, with an [initialized](Self::is_initialized) instance
    pub fn run_mcdr(self: &Arc<Self>) -> Result<(), RunError> {
        if !self.mcdr_in_state(&[MCDReforgedState::Initialized]) {
            let message = if self.mcdr_in_state(&[MCDReforgedState::Initializing]) {
                "This instance is not fully initialized"
            } else {
                "MCDR can only start once"
            };
            return Err(RunError::IllegalState(IllegalStateError::new(message)));
        }
        self.main_loop().map_err(RunError::ServerStart)
    }

    fn main_loop(self: &Arc<Self>) -> Result<(), ServerStartError> {
        self.on_mcdr_start()?;
        while self.should_keep_looping() {
            let tick = || {
                if self.is_server_running() {
                    self.tick();
                } else {
                    self.wait_server_state_change(Duration::from_millis(10));
                }
            };
            if let Err(payload) = catch_unwind(AssertUnwindSafe(tick)) {
                if self.is_interrupt() {
                    break;
                }
                self.logger.critical(format!("{}: {}", self.tr.tr("run.error", fmt_args![]), panic_message(payload)));
            }
        }
        self.on_mcdr_stop();
        Ok(())
    }

    pub fn connect_rcon(&self) {
        self.rcon_manager.disconnect();
        let config = self.config();
        let rcon_config = &config.rcon;
        if rcon_config.enable && self.is_server_rcon_ready() {
            let (Some(address), Some(port), Some(password)) = (&rcon_config.address, rcon_config.port, &rcon_config.password)
            else {
                self.logger.warning("rcon config is incomplete, rcon connection skipped");
                return;
            };
            self.rcon_manager.connect(address, port, password);
        }
    }
}
