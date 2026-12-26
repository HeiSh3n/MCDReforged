//! Port of `mcdreforged/plugin/builtin/mcdr/commands/permission_command.py`.

use super::{SubCommand, CONTROL_COMMAND_PREFIX};
use crate::command::builder::common::CommandContext;
use crate::command::builder::nodes::{ArgumentNode, CallbackResult, Literal, NodeBuilder, QuotableText, Text};
use crate::command::command_source::CommandSource;
use crate::minecraft::rtext::{RClickEvent, RColor, RText, RTextBuilder};
use crate::permission::permission_level::PermissionLevel;
use crate::utils::string_utils;
use crate::{fmt_args, rtext_list};

pub fn node(env: &SubCommand) -> Literal {
    let runs = |func: fn(&SubCommand, &dyn CommandSource, &CommandContext) -> CallbackResult<()>| {
        let env = env.clone();
        move |source: &dyn CommandSource, context: &CommandContext| func(&env, source, context)
    };
    let permission_player_node = || {
        let env = env.clone();
        QuotableText::new("player")
            .suggests(move |_, _| env.mcdr_server().permission_manager.get_players().into_iter().collect::<Vec<String>>())
    };

    SubCommand::control_command_root(["permission", "perm"])
        .runs(env.help_message_callback("mcdr_command.help_message.permission"))
        .then(Literal::new("list").runs(runs(list_permission)).then(Text::new("level").runs(runs(list_permission))))
        .then(Literal::new("set").then(permission_player_node().then(Text::new("level").runs(runs(set_player_permission)))))
        .then(
            Literal::of(["query", "q"])
                .runs(runs(query_self_permission))
                .then(permission_player_node().runs(runs(query_player_permission))),
        )
        .then(Literal::of(["remove", "rm"]).then(permission_player_node().runs(runs(remove_player_permission))))
        .then(Literal::of(["setdefault", "setd"]).then(Text::new("level").runs(runs(set_default_permission))))
}

fn validate_player_name(env: &SubCommand, name: &str) -> bool {
    string_utils::is_printable(name) && env.mcdr_server().server_handler_manager.get_current_handler().validate_player_name(name)
}

fn text_arg<'a>(context: &'a CommandContext, key: &str) -> &'a str {
    context.get_str(key).unwrap_or_default()
}

fn set_player_permission(env: &SubCommand, source: &dyn CommandSource, context: &CommandContext) -> CallbackResult<()> {
    let (player, value) = (text_arg(context, "player"), text_arg(context, "level"));
    let permission_manager = &env.mcdr_server().permission_manager;
    let Some(permission_level) = PermissionLevel::get_level(value) else {
        source.reply(env.tr("mcdr_command.invalid_permission_level", fmt_args![]));
        return Ok(());
    };
    if !validate_player_name(env, player) {
        source.reply(env.tr("mcdr_command.invalid_player_name", fmt_args![]));
    // Source with permission level x is allowed manipulate players/level in permission level range [0, x]
    } else if !source.has_permission(permission_level.level.max(permission_manager.get_player_permission_level(player)?)) {
        source.reply(env.tr("mcdr_command.permission_not_enough", fmt_args![]));
    } else {
        permission_manager.set_permission_level(player, permission_level);
        if source.is_player() {
            source.reply(env.tr("permission_manager.set_permission_level.done", fmt_args![player, permission_level.name]));
        }
    }
    Ok(())
}

fn query_self_permission(env: &SubCommand, source: &dyn CommandSource, _context: &CommandContext) -> CallbackResult<()> {
    let level = PermissionLevel::from_value(source.get_permission_level())?;
    source.reply(env.tr("mcdr_command.query_player_permission.self", fmt_args![level.to_string()]));
    Ok(())
}

fn query_player_permission(env: &SubCommand, source: &dyn CommandSource, context: &CommandContext) -> CallbackResult<()> {
    let player = text_arg(context, "player");
    if !validate_player_name(env, player) {
        source.reply(env.tr("mcdr_command.invalid_player_name", fmt_args![]));
        return Ok(());
    }
    match env.mcdr_server().permission_manager.query_player_permission_level(player) {
        Some(level) => {
            let level = PermissionLevel::from_value(level)?;
            source.reply(env.tr("mcdr_command.query_player_permission.player", fmt_args![player, level.to_string()]));
        }
        None => source.reply(env.tr("mcdr_command.query_player_permission.player_unknown", fmt_args![player])),
    }
    Ok(())
}

