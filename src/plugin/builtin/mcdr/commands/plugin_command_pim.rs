//! The plugin installer commands of `!!MCDR plugin`: browse, checkupdate, install, refreshmeta and freeze.
//! Port of `mcdreforged/plugin/builtin/mcdr/commands/plugin_command_pim.py`.

use std::cell::Cell;
use std::collections::BTreeSet;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use super::pim_internal::handler_install::InstallHandler;
use super::pim_internal::{
    handler_browse, handler_check_update, handler_freeze, local_meta_registry, texts, PimError, PimResult, CONFIRM_WAIT_TIMEOUT,
};
use super::{SubCommand, SubCommandEvent, CONTROL_COMMAND_PREFIX};
use crate::command::builder::common::{ArgValue, CommandContext};
use crate::command::builder::nodes::{ArgumentNode, CountingLiteral, Literal, NodeBuilder, QuotableText, Text};
use crate::command::command_source::CommandSource;
use crate::fmt_args;
use crate::logging::{DebugOption, MCDReforgedLogger};
use crate::mcdr_config::MCDReforgedConfig;
use crate::mcdr_server::MCDReforgedServer;
use crate::minecraft::rtext::{FmtArg, RClickEvent, RTextBase, RTextBuilder, RTextMCDRTranslation};
use crate::plugin::installer::meta_holder::{FetchCallbacks, MetaError, PersistCatalogueMetaRegistryHolder};
use crate::plugin::installer::types::MetaRegistry;
use crate::plugin::si::plugin_server_interface::PluginServerInterface;
use crate::translation::translator::Translator;
use crate::utils::future::Future;
use crate::utils::pyformat::{repr_str, str_float};
use crate::utils::thread_utils;

pub const DEFAULT_FREEZE_FILE_NAME: &str = "mcdr_plugin_requirements.txt";

/// The values of an argument that accumulates
pub(super) fn text_list(context: &CommandContext, key: &str) -> Vec<String> {
    let values = context.get(key).and_then(ArgValue::as_list).into_iter().flatten();
    values.filter_map(|value| value.as_str().map(str::to_string)).collect()
}

/// The count of a counting literal
pub(super) fn count(context: &CommandContext, key: &str) -> i64 {
    context.get_int(key).unwrap_or(0)
}

/// The operations that run one at a time, on the thread `PIM`
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Operation {
    Browse,
    CheckUpdate,
    RefreshMeta,
    Install,
}

impl Operation {
    fn key(self) -> &'static str {
        match self {
            Self::Browse => "browse",
            Self::CheckUpdate => "check_update",
            Self::RefreshMeta => "refreshmeta",
            Self::Install => "install",
        }
    }
}

struct RunningOperation {
    op_key: &'static str,
    /// Done when the thread of the operation ends
    finished: Future<()>,
}

pub struct PluginCommandPimExtension {
    env: SubCommand,
    meta_holder: Arc<PersistCatalogueMetaRegistryHolder>,
    tr: Translator,
    install_handler: InstallHandler,
    current_operation: Mutex<Option<RunningOperation>>,
}

impl PluginCommandPimExtension {
    pub fn new(env: &SubCommand) -> Arc<Self> {
        let server = env.mcdr_server();
        let config = server.config();
        let data_folder =
            env.server_interface().get_data_folder().unwrap_or_else(|_| PathBuf::from("config").join("mcdreforged"));
        let meta_holder = PersistCatalogueMetaRegistryHolder::new(
            data_folder.join("catalogue_meta_cache.json.xz"),
            config.catalogue_meta_url.as_deref(),
            config.catalogue_meta_fetch_timeout,
            config.catalogue_meta_cache_ttl as f64,
        );

        // Notes: the builtin mcdreforged plugin is loaded after the initial config load,
        // so this callback will not be called in that initial config load
        let holder = meta_holder.clone();
        let logger = env.server_interface().logger();
        server.add_config_changed_callback(Arc::new(move |config: &MCDReforgedConfig, _log: bool| {
            holder.set_meta_json_url(config.catalogue_meta_url.as_deref());
            holder.set_meta_fetch_timeout(Some(config.catalogue_meta_fetch_timeout));
            holder.set_meta_cache_ttl(config.catalogue_meta_cache_ttl as f64);
            let message = format!(
                "Updated pim meta_holder config to {{'meta_json_url': {}, 'meta_fetch_timeout': {}, 'meta_cache_ttl': {}}}",
                config.catalogue_meta_url.as_deref().map_or_else(|| "None".to_string(), repr_str),
                str_float(config.catalogue_meta_fetch_timeout),
                config.catalogue_meta_cache_ttl,
            );
            logger.mdebug(message, Some(DebugOption::Command));
        }));

        Arc::new(Self {
            env: env.clone(),
            meta_holder,
            tr: Translator::internal("mcdr_command.pim"),
            install_handler: InstallHandler::default(),
            current_operation: Mutex::new(None),
        })
    }

