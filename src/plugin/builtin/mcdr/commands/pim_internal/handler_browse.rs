//! Port of `mcdreforged/plugin/builtin/mcdr/commands/pim_internal/handler_browse.py`.

use super::{texts, PimResult};
use crate::command::builder::common::CommandContext;
use crate::command::command_source::CommandSource;
use crate::minecraft::rtext::{FmtArg, MessageText, RClickEvent, RColor, RText, RTextBase, RTextBuilder, RTextList};
use crate::plugin::builtin::mcdr::commands::plugin_command_pim::PluginCommandPimExtension;
use crate::plugin::installer::catalogue_access::PluginCatalogueAccess;
use crate::plugin::installer::types::{MetaRegistry, ReleaseData};
use crate::utils::replier::CommandSourceReplier;
use crate::{fmt_args, rtext_list};

pub fn process(pim: &PluginCommandPimExtension, source: &dyn CommandSource, context: &CommandContext) -> PimResult {
    let cata_meta = pim.get_cata_meta(source, false);
    match context.get_str("plugin_id") {
        Some(plugin_id) => browse_one(pim, source, &cata_meta, plugin_id),
        None => browse_all(pim, source, context, &cata_meta),
    }
    Ok(())
}

fn browse_one(pim: &PluginCommandPimExtension, source: &dyn CommandSource, cata_meta: &MetaRegistry, plugin_id: &str) {
    let Some(plugin_data) = cata_meta.get(plugin_id) else {
        source.reply(format!("Plugin with id {plugin_id} does not exist in the catalogue"));
        return;
    };

    let or_na = |text: Option<&str>| -> FmtArg {
        match text.filter(|text| !text.is_empty()) {
            Some(text) => text.into(),
            None => RText::new("N/A").color(RColor::Gray).into(),
        }
    };
    let url_hover = |url: &str| pim.tr("browse.single.url", fmt_args![texts::url(url, url, true)]);
    source.reply(pim.tr("browse.single.id", fmt_args![texts::plugin_id(&plugin_data.id)]));
    source.reply(pim.tr("browse.single.name", vec![or_na(plugin_data.name.as_deref())]));
    let description = plugin_data.description_for(&source.get_preference().language);
    source.reply(pim.tr("browse.single.description", vec![or_na(description)]));
    let repository = texts::url(&plugin_data.repos_pair(), &plugin_data.repos_url, false).h(url_hover(&plugin_data.repos_url));
    source.reply(pim.tr("browse.single.repository", fmt_args![repository]));

    let latest = plugin_data.latest_version.as_ref().and_then(|latest_version| plugin_data.releases.get(latest_version));
    let Some(latest) = latest else {
        return;
    };
    let version_text = |release: &ReleaseData, anchor: bool| -> RTextBase {
        let hover = RTextBase::join(
            "\n",
            [
                pim.tr("browse.single.version", fmt_args![texts::version(&release.version)]),
                pim.tr("browse.single.date", fmt_args![release.created_at.format("%Y-%m-%d %H:%M:%S").to_string()]),
            ],
        );
        let command = format!("!!MCDR plugin install {plugin_id}=={}", release.version);
        let mut text = RTextList::new([texts::version(&release.version).c(RClickEvent::suggest_command(command)).h(hover)]);
        if anchor {
            text.append(RText::new("*").color(RColor::Blue).c(RClickEvent::open_url(&release.url)).h(url_hover(&release.url)));
        }
        text.into()
    };

    source.reply(pim.tr("browse.single.latest_version", fmt_args![version_text(latest, false)]));
    let versions: Vec<RTextBase> = plugin_data.releases.values().map(|release| version_text(release, true)).collect();
    source.reply(pim.tr("browse.single.releases", fmt_args![plugin_data.releases.len()]));
    for line in versions.chunks(10) {
        source.reply(RTextBase::join(", ", line.iter().cloned()));
    }
}

fn browse_all(pim: &PluginCommandPimExtension, source: &dyn CommandSource, context: &CommandContext, cata_meta: &MetaRegistry) {
    let keyword = context.get_str("keyword");
    if let Some(keyword) = keyword {
        source.reply(pim.tr("browse.all.keyword", fmt_args![keyword]));
    }

    let count = if source.is_player() {
        // table does not display well in mc chat hud
        let plugins = PluginCatalogueAccess::filter_sort(cata_meta.plugins.values(), keyword);
        let language = source.get_preference().language;
        for plugin in &plugins {
            source.reply(rtext_list![
                pim.browse_cmd(&plugin.id).h(plugin.name.as_deref().unwrap_or_default()),
                RText::new(": ").color(RColor::Gray),
                // like upstream, a plugin without a description gets what python shows for nothing
                plugin.description_for(&language).unwrap_or("None")
            ]);
        }
        plugins.len()
    } else {
        let _language = source.preferred_language_context(); // required for table formatting
        let title = |key: &str| MessageText::RText(pim.tr(&format!("browse.all.title.{key}"), fmt_args![]));
        let table_header = ["id", "name", "version", "description"].map(title);
        let replier = CommandSourceReplier::new(context.source_arc());
        PluginCatalogueAccess::list_plugin(cata_meta, &replier, keyword, Some(table_header))
    };
    if count == 0 {
        source.reply(pim.tr("browse.all.empty", fmt_args![]));
    }
}
