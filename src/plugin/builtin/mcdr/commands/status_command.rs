//! Port of `mcdreforged/plugin/builtin/mcdr/commands/status_command.py`.

use super::SubCommand;
use crate::command::builder::nodes::{Literal, NodeBuilder};
use crate::command::command_source::CommandSource;
use crate::constants::core;
use crate::executor::task_executor_queue::TaskPriority;
use crate::fmt_args;
use crate::minecraft::rtext::{RClickEvent, RColor, RStyle, RText, RTextBase, RTextBuilder};
use crate::permission::permission_level::PermissionLevel;
use crate::process::server_process_manager::get_process_tree_lines;
use crate::utils::thread_utils;

pub fn node(env: &SubCommand) -> Literal {
    let env = env.clone();
    SubCommand::public_command_root(["status"]).runs(move |source, _| print_mcdr_status(&env, source))
}

pub fn print_mcdr_status(env: &SubCommand, source: &dyn CommandSource) {
    let bool_formatter =
        |value: bool| RText::new(if value { "True" } else { "False" }).color(if value { RColor::Green } else { RColor::Red });
    let mcdr_server = env.mcdr_server();

    source.reply(
        env.tr("mcdr_command.print_mcdr_status.line1", fmt_args![core::NAME, core::VERSION])
            .c(RClickEvent::open_url(core::GITHUB_URL))
            .h(RText::new(core::GITHUB_URL).style(RStyle::Underlined).color(RColor::Blue)),
    );

    if !source.has_permission(PermissionLevel::MCDR_CONTROL_LEVEL) {
        return;
    }
    let rcon_status = if env.server_interface().is_rcon_running() { "online" } else { "offline" };
    let lines: [RTextBase; 6] = [
        env.tr("mcdr_command.print_mcdr_status.line2", fmt_args![env.tr(mcdr_server.mcdr_state().value(), fmt_args![])]),
        env.tr("mcdr_command.print_mcdr_status.line3", fmt_args![env.tr(mcdr_server.server_state().value(), fmt_args![])]),
        env.tr("mcdr_command.print_mcdr_status.line4", fmt_args![bool_formatter(mcdr_server.is_server_startup())]),
        env.tr("mcdr_command.print_mcdr_status.line5", fmt_args![bool_formatter(mcdr_server.should_exit_after_stop())]),
        env.tr(
            "mcdr_command.print_mcdr_status.line6",
            fmt_args![env.tr(&format!("mcdr_command.print_mcdr_status.{rcon_status}"), fmt_args![])],
        ),
        env.tr("mcdr_command.print_mcdr_status.line7", fmt_args![mcdr_server.plugin_manager.get_plugin_amount()])
            .c(RClickEvent::suggest_command("!!MCDR plugin list")),
    ];
    for line in lines {
        source.reply(line);
    }

    // ------------ Physical server secrets ------------
    if !source.has_permission(PermissionLevel::PHYSICAL_SERVER_CONTROL_LEVEL) {
        return;
    }

    let process_pid = mcdr_server.process_manager.get_pid();
    let pid_text: RTextBase = match process_pid {
        Some(pid) => pid.into(),
        None => RText::new("N/A").color(RColor::Gray),
    };
    source.reply(env.tr("mcdr_command.print_mcdr_status.extra.pid", fmt_args![pid_text]));
    if let Some(pid) = process_pid.filter(|_| mcdr_server.process_manager.is_alive()) {
        match get_process_tree_lines(pid) {
            Some(lines) => lines.iter().for_each(|line| source.reply(format!("  {line}"))),
            None => (mcdr_server.logger)
                .error(format!("Fail to fetch process tree from pid {pid}: process no longer exists (pid={pid})")),
        }
    }

    let queue_sizes = mcdr_server.task_executor().get_queue_sizes();
    let queue_size = |priority: TaskPriority| queue_sizes.iter().find(|(p, _)| *p == priority).map_or(0, |(_, size)| *size);
    source.reply(env.tr(
        "mcdr_command.print_mcdr_status.extra.queue_info",
        fmt_args![queue_size(TaskPriority::Info), core::MAX_TASK_QUEUE_SIZE_INFO],
    ));
    source.reply(env.tr(
        "mcdr_command.print_mcdr_status.extra.queue_regular",
        fmt_args![queue_size(TaskPriority::Regular), core::MAX_TASK_QUEUE_SIZE_REGULAR],
    ));
    // the threads that MCDR has started, see `thread_utils`
    source.reply(env.tr("mcdr_command.print_mcdr_status.extra.thread", fmt_args![thread_utils::enumerate().len()]));
}
