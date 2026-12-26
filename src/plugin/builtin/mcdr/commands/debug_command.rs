//! Port of `mcdreforged/plugin/builtin/mcdr/commands/debug_command.py`.

use std::collections::{BTreeMap, BTreeSet};
use std::fs;

use serde::Serialize;

use super::SubCommand;
use crate::command::builder::common::CommandContext;
use crate::command::builder::nodes::{ArgumentNode, CountingLiteral, Literal, NodeBuilder, QuotableText};
use crate::command::command_source::CommandSource;
use crate::plugin::plugin_runtime::ThreadStack;
use crate::utils::pyformat::repr_str;
use crate::utils::thread_utils;

/// The translations of a key, by language
type Translations = BTreeMap<String, BTreeMap<String, String>>;

/// The threads that python knows: the ones it made, and the ones of MCDR that are in python code now
fn python_threads(env: &SubCommand) -> Vec<ThreadStack> {
    env.mcdr_server().plugin_runtime().map(|runtime| runtime.thread_stacks()).unwrap_or_default()
}

fn thread_dump(env: &SubCommand, target_thread: Option<&str>, name_only: bool) -> Vec<String> {
    let is_target = |name: &str| target_thread.is_none_or(|target_thread| name == target_thread);
    let mut python_threads = python_threads(env);
    let mut lines = Vec::new();
    for thread in thread_utils::enumerate() {
        if !is_target(&thread.name) {
            continue;
        }
        lines.push(thread.head_line());
        // what the thread is doing in python, if it is there now
        let position = python_threads.iter().position(|stack| stack.native && stack.name == thread.name);
        let stack = position.map(|position| python_threads.remove(position));
        if !name_only {
            match stack {
                Some(stack) => lines.extend(stack.lines),
                // ponytail: a stack trace of another native thread is not something that rust gives.
                // A native unwinder (suspend the thread and walk its stack) if what MCDR itself does is to be seen
                None => lines.push("  (not running python code, and there is no stack trace of a native thread)".to_string()),
            }
        }
    }
    // the threads that the plugins made
    for thread in python_threads {
        if is_target(&thread.name) {
            lines.push(format!("Thread {} (id {})", thread.name, thread.id));
            if !name_only {
                lines.extend(thread.lines);
            }
        }
    }
    lines
}

fn json_wrap(obj: &impl Serialize) -> String {
    let mut buffer = Vec::new();
    let mut serializer =
        serde_json::Serializer::with_formatter(&mut buffer, serde_json::ser::PrettyFormatter::with_indent(b"    "));
    obj.serialize(&mut serializer).expect("a json-like value");
    String::from_utf8(buffer).expect("json is utf8")
}

/// The translations of MCDR and the plugins. The keys and the languages are sorted
fn translations(env: &SubCommand) -> Translations {
    let mcdr_server = env.mcdr_server();
    let plugin_translations = mcdr_server.plugin_manager.registry_storage.translations();
    let mcdr_translations = mcdr_server.translation_manager.translations.read().unwrap();
    let sorted = |(key, value): (&String, &std::collections::HashMap<String, String>)| {
        (key.clone(), value.iter().map(|(language, text)| (language.clone(), text.clone())).collect())
    };
    plugin_translations.iter().chain(mcdr_translations.iter()).map(sorted).collect()
}

fn with_output_file_argument<N: NodeBuilder>(node: N, suggestion: &'static str) -> N {
    node.clone().then(
        Literal::of(["-o", "--output"])
            .then(QuotableText::new("output_file").suggests(move |_, _| vec![suggestion.to_string()]).redirects(node)),
    )
}

fn make_thread_dump_node(env: &SubCommand) -> Literal {
    let (dump_env, suggestion_env) = (env.clone(), env.clone());
    fn decorate<N: NodeBuilder>(node: N) -> N {
        let node = with_output_file_argument(node, "mcdr_thread_dump.txt");
        node.clone().then(CountingLiteral::new("--name-only", "name_only").redirects(node))
    }
    let thread_dump_callback = move |source: &dyn CommandSource, context: &CommandContext| {
        let thread_name = context.get_str("thread_name").filter(|thread_name| *thread_name != "#all");
        let name_only = context.get_int("name_only").unwrap_or(0) > 0;
        let lines = thread_dump(&dump_env, thread_name, name_only);
        write_file_or_reply(source, &lines, "thread dump", context.get_str("output_file"));
    };
    let suggest_thread_name = move |_: &dyn CommandSource, _: &CommandContext| {
        let mut names: Vec<String> = thread_utils::enumerate().into_iter().map(|thread| thread.name).collect();
        for thread in python_threads(&suggestion_env) {
            if !names.contains(&thread.name) {
                names.push(thread.name);
            }
        }
        std::iter::once("#all".to_string()).chain(names).collect::<Vec<String>>()
    };
    decorate(Literal::new("thread_dump"))
        .runs(thread_dump_callback.clone())
        .then(decorate(QuotableText::new("thread_name")).suggests(suggest_thread_name).runs(thread_dump_callback))
}

