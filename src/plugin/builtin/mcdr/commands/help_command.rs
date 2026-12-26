//! Port of `mcdreforged/plugin/builtin/mcdr/commands/help_command.py`.

use super::{SubCommand, HELP_COMMAND_PREFIX};
use crate::command::builder::common::CommandContext;
use crate::command::builder::nodes::{Integer, Literal, NodeBuilder, NumberNode};
use crate::command::command_source::CommandSource;
use crate::fmt_args;
use crate::minecraft::rtext::{RClickEvent, RColor, RText, RTextBase, RTextBuilder};
use crate::plugin::plugin_registry::HelpMessage;

const HELP_MESSAGE_PER_PAGE: i64 = 10;

pub fn node(env: &SubCommand) -> Literal {
    let env = env.clone();
    let process = move |source: &dyn CommandSource, context: &CommandContext| process_help_command(&env, source, context);
    Literal::new(HELP_COMMAND_PREFIX).runs(process.clone()).then(Integer::new("page").at_min(1).runs(process))
}

fn process_help_command(env: &SubCommand, source: &dyn CommandSource, context: &CommandContext) {
    let page = context.get_int("page");
    source.reply(env.tr("mcdr_command.help_message.title", fmt_args![]));
    let matched: Vec<HelpMessage> = (env.mcdr_server().plugin_manager.registry_storage.help_messages())
        .into_iter()
        .filter(|msg| source.has_permission(msg.permission))
        .collect();
    let matched_count = matched.len() as i64;

    let (left, right) = match page {
        Some(page) => (page.saturating_sub(1).saturating_mul(HELP_MESSAGE_PER_PAGE), page.saturating_mul(HELP_MESSAGE_PER_PAGE)),
        None => (0, matched_count),
    };
    for msg in matched.iter().take(right.clamp(0, matched_count) as usize).skip(left.clamp(0, matched_count) as usize) {
        let prefix = RText::new(&msg.prefix).color(RColor::Gray).c(RClickEvent::suggest_command(&msg.prefix));
        let line = RTextBase::format("{}: {}", &fmt_args![prefix, msg.message.clone()], &[]);
        source.reply(line.expect("the format is valid"));
    }

    if let Some(page) = page {
        let page_text = |text: &str, enabled: bool, target_page: i64, hover_key: &str| {
            let text = RText::new(text).color(if enabled { RColor::Gray } else { RColor::DarkGray });
            if !enabled {
                return text;
            }
            text.c(RClickEvent::run_command(format!("{HELP_COMMAND_PREFIX} {target_page}"))).h(env.tr(hover_key, fmt_args![]))
        };
        let has_prev = 0 < left && left < matched_count;
        let has_next = 0 < right && right < matched_count;
        let prev_page = page_text("<-", has_prev, page - 1, "mcdr_command.help_message.previous_page_hover");
        let next_page = page_text("->", has_next, page.saturating_add(1), "mcdr_command.help_message.next_page_hover");
        let page_number = env.tr("mcdr_command.help_message.page_number", fmt_args![page]);
        source.reply(
            RTextBase::format("{} {} {}", &fmt_args![prev_page, page_number, next_page], &[]).expect("the format is valid"),
        );
    }
}
