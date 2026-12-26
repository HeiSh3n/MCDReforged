//! Port of `mcdreforged/plugin/builtin/mcdr/commands/plugin_command.py`.

use std::path::{Path, PathBuf};
use std::sync::Arc;

use super::plugin_command_pim::PluginCommandPimExtension;
use super::{SubCommand, CONTROL_COMMAND_PREFIX};
use crate::command::builder::common::CommandContext;
use crate::command::builder::nodes::{ArgumentNode, CallbackResult, Literal, NodeBuilder, QuotableText, Text};
use crate::command::command_source::CommandSource;
use crate::minecraft::rtext::{RClickEvent, RColor, RStyle, RText, RTextBase, RTextBuilder, RTextList};
use crate::permission::permission_level::PermissionLevel;
use crate::plugin::operation_result::{PluginOperationResult, PluginResultType};
use crate::plugin::plugin_manager::PluginManager;
use crate::plugin::types::plugin::RegularPlugin;
use crate::utils::future::Future;
use crate::{fmt_args, rtext_list};

type OperationFuture = Result<Future<PluginOperationResult>, String>;
type PathOperation = fn(&PluginManager, &Path) -> OperationFuture;
type PluginOperation = fn(&PluginManager, Arc<dyn RegularPlugin>) -> OperationFuture;

fn base_name(file_path: &str) -> String {
    Path::new(file_path).file_name().map(|name| name.to_string_lossy().to_string()).unwrap_or_default()
}

pub fn node(env: &SubCommand, pim_ext: &Arc<PluginCommandPimExtension>) -> Literal {
    let runs = |func: fn(&SubCommand, &dyn CommandSource, &CommandContext) -> CallbackResult<()>| {
        let env = env.clone();
        move |source: &dyn CommandSource, context: &CommandContext| func(&env, source, context)
    };
    let plugin_id_node = || {
        let env = env.clone();
        Text::new("plugin_id").suggests(move |_, _| {
            let plugins = env.mcdr_server().plugin_manager.get_regular_plugins();
            plugins.iter().map(|plugin| plugin.get_id()).collect::<Vec<String>>()
        })
    };
    let unloaded_plugin_node = || {
        let env = env.clone();
        QuotableText::new("file_name").suggests(move |_, _| {
            env.server_interface().get_unloaded_plugin_list().iter().map(|path| base_name(path)).collect::<Vec<String>>()
        })
    };
    let disabled_plugin_node = || {
        let env = env.clone();
        QuotableText::new("file_name").suggests(move |_, _| {
            env.server_interface().get_disabled_plugin_list().iter().map(|path| base_name(path)).collect::<Vec<String>>()
        })
    };

    let root = SubCommand::control_command_root(["plugin", "plg"])
        .runs(env.help_message_callback("mcdr_command.help_message.plugin"))
        .then(Literal::new("list").runs(runs(list_plugin)))
        .then(Literal::new("info").then(plugin_id_node().runs(runs(show_plugin_info))))
        .then(Literal::new("load").then(unloaded_plugin_node().runs(runs(load_plugin))))
        .then(Literal::new("enable").then(disabled_plugin_node().runs(runs(enable_plugin))))
        .then(Literal::new("reload").then(plugin_id_node().runs(runs(reload_plugin))))
        .then(Literal::new("unload").then(plugin_id_node().runs(runs(unload_plugin))))
        .then(Literal::new("disable").then(plugin_id_node().runs(runs(disable_plugin))))
        .then(Literal::of(["reloadall", "ra"]).runs(runs(reload_all_plugin)));
    pim_ext.get_command_child_nodes().into_iter().fold(root, |root, node| root.then(node))
}

/// A gray button that runs a command when it is clicked
fn button(env: &SubCommand, text: &str, command: String, hover_key: &str, hover_arg: &str) -> RTextBase {
    RText::new(text).color(RColor::Gray).c(RClickEvent::run_command(command)).h(env.tr(hover_key, fmt_args![hover_arg]))
}

