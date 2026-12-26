//! Plugin management. Port of `mcdreforged/plugin/plugin_manager.py`.

use std::cell::RefCell;
use std::collections::{HashMap, HashSet, VecDeque};
use std::fs;
use std::panic::{catch_unwind, AssertUnwindSafe};
use std::path::{Path, PathBuf};
use std::sync::{Arc, Condvar, Mutex, RwLock};
use std::thread::{self, ThreadId};

use indexmap::IndexMap;

use super::builtin::{MCDReforgedPlugin, PythonPlugin};
use super::meta::dependency_walker::{DependencyWalker, WalkPlugin};
use super::operation_result::{FailedItem, PluginOperationResult, SingleOperationResult};
use super::plugin_event::{EventArg, EventListener, MCDRPluginEvents, PluginEvent};
use super::plugin_factory;
use super::plugin_registry::PluginRegistryStorage;
use super::types::common::PluginState;
use super::types::plugin::{same_plugin, ModuleInstance, PluginError, PluginRef, PluginResult, RegularPlugin};
use crate::constants::plugin as plugin_constant;
use crate::executor::background_thread_executor::BackgroundThreadExecutor;
use crate::executor::task_executor_sync::SubmitOptions;
use crate::fmt_args;
use crate::logging::{DebugOption, MCDReforgedLogger};
use crate::mcdr_config::MCDReforgedConfig;
use crate::mcdr_server::ServerHandle;
use crate::translation::translator::Translator;
use crate::utils::collection_utils::unique_list;
use crate::utils::exception::SelfJoinError;
use crate::utils::future::{task_error, Future, FutureError, TaskError};
use crate::utils::misc_utils::panic_message;
use crate::utils::pyformat::repr_str;
use crate::utils::{file_utils, string_utils};

thread_local! {
    /// The plugins that the current thread is working for, the innermost one is the last
    static CURRENT_PLUGIN: RefCell<Vec<PluginRef>> = const { RefCell::new(Vec::new()) };
}

/// How the listeners of an event get triggered
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum DispatchEventPolicy {
    /// Trigger the listeners right now, on the current thread
    DirectlyInvoke,
    /// Trigger the listeners right now if the current thread is the task executor thread. Otherwise, in new tasks
    EnsureOnThread,
    /// Trigger the listeners in new tasks of the task executor
    AlwaysNewTask,
}

/// What [`PluginManager::manipulate_plugins`] does
pub struct ManipulateArgs {
    /// The paths of the plugins to load
    pub load: Vec<PathBuf>,
    pub unload: Vec<Arc<dyn RegularPlugin>>,
    pub reload: Vec<Arc<dyn RegularPlugin>>,
    /// The paths of the disabled plugins to enable
    pub enable: Vec<PathBuf>,
    pub disable: Vec<Arc<dyn RegularPlugin>>,
    /// Give those indirectly-unloaded dependent plugins a chance to load again
    pub try_load_indirect_unloaded: bool,
    /// Called when the manipulation starts
    pub entered_callback: Option<Box<dyn FnOnce() + Send>>,
}

impl Default for ManipulateArgs {
    fn default() -> Self {
        Self {
            load: Vec::new(),
            unload: Vec::new(),
            reload: Vec::new(),
            enable: Vec::new(),
            disable: Vec::new(),
            try_load_indirect_unloaded: true,
            entered_callback: None,
        }
    }
}

type ManipulationAction = Box<dyn FnOnce() -> PluginOperationResult + Send>;

#[derive(Default)]
struct ManipulationState {
    /// The thread that is manipulating plugins
    thread: Option<ThreadId>,
    queue: VecDeque<(ManipulationAction, Future<PluginOperationResult>)>,
}

struct CollectWithDependentsResult {
    all: Vec<Arc<dyn RegularPlugin>>,
    indirect: Vec<Arc<dyn RegularPlugin>>,
}

struct UnloadGivenPluginResult {
    result: SingleOperationResult,
    indirect: Vec<Arc<dyn RegularPlugin>>,
}

type RegularFilter<'a> = &'a dyn Fn(&Arc<dyn RegularPlugin>) -> bool;

fn as_plugin(plugin: &Arc<dyn RegularPlugin>) -> PluginRef {
    plugin.clone()
}

fn absolute(path: &Path) -> PathBuf {
    std::path::absolute(path).unwrap_or_else(|_| path.to_path_buf())
}

fn names(plugins: &[Arc<dyn RegularPlugin>]) -> String {
    plugins.iter().map(|plugin| plugin.get_name()).collect::<Vec<_>>().join(", ")
}

pub struct PluginManager {
    mcdr_server: ServerHandle,
    logger: MCDReforgedLogger,
    tr: Translator,
    plugin_directories: RwLock<Vec<PathBuf>>,
    /// plugin storage, id -> Plugin
    plugins: RwLock<IndexMap<String, PluginRef>>,
    /// absolute file_path -> id mapping
    plugin_file_paths: RwLock<HashMap<PathBuf, String>>,
    /// storage for event listeners, help messages and commands
    pub registry_storage: PluginRegistryStorage,
    // plugin manipulation logics
    manipulation: Mutex<ManipulationState>,
    manipulation_done: Condvar,
}

impl PluginManager {
    pub fn new(mcdr_server: ServerHandle) -> Self {
        Self {
            mcdr_server,
            logger: MCDReforgedLogger::get(),
            tr: Translator::internal("plugin_manager"),
            plugin_directories: RwLock::default(),
            plugins: RwLock::default(),
            plugin_file_paths: RwLock::default(),
            registry_storage: PluginRegistryStorage::new(),
            manipulation: Mutex::default(),
            manipulation_done: Condvar::new(),
        }
    }