    // ------------------------------------
    //   What the handlers work with
    // ------------------------------------

    /// Translate a key of the plugin installer
    pub fn tr(&self, key: &str, args: Vec<FmtArg>) -> RTextBase {
        self.tr.rtr(key, args).into()
    }

    /// Like [`Self::tr`], for a translation with named arguments
    pub fn tr_kw(&self, key: &str, kwargs: Vec<(&str, FmtArg)>) -> RTextBase {
        let kwargs = kwargs.into_iter().map(|(name, value)| (name.to_string(), value)).collect();
        RTextMCDRTranslation::new(format!("{}.{key}", self.tr.key_prefix), Vec::new(), kwargs).into()
    }

    /// Translate a key of MCDR
    pub fn raw_tr(&self, key: &str, args: Vec<FmtArg>) -> RTextBase {
        self.env.tr(key, args)
    }

    pub fn mcdr_server(&self) -> Arc<MCDReforgedServer> {
        self.env.mcdr_server()
    }

    pub fn server_interface(&self) -> &Arc<PluginServerInterface> {
        self.env.server_interface()
    }

    pub fn logger(&self) -> MCDReforgedLogger {
        self.env.server_interface().logger()
    }

    pub fn log_debug(&self, message: impl std::fmt::Display) {
        self.logger().mdebug(message, Some(DebugOption::Command));
    }

    pub fn get_cata_meta(&self, source: &dyn CommandSource, ignore_ttl: bool) -> Arc<MetaRegistry> {
        let has_start_fetch = Cell::new(false);
        let start = |no_skip: bool| {
            has_start_fetch.set(no_skip);
            if no_skip {
                source.reply(self.tr("common.fetch_start", fmt_args![]));
            }
        };
        let done = |error: Option<&MetaError>| match error {
            Some(error) => source.reply(self.tr("common.fetch_failed", fmt_args![error.to_string()])),
            None if has_start_fetch.get() => source.reply(self.tr("common.fetch_done", fmt_args![])),
            None => {}
        };
        let blocked = || source.reply(self.tr("common.fetch_block_wait", fmt_args![]));
        self.meta_holder
            .get_registry_blocked(ignore_ttl, FetchCallbacks { start: Some(&start), done: Some(&done), blocked: Some(&blocked) })
    }

    /// The plugins of the catalogue, together with the ones that are loaded
    pub fn get_merged_cata_meta(&self, source: &dyn CommandSource) -> MetaRegistry {
        let cata_meta = self.get_cata_meta(source, false);
        MetaRegistry::merged([&*cata_meta, &local_meta_registry(&self.mcdr_server().plugin_manager)])
    }

    /// The id of the plugin, which shows the plugin of the catalogue when it is clicked
    pub fn browse_cmd(&self, plugin_id: &str) -> RTextBase {
        texts::plugin_id(plugin_id)
            .h(self.tr("common.browse_cmd", fmt_args![plugin_id]))
            .c(RClickEvent::run_command(format!("{CONTROL_COMMAND_PREFIX} plugin browse --id {plugin_id}")))
    }

    // -----------------
    //   The commands
    // -----------------

