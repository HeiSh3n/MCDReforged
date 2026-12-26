//! Port of `mcdreforged/plugin/builtin/mcdr/commands/pim_internal/handler_check_update.py`.

use super::{as_requirement, is_packed_plugin, show_resolve_error, texts, PimError, PimResult, PluginRequirementSource, INDENT};
use crate::command::builder::common::CommandContext;
use crate::command::command_source::CommandSource;
use crate::fmt_args;
use crate::minecraft::rtext::{RColor, RStyle, RText, RTextBase, RTextBuilder, RTextList};
use crate::plugin::builtin::mcdr::commands::plugin_command_pim::{text_list, PluginCommandPimExtension};
use crate::plugin::installer::dependency_resolver::{PluginDependencyResolver, PluginDependencyResolverArgs, PluginRequirement};
use crate::plugin::meta::version::Version;

struct UpdateEntry {
    id: String,
    current_version: Version,
    update_version: Version,
    latest_version: Option<Version>,
    is_packed_plugin: bool,
}

pub fn process(pim: &PluginCommandPimExtension, source: &dyn CommandSource, context: &CommandContext) -> PimResult {
    let server = pim.mcdr_server();
    let plugin_manager = &server.plugin_manager;
    let plugin_ids = text_list(context, "plugin_id");
    for plugin_id in &plugin_ids {
        let Some(plugin) = plugin_manager.get_plugin_from_id(plugin_id) else {
            source.reply(pim.raw_tr("mcdr_command.invalid_plugin_id", fmt_args![plugin_id]));
            return Ok(());
        };
        if plugin.is_builtin() {
            source.reply(pim.tr("check_update.cannot_check_update_builtin", fmt_args![plugin_id]));
            return Ok(());
        }
    }
    let mut input_plugin_ids: Vec<String> = if plugin_ids.is_empty() {
        plugin_manager.get_regular_plugins().iter().map(|plugin| plugin.get_id()).collect()
    } else {
        plugin_ids.clone()
    };
    input_plugin_ids.sort();
    input_plugin_ids.dedup();

    let plugin_requirements: Vec<PluginRequirement> = (plugin_manager.get_all_plugins().iter())
        .map(|plugin| {
            as_requirement(&**plugin, Some(if input_plugin_ids.contains(&plugin.get_id()) { ">=" } else { "==" }), None)
        })
        .collect();

    let cata_meta = pim.get_merged_cata_meta(source);
    let resolver = PluginDependencyResolver::new(&cata_meta).map_err(|error| PimError::Failed(error.to_string()))?;
    let resolution = match resolver.resolve(plugin_requirements, PluginDependencyResolverArgs::default()) {
        Ok(resolution) => resolution,
        Err(error) => {
            let req_src_getter = |req: &PluginRequirement| {
                Some(if input_plugin_ids.contains(&req.id) {
                    PluginRequirementSource::Existing
                } else {
                    PluginRequirementSource::ExistingPinned
                })
            };
            source.reply(pim.tr("check_update.dependency_resolution_failed", fmt_args![error.to_string()]).color(RColor::Red));
            show_resolve_error(source, &error, &|key, args| pim.tr(key, args), plugin_manager, &req_src_getter);
            return Ok(());
        }
    };

    // Possible cases:
    // - update-able (to latest version)
    // - update-able (to non-latest version, constraints not satisfied)
    // - not update-able (has newer version, constraints not satisfied)
    // - not update-able (has newer version, plugin not packed)
    // - already up-to-date
    let (mut update_able_plugins, mut not_update_able_plugins, mut up_to_date_plugins) = (Vec::new(), Vec::new(), Vec::new());
    for (plugin_id, version) in &resolution {
        // skip if:
        // a) plugin not-installed (it's a newly introduced dependency from whatever plugin)
        // b) plugin is a builtin plugin (it cannot be updated)
        let Some(plugin) = plugin_manager.get_plugin_from_id(plugin_id).filter(|plugin| !plugin.is_builtin()) else {
            continue;
        };
        let current_version = plugin.get_version();
        let latest_version = cata_meta.get(plugin_id).and_then(|plugin_data| plugin_data.latest_version_parsed());
        let latest_version =
            latest_version.map(|latest| if latest.lt(&current_version) { current_version.clone() } else { latest });
        let entry = UpdateEntry {
            id: plugin_id.clone(),
            current_version: current_version.clone(),
            update_version: version.clone(),
            latest_version,
            is_packed_plugin: is_packed_plugin(&*plugin),
        };
        if current_version != *version {
            if entry.is_packed_plugin {
                update_able_plugins.push(entry)
            } else {
                not_update_able_plugins.push(entry)
            }
        } else if entry.latest_version.as_ref().is_some_and(|latest| latest != version) {
            not_update_able_plugins.push(entry);
        } else {
            up_to_date_plugins.push(entry);
        }
    }

    if update_able_plugins.is_empty() && not_update_able_plugins.is_empty() {
        let key = format!("check_update.no_update.{}", if plugin_ids.is_empty() { "all" } else { "given" });
        source.reply(pim.tr(&key, fmt_args![input_plugin_ids.len()]));
        return Ok(());
    }

    let kinds = [
        (update_able_plugins.len(), "check_update.updatable.what"),
        (not_update_able_plugins.len(), "check_update.not_updatable.what"),
        (up_to_date_plugins.len(), "check_update.up_to_date.what"),
    ];
    let kinds = kinds.iter().filter(|(n, _)| *n > 0).map(|(n, key)| pim.tr(key, fmt_args![texts::number(*n)]));
    source.reply(pim.tr("check_update.found_summary", fmt_args![RTextBase::join(", ", kinds)]));

    let latest_text = |entry: &UpdateEntry| {
        let latest_version = entry.latest_version.as_ref().unwrap_or(&entry.update_version);
        pim.tr("check_update.latest", fmt_args![texts::diff_version(&entry.current_version, latest_version)])
    };
    let entry_head = |entry: &UpdateEntry| {
        RTextList::new([
            INDENT.into(),
            pim.browse_cmd(&entry.id),
            " ".into(),
            RText::new(entry.current_version.to_string()).into(),
        ])
    };

    if !update_able_plugins.is_empty() {
        source.reply(pim.tr("check_update.updatable.title", fmt_args![]).style(RStyle::Bold));
        source.reply("");
        for entry in &update_able_plugins {
            // xxx 0.1.0 -> 0.2.0
            // xxx 0.1.0 -> 0.2.0 (latest: 0.3.0)
            let mut line = entry_head(entry);
            line.append(RText::new(" -> ").color(RColor::Gray));
            line.append(texts::diff_version(&entry.current_version, &entry.update_version));
            if entry.latest_version.as_ref() != Some(&entry.update_version) {
                line.append(" (").append(latest_text(entry)).append(")");
            }
            source.reply(RTextBase::from(line));
        }
        source.reply("");
    }

    if !not_update_able_plugins.is_empty() {
        source.reply(pim.tr("check_update.not_updatable.title", fmt_args![]).style(RStyle::Bold));
        source.reply("");
        for entry in &not_update_able_plugins {
            let reason = if entry.is_packed_plugin { "constraints_not_satisfied" } else { "not_packed_plugin" };
            // xxx 0.1.0 (latest 0.2.0) -- yyy reason
            let mut line = entry_head(entry);
            line.append(" (").append(latest_text(entry)).append(") -- ");
            line.append(pim.tr(&format!("check_update.not_updatable.reason.{reason}"), fmt_args![]));
            source.reply(RTextBase::from(line));
        }
        source.reply("");
    }

    if let Some(entry) = update_able_plugins.first() {
        let command = format!("!!MCDR plugin install -U {}", entry.id);
        source.reply(pim.tr("check_update.updatable.hint1", fmt_args![texts::cmd(&command)]));
        source.reply(pim.tr("check_update.updatable.hint2", fmt_args![texts::cmd("!!MCDR plugin install -U *")]));
    }
    Ok(())
}