    pub fn on_mcdr_config_loaded(&self, config: &MCDReforgedConfig, log: bool) {
        self.set_plugin_directories(Some(&config.plugin_directories));
        if log {
            self.logger.info(self.tr.tr("on_config_changed.plugin_directories_set", fmt_args![]));
            for directory in self.plugin_directories() {
                self.logger.info(format!("- {}", directory.display()));
            }
        }
    }

    pub fn touch_directory() {
        if let Err(e) = file_utils::touch_directory(plugin_constant::PLUGIN_CONFIG_DIRECTORY) {
            MCDReforgedLogger::get()
                .exception(format!("Failed to create directory {}", plugin_constant::PLUGIN_CONFIG_DIRECTORY), e);
        }
    }

    // --------------------------
    //   Getters / Setters etc.
    // --------------------------

    /// The plugin that the current thread is working for
    pub fn get_plugin_in_current_context() -> Option<PluginRef> {
        CURRENT_PLUGIN.with_borrow(|plugins| plugins.last().cloned())
    }

    /// Run the function as the plugin
    pub fn with_plugin_context<T>(plugin: &PluginRef, func: impl FnOnce() -> T) -> T {
        struct PopGuard;
        impl Drop for PopGuard {
            fn drop(&mut self) {
                CURRENT_PLUGIN.with_borrow_mut(|plugins| plugins.pop());
            }
        }
        CURRENT_PLUGIN.with_borrow_mut(|plugins| plugins.push(plugin.clone()));
        let _guard = PopGuard;
        func()
    }

    pub fn plugin_directories(&self) -> Vec<PathBuf> {
        self.plugin_directories.read().unwrap().clone()
    }

    pub fn get_plugin_amount(&self) -> usize {
        self.plugins.read().unwrap().len()
    }

    pub fn get_all_plugins(&self) -> Vec<PluginRef> {
        self.plugins.read().unwrap().values().cloned().collect()
    }

    pub fn get_regular_plugins(&self) -> Vec<Arc<dyn RegularPlugin>> {
        self.get_all_plugins().into_iter().filter_map(|plugin| plugin.as_regular()).collect()
    }

    pub fn get_plugin_from_id(&self, plugin_id: &str) -> Option<PluginRef> {
        self.plugins.read().unwrap().get(plugin_id).cloned()
    }

    pub fn get_regular_plugin_from_id(&self, plugin_id: &str) -> Option<Arc<dyn RegularPlugin>> {
        self.get_plugin_from_id(plugin_id)?.as_regular()
    }

    pub fn set_plugin_directories(&self, plugin_directories: Option<&[String]>) {
        let plugin_directories: Vec<PathBuf> =
            unique_list(plugin_directories.unwrap_or_default().iter().cloned()).into_iter().map(PathBuf::from).collect();
        for plugin_directory in &plugin_directories {
            if let Err(e) = file_utils::touch_directory(plugin_directory) {
                self.logger.exception(format!("Failed to create plugin directory {}", plugin_directory.display()), e);
            }
        }
        *self.plugin_directories.write().unwrap() = plugin_directories;
    }

    pub fn contains_plugin_file(&self, file_path: impl AsRef<Path>) -> bool {
        self.plugin_file_paths.read().unwrap().contains_key(&absolute(file_path.as_ref()))
    }

    pub fn contains_plugin_id(&self, plugin_id: &str) -> bool {
        self.plugins.read().unwrap().contains_key(plugin_id)
    }

    pub fn verify_plugin_path_to_load(&self, plugin_path: impl AsRef<Path>) -> bool {
        let path = absolute(plugin_path.as_ref());
        self.plugin_directories().iter().any(|plugin_dir| path.starts_with(absolute(plugin_dir)))
    }

    // ---------------------------------------
    //   Builtin plugin operation
    // ---------------------------------------

    fn add_builtin_plugin(&self, plugin: PluginRef) {
        self.add_plugin(&plugin);
        plugin.set_state(PluginState::Loaded);
        if let Err(e) = plugin.load() {
            self.logger.exception(format!("Failed to load builtin plugin {}", plugin.get_name()), e);
        }
        plugin.set_state(PluginState::Ready);
    }

    pub fn register_builtin_plugins(&self) {
        self.add_builtin_plugin(MCDReforgedPlugin::new(&self.mcdr_server));
        // the python plugin stands for the python interpreter, so there is not one without an interpreter
        if let Some(runtime) = self.mcdr_server.get().plugin_runtime() {
            self.add_builtin_plugin(PythonPlugin::new(&self.mcdr_server, &runtime.python_version()));
        }
        self.sort_plugins_by_id();
        self.update_registry();
    }

    // ------------------------------------------------
    //   Actual operations that add / remove a plugin
    // ------------------------------------------------

    fn add_plugin(&self, plugin: &PluginRef) {
        let plugin_id = plugin.get_id();
        let mut plugins = self.plugins.write().unwrap();
        if plugins.contains_key(&plugin_id) {
            self.logger
                .critical(format!("Something is not correct, a plugin with existed plugin id {} is added", repr_str(&plugin_id)));
        }
        if let Some(regular) = plugin.clone().as_regular() {
            self.plugin_file_paths.write().unwrap().insert(absolute(&regular.file_path()), plugin_id.clone());
        }
        plugins.insert(plugin_id, plugin.clone());
    }

