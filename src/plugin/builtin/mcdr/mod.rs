//! The commands of the MCDR plugin: `!!MCDR` and `!!help`.
//! Port of the commands part of `mcdreforged/plugin/builtin/mcdr/mcdreforged_plugin.py`.

pub mod commands;

use std::sync::Arc;

use self::commands::plugin_command_pim::PluginCommandPimExtension;
use self::commands::{
    debug_command, help_command, permission_command, plugin_command, preference_command, reload_command, server_command,
    status_command, SubCommand, SubCommandEvent, CONTROL_COMMAND_PREFIX, HELP_COMMAND_PREFIX,
};
use crate::command::builder::common::CommandContext;
use crate::command::builder::exception::{CommandError, CommandErrorKind};
use crate::command::builder::nodes::{Literal, NodeBuilder};
use crate::command::builder::tools::Requirements;
use crate::command::command_source::CommandSource;
use crate::executor::task_executor_sync::SubmitOptions;
use crate::fmt_args;
use crate::minecraft::rtext::{RClickEvent, RTextBuilder};
use crate::permission::permission_level::PermissionLevel;
use crate::plugin::plugin_event::{EventCallback, MCDRPluginEvents};
use crate::plugin::types::plugin::{PluginBase, PluginResult};

/// Register the commands and their help messages for the MCDR plugin
pub fn register(base: &PluginBase) -> PluginResult {
    let env = SubCommand::new(base);
    let plugin = base.plugin();
    let pim_ext = PluginCommandPimExtension::new(&env);
    plugin.register_command(main_root(&env, &pim_ext), false)?;
    plugin.register_command(help_command::node(&env), false)?;
    let help_message = |key: &str| env.tr(&format!("mcdr_command.help_message.{key}"), fmt_args![]);
    let level = PermissionLevel::MINIMUM_LEVEL;
    base.server_interface.register_help_message(CONTROL_COMMAND_PREFIX, help_message("mcdr_command"), level)?;
    base.server_interface.register_help_message(HELP_COMMAND_PREFIX, help_message("help_command"), level)?;

    // the plugin installer is the sub command that has something to do when MCDR starts and stops
    let stopping = pim_ext.clone();
    let on_mcdr_stop: EventCallback = Arc::new(move |_, _| {
        stopping.on_mcdr_stop();
        Ok(())
    });
    base.server_interface.register_event_listener(MCDRPluginEvents::MCDR_STOP, on_mcdr_stop, None)?;
    let _ = base
        .mcdr_server
        .get()
        .task_executor()
        .submit_with(move || pim_ext.on_load(), SubmitOptions::default().plugin(Some(plugin)));
    Ok(())
}

fn main_root(env: &SubCommand, pim_ext: &Arc<PluginCommandPimExtension>) -> Literal {
    let on_permission_denied = || {
        let env = env.clone();
        move |source: &dyn CommandSource, error: &CommandError, _: &CommandContext| {
            if !error.is_handled() {
                source.reply(env.tr("mcdr_command.permission_denied", fmt_args![]));
            }
        }
    };
    let on_unknown_argument = || {
        let env = env.clone();
        move |source: &dyn CommandSource, error: &CommandError, _: &CommandContext| {
            if source.has_permission(PermissionLevel::MCDR_CONTROL_LEVEL) {
                let command = error.get_parsed_command().trim_end_matches(' ');
                source.reply(
                    env.tr("mcdr_command.command_not_found", fmt_args![command])
                        .h(env.tr("mcdr_command.command_not_found_suggest", fmt_args![command]))
                        .c(RClickEvent::run_command(command)),
                );
            }
        }
    };
    let process_env = env.clone();
    let process_mcdr_command = move |source: &dyn CommandSource, _: &CommandContext| {
        if source.has_permission(PermissionLevel::MCDR_CONTROL_LEVEL) {
            process_env.reply_help_message(source, "mcdr_command.help_message");
        } else {
            status_command::print_mcdr_status(&process_env, source);
        }
    };
    let check_update_env = env.clone();
    let check_update = move |_: &dyn CommandSource, context: &CommandContext| {
        let source = context.source_arc();
        let reply_func = Arc::new(move |message| source.reply(message));
        check_update_env.mcdr_server().update_helper.check_update(|| true, reply_func);
    };
    let event_callback = |event: SubCommandEvent| {
        let pim_ext = pim_ext.clone();
        move |source: &dyn CommandSource, _: &CommandContext| dispatch_sub_command_event(&pim_ext, source, event)
    };

    Literal::new(CONTROL_COMMAND_PREFIX)
        .requires(Requirements::has_permission(PermissionLevel::USER))
        .runs(process_mcdr_command)
        .on_error(CommandErrorKind::RequirementNotMet, on_permission_denied(), true)
        .on_error(CommandErrorKind::UnknownArgument, on_unknown_argument(), false)
        .on_child_error(CommandErrorKind::RequirementNotMet, on_permission_denied(), true)
        .on_child_error(CommandErrorKind::UnknownArgument, on_unknown_argument(), false)
        .then(SubCommand::control_command_root(["abort"]).runs(event_callback(SubCommandEvent::Abort)))
        .then(SubCommand::control_command_root(["checkupdate", "cu"]).runs(check_update))
        .then(SubCommand::control_command_root(["confirm"]).runs(event_callback(SubCommandEvent::Confirm)))
        .then(debug_command::node(env))
        .then(permission_command::node(env))
        .then(plugin_command::node(env, pim_ext))
        .then(preference_command::node(env))
        .then(reload_command::node(env))
        .then(server_command::node(env))
        .then(status_command::node(env))
}

fn dispatch_sub_command_event(pim_ext: &PluginCommandPimExtension, source: &dyn CommandSource, event: SubCommandEvent) {
    // the plugin installer is what has something to confirm or to abort
    let handled = pim_ext.on_event(source, event);
    if !handled {
        source.reply(match event {
            SubCommandEvent::Confirm => "Nothing to confirm",
            SubCommandEvent::Abort => "Nothing to abort",
        });
    }
}