fn make_translation_dump_node(env: &SubCommand) -> Literal {
    let (get_env, get_suggestion_env, dump_env, dump_suggestion_env) = (env.clone(), env.clone(), env.clone(), env.clone());
    let translation_dump_suggest = move |_: &dyn CommandSource, _: &CommandContext| {
        let mut result = BTreeSet::from([".".to_string()]);
        for key in translations(&dump_suggestion_env).keys() {
            let parts: Vec<&str> = key.split('.').collect();
            result.extend((1..=parts.len()).map(|i| parts[..i].join(".")));
        }
        result.into_iter().collect::<Vec<String>>()
    };
    Literal::new("translation")
        .then(
            Literal::new("get").then(
                QuotableText::new("translation_key")
                    .suggests(move |_, _| translations(&get_suggestion_env).into_keys().collect::<Vec<String>>())
                    .runs(move |source, context| {
                        let translation_key = context.get_str("translation_key").unwrap_or_default();
                        source.reply(json_wrap(&translations(&get_env).get(translation_key.trim_matches('.'))));
                    }),
            ),
        )
        .then(
            Literal::new("dump").then(
                with_output_file_argument(QuotableText::new("json_path"), "mcdr_translation_dump.json")
                    .suggests(translation_dump_suggest)
                    .runs(move |source, context| {
                        let json_path = context.get_str("json_path").unwrap_or_default();
                        let prefix_segments: Vec<&str> =
                            json_path.trim_matches('.').split('.').filter(|s| !s.is_empty()).collect();
                        let mut dump = translations(&dump_env);
                        dump.retain(|key, _| key.split('.').take(prefix_segments.len()).eq(prefix_segments.iter().copied()));
                        write_file_or_reply(source, &[json_wrap(&dump)], "translation dump", context.get_str("output_file"));
                    }),
            ),
        )
}

fn make_command_dump_node(env: &SubCommand) -> Literal {
    let runs = |show_all: bool, plugin_id_key: Option<&'static str>, literal_name_key: Option<&'static str>| {
        let env = env.clone();
        move |source: &dyn CommandSource, context: &CommandContext| {
            let plugin_id = plugin_id_key.and_then(|key| context.get_str(key));
            let literal_name = literal_name_key.and_then(|key| context.get_str(key));
            show_command_tree(&env, source, show_all, plugin_id, literal_name, context.get_str("output_file"));
        }
    };
    let (plugin_env, node_env) = (env.clone(), env.clone());
    let output_file = "mcdr_command_dump.txt";
    Literal::new("command_dump")
        .then(with_output_file_argument(Literal::new("all"), output_file).runs(runs(true, None, None)))
        .then(
            Literal::new("plugin").then(
                with_output_file_argument(QuotableText::new("plugin_id"), output_file)
                    .suggests(move |_, _| {
                        let plugins = plugin_env.mcdr_server().plugin_manager.get_all_plugins();
                        plugins.iter().map(|plugin| plugin.get_id()).collect::<Vec<String>>()
                    })
                    .runs(runs(false, Some("plugin_id"), None)),
            ),
        )
        .then(
            Literal::new("node").then(
                with_output_file_argument(QuotableText::new("literal_name"), output_file)
                    .suggests(move |_, _| node_env.mcdr_server().command_manager.root_literals())
                    .runs(runs(false, None, Some("literal_name"))),
            ),
        )
}

pub fn node(env: &SubCommand) -> Literal {
    SubCommand::owner_command_root(["debug"])
        .runs(env.help_message_callback("mcdr_command.help_message.debug"))
        .then(make_thread_dump_node(env))
        .then(make_translation_dump_node(env))
        .then(make_command_dump_node(env))
}

fn write_file_or_reply(source: &dyn CommandSource, lines: &[String], what: &str, output_file: Option<&str>) {
    let Some(output_file) = output_file else {
        return lines.iter().for_each(|line| source.reply(line.as_str()));
    };
    let content: String = lines.iter().flat_map(|line| [line.as_str(), "\n"]).collect();
    match fs::write(output_file, content) {
        Ok(()) => source.reply(format!("Written {what} to file {}", repr_str(output_file))),
        Err(e) => source.reply(format!("Error writing {what} to file {}: {e}", repr_str(output_file))),
    }
}

fn show_command_tree(
    env: &SubCommand,
    source: &dyn CommandSource,
    show_all: bool,
    plugin_id: Option<&str>,
    literal_name: Option<&str>,
    output_file: Option<&str>,
) {
    let mut lines: Vec<String> = Vec::new();
    for (literal, holders) in env.mcdr_server().command_manager.root_nodes() {
        if !show_all && literal_name.is_some_and(|literal_name| literal != literal_name) {
            continue;
        }
        for holder in holders {
            if show_all || plugin_id.is_none_or(|plugin_id| holder.plugin.get_id() == plugin_id) {
                holder.node.print_tree(|line| lines.push(line.to_string()));
            }
        }
    }
    write_file_or_reply(source, &lines, "command dump", output_file);
}