    fn remove_plugin(&self, plugin: &PluginRef) {
        if !plugin.is_builtin() {
            if let Some(plugin_id) = plugin.try_get_id() {
                self.plugins.write().unwrap().shift_remove(&plugin_id);
            }
            if let Some(regular) = plugin.clone().as_regular() {
                self.plugin_file_paths.write().unwrap().remove(&absolute(&regular.file_path()));
            }
        }
    }

    // ----------------------------
    //   Single Plugin Operations
    // ----------------------------

    fn make_plugin_path(plugin: &PluginRef) -> String {
        match plugin.clone().as_regular() {
            Some(regular) => regular.file_path().display().to_string(),
            None => "@@builtin@@".to_string(),
        }
    }

    fn log_plugin_loading_error(&self, plugin: &PluginRef, e: &PluginError, err_msg_tr_key: &str) {
        let err_msg = self.tr.tr(err_msg_tr_key, fmt_args![plugin.get_name()]);
        match e {
            PluginError::RequirementCheckFailure(message) => {
                self.logger.error(err_msg);
                self.logger.error(self.tr.tr("load_plugin.resolution_error", fmt_args![plugin.get_name(), message]));
            }
            PluginError::IllegalPluginStructure(message) => {
                self.logger.error(err_msg);
                self.logger.error(self.tr.tr("load_plugin.plugin_structure_error", fmt_args![plugin.get_name(), message]));
            }
            _ => self.logger.exception(err_msg, e),
        }
    }

    fn create_regular_plugin(&self, file_path: &Path) -> PluginResult<Arc<dyn RegularPlugin>> {
        let plugin_type = plugin_factory::get_plugin_type_from_path(file_path, false).ok_or_else(|| {
            PluginError::Other(task_error(format!("Trying to create a regular plugin with invalid path {}", file_path.display())))
        })?;
        let runtime = self.mcdr_server.get().plugin_runtime().ok_or_else(|| {
            PluginError::Other(task_error(format!(
                "Cannot load plugin {}: the python runtime is not available",
                file_path.display()
            )))
        })?;
        runtime.create_regular_plugin(&self.mcdr_server, file_path, plugin_type)
    }

    fn load_plugin_from_path(&self, file_path: &Path) -> Option<Arc<dyn RegularPlugin>> {
        let regular = match self.create_regular_plugin(file_path) {
            Ok(regular) => regular,
            Err(e) => {
                self.logger.exception(self.tr.tr("load_plugin.fail", fmt_args![file_path.display().to_string()]), e);
                return None;
            }
        };
        let plugin = as_plugin(&regular);
        if let Err(e) = plugin.load() {
            self.log_plugin_loading_error(&plugin, &e, "load_plugin.fail");
            return None;
        }
        match self.get_plugin_from_id(&plugin.get_id()) {
            None => {
                self.add_plugin(&plugin);
                self.logger.info(self.tr.tr("load_plugin.success", fmt_args![plugin.get_name()]));
                Some(regular)
            }
            Some(existed_plugin) => {
                let plugin_path = regular.file_path().display().to_string();
                self.logger.error(self.tr.tr(
                    "load_plugin.duplicate",
                    fmt_args![
                        plugin.get_name(),
                        &plugin_path,
                        existed_plugin.get_name(),
                        Self::make_plugin_path(&existed_plugin)
                    ],
                ));
                if let Err(e) = plugin.unload() {
                    // should never come here
                    self.logger.exception(
                        self.tr.tr("load_plugin.unload_duplication_fail", fmt_args![plugin.get_name(), &plugin_path]),
                        e,
                    );
                }
                // quickly remove this plugin
                if let Err(e) = plugin.remove() {
                    self.logger.exception(format!("Failed to remove duplicated plugin {}", plugin.get_name()), e);
                }
                None
            }
        }
    }

    fn unload_plugin_instance(&self, plugin: &PluginRef) -> bool {
        if plugin.in_states(&[PluginState::Ready]) {
            if let Err(e) = plugin.receive_event(&MCDRPluginEvents::PLUGIN_UNLOADED, &[]) {
                self.logger.error(e);
            }
        }
        let ret = match plugin.unload() {
            Err(e) => {
                // should never come here
                plugin.set_state(PluginState::Unloading); // a fallback set state
                self.logger.exception(self.tr.tr("unload_plugin.fail", fmt_args![plugin.get_name()]), e);
                false
            }
            Ok(()) => {
                self.logger.info(self.tr.tr("unload_plugin.success", fmt_args![plugin.get_name()]));
                true
            }
        };
        self.remove_plugin(plugin);
        ret
    }

    fn reload_plugin_instance(&self, plugin: &PluginRef) -> bool {
        if let Err(e) = plugin.reload() {
            self.log_plugin_loading_error(plugin, &e, "reload_plugin.fail");
            self.unload_plugin_instance(plugin);
            return false;
        }
        // in case the plugin id changes into an existed plugin id
        match self.get_plugin_from_id(&plugin.get_id()) {
            None => {
                self.add_plugin(plugin);
                self.logger.info(self.tr.tr("reload_plugin.success", fmt_args![plugin.get_name()]));
                true
            }
            Some(existed_plugin) => {
                let plugin_path = Self::make_plugin_path(plugin);
                self.logger.error(self.tr.tr(
                    "load_plugin.duplicate",
                    fmt_args![
                        plugin.get_name(),
                        &plugin_path,
                        existed_plugin.get_name(),
                        Self::make_plugin_path(&existed_plugin)
                    ],
                ));
                if let Err(e) = plugin.unload() {
                    // should never come here
                    self.logger.exception(
                        self.tr.tr("load_plugin.unload_duplication_fail", fmt_args![plugin.get_name(), &plugin_path]),
                        e,
                    );
                }
                false
            }
        }
    }

