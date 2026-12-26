//! Port of `mcdreforged/plugin/builtin/mcdr/commands/server_command.py`.

use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;

use super::SubCommand;
use crate::command::builder::nodes::{Literal, NodeBuilder};
use crate::command::command_source::CommandSource;
use crate::fmt_args;
use crate::plugin::si::server_interface::ServerInterface;
use crate::utils::thread_utils;

type ServerControlFunction = fn(&ServerInterface) -> bool;

const FUNCTIONS: [(&str, ServerControlFunction); 6] = [
    ("start", ServerInterface::start),
    ("stop", ServerInterface::stop),
    ("stop_exit", ServerInterface::stop_exit),
    ("exit", ServerInterface::exit),
    ("restart", ServerInterface::restart),
    ("kill", ServerInterface::kill),
];

pub fn node(env: &SubCommand) -> Literal {
    let mut node = SubCommand::owner_command_root(["server"]).runs(env.help_message_callback("mcdr_command.help_message.server"));
    // if there is a restart going on
    let restarting = Arc::new(AtomicBool::new(false));
    for (func_name, func) in FUNCTIONS {
        let (env, restarting) = (env.clone(), restarting.clone());
        node = node.then(
            Literal::new(func_name)
                .runs(move |_, context| common_operation(&env, context.source_arc(), func, func_name, &restarting)),
        );
    }
    node
}

fn do_operation(env: &SubCommand, source: &dyn CommandSource, func: ServerControlFunction, func_name: &str) {
    if func(env.server_interface()) {
        source.reply(env.tr(&format!("mcdr_command.server.{func_name}.success"), fmt_args![]));
    } else {
        source.reply(env.tr(&format!("mcdr_command.server.{func_name}.failed"), fmt_args![]));
        if !source.is_console() {
            source.reply(env.tr("mcdr_command.server.see_console", fmt_args![]));
        }
    }
}

/// Ends the restart, however it ends
struct RestartGuard(Arc<AtomicBool>);

impl Drop for RestartGuard {
    fn drop(&mut self) {
        self.0.store(false, Ordering::Release);
    }
}

fn common_operation(
    env: &SubCommand,
    source: Arc<dyn CommandSource>,
    func: ServerControlFunction,
    func_name: &'static str,
    restarting: &Arc<AtomicBool>,
) {
    if func_name != "restart" {
        return do_operation(env, &*source, func, func_name);
    }
    // the restart waits for the server to stop, so it runs on its own thread
    if restarting.swap(true, Ordering::AcqRel) {
        source.reply(env.tr(&format!("mcdr_command.server.{func_name}.spam"), fmt_args![]));
        return;
    }
    let (guard, thread_env) = (RestartGuard(restarting.clone()), env.clone());
    let spawned = thread_utils::start_thread("ServerRestart", move || {
        let _guard = guard;
        do_operation(&thread_env, &*source, func, func_name);
    });
    if let Err(e) = spawned {
        env.mcdr_server().logger.exception("Failed to start the thread to restart the server", e);
    }
}
