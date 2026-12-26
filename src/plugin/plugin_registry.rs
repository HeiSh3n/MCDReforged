//! Port of `mcdreforged/plugin/plugin_registry.py`.

use std::collections::HashMap;
use std::fmt;
use std::sync::{Arc, Mutex, RwLock};

use super::plugin_event::EventListener;
use super::types::plugin::PluginRef;
use crate::command::builder::nodes::Literal;
use crate::handler::server_handler::ServerHandler;
use crate::handler::server_handler_manager::PluginProvidedServerHandlerHolder;
use crate::info_reactor::info_filter::{InfoFilter, InfoFilterHolder};
use crate::logging::MCDReforgedLogger;
use crate::minecraft::rtext::RTextBase;
use crate::translation::{extend_storage, update_storage, TranslationStorage};
use crate::utils::pyformat::repr_str;
use crate::utils::yaml_data_storage::YamlMap;

pub const DEFAULT_LISTENER_PRIORITY: i32 = 1000;

#[derive(Clone)]
pub struct HelpMessage {
    pub plugin: PluginRef,
    pub prefix: String,
    pub message: RTextBase,
    pub permission: i32,
}

impl HelpMessage {
    /// `message`: a text, or a text component. For a mapping from language to text,
    /// make it one with `RTextMCDRTranslation::from_translation_dict`
    pub fn new(plugin: PluginRef, prefix: impl Into<String>, message: impl Into<RTextBase>, permission: i32) -> Self {
        Self { plugin, prefix: prefix.into(), message: message.into(), permission }
    }

    fn sort_key(&self) -> (String, &str) {
        (self.prefix.to_lowercase(), &self.prefix)
    }
}

impl fmt::Display for HelpMessage {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(
            f,
            "HelpMessage(prefix={}, message={}, permission={})",
            repr_str(&self.prefix),
            repr_str(&self.message.to_plain_text()),
            self.permission
        )
    }
}

/// A tuple for tracking the plugin of the node
#[derive(Clone)]
pub struct PluginCommandHolder {
    pub plugin: PluginRef,
    pub node: Literal,
    pub allow_duplicates: bool,
}

impl fmt::Display for PluginCommandHolder {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(
            f,
            "PluginCommandHolder(plugin={}, node={}, allow_duplicates={})",
            self.plugin.repr(),
            *self.node,
            if self.allow_duplicates { "True" } else { "False" }
        )
    }
}

#[derive(Default)]
struct RegistryData {
    event_listeners: HashMap<String, Vec<EventListener>>,
    help_messages: Vec<HelpMessage>,
    command_roots: Vec<PluginCommandHolder>,
    translations: TranslationStorage,
    server_handler: Option<Arc<dyn ServerHandler>>,
    info_filters: Vec<InfoFilterHolder>,
}

/// What a plugin registers
#[derive(Default)]
pub struct PluginRegistry {
    data: Mutex<RegistryData>,
}

impl PluginRegistry {
    pub fn clear(&self) {
        *self.data.lock().unwrap() = RegistryData::default();
    }

    pub fn get_event_listeners(&self, event_id: &str) -> Vec<EventListener> {
        self.data.lock().unwrap().event_listeners.get(event_id).cloned().unwrap_or_default()
    }

    pub fn help_messages(&self) -> Vec<HelpMessage> {
        self.data.lock().unwrap().help_messages.clone()
    }

    pub fn register_help_message(&self, help_message: HelpMessage) {
        self.data.lock().unwrap().help_messages.push(help_message);
    }

    pub fn register_event_listener(&self, event_id: &str, listener: EventListener) {
        self.data.lock().unwrap().event_listeners.entry(event_id.to_string()).or_default().push(listener);
    }

    /// Only a literal node is accepted to be a root node
    pub fn register_command(&self, plugin: PluginRef, node: Literal, allow_duplicates: bool) {
        self.data.lock().unwrap().command_roots.push(PluginCommandHolder { plugin, node, allow_duplicates });
    }