    // ---------------------------------------
    //   Regular Plugin Collector & Handlers
    // ---------------------------------------

    fn collect_possible_plugin_file_paths(&self) -> Vec<PathBuf> {
        let mut paths = Vec::new();
        for plugin_directory in self.plugin_directories() {
            match fs::read_dir(&plugin_directory) {
                Ok(entries) => {
                    let mut file_paths: Vec<PathBuf> = entries.filter_map(|entry| Some(entry.ok()?.path())).collect();
                    file_paths.sort();
                    paths.extend(file_paths.into_iter().filter(|file_path| plugin_factory::is_plugin(file_path)));
                }
                Err(_) => self
                    .logger
                    .warning(format!("Plugin directory {} not found", repr_str(&plugin_directory.display().to_string()))),
            }
        }
        paths
    }

    fn load_given_new_plugins(&self, plugin_paths: &[PathBuf]) -> SingleOperationResult {
        let mut result = SingleOperationResult::default();
        for file_path in plugin_paths {
            let existing_plugin_id = self.plugin_file_paths.read().unwrap().get(&absolute(file_path)).cloned();
            if let Some(existing_plugin_id) = existing_plugin_id {
                self.logger
                    .warning(format!("Skipped loading of an existing plugin {existing_plugin_id} at {}", file_path.display()));
                result.fail(file_path.clone());
                continue;
            }

            match self.load_plugin_from_path(file_path) {
                None => result.fail(file_path.clone()),
                Some(plugin) => result.succeed(plugin),
            }
        }
        result
    }

    fn collect_new_plugins(&self, collect_filter: &dyn Fn(&Path) -> bool, possible_paths: Option<Vec<PathBuf>>) -> Vec<PathBuf> {
        let possible_paths = possible_paths.unwrap_or_else(|| self.collect_possible_plugin_file_paths());
        possible_paths
            .into_iter()
            .filter(|file_path| !self.contains_plugin_file(file_path) && collect_filter(file_path))
            .collect()
    }

    fn create_dependency_walker(&self) -> DependencyWalker {
        DependencyWalker::new(self.get_all_plugins().into_iter().filter_map(|plugin| {
            let metadata = plugin.get_metadata().ok()?;
            Some(WalkPlugin {
                id: metadata.id.clone(),
                name: plugin.get_name(),
                version: metadata.version.clone(),
                dependencies: metadata.dependencies.clone(),
                is_builtin: plugin.is_builtin(),
            })
        }))
    }

    fn collect_regular_plugins_with_dependents(
        &self,
        select_filter: RegularFilter,
        specific: Option<&Arc<dyn RegularPlugin>>,
        operation_name: &str,
        collect_filter: RegularFilter,
    ) -> CollectWithDependentsResult {
        let plugin_list = specific.map_or_else(|| self.get_regular_plugins(), |plugin| vec![plugin.clone()]);
        let selected_plugins: Vec<Arc<dyn RegularPlugin>> =
            plugin_list.into_iter().filter(|plugin| select_filter(plugin)).collect();

        let mut walker = self.create_dependency_walker();
        walker.walk();

        // affected = selected + selected's children
        // NOTES: might collect plugins in any states (e.g. LOADED and not READY)
        let mut affected_plugin_ids: Vec<String> = Vec::new();
        for selected_plugin in &selected_plugins {
            match walker.get_children(&selected_plugin.get_id()) {
                Ok(children) => affected_plugin_ids.extend(children),
                Err(e) => {
                    self.logger.error(format!("Failed to get the dependents of plugin {}: {e}", selected_plugin.get_name()))
                }
            }
        }

        // affected_plugin_ids --(collect_filter)-> collected_plugins
        // in topo order (after sort), parent first
        let mut collected_plugins: Vec<(i64, Arc<dyn RegularPlugin>)> = Vec::new();
        for plugin_id in unique_list(affected_plugin_ids) {
            let Some(affected_plugin) = self.get_regular_plugin_from_id(&plugin_id) else {
                self.logger.error(format!("Could not find plugin with id {plugin_id}"));
                continue;
            };
            if collect_filter(&affected_plugin) {
                let topo_order = walker.get_topo_order(&plugin_id).unwrap_or_else(|_| {
                    self.logger.error(format!("Failed to get topo order for plugin {}", affected_plugin.get_name()));
                    i64::MAX
                });
                collected_plugins.push((topo_order, affected_plugin));
            }
        }
        collected_plugins.sort_by_key(|(topo_order, _)| *topo_order);
        let collected_plugins: Vec<Arc<dyn RegularPlugin>> = collected_plugins.into_iter().map(|(_, plugin)| plugin).collect();

        let is_selected = |plugin: &Arc<dyn RegularPlugin>| {
            selected_plugins.iter().any(|selected| same_plugin(&as_plugin(selected), &as_plugin(plugin)))
        };
        let indirect_plugins: Vec<Arc<dyn RegularPlugin>> =
            collected_plugins.iter().filter(|plugin| !is_selected(plugin)).cloned().collect();
        if self.logger.should_log_debug(Some(DebugOption::Plugin)) {
            let colon = if collected_plugins.is_empty() { "" } else { ":" };
            self.logger.mdebug_no_check(format!("Collected {}x plugin{colon}", collected_plugins.len()));
            if !collected_plugins.is_empty() {
                self.logger.mdebug_no_check(format!("- selected {}x: {}", selected_plugins.len(), names(&selected_plugins)));
                self.logger.mdebug_no_check(format!("- affected {}x: {}", indirect_plugins.len(), names(&indirect_plugins)));
            }
        }
        if !indirect_plugins.is_empty() {
            self.logger.info(format!(
                "Collected {}x extra plugins for {operation_name} due to dependency associations: {}",
                indirect_plugins.len(),
                names(&indirect_plugins)
            ));
        }

        CollectWithDependentsResult { all: collected_plugins, indirect: indirect_plugins }
    }

