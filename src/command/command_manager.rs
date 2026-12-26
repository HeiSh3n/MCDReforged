//! Port of `mcdreforged/command/command_manager.py`.

use std::sync::{Arc, RwLock};

use indexmap::IndexMap;

use super::builder::command_builder_utils as utils;
use super::builder::common::{CommandSuggestion, CommandSuggestions, ExecuteError};
use super::builder::exception::{CommandError, CommandErrorKind};
use super::command_source::CommandSource;
use crate::logging::{DebugOption, MCDReforgedLogger};
use crate::mcdr_server::{ServerHandle, TranslateArgs};
use crate::minecraft::rtext::MessageText;
use crate::plugin::plugin_manager::PluginManager;
use crate::plugin::plugin_registry::PluginCommandHolder;
use crate::translation::translation_manager::TranslateError;
use crate::utils::pyformat::repr_str;
use crate::utils::string_utils;

pub struct CommandManager {
    mcdr_server: ServerHandle,
    logger: MCDReforgedLogger,
    root_nodes: RwLock<IndexMap<String, Vec<PluginCommandHolder>>>,
}

impl CommandManager {
    pub fn new(mcdr_server: ServerHandle) -> Self {
        Self { mcdr_server, logger: MCDReforgedLogger::get(), root_nodes: RwLock::default() }
    }

    /// Replace the commands that are registered with the given ones. Port of `start_command_register`
    pub fn register_commands(&self, holders: impl IntoIterator<Item = PluginCommandHolder>) {
        let mut new_root_nodes: IndexMap<String, Vec<PluginCommandHolder>> = IndexMap::new();
        for pch in holders {
            for literal in pch.node.literals() {
                new_root_nodes.entry(literal.clone()).or_default().push(pch.clone());
            }
        }
        for (literal, pch_list) in &new_root_nodes {
            if pch_list.iter().filter(|pch| !pch.allow_duplicates).count() >= 2 {
                let holders: Vec<String> = pch_list.iter().map(ToString::to_string).collect();
                self.logger.warning(format!(
                    "Found duplicated command root literal {}: [{}]",
                    repr_str(literal),
                    holders.join(", ")
                ));
            }
        }
        *self.root_nodes.write().unwrap() = new_root_nodes;
    }

    /// The commands that are registered, by their root literals
    pub fn root_nodes(&self) -> IndexMap<String, Vec<PluginCommandHolder>> {
        self.root_nodes.read().unwrap().clone()
    }

    /// The root literals of the commands that are registered
    pub fn root_literals(&self) -> Vec<String> {
        self.root_nodes.read().unwrap().keys().cloned().collect()
    }

    fn plugin_root_nodes(&self, command: &str) -> Vec<PluginCommandHolder> {
        self.root_nodes.read().unwrap().get(utils::get_element(command)).cloned().unwrap_or_default()
    }

    fn translate_command_error_header(
        &self,
        source: &dyn CommandSource,
        translation_key: &str,
        error: &CommandError,
    ) -> Result<MessageText, TranslateError> {
        let args = if error.is_a(CommandErrorKind::RequirementNotMet) {
            if error.has_custom_reason() {
                return Ok(error.get_reason().clone());
            }
            &[]
        } else {
            error.get_error_data()
        };
        let language = source.get_preference().language;
        let options = TranslateArgs { language: Some(&language), allow_failure: false, ..Default::default() };
        self.mcdr_server.get().translate(translation_key, args, &[], options)
    }

    fn handle_error(&self, source: &Arc<dyn CommandSource>, command: &str, pch: &PluginCommandHolder, error: ExecuteError) {
        match error {
            ExecuteError::Command(error) => {
                if !error.is_handled() {
                    let translation_key =
                        format!("mcdreforged.command_exception.{}", string_utils::hump_to_underline(&error.kind().name()));
                    let mut error = error;
                    match self.translate_command_error_header(&**source, &translation_key, &error) {
                        Ok(message) => error.set_message(message),
                        Err(_) => self.logger.mdebug(
                            format!("Fail to translated command error with key {translation_key}"),
                            Some(DebugOption::Command),
                        ),
                    }
                    source.reply(error.to_rtext());
                }
            }
            ExecuteError::Callback(error) => {
                let path: Vec<String> = error.context.node_path().iter().map(ToString::to_string).collect();
                self.logger.exception(
                    format!(
                        "Error when executing command {}, source={}, node={}, plugin={}, for={}, path=[{}]",
                        repr_str(command),
                        source.repr(),
                        *pch.node,
                        pch.plugin.repr(),
                        repr_str(error.action),
                        path.join(", ")
                    ),
                    &error.error,
                );
            }
        }
    }

    /// Run what the function does as the plugin of the command, and deal with the error of it
    fn handle_command_context_and_error<T>(
        &self,
        source: &Arc<dyn CommandSource>,
        command: &str,
        pch: &PluginCommandHolder,
        func: impl FnOnce() -> Result<T, ExecuteError>,
    ) -> Option<T> {
        match PluginManager::with_plugin_context(&pch.plugin, func) {
            Ok(value) => Some(value),
            Err(error) => {
                self.handle_error(source, command, pch, error);
                None
            }
        }
    }

    pub fn execute_command(&self, command: &str, source: Arc<dyn CommandSource>) {
        let plugin_root_nodes = self.plugin_root_nodes(command);

        if let Some(info) = source.get_info() {
            if !plugin_root_nodes.is_empty() && source.is_console() {
                // If this is a command, don't send it towards the server if it's from console input
                info.cancel_send_to_server();
            }
        }

        let mut executions = Vec::new();
        for pch in &plugin_root_nodes {
            let parsed =
                self.handle_command_context_and_error(&source, command, pch, || pch.node.entry_execute(source.clone(), command));
            for execution in parsed.unwrap_or_default() {
                executions.push((execution, pch));
            }
        }

        // A callback that is not a sync one sends itself to the async task executor
        for (execution, pch) in executions {
            self.handle_command_context_and_error(&source, command, pch, || execution.invoke().map_err(ExecuteError::from));
        }
    }

    pub fn suggest_command(&self, command: &str, source: Arc<dyn CommandSource>) -> CommandSuggestions {
        let plugin_root_nodes = self.plugin_root_nodes(command);
        if plugin_root_nodes.is_empty() {
            return self
                .root_literals()
                .into_iter()
                .map(|literal| CommandSuggestion::new("", literal))
                .collect::<Vec<_>>()
                .into();
        }

        let mut suggestions = CommandSuggestions::default();
        for pch in &plugin_root_nodes {
            let generated = self.handle_command_context_and_error(&source, command, pch, || {
                pch.node.entry_generate_suggestions(source.clone(), command).map_err(ExecuteError::from)
            });
            if let Some(generated) = generated {
                suggestions.extend(generated);
            }
        }
        suggestions
    }
}