    pub fn register_translation(
        &self,
        language: &str,
        mapping: &YamlMap,
        target_storage: &PluginRegistryStorage,
    ) -> Result<(), String> {
        // Translation should be updated immediately
        update_storage(&mut self.data.lock().unwrap().translations, language, mapping)?;
        let mut translations = target_storage.translations.write().unwrap();
        update_storage(Arc::make_mut(&mut translations), language, mapping)
    }

    pub fn register_server_handler(&self, server_handler: Arc<dyn ServerHandler>) {
        self.data.lock().unwrap().server_handler = Some(server_handler);
    }

    pub fn register_info_filter(&self, plugin: PluginRef, info_filter: Arc<dyn InfoFilter>) {
        self.data.lock().unwrap().info_filters.push(InfoFilterHolder { filter: info_filter, plugin });
    }
}

/// What all plugins register, collected
pub struct PluginRegistryStorage {
    logger: MCDReforgedLogger,
    data: RwLock<RegistryData>,
    /// Shared with whom is translating, so a translation never waits for a plugin that registers one
    translations: RwLock<Arc<TranslationStorage>>,
    pch: Mutex<Option<PluginProvidedServerHandlerHolder>>,
}

impl Default for PluginRegistryStorage {
    fn default() -> Self {
        Self::new()
    }
}

impl PluginRegistryStorage {
    pub fn new() -> Self {
        Self { logger: MCDReforgedLogger::get(), data: RwLock::default(), translations: RwLock::default(), pch: Mutex::new(None) }
    }

    pub fn clear(&self) {
        *self.data.write().unwrap() = RegistryData::default();
        *self.translations.write().unwrap() = Arc::default();
        *self.pch.lock().unwrap() = None;
    }

    pub fn get_event_listeners(&self, event_id: &str) -> Vec<EventListener> {
        self.data.read().unwrap().event_listeners.get(event_id).cloned().unwrap_or_default()
    }

    pub fn help_messages(&self) -> Vec<HelpMessage> {
        self.data.read().unwrap().help_messages.clone()
    }

    pub fn translations(&self) -> Arc<TranslationStorage> {
        self.translations.read().unwrap().clone()
    }

    pub fn collect(&self, plugin: &PluginRef, plugin_registry: &PluginRegistry) {
        let source = plugin_registry.data.lock().unwrap();
        let mut data = self.data.write().unwrap();
        for (event_id, plg_listeners) in &source.event_listeners {
            data.event_listeners.entry(event_id.clone()).or_default().extend(plg_listeners.iter().cloned());
        }
        data.help_messages.extend(source.help_messages.iter().cloned());
        data.command_roots.extend(source.command_roots.iter().cloned());
        extend_storage(Arc::make_mut(&mut self.translations.write().unwrap()), &source.translations);

        if let Some(server_handler) = &source.server_handler {
            let mut pch = self.pch.lock().unwrap();
            match pch.as_ref() {
                Some(existing) => self.logger.warning(format!(
                    "Found multiple plugin-defined server handlers: previous {} by plugin {}, current {} by plugin {}. Ignoring the current one",
                    repr_str(&existing.server_handler.get_name()),
                    existing.plugin.get_name(),
                    repr_str(&server_handler.get_name()),
                    plugin.get_name()
                )),
                None => *pch = Some(PluginProvidedServerHandlerHolder { server_handler: server_handler.clone(), plugin: plugin.clone() }),
            }
        }

        data.info_filters.extend(source.info_filters.iter().cloned());
    }

    pub fn arrange(&self) {
        let mut data = self.data.write().unwrap();
        data.help_messages.sort_by(|a, b| a.sort_key().cmp(&b.sort_key()));
        for listeners in data.event_listeners.values_mut() {
            listeners.sort_by_key(|listener| listener.priority);
        }
    }

    pub fn command_roots(&self) -> Vec<PluginCommandHolder> {
        self.data.read().unwrap().command_roots.clone()
    }

    pub fn server_handler_holder(&self) -> Option<PluginProvidedServerHandlerHolder> {
        self.pch.lock().unwrap().clone()
    }

    pub fn info_filters(&self) -> Vec<InfoFilterHolder> {
        self.data.read().unwrap().info_filters.clone()
    }
}