    fn unload_given_plugins(&self, filter: RegularFilter) -> UnloadGivenPluginResult {
        let affected_plugins = self.collect_regular_plugins_with_dependents(filter, None, "unload", &|_| true);
        let mut result = SingleOperationResult::default();
        for plugin in &affected_plugins.all {
            let plugin = as_plugin(plugin);
            let success = self.unload_plugin_instance(&plugin);
            result.record(plugin, success);
        }
        UnloadGivenPluginResult { result, indirect: affected_plugins.indirect }
    }

    fn reload_ready_plugins(&self, filter: RegularFilter) -> SingleOperationResult {
        let ready_state_check = |plugin: &Arc<dyn RegularPlugin>| plugin.in_states(&[PluginState::Ready]);
        let select_filter = |plugin: &Arc<dyn RegularPlugin>| ready_state_check(plugin) && filter(plugin);

        let affected_plugins =
            self.collect_regular_plugins_with_dependents(&select_filter, None, "reload", &ready_state_check).all;
        let mut result = SingleOperationResult::default();

        // child first, parent last
        for plugin in affected_plugins.iter().rev() {
            self.unload_plugin_instance(&as_plugin(plugin));
        }

        // parent first, child last
        // actually the order is not sensitive here, but why not
        for plugin in &affected_plugins {
            let plugin = as_plugin(plugin);
            let success = self.reload_plugin_instance(&plugin);
            result.record(plugin, success);
        }
        result
    }

    // ---------------------------
    //   Multi-Plugin Operations
    // ---------------------------

    // Current behavior for plugin operations
    //
    // Steps to take
    //   load: load, check dept, finalization
    //   unload: unload, finalization
    //   reload: unload, load, check dept, finalization
    //
    // Common path: unload, load, check dept, finalization
    //
    // In detailed:
    // 1. Do unload in reversed topo order:
    //   a. dispatch plugin unload event
    //   b. unload plugin object
    //
    // 2. Load plugins
    // 3. Check dependencies
    //
    // 4. Finalization (`finalize_plugin_manipulation`)
    //   a. Remove / Get-ready plugin objects
    //   b. Do load in topo order: dispatch on_load event
    //   c. Update registry
    //   d. Sort plugins
    //
    // When to dispatch load/unload event:
    // - load: after dept check
    // - unload: immediately
    //
    // New sync operations will be queued and delayed
    //   see `run_manipulation`

    fn finalize_plugin_manipulation(
        &self,
        load_result: SingleOperationResult,
        unload_result: SingleOperationResult,
        reload_result: SingleOperationResult,
    ) -> PluginOperationResult {
        let mut walker = self.create_dependency_walker();
        let walk_result = walker.walk();
        let mut dependency_check_result = SingleOperationResult::default(); // topo order in success_list
        for item in walk_result {
            let Some(plugin) = self.get_plugin_from_id(&item.plugin_id) else {
                continue;
            };
            dependency_check_result.record(plugin.clone(), item.success);
            if !item.success {
                let reason = item.reason.map_or_else(|| "None".to_string(), |reason| reason.to_string());
                self.logger.error(self.tr.tr("check_plugin_dependencies.item_failed", fmt_args![plugin.get_name(), reason]));
                self.unload_plugin_instance(&plugin);
            }
        }

        self.logger.mdebug(self.tr.tr("check_plugin_dependencies.topo_order", fmt_args![]), Some(DebugOption::Plugin));
        for plugin in &dependency_check_result.success_list {
            self.logger.mdebug(format!("- {}", plugin.get_name()), Some(DebugOption::Plugin));
        }

        // Expected plugin states:
        //                   success_list        fail_list
        // load_result       LOADED              N/A
        // unload_result     UNLOADING           UNLOADING
        // reload_result     LOADED              UNLOADING
        // dep_chk_result    LOADED              UNLOADING

        self.registry_storage.clear(); // in case plugin invokes dispatch_event during on_load. don't let them trigger listeners

        let is_newly_loaded = |plugin: &PluginRef| load_result.contains_success(plugin) || reload_result.contains_success(plugin);
        let failed_plugins = |result: &SingleOperationResult| -> Vec<PluginRef> {
            result
                .failed_list
                .iter()
                .filter_map(|item| match item {
                    FailedItem::Plugin(plugin) => Some(plugin.clone()),
                    FailedItem::Path(_) => None,
                })
                .collect()
        };
        let to_be_removed_plugins: Vec<PluginRef> = [
            unload_result.success_list.clone(),
            failed_plugins(&unload_result),
            failed_plugins(&reload_result),
            failed_plugins(&dependency_check_result),
        ]
        .concat();

        // collect removed plugin module instance in case e.g. reloading when a plugin file was renamed
        // so its on_load event can still have the old entry module
        let mut removed_plugins_module_instance: HashMap<String, Option<ModuleInstance>> = HashMap::new();
        for plugin in &to_be_removed_plugins {
            if let (Some(regular), Some(plugin_id)) = (plugin.clone().as_regular(), plugin.try_get_id()) {
                removed_plugins_module_instance.insert(plugin_id, regular.entry_module_instance());
            }
        }

        // do remove
        for plugin in &to_be_removed_plugins {
            if let Err(e) = plugin.remove() {
                self.logger.exception(format!("Failed to remove plugin {}", plugin.get_name()), e);
            }
        }

        // get ready
        for plugin in &dependency_check_result.success_list {
            if is_newly_loaded(plugin) {
                if let Err(e) = plugin.ready() {
                    self.logger.exception(format!("Failed to get plugin {} ready", plugin.get_name()), e);
                }
            }
        }

        // PLUGIN_LOADED event
        for plugin in &dependency_check_result.success_list {
            if !is_newly_loaded(plugin) {
                continue;
            }
            if let Some(regular) = plugin.clone().as_regular() {
                let old_entry_module_instance = regular
                    .old_entry_module_instance()
                    .or_else(|| removed_plugins_module_instance.get(&plugin.get_id()).cloned().flatten());
                let arg = old_entry_module_instance.map_or(EventArg::None, EventArg::Object);
                if let Err(e) = plugin.receive_event(&MCDRPluginEvents::PLUGIN_LOADED, &[arg]) {
                    self.logger.error(e);
                }
            }
        }

        // they should all be ready
        for plugin in self.get_regular_plugins() {
            if let Err(e) = plugin.assert_state(&[PluginState::Ready], None) {
                self.logger.critical(e);
            }
        }

        self.update_registry();
        self.sort_plugins_by_id();

        PluginOperationResult { load_result, unload_result, reload_result, dependency_check_result }
    }