fn remove_player_permission(env: &SubCommand, source: &dyn CommandSource, context: &CommandContext) -> CallbackResult<()> {
    let player = text_arg(context, "player");
    let permission_manager = &env.mcdr_server().permission_manager;
    if !validate_player_name(env, player) {
        source.reply(env.tr("mcdr_command.invalid_player_name", fmt_args![]));
    } else if !source.has_permission(permission_manager.get_player_permission_level(player)?) {
        source.reply(env.tr("mcdr_command.permission_not_enough", fmt_args![]));
    } else {
        permission_manager.remove_player(player);
        source.reply(env.tr("mcdr_command.remove_player_permission.player_removed", fmt_args![player]));
    }
    Ok(())
}

fn list_permission(env: &SubCommand, source: &dyn CommandSource, context: &CommandContext) -> CallbackResult<()> {
    let permission_manager = &env.mcdr_server().permission_manager;
    let specified_level = context.get_str("level").and_then(PermissionLevel::get_level);
    if specified_level.is_none() {
        // show default level information if target permission not specified
        source.reply(
            env.tr("mcdr_command.list_permission.show_default", fmt_args![permission_manager.get_default_permission_level()])
                .c(RClickEvent::suggest_command(format!("{CONTROL_COMMAND_PREFIX} permission setdefault ")))
                .h(env.tr("mcdr_command.list_permission.suggest_setdefault", fmt_args![])),
        );
    }
    for permission_level in PermissionLevel::INSTANCES {
        if specified_level.is_some_and(|specified_level| specified_level != permission_level) {
            continue;
        }
        let name = permission_level.name;
        source.reply(
            rtext_list![
                RText::new("[").color(RColor::Gray),
                RText::new(name).color(RColor::Yellow),
                RText::new("]").color(RColor::Gray)
            ]
            .c(RClickEvent::run_command(format!("{CONTROL_COMMAND_PREFIX} permission list {name}")))
            .h(env.tr("mcdr_command.list_permission.suggest_list", fmt_args![name])),
        );
        for player in permission_manager.get_permission_group_list(name)? {
            let mut texts = rtext_list![RText::new("- ").color(RColor::Gray), &player];
            if SubCommand::can_see_rtext(source) {
                let quoted = string_utils::auto_quotes(&player);
                texts = rtext_list![
                    texts,
                    rtext_list![
                        RText::new(" [✎]")
                            .color(RColor::Gray)
                            .c(RClickEvent::suggest_command(format!("{CONTROL_COMMAND_PREFIX} permission set {quoted} ")))
                            .h(env.tr("mcdr_command.list_permission.suggest_set", fmt_args![&player])),
                        RText::new(" [×]")
                            .color(RColor::Gray)
                            .c(RClickEvent::suggest_command(format!("{CONTROL_COMMAND_PREFIX} permission remove {quoted}")))
                            .h(env.tr("mcdr_command.list_permission.suggest_disable", fmt_args![&player])),
                    ]
                ];
            }
            source.reply(texts);
        }
    }
    Ok(())
}

fn set_default_permission(env: &SubCommand, source: &dyn CommandSource, context: &CommandContext) -> CallbackResult<()> {
    match PermissionLevel::get_level(text_arg(context, "level")) {
        None => source.reply(env.tr("mcdr_command.invalid_permission_level", fmt_args![])),
        Some(permission_level) if !source.has_permission(permission_level.level) => {
            source.reply(env.tr("mcdr_command.permission_not_enough", fmt_args![]));
        }
        Some(permission_level) => {
            env.mcdr_server().permission_manager.set_default_permission_level(permission_level);
            if source.is_player() {
                source.reply(env.tr("permission_manager.set_default_permission_level.done", fmt_args![permission_level.name]));
            }
        }
    }
    Ok(())
}