    /// The nodes to put under `!!MCDR plugin`
    pub fn get_command_child_nodes(self: &Arc<Self>) -> Vec<Literal> {
        let runs = |operation: Operation| {
            let this = self.clone();
            move |_: &dyn CommandSource, context: &CommandContext| this.start_operation(operation, context.source_arc(), context)
        };

        let browse_node = || {
            let this = self.clone();
            let node = Literal::new("browse");
            node.clone().runs(runs(Operation::Browse)).then(QuotableText::new("keyword").runs(runs(Operation::Browse))).then(
                Literal::of(["-i", "--id"]).then(
                    QuotableText::new("plugin_id")
                        .suggests(move |_, _| {
                            this.meta_holder.get_registry_fast().plugins.keys().cloned().collect::<Vec<String>>()
                        })
                        .redirects(node),
                ),
            )
        };

        let install_node = || {
            let this = self.clone();
            let suggest_plugin_id = move |_: &dyn CommandSource, context: &CommandContext| -> Vec<String> {
                let input_str = text_list(context, "plugin_specifier").pop();
                // what the input starts with, if it is like a plugin id: `[a-z][a-z0-9_]+`
                let input_plugin_id = input_str.as_deref().and_then(|input| {
                    let is_id_char = |c: char| c.is_ascii_lowercase() || c.is_ascii_digit() || c == '_';
                    let length = input.chars().take_while(|c| is_id_char(*c)).count();
                    (length >= 2 && input.starts_with(|c: char| c.is_ascii_lowercase())).then(|| &input[..length])
                });

                let mut suggestions: BTreeSet<String> = BTreeSet::new();
                for (plugin_id, plugin) in &this.meta_holder.get_registry_fast().plugins {
                    let Some(input_str) = input_str.as_deref() else {
                        suggestions.insert(plugin_id.clone());
                        continue;
                    };
                    let pinning = format!("{plugin_id}==");
                    let add_version_suggestions = if input_str == plugin_id {
                        suggestions.insert(plugin_id.clone());
                        true
                    } else if input_plugin_id == Some(plugin_id.as_str()) {
                        // otherwise the user is inputting the plugin id with a specifier that is not "=="
                        input_str.starts_with(&pinning) || pinning.starts_with(input_str)
                    } else {
                        if plugin_id.starts_with(input_str) {
                            suggestions.insert(plugin_id.clone());
                        }
                        false
                    };
                    if add_version_suggestions {
                        suggestions.extend(plugin.releases.keys().map(|version| format!("{plugin_id}=={version}")));
                    }
                }
                suggestions.insert("*".to_string()); // so user can update all installed plugins
                suggestions.into_iter().collect()
            };
            let this = self.clone();
            let suggest_target = move |_: &dyn CommandSource, _: &CommandContext| -> Vec<String> {
                let plugin_directories = this.mcdr_server().plugin_manager.plugin_directories();
                plugin_directories.iter().map(|path| path.display().to_string()).collect()
            };
            let suggest_requirement_file = |_: &dyn CommandSource, _: &CommandContext| -> Vec<String> {
                if Path::new(DEFAULT_FREEZE_FILE_NAME).is_file() {
                    vec![DEFAULT_FREEZE_FILE_NAME.to_string()]
                } else {
                    Vec::new()
                }
            };

            let node = Literal::new("install");
            node.clone()
                .runs(runs(Operation::Install))
                .then(QuotableText::new("plugin_specifier").accumulate().suggests(suggest_plugin_id).redirects(node.clone()))
                .then(
                    Literal::of(["-r", "--requirement"]).then(
                        QuotableText::new("requirement_file")
                            .accumulate()
                            .metavar("requirement_file")
                            .suggests(suggest_requirement_file)
                            .redirects(node.clone()),
                    ),
                )
                .then(
                    Literal::of(["-t", "--target"])
                        .then(QuotableText::new("target").suggests(suggest_target).redirects(node.clone())),
                )
                .then(CountingLiteral::of(["-u", "-U", "--upgrade"], "upgrade").redirects(node.clone()))
                .then(CountingLiteral::new("--dry-run", "dry_run").redirects(node.clone()))
                .then(CountingLiteral::of(["-y", "--yes", "--confirm"], "skip_confirm").redirects(node.clone()))
                .then(CountingLiteral::new("--no-dependencies", "no_deps").redirects(node))
        };

        let check_update_node = || {
            let this = self.clone();
            let suggest_plugin_id = move |_: &dyn CommandSource, _: &CommandContext| -> Vec<String> {
                this.mcdr_server().plugin_manager.get_regular_plugins().iter().map(|plugin| plugin.get_id()).collect()
            };
            let node = Literal::of(["checkupdate", "cu"]);
            node.clone()
                .runs(runs(Operation::CheckUpdate))
                .then(Text::new("plugin_id").accumulate().suggests(suggest_plugin_id).redirects(node))
        };

        let freeze_node = || {
            let this = self.clone();
            let node = Literal::new("freeze");
            node.clone()
                .runs(move |_: &dyn CommandSource, context: &CommandContext| {
                    handler_freeze::process(&this, &*context.source_arc(), context)
                })
                .then(CountingLiteral::of(["-a", "--all"], "all").redirects(node.clone()))
                .then(CountingLiteral::new("--no-hash", "no_hash").redirects(node.clone()))
                .then(Literal::of(["-o", "--output"]).then(
                    QuotableText::new("output").suggests(|_, _| vec![DEFAULT_FREEZE_FILE_NAME.to_string()]).redirects(node),
                ))
        };

        vec![
            browse_node(),
            check_update_node(),
            install_node(),
            Literal::new("refreshmeta").runs(runs(Operation::RefreshMeta)),
            freeze_node(),
        ]
    }

