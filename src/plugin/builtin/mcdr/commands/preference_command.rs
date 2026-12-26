//! Port of `mcdreforged/plugin/builtin/mcdr/commands/preference_command.py`.
//!
//! The language is the only preference there is, so it is what the command is written for.

use super::{SubCommand, CONTROL_COMMAND_PREFIX};
use crate::command::builder::common::CommandContext;
use crate::command::builder::exception::CommandErrorKind;
use crate::command::builder::nodes::{ArgumentNode, CallbackResult, Literal, NodeBuilder, QuotableText};
use crate::command::command_source::CommandSource;
use crate::minecraft::rtext::{RClickEvent, RColor, RStyle, RText, RTextBase, RTextBuilder};
use crate::{fmt_args, rtext_list};

const PREF_COLOR: RColor = RColor::DarkAqua;
const VALUE_COLOR: RColor = RColor::Gold;
const LANGUAGE: &str = "language";

fn available_languages(env: &SubCommand) -> Vec<String> {
    let mut languages: Vec<String> = env.mcdr_server().translation_manager.available_languages().into_iter().collect();
    languages.sort();
    languages
}

pub fn node(env: &SubCommand) -> Literal {
    let runs = |func: fn(&SubCommand, &dyn CommandSource, &CommandContext) -> CallbackResult<()>| {
        let env = env.clone();
        move |source: &dyn CommandSource, context: &CommandContext| func(&env, source, context)
    };
    let (requirement_env, error_env, suggestion_env) = (env.clone(), env.clone(), env.clone());
    SubCommand::public_command_root(["preference", "pref"])
        .runs(env.help_message_callback("mcdr_command.help_message.preference"))
        // only the players and the console have preferences
        .requires(move |source, _| requirement_env.mcdr_server().preference_manager.get_preference_strict(source, false).is_ok())
        .on_error(
            CommandErrorKind::RequirementNotMet,
            move |source, _, _| {
                // what python shows for the type of the command source
                let repr = source.repr();
                let class =
                    format!("<class 'mcdreforged.command.command_source.{}'>", repr.split('(').next().unwrap_or_default());
                let message = error_env.tr("mcdr_command.preference.unsupported_command_source", fmt_args![class]);
                source.reply(message.color(RColor::Red));
            },
            true,
        )
        .then(Literal::new("list").runs(runs(show_preference_list)))
        .then(
            Literal::new(LANGUAGE)
                .runs(runs(show_preference_item))
                .then(
                    Literal::new("set").then(
                        QuotableText::new("value")
                            .suggests(move |_, _| available_languages(&suggestion_env))
                            .runs(runs(|env, source, context| set_language(env, source, context.get_str("value")))),
                    ),
                )
                .then(Literal::new("reset").runs(runs(|env, source, _| set_language(env, source, None)))),
        )
}

fn detail_hint(env: &SubCommand, text: impl RTextBuilder, pref_name: &str) -> RTextBase {
    text.h(env.tr("mcdr_command.preference.list.detail_hint", fmt_args![RText::new(pref_name).color(PREF_COLOR)]))
        .c(RClickEvent::run_command(format!("{CONTROL_COMMAND_PREFIX} preference {pref_name}")))
}

fn show_preference_list(env: &SubCommand, source: &dyn CommandSource, _context: &CommandContext) -> CallbackResult<()> {
    let pref = env.mcdr_server().preference_manager.get_preference(source, true);
    source.reply(env.tr("mcdr_command.preference.list.title", fmt_args![]));
    let line = rtext_list![
        RText::new("- ").color(RColor::Gray),
        RText::new(LANGUAGE).color(PREF_COLOR),
        RText::new(": ").color(RColor::Gray),
        RText::new(pref.language).color(VALUE_COLOR)
    ];
    source.reply(detail_hint(env, line, LANGUAGE));
    Ok(())
}

fn show_preference_item(env: &SubCommand, source: &dyn CommandSource, _context: &CommandContext) -> CallbackResult<()> {
    let preference_manager = &env.mcdr_server().preference_manager;
    let current_value = preference_manager.get_preference(source, true).language;
    let default_value = preference_manager.get_default_preference().language;

    let get_suggestion_text = |value: String| {
        let mut hover_text = rtext_list![env.tr(
            "mcdr_command.preference.item.set_suggestion_hint",
            fmt_args![RText::new(LANGUAGE).color(PREF_COLOR), RText::new(&value).color(VALUE_COLOR)]
        )];
        let mut styles: Vec<RStyle> = Vec::new();
        let mut extra_descriptions: Vec<RTextBase> = Vec::new();
        if value == current_value {
            styles.push(RStyle::Underlined);
            extra_descriptions.push(env.tr("mcdr_command.preference.item.current", fmt_args![]).color(RColor::Gray));
        }
        if value == default_value {
            styles.push(RStyle::Bold);
            extra_descriptions.push(env.tr("mcdr_command.preference.item.default", fmt_args![]).color(RColor::Gray));
        }
        if !extra_descriptions.is_empty() {
            let descriptions = RTextBase::join(RText::new(", ").color(RColor::DarkGray), extra_descriptions);
            hover_text = rtext_list![hover_text, rtext_list!["\n", descriptions]];
        }
        RText::new(&value)
            .color(VALUE_COLOR)
            .c(RClickEvent::suggest_command(format!("{CONTROL_COMMAND_PREFIX} preference {LANGUAGE} set {value}")))
            .styles(styles)
            .h(hover_text)
    };

    let name = detail_hint(env, RText::new(LANGUAGE).color(PREF_COLOR), LANGUAGE);
    source.reply(env.tr("mcdr_command.preference.item.name", fmt_args![name]));
    source.reply(env.tr("mcdr_command.preference.item.value", fmt_args![RText::new(&current_value).color(VALUE_COLOR)]));
    let suggestions = RTextBase::join(", ", available_languages(env).into_iter().map(get_suggestion_text));
    source.reply(env.tr("mcdr_command.preference.item.suggestions", fmt_args![suggestions]));
    Ok(())
}

/// `new_lang`: `None` to reset the language
fn set_language(env: &SubCommand, source: &dyn CommandSource, new_lang: Option<&str>) -> CallbackResult<()> {
    let preference_manager = &env.mcdr_server().preference_manager;
    let new_lang = new_lang.map_or_else(|| preference_manager.get_default_preference().language, str::to_string);
    if !env.mcdr_server().translation_manager.available_languages().contains(&new_lang) {
        source.reply(env.tr("mcdr_command.preference.unknown_language", fmt_args![new_lang]));
        return Ok(());
    }
    let mut pref = preference_manager.get_preference(source, true);
    pref.language = new_lang.clone();
    preference_manager.set_preference(source, pref).map_err(|e| e.0)?;
    source.reply(env.tr(
        "mcdr_command.preference.set.done",
        fmt_args![RText::new(LANGUAGE).color(RColor::Yellow), RText::new(new_lang).color(RColor::Gold)],
    ));
    Ok(())
}