    fn sort_plugins_by_id(&self) {
        self.plugins.write().unwrap().sort_unstable_keys();
    }

    fn update_registry(&self) {
        self.registry_storage.clear();
        for plugin in self.get_all_plugins() {
            self.registry_storage.collect(&plugin, &plugin.base().plugin_registry);
        }
        self.registry_storage.arrange();
        self.mcdr_server.get().on_plugin_registry_changed();
    }

    fn refresh_plugins(&self, reload_filter: RegularFilter) -> PluginOperationResult {
        let possible_paths = self.collect_possible_plugin_file_paths();
        let possible_paths_set: HashSet<&PathBuf> = possible_paths.iter().collect();

        let unload_select_filter =
            |plugin: &Arc<dyn RegularPlugin>| !plugin.file_exists() || !possible_paths_set.contains(&plugin.file_path());

        let unload_result = self.unload_given_plugins(&unload_select_filter).result;
        // indirect plugin will be collected inside collect_new_plugins
        let load_result = self.load_given_new_plugins(&self.collect_new_plugins(&|_| true, Some(possible_paths.clone())));
        let reload_result = self.reload_ready_plugins(reload_filter);

        self.finalize_plugin_manipulation(load_result, unload_result, reload_result)
    }

    // --------------
    //   Interfaces
    // --------------