    pub fn on_load(&self) {
        self.meta_holder.init();
        self.install_handler.delete_remaining_download_temp(self, None);
    }

    pub fn on_mcdr_stop(&self) {
        self.meta_holder.terminate();
        self.install_handler.on_mcdr_stop();
        let finished = self.current_operation.lock().unwrap().as_ref().map(|running| running.finished.clone());
        if let Some(finished) = finished {
            finished.wait(Some(CONFIRM_WAIT_TIMEOUT + Duration::from_secs(1)));
        }
    }

    /// Returns if there was something to confirm or to abort
    pub fn on_event(&self, source: &dyn CommandSource, event: SubCommandEvent) -> bool {
        self.install_handler.on_event(source, event)
    }

    // ---------------------------------------
    //   One operation at a time, on a thread
    // ---------------------------------------

    fn run_operation(
        self: &Arc<Self>,
        operation: Operation,
        source: &Arc<dyn CommandSource>,
        context: &CommandContext,
    ) -> PimResult {
        match operation {
            Operation::Browse => handler_browse::process(self, &**source, context),
            Operation::CheckUpdate => handler_check_update::process(self, &**source, context),
            Operation::RefreshMeta => {
                self.get_cata_meta(&**source, true);
                Ok(())
            }
            Operation::Install => self.install_handler.process(self, source, context),
        }
    }

    /// Start the operation on its thread, if there is no operation that is going on
    fn start_operation(self: &Arc<Self>, operation: Operation, source: Arc<dyn CommandSource>, context: &CommandContext) {
        struct Finish(Arc<PluginCommandPimExtension>, Future<()>);
        impl Drop for Finish {
            fn drop(&mut self) {
                *self.0.current_operation.lock().unwrap_or_else(|e| e.into_inner()) = None;
                self.1.set_result(());
            }
        }

        let mut current = self.current_operation.lock().unwrap();
        if let Some(running) = &*current {
            let (op_key, finished) = (running.op_key, running.finished.clone());
            drop(current);
            self.handle_duplicated_input(operation, source, context, op_key, &finished);
            return;
        }

        let finished = Future::new();
        *current = Some(RunningOperation { op_key: operation.key(), finished: finished.clone() });
        let (this, context) = (self.clone(), context.clone());
        let spawned = thread_utils::start_thread("PIM", move || {
            let finish = Finish(this, finished);
            if let Err(PimError::Failed(error)) = finish.0.run_operation(operation, &source, &context) {
                finish.0.logger().error(format!("Error in the plugin installer operation {}: {error}", operation.key()));
            }
        });
        if let Err(error) = spawned {
            *current = None;
            self.logger().error(format!("Failed to start the thread of the plugin installer: {error}"));
        }
    }

    fn handle_duplicated_input(
        self: &Arc<Self>,
        new_operation: Operation,
        source: Arc<dyn CommandSource>,
        context: &CommandContext,
        op_key: &str,
        op_finished: &Future<()>,
    ) {
        if new_operation == Operation::Install
            && self.install_handler.try_prepare_for_duplicated_input(self, &*source, op_finished)
        {
            self.start_operation(Operation::Install, source, context);
            return;
        }
        let operation_name = self.tr(&format!("{op_key}.name"), fmt_args![]);
        source.reply(self.tr("common.duplicated_input", fmt_args![operation_name]));
    }
}
