//! Port of `mcdreforged/plugin/builtin/mcdr/commands/pim_internal/handler_freeze.py`.

use std::path::Path;

use super::{is_packed_plugin, texts};
use crate::command::builder::common::CommandContext;
use crate::command::command_source::CommandSource;
use crate::fmt_args;
use crate::minecraft::rtext::{RColor, RText, RTextBase, RTextBuilder, RTextList};
use crate::plugin::builtin::mcdr::commands::plugin_command_pim::{count, PluginCommandPimExtension};

struct FreezeItem {
    id: String,
    version: String,
    hash: Option<String>,
}

impl FreezeItem {
    fn as_text(&self) -> RTextBase {
        let mut text =
            RTextList::new([texts::plugin_id(&self.id), RText::new("==").color(RColor::Gray), texts::version(&self.version)]);
        if let Some(hash) = self.hash.as_ref().filter(|hash| !hash.is_empty()) {
            text.append(RText::new("@").color(RColor::Gray)).append(RText::new(hash).color(RColor::DarkGreen));
        }
        text.into()
    }
}

pub fn process(pim: &PluginCommandPimExtension, source: &dyn CommandSource, context: &CommandContext) {
    let freeze_all = count(context, "all") > 0;
    let with_hash = count(context, "no_hash") == 0;
    let output_path = context.get_str("output");

    let mut freeze_items: Vec<FreezeItem> = Vec::new();
    for plugin in pim.mcdr_server().plugin_manager.get_regular_plugins() {
        let is_packed = is_packed_plugin(&*plugin);
        if freeze_all || is_packed {
            let hash = (with_hash && is_packed).then(|| format!("sha256:{}", plugin.get_file_sha256().unwrap_or_default()));
            freeze_items.push(FreezeItem { id: plugin.get_id(), version: plugin.get_version().to_string(), hash });
        }
    }

    match output_path {
        Some(output_path) => {
            // a text file, with the line ending of the platform, like what python writes
            let line_ending = if cfg!(windows) { "\r\n" } else { "\n" };
            let content: String = freeze_items.iter().map(|item| item.as_text().to_plain_text() + line_ending).collect();
            let output_text = texts::file_path(Path::new(output_path));
            match std::fs::write(output_path, content) {
                Ok(()) => source.reply(pim.tr("freeze.file_output.done", fmt_args![output_text])),
                Err(error) => {
                    source
                        .reply(pim.tr("freeze.file_output.error", fmt_args![output_text, error.to_string()]).color(RColor::Red));
                }
            }
        }
        None => {
            let key = if freeze_all { "freeze.direct_output.title_all" } else { "freeze.direct_output.title" };
            source.reply(pim.tr(key, fmt_args![freeze_items.len()]));
            for item in &freeze_items {
                source.reply(item.as_text());
            }
        }
    }
}