fn list_plugin(env: &SubCommand, source: &dyn CommandSource, _context: &CommandContext) -> CallbackResult<()> {
    let not_loaded_plugin_list = env.server_interface().get_unloaded_plugin_list();
    let disabled_plugin_list = env.server_interface().get_disabled_plugin_list();
    let current_plugins = env.mcdr_server().plugin_manager.get_all_plugins();
    let can_see_rtext = SubCommand::can_see_rtext(source);
    let prefix = CONTROL_COMMAND_PREFIX;

    source.reply(env.tr("mcdr_command.list_plugin.info_loaded_plugin", fmt_args![current_plugins.len()]));
    for plugin in current_plugins {
        let meta = plugin.get_metadata().map_err(|e| e.to_string())?;
        let identifier = plugin.get_identifier().map_err(|e| e.to_string())?;
        let mut displayed_name: RTextBase = RText::new(&meta.name).into();
        if !can_see_rtext {
            displayed_name = displayed_name + RText::new(format!(" ({identifier})")).color(RColor::Gray);
        }
        let mut texts = RTextList::new([
            RText::new("- ").color(RColor::Gray),
            displayed_name
                .c(RClickEvent::run_command(format!("{prefix} plugin info {}", meta.id)))
                .h(env.tr("mcdr_command.list_plugin.suggest_info", fmt_args![identifier])),
        ]);
        if can_see_rtext && !plugin.is_builtin() {
            for (text, operation) in [("[↻]", "reload"), ("[↓]", "unload"), ("[×]", "disable")] {
                let command = format!("{prefix} plugin {operation} {}", meta.id);
                texts.append(" ");
                texts.append(button(env, text, command, &format!("mcdr_command.list_plugin.suggest_{operation}"), &meta.id));
            }
        }
        source.reply(RTextBase::from(texts));
    }

    let reply_files = |title_key: &str, file_paths: &[String], button_text: &str, operation: &str| {
        source.reply(env.tr(title_key, fmt_args![file_paths.len()]));
        for file_path in file_paths {
            let file_name = base_name(file_path);
            let mut file_name_text: RTextBase = RText::new(&file_name).into();
            if source.has_permission(PermissionLevel::PHYSICAL_SERVER_CONTROL_LEVEL) {
                file_name_text = file_name_text.h(file_path);
            }
            let mut texts = RTextList::new([RText::new("- ").color(RColor::Gray), file_name_text]);
            if can_see_rtext {
                let command = format!("{prefix} plugin {operation} {file_name}");
                texts.append(" ");
                texts.append(button(
                    env,
                    button_text,
                    command,
                    &format!("mcdr_command.list_plugin.suggest_{operation}"),
                    &file_name,
                ));
            }
            source.reply(RTextBase::from(texts));
        }
    };
    reply_files("mcdr_command.list_plugin.info_disabled_plugin", &disabled_plugin_list, "[✔]", "enable");
    reply_files("mcdr_command.list_plugin.info_not_loaded_plugin", &not_loaded_plugin_list, "[↑]", "load");
    Ok(())
}

fn show_plugin_info(env: &SubCommand, source: &dyn CommandSource, context: &CommandContext) -> CallbackResult<()> {
    let plugin_id = context.get_str("plugin_id").unwrap_or_default();
    let Some(plugin) = env.mcdr_server().plugin_manager.get_plugin_from_id(plugin_id) else {
        source.reply(env.tr("mcdr_command.invalid_plugin_id", fmt_args![plugin_id]));
        return Ok(());
    };
    let meta = plugin.get_metadata().map_err(|e| e.to_string())?;
    source.reply(rtext_list![
        RText::new(&meta.name).color(RColor::Yellow).style(RStyle::Bold).h(plugin.to_string()),
        " ",
        RText::new(format!("v{}", meta.version)).color(RColor::Gray)
    ]);
    source.reply(env.tr("mcdr_command.plugin_info.id", fmt_args![&meta.id]));
    let names = |people: &[crate::plugin::meta::metadata::Person]| {
        people.iter().map(|person| person.name.as_str()).collect::<Vec<&str>>().join(", ")
    };
    if let Some(authors) = &meta.authors {
        source.reply(env.tr("mcdr_command.plugin_info.author", fmt_args![names(authors)]));
    }
    if let Some(maintainers) = &meta.maintainers {
        source.reply(env.tr("mcdr_command.plugin_info.maintainer", fmt_args![names(maintainers)]));
    }
    if let Some(links) = &meta.links {
        let links = [
            ("homepage", &links.homepage),
            ("source", &links.source),
            ("documentation", &links.documentation),
            ("issues", &links.issues),
        ];
        for (link_name, link) in links {
            if let Some(link) = link {
                let link_text = RText::new(link).color(RColor::Blue).style(RStyle::Underlined).c(RClickEvent::open_url(link));
                source.reply(env.tr(&format!("mcdr_command.plugin_info.link.{link_name}"), fmt_args![link_text]));
            }
        }
    }
    if let Some(license) = &meta.license {
        source.reply(env.tr("mcdr_command.plugin_info.license", fmt_args![license]));
    }
    if let Some(description) = meta.get_description_rtext() {
        source.reply(description);
    }
    Ok(())
}