    fn run_manipulation(&self, action: ManipulationAction, wait_if_async: bool) -> Future<PluginOperationResult> {
        let server = self.mcdr_server.get();
        let task_executor = server.task_executor();
        if !task_executor.is_on_thread() {
            let result_future: Future<PluginOperationResult> = Future::new();
            let (task_server, task_result_future) = (server.clone(), result_future.clone());
            let executor_future = task_executor.submit(move || {
                task_server.plugin_manager.run_manipulation(action, true).add_done_callback(move |outcome| {
                    match outcome {
                        Ok(result) => task_result_future.set_result(result.clone()),
                        Err(FutureError::Failed(e)) => task_result_future.set_error(e.clone()),
                        Err(_) => task_result_future.cancel(),
                    };
                });
            });
            if wait_if_async {
                if let Err(FutureError::Failed(e)) = executor_future.result(None) {
                    result_future.set_error(e);
                }
            }
            return result_future;
        }

        let future: Future<PluginOperationResult> = Future::new();
        let current_thread = thread::current().id();
        let mut state = self.manipulation.lock().unwrap();
        if state.thread == Some(current_thread) {
            state.queue.push_back((action, future.clone()));
            self.logger.mdebug("Detected chained sync plugin manipulation, queueing", Some(DebugOption::Plugin));
            return future;
        }
        while state.thread.is_some() {
            state = self.manipulation_done.wait(state).unwrap();
        }
        state.thread = Some(current_thread);
        state.queue.push_back((action, future.clone()));

        struct Release<'a>(&'a PluginManager);
        impl Drop for Release<'_> {
            fn drop(&mut self) {
                self.0.manipulation.lock().unwrap_or_else(|e| e.into_inner()).thread = None;
                self.0.manipulation_done.notify_all();
            }
        }
        while let Some((queued_action, queued_future)) = state.queue.pop_front() {
            drop(state);
            {
                let _release_on_panic = Release(self);
                let result = queued_action();
                queued_future.set_result(result);
                std::mem::forget(_release_on_panic);
            }
            state = self.manipulation.lock().unwrap();
        }
        state.thread = None;
        drop(state);
        self.manipulation_done.notify_all();
        future
    }

    /// It is an error if a path to load is not in a plugin directory of MCDR, or if a file to enable cannot be renamed
    pub fn manipulate_plugins(&self, args: ManipulateArgs) -> Result<Future<PluginOperationResult>, String> {
        let ManipulateArgs { load, unload, reload, enable, disable, try_load_indirect_unloaded, entered_callback } = args;
        let mut to_load_paths = load;
        let to_unload_plugins: Vec<Arc<dyn RegularPlugin>> = unload.into_iter().chain(disable.iter().cloned()).collect();
        let to_reload_plugins = reload;

        for path in enable {
            if plugin_factory::is_disabled_plugin(&path) {
                let file_name = path.file_name().map(|name| name.to_string_lossy().into_owned()).unwrap_or_default();
                let new_file_path =
                    path.with_file_name(string_utils::remove_suffix(&file_name, plugin_constant::DISABLED_PLUGIN_FILE_SUFFIX));
                if new_file_path.is_file() {
                    self.logger.warning(format!("Overwriting existing file {}", new_file_path.display()));
                }
                fs::rename(&path, &new_file_path)
                    .map_err(|e| format!("Failed to rename {} to {}: {e}", path.display(), new_file_path.display()))?;
                to_load_paths.push(new_file_path);
            }
        }

        for path in &to_load_paths {
            if !self.verify_plugin_path_to_load(path) {
                let directories: Vec<String> =
                    self.plugin_directories().iter().map(|directory| repr_str(&directory.display().to_string())).collect();
                return Err(format!(
                    "Given plugin path {} to load is outside of MCDR's possible plugin directories [{}]",
                    repr_str(&path.display().to_string()),
                    directories.join(", ")
                ));
            }
        }

        let to_unload_plugin_ids: HashSet<String> = to_unload_plugins.iter().map(|plugin| plugin.get_id()).collect();
        let to_reload_plugin_ids: HashSet<String> = to_reload_plugins.iter().map(|plugin| plugin.get_id()).collect();

        if to_unload_plugin_ids.len() + to_load_paths.len() + to_reload_plugin_ids.len() == 0 {
            if let Some(entered_callback) = entered_callback {
                entered_callback();
            }
            return Ok(Future::completed(PluginOperationResult::of_empty()));
        }

        let server = self.mcdr_server.get();
        let manipulate_action = move || {
            let manager = &server.plugin_manager;
            if let Some(entered_callback) = entered_callback {
                entered_callback();
            }

            let unload_result = manager.unload_given_plugins(&|plugin| to_unload_plugin_ids.contains(&plugin.get_id()));
            if try_load_indirect_unloaded {
                // give those indirectly-unloaded dependent plugins a chance to load again
                for indirect_plugin in &unload_result.indirect {
                    if indirect_plugin.file_exists() {
                        let path = indirect_plugin.file_path();
                        manager.logger.mdebug(
                            format!("Add indirect to_load path {}", repr_str(&path.display().to_string())),
                            Some(DebugOption::Plugin),
                        );
                        to_load_paths.push(path);
                    }
                }
            }
            let load_result = manager.load_given_new_plugins(&to_load_paths);
            let reload_result = manager.reload_ready_plugins(&|plugin| to_reload_plugin_ids.contains(&plugin.get_id()));
            manager.finalize_plugin_manipulation(load_result, unload_result.result, reload_result)
        };

        let logger = self.logger.clone();
        let done_callback = move |_: &Result<PluginOperationResult, FutureError>| {
            for plugin in disable {
                if plugin.file_exists() {
                    let plugin_path = plugin.file_path();
                    let mut disabled_path = plugin_path.clone().into_os_string();
                    disabled_path.push(plugin_constant::DISABLED_PLUGIN_FILE_SUFFIX);
                    let disabled_path = PathBuf::from(disabled_path);
                    if disabled_path.is_file() {
                        logger.warning(format!("Overwriting existing file {}", disabled_path.display()));
                    }
                    if let Err(e) = fs::rename(&plugin_path, &disabled_path) {
                        logger.exception(format!("Failed to rename {} to {}", plugin_path.display(), disabled_path.display()), e);
                    }
                }
            }
        };

        let future = self.run_manipulation(Box::new(manipulate_action), true);
        future.add_done_callback(done_callback);
        Ok(future)
    }

    fn entered(&self, key: &'static str, target: String) -> Option<Box<dyn FnOnce() + Send>> {
        let (logger, tr) = (self.logger.clone(), self.tr.clone());
        Some(Box::new(move || logger.info(tr.tr(key, fmt_args![target]))))
    }

    pub fn load_plugin(&self, file_path: &Path) -> Result<Future<PluginOperationResult>, String> {
        self.manipulate_plugins(ManipulateArgs {
            load: self.collect_new_plugins(&|path| path == file_path, None),
            entered_callback: self.entered("load_plugin.entered", file_path.display().to_string()),
            ..Default::default()
        })
    }

    pub fn unload_plugin(&self, plugin: Arc<dyn RegularPlugin>) -> Result<Future<PluginOperationResult>, String> {
        let entered_callback = self.entered("unload_plugin.entered", plugin.get_name());
        self.manipulate_plugins(ManipulateArgs { unload: vec![plugin], entered_callback, ..Default::default() })
    }

    pub fn reload_plugin(&self, plugin: Arc<dyn RegularPlugin>) -> Result<Future<PluginOperationResult>, String> {
        let entered_callback = self.entered("reload_plugin.entered", plugin.get_name());
        self.manipulate_plugins(ManipulateArgs { reload: vec![plugin], entered_callback, ..Default::default() })
    }

    pub fn enable_plugin(&self, file_path: &Path) -> Result<Future<PluginOperationResult>, String> {
        self.logger.info(self.tr.tr("enable_plugin.entered", fmt_args![file_path.display().to_string()]));
        self.manipulate_plugins(ManipulateArgs { enable: vec![file_path.to_path_buf()], ..Default::default() })
    }

    pub fn disable_plugin(&self, plugin: Arc<dyn RegularPlugin>) -> Result<Future<PluginOperationResult>, String> {
        self.logger.info(self.tr.tr("disable_plugin.entered", fmt_args![plugin.get_name()]));
        self.manipulate_plugins(ManipulateArgs { disable: vec![plugin], ..Default::default() })
    }

    pub fn refresh_all_plugins(&self) -> Future<PluginOperationResult> {
        let server = self.mcdr_server.get();
        let refresh_all_plugins_action = move || {
            let manager = &server.plugin_manager;
            manager.logger.info(manager.tr.tr("refresh_all_plugins.entered", fmt_args![]));
            manager.refresh_plugins(&|_| true)
        };
        self.run_manipulation(Box::new(refresh_all_plugins_action), true)
    }

    pub fn refresh_changed_plugins(&self) -> Future<PluginOperationResult> {
        let server = self.mcdr_server.get();
        let refresh_changed_plugins_action = move || {
            let manager = &server.plugin_manager;
            manager.logger.info(manager.tr.tr("refresh_changed_plugins.entered", fmt_args![]));
            manager.refresh_plugins(&|plugin| plugin.file_changed())
        };
        self.run_manipulation(Box::new(refresh_changed_plugins_action), true)
    }

    // ----------------
    //   Plugin Event
    // ----------------

    /// Dispatch the event to its listeners, in new tasks of the task executor
    pub fn dispatch_event(&self, event: &PluginEvent, args: Vec<EventArg>) {
        let _ = self.dispatch_event_with(event, args, DispatchEventPolicy::AlwaysNewTask, false);
    }

    /// `block`: wait until all the listeners are done.
    /// It is an error if that means to wait for a task on the task executor thread itself
    pub fn dispatch_event_with(
        &self,
        event: &PluginEvent,
        args: Vec<EventArg>,
        dispatch_policy: DispatchEventPolicy,
        block: bool,
    ) -> Result<(), SelfJoinError> {
        if self.logger.should_log_debug(Some(DebugOption::Plugin)) {
            self.logger.mdebug_no_check(format!("Dispatching {event} with args {args:?}"));
        }

        let server = self.mcdr_server.get();
        let task_executor = server.task_executor();
        let is_on_executor_thread = task_executor.is_on_thread();
        let should_submit_task = dispatch_policy == DispatchEventPolicy::AlwaysNewTask
            || (dispatch_policy == DispatchEventPolicy::EnsureOnThread && !is_on_executor_thread);
        if block && should_submit_task && is_on_executor_thread {
            return Err(SelfJoinError::default());
        }

        let args: Arc<[EventArg]> = args.into();
        let mut future1_list: Vec<Future<()>> = Vec::new();
        let mut future2_list: Vec<Future<Future<()>>> = Vec::new();
        for listener in self.registry_storage.get_event_listeners(&event.id) {
            if should_submit_task {
                let options = SubmitOptions::default().plugin(Some(listener.plugin.clone()));
                let (task_server, task_args) = (server.clone(), args.clone());
                let func = move || task_server.plugin_manager.trigger_listener(&listener, &task_args);
                if let Ok(f2) = task_executor.submit_with(func, options) {
                    future2_list.push(f2);
                }
            } else {
                future1_list.push(self.trigger_listener(&listener, &args));
            }
        }

        if block {
            for f2 in future2_list {
                if let Ok(f1) = f2.result(None) {
                    future1_list.push(f1);
                }
            }
            for f1 in future1_list {
                f1.wait(None);
            }
        }
        Ok(())
    }

    /// Call the listener. The error of it is logged. The future is done when the listener has been called
    pub fn trigger_listener(&self, listener: &EventListener, args: &[EventArg]) -> Future<()> {
        fn invoke(listener: &EventListener, args: &[EventArg]) -> Result<(), TaskError> {
            let server_interface = &listener.plugin.base().server_interface;
            catch_unwind(AssertUnwindSafe(|| (listener.callback)(server_interface, args)))
                .unwrap_or_else(|payload| Err(task_error(panic_message(payload))))
        }

        let server = self.mcdr_server.get();
        if let Some(future_callback) = &listener.future_callback {
            let server_interface = &listener.plugin.base().server_interface;
            return Self::with_plugin_context(&listener.plugin, || {
                catch_unwind(AssertUnwindSafe(|| future_callback(server_interface, args))).unwrap_or_else(|payload| {
                    self.logger
                        .exception(format!("Error invoking async listener {listener}"), task_error(panic_message(payload)));
                    Future::completed(())
                })
            });
        }
        if listener.is_async {
            let (listener, args, logger) = (listener.clone(), args.to_vec(), self.logger.clone());
            let plugin = listener.plugin.clone();
            let func = move || {
                if let Err(e) = Self::with_plugin_context(&listener.plugin, || invoke(&listener, &args)) {
                    logger.exception(format!("Error invoking async listener {listener}"), e);
                }
                Ok(())
            };
            server.async_task_executor.submit(func, Some(plugin))
        } else {
            // XXX: these `with` calls are much costly then the listener callback
            let result = Self::with_plugin_context(&listener.plugin, || {
                server.task_executor().with_plugin_if_on_thread(&listener.plugin, || invoke(listener, args))
            });
            if let Err(e) = result {
                self.logger.exception(format!("Error invoking listener {listener}"), e);
            }
            Future::completed(())
        }
    }
}
