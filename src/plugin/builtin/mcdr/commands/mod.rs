//! The sub commands of the `!!MCDR` command. Port of `mcdreforged/plugin/builtin/mcdr/commands/`.

pub mod debug_command;
pub mod help_command;
pub mod permission_command;
pub mod pim_internal;
pub mod plugin_command;
pub mod plugin_command_pim;
pub mod preference_command;
pub mod reload_command;
pub mod server_command;
pub mod status_command;

use std::sync::{Arc, LazyLock};

use regex::Regex;

use crate::command::builder::common::CommandContext;
use crate::command::builder::nodes::{Literal, NodeBuilder};
use crate::command::builder::tools::Requirements;
use crate::command::command_source::CommandSource;
use crate::mcdr_server::{MCDReforgedServer, ServerHandle};
use crate::minecraft::rtext::{FmtArg, MessageText, RClickEvent, RText, RTextBase, RTextBuilder};
use crate::permission::permission_level::PermissionLevel;
use crate::plugin::builtin::MCDReforgedPlugin;
use crate::plugin::operation_result::PluginOperationResult;
use crate::plugin::si::plugin_server_interface::PluginServerInterface;
use crate::plugin::types::plugin::PluginBase;
use crate::translation::translator::Translator;
use crate::utils::future::Future;

pub const CONTROL_COMMAND_PREFIX: &str = MCDReforgedPlugin::CONTROL_COMMAND_PREFIX;
pub const HELP_COMMAND_PREFIX: &str = MCDReforgedPlugin::HELP_COMMAND_PREFIX;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SubCommandEvent {
    Confirm,
    Abort,
}

struct SubCommandInner {
    mcdr_server: ServerHandle,
    server_interface: Arc<PluginServerInterface>,
    translator: Translator,
}

/// What the sub commands share: the things of the MCDR plugin that they work with.
/// Port of the base class `SubCommand` in `sub_command.py`
#[derive(Clone)]
pub struct SubCommand(Arc<SubCommandInner>);

impl SubCommand {
    pub fn new(base: &PluginBase) -> Self {
        Self(Arc::new(SubCommandInner {
            mcdr_server: base.mcdr_server.clone(),
            server_interface: base.server_interface.clone(),
            translator: Translator::internal(""),
        }))
    }

    // ------------------
    //    Common Utils
    // ------------------

    pub fn tr(&self, key: &str, args: Vec<FmtArg>) -> RTextBase {
        self.0.translator.rtr(key, args).into()
    }

    pub fn mcdr_server(&self) -> Arc<MCDReforgedServer> {
        self.0.mcdr_server.get()
    }

    pub fn server_interface(&self) -> &Arc<PluginServerInterface> {
        &self.0.server_interface
    }

    pub fn owner_command_root<'a>(literals: impl IntoIterator<Item = &'a str>) -> Literal {
        Literal::of(literals).precondition(Requirements::has_permission(PermissionLevel::PHYSICAL_SERVER_CONTROL_LEVEL))
    }

    pub fn control_command_root<'a>(literals: impl IntoIterator<Item = &'a str>) -> Literal {
        Literal::of(literals).precondition(Requirements::has_permission(PermissionLevel::MCDR_CONTROL_LEVEL))
    }

    pub fn public_command_root<'a>(literals: impl IntoIterator<Item = &'a str>) -> Literal {
        Literal::of(literals).requires(Requirements::has_permission(PermissionLevel::USER))
    }

    pub fn can_see_rtext(source: &dyn CommandSource) -> bool {
        source.is_player()
    }

    // ---------------------------------
    //     Refs to MCDReforgedPlugin
    // ---------------------------------

    /// The lines of a help message. A line that shows a command suggests the command when it is clicked
    pub fn get_help_message(&self, source: &dyn CommandSource, translation_key: &str) -> Vec<MessageText> {
        static COMMAND: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"§7(!!MCDR[\w ]*)§").unwrap());
        let _language = source.preferred_language_context();
        let text = self.tr(translation_key, Vec::new()).to_plain_text();
        text.lines()
            .map(|line| match COMMAND.captures(line) {
                Some(command) => RText::new(line).c(RClickEvent::suggest_command(&command[1])).into(),
                None => line.into(),
            })
            .collect()
    }

    pub fn reply_help_message(&self, source: &dyn CommandSource, translation_key: &str) {
        for line in self.get_help_message(source, translation_key) {
            source.reply(line);
        }
    }

    /// The callback of a command that shows a help message
    pub fn help_message_callback(
        &self,
        translation_key: &'static str,
    ) -> impl Fn(&dyn CommandSource, &CommandContext) + Send + Sync + 'static {
        let this = self.clone();
        move |source, _| this.reply_help_message(source, translation_key)
    }

    /// Reply with the result of the plugin operation, once it is done
    pub fn print_plugin_operation_result(&self, source: Arc<dyn CommandSource>, future: &Future<PluginOperationResult>) {
        let this = self.clone();
        future.add_done_callback(move |result| match result {
            Ok(result) => {
                let show_path = source.has_permission(PermissionLevel::PHYSICAL_SERVER_CONTROL_LEVEL);
                source.reply(result.to_rtext(&this.mcdr_server(), show_path));
            }
            Err(e) => this.mcdr_server().logger.error(format!("The plugin operation failed: {e}")),
        });
    }

    /// Call the function, and reply with `mcdr_command.<name>.success` or `mcdr_command.<name>.fail`.
    /// Returns what the function returns, `None` if it failed
    pub fn function_call<T>(
        &self,
        source: &dyn CommandSource,
        func: impl FnOnce() -> Result<T, String>,
        name: &str,
        reply_success: bool,
        msg_args: Vec<FmtArg>,
    ) -> Option<T> {
        match func() {
            Ok(value) => {
                if reply_success {
                    source.reply(self.tr(&format!("mcdr_command.{name}.success"), msg_args));
                }
                Some(value)
            }
            Err(e) => {
                source.reply(self.tr(&format!("mcdr_command.{name}.fail"), msg_args));
                self.mcdr_server().logger.error(e);
                None
            }
        }
    }
}