fn execute_and_report_plugin_manipulate(
    env: &SubCommand,
    context: &CommandContext,
    operation_name: &'static str,
    func: impl FnOnce() -> OperationFuture,
    plugin_alias: String,
    result_type_to_check_success: PluginResultType,
) {
    let source = context.source_arc();
    match env.function_call(&*source, func, operation_name, false, fmt_args![&plugin_alias]) {
        Some(future) => {
            let (report_env, report_source) = (env.clone(), source.clone());
            future.add_done_callback(move |result| {
                let success = result.as_ref().is_ok_and(|result| result.get_if_success(result_type_to_check_success));
                let key = format!("mcdr_command.{operation_name}.{}", if success { "success" } else { "fail" });
                report_source.reply(report_env.tr(&key, fmt_args![plugin_alias]));
            });
            env.print_plugin_operation_result(source, &future);
        }
        // like upstream, the failure is replied once more, after what `function_call` replies
        None => source.reply(env.tr(&format!("mcdr_command.{operation_name}.fail"), fmt_args![plugin_alias])),
    }
}

fn not_loaded_plugin_file_manipulate(
    env: &SubCommand,
    source: &dyn CommandSource,
    context: &CommandContext,
    func: PathOperation,
    operation_name: &'static str,
    possible_plugin_path: Vec<String>,
) -> CallbackResult<()> {
    let file_name = context.get_str("file_name").unwrap_or_default();
    let possible_plugin_path: Vec<PathBuf> = possible_plugin_path.into_iter().map(PathBuf::from).collect();
    let plugin_path =
        (possible_plugin_path.iter().find(|path| path.as_path() == Path::new(file_name))) // try full-match
            .or_else(|| possible_plugin_path.iter().find(|path| path.file_name().is_some_and(|name| name == file_name))); // try name-match
    match plugin_path {
        None => source.reply(env.tr("mcdr_command.invalid_plugin_file_name", fmt_args![file_name])),
        Some(plugin_path) => {
            let func = || func(&env.mcdr_server().plugin_manager, plugin_path);
            execute_and_report_plugin_manipulate(
                env,
                context,
                operation_name,
                func,
                file_name.to_string(),
                PluginResultType::Load,
            );
        }
    }
    Ok(())
}

fn existed_regular_plugin_manipulate(
    env: &SubCommand,
    source: &dyn CommandSource,
    context: &CommandContext,
    func: PluginOperation,
    operation_name: &'static str,
    result_type_to_check_success: PluginResultType,
) -> CallbackResult<()> {
    let plugin_id = context.get_str("plugin_id").unwrap_or_default();
    match env.mcdr_server().plugin_manager.get_regular_plugin_from_id(plugin_id) {
        None => source.reply(env.tr("mcdr_command.invalid_plugin_id", fmt_args![plugin_id])),
        Some(plugin) => {
            let plugin_name = plugin.get_name();
            let func = || func(&env.mcdr_server().plugin_manager, plugin);
            execute_and_report_plugin_manipulate(env, context, operation_name, func, plugin_name, result_type_to_check_success);
        }
    }
    Ok(())
}

fn disable_plugin(env: &SubCommand, source: &dyn CommandSource, context: &CommandContext) -> CallbackResult<()> {
    existed_regular_plugin_manipulate(
        env,
        source,
        context,
        PluginManager::disable_plugin,
        "disable_plugin",
        PluginResultType::Unload,
    )
}

fn reload_plugin(env: &SubCommand, source: &dyn CommandSource, context: &CommandContext) -> CallbackResult<()> {
    existed_regular_plugin_manipulate(
        env,
        source,
        context,
        PluginManager::reload_plugin,
        "reload_plugin",
        PluginResultType::Reload,
    )
}

fn unload_plugin(env: &SubCommand, source: &dyn CommandSource, context: &CommandContext) -> CallbackResult<()> {
    existed_regular_plugin_manipulate(
        env,
        source,
        context,
        PluginManager::unload_plugin,
        "unload_plugin",
        PluginResultType::Unload,
    )
}

fn load_plugin(env: &SubCommand, source: &dyn CommandSource, context: &CommandContext) -> CallbackResult<()> {
    let possible_plugin_path = env.server_interface().get_unloaded_plugin_list();
    not_loaded_plugin_file_manipulate(env, source, context, PluginManager::load_plugin, "load_plugin", possible_plugin_path)
}

fn enable_plugin(env: &SubCommand, source: &dyn CommandSource, context: &CommandContext) -> CallbackResult<()> {
    let possible_plugin_path = env.server_interface().get_disabled_plugin_list();
    not_loaded_plugin_file_manipulate(env, source, context, PluginManager::enable_plugin, "enable_plugin", possible_plugin_path)
}

fn reload_all_plugin(env: &SubCommand, source: &dyn CommandSource, context: &CommandContext) -> CallbackResult<()> {
    let func = || Ok(env.mcdr_server().plugin_manager.refresh_all_plugins());
    if let Some(future) = env.function_call(source, func, "reload_all_plugin", false, Vec::new()) {
        env.print_plugin_operation_result(context.source_arc(), &future);
    }
    Ok(())
}
