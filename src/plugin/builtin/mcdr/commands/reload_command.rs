//! Port of `mcdreforged/plugin/builtin/mcdr/commands/reload_command.py`.

use super::SubCommand;
use crate::command::builder::common::CommandContext;
use crate::command::builder::nodes::{Literal, NodeBuilder};
use crate::command::command_source::CommandSource;

pub fn node(env: &SubCommand) -> Literal {
    let runs = |func: fn(&SubCommand, &dyn CommandSource, &CommandContext)| {
        let env = env.clone();
        move |source: &dyn CommandSource, context: &CommandContext| func(&env, source, context)
    };
    SubCommand::control_command_root(["r", "reload"])
        .runs(env.help_message_callback("mcdr_command.help_message.reload"))
        .then(Literal::of(["plugin", "plg"]).runs(runs(refresh_changed_plugins)))
        .then(Literal::of(["config", "cfg"]).runs(runs(reload_config)))
        .then(Literal::of(["permission", "perm"]).runs(runs(reload_permission)))
        .then(Literal::new("all").runs(runs(reload_all)))
}

fn refresh_changed_plugins(env: &SubCommand, source: &dyn CommandSource, context: &CommandContext) {
    let func = || Ok(env.mcdr_server().plugin_manager.refresh_changed_plugins());
    if let Some(future) = env.function_call(source, func, "refresh_changed_plugins", false, Vec::new()) {
        env.print_plugin_operation_result(context.source_arc(), &future);
    }
}

fn reload_config(env: &SubCommand, source: &dyn CommandSource, _context: &CommandContext) {
    let func = || env.mcdr_server().load_config(true, true).map_err(|e| e.to_string());
    env.function_call(source, func, "reload_config", true, Vec::new());
}

fn reload_permission(env: &SubCommand, source: &dyn CommandSource, _context: &CommandContext) {
    let func = || env.mcdr_server().permission_manager.load_permission_file(true).map_err(|e| e.to_string());
    env.function_call(source, func, "reload_permission", true, Vec::new());
}

fn reload_all(env: &SubCommand, source: &dyn CommandSource, context: &CommandContext) {
    reload_config(env, source, context);
    reload_permission(env, source, context);
    refresh_changed_plugins(env, source, context);
}
