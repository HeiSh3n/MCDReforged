//! Port of `mcdreforged/plugin/builtin/mcdr/commands/pim_internal/handler_install.py`.

use std::collections::HashMap;
use std::fs;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};
use std::time::{Duration, SystemTime};

use indexmap::IndexMap;

use super::{
    as_requirement, is_packed_plugin, show_resolve_error, texts, AbortHelper, ConfirmHelper, ConfirmHelperState, PimError,
    PimResult, PluginRequirementSource, CONFIRM_WAIT_TIMEOUT, INDENT,
};
use crate::command::builder::common::CommandContext;
use crate::command::command_source::CommandSource;
use crate::fmt_args;
use crate::minecraft::rtext::{FmtArg, RClickEvent, RColor, RStyle, RText, RTextBase, RTextBuilder};
use crate::plugin::builtin::mcdr::commands::plugin_command_pim::{count, text_list, PluginCommandPimExtension};
use crate::plugin::builtin::mcdr::commands::SubCommandEvent;
use crate::plugin::installer::dependency_resolver::{
    default_python_executable, package_requirement_name, CalledProcessError, PackageRequirementResolver, PluginCandidate,
    PluginDependencyResolver, PluginDependencyResolverArgs, PluginRequirement,
};
use crate::plugin::installer::downloader::{DownloadError, ReleaseDownloader, ShowProgressPolicy, UrlOverrideArgs};
use crate::plugin::installer::types::{MetaRegistry, PluginResolution, ReleaseData};
use crate::plugin::meta::version::Version;
use crate::plugin::si::server_interface::PluginManipulation;
use crate::plugin::types::plugin::AbstractPlugin;
use crate::utils::future::Future;
use crate::utils::pyformat::repr_str;
use crate::utils::replier::CommandSourceReplier;

/// The plugin specifiers of a requirement file: one in a line, with `#` for the comments
pub fn read_mcdr_plugin_requirement_file(file_path: &Path) -> std::io::Result<Vec<String>> {
    let content = fs::read_to_string(file_path)?;
    let lines = content.lines().map(|line| line.split('#').next().unwrap_or_default().trim());
    Ok(lines.filter(|line| !line.is_empty()).map(str::to_string).collect())
}

pub fn sanitize_filename(filename: &str) -> String {
    filename.trim().chars().map(|c| if r#"\/*?"<>|:"#.contains(c) { '_' } else { c }).collect()
}

/// Split a command line like a shell does. Port of what `shlex.split` does with the arguments for pip
pub fn shlex_split(text: &str) -> Result<Vec<String>, String> {
    let mut tokens: Vec<String> = Vec::new();
    let mut token: Option<String> = None;
    let mut chars = text.chars();
    while let Some(c) = chars.next() {
        match c {
            ' ' | '\t' | '\r' | '\n' => tokens.extend(token.take()),
            '\'' => loop {
                let token = token.get_or_insert_default();
                match chars.next().ok_or("No closing quotation")? {
                    '\'' => break,
                    c => token.push(c),
                }
            },
            '"' => loop {
                let token = token.get_or_insert_default();
                match chars.next().ok_or("No closing quotation")? {
                    '"' => break,
                    '\\' => match chars.next().ok_or("No closing quotation")? {
                        c @ ('"' | '\\') => token.push(c),
                        c => token.extend(['\\', c]),
                    },
                    c => token.push(c),
                }
            },
            '\\' => token.get_or_insert_default().push(chars.next().ok_or("No escaped character")?),
            c => token.get_or_insert_default().push(c),
        }
    }
    tokens.extend(token);
    Ok(tokens)
}

/// Move a file, to another drive as well
fn move_file(src: &Path, dst: &Path) -> std::io::Result<()> {
    if fs::rename(src, dst).is_err() {
        fs::copy(src, dst)?;
        fs::remove_file(src)?;
    }
    Ok(())
}

fn failed(error: impl ToString) -> PimError {
    PimError::Failed(error.to_string())
}

#[derive(Debug)]
struct ParsedContext {
    input_specifiers: Vec<String>,
    default_install_dir: PathBuf,
    do_upgrade: bool,
    dry_run: bool,
    skip_confirm: bool,
    no_deps: bool,
}

struct PluginToInstallData {
    version: Version,
    old_version: Option<Version>,
    release: ReleaseData,
}

#[derive(Default)]
struct ParsedPluginRequirements {
    /// A requirement is there once, like the key of a dict
    requirement_sources: Vec<(PluginRequirement, PluginRequirementSource)>,
    /// plugin id -> the start of the sha256 of its file
    hash_validators: HashMap<String, String>,
}

impl ParsedPluginRequirements {
    fn add(&mut self, requirement: PluginRequirement, source: PluginRequirementSource) {
        match self.requirement_sources.iter_mut().find(|(existing, _)| *existing == requirement) {
            Some(entry) => entry.1 = source,
            None => self.requirement_sources.push((requirement, source)),
        }
    }

    fn source_of(&self, requirement: &PluginRequirement) -> Option<PluginRequirementSource> {
        self.requirement_sources.iter().find(|(existing, _)| existing == requirement).map(|(_, source)| *source)
    }
}

#[derive(Default)]
struct ToInstallStuffs {
    /// python packages, package req -> candidate
    packages: IndexMap<String, PluginCandidate>,
    /// mcdr plugins, plugin id -> data
    plugins: IndexMap<String, PluginToInstallData>,
}

/// The files that got moved, to move them back if it fails
#[derive(Default)]
struct MovedFiles {
    /// trashbin path -> origin path
    trashbin_files: Vec<(PathBuf, PathBuf)>,
    newly_added_files: Vec<PathBuf>,
}

/// What the `install` command keeps between the installations
#[derive(Default)]
pub struct InstallHandler {
    install_source: Mutex<Option<Arc<dyn CommandSource>>>,
    install_confirm_helper: ConfirmHelper,
    install_abort_helper: AbortHelper,
}

impl InstallHandler {
    pub fn process(
        &self,
        pim: &PluginCommandPimExtension,
        source: &Arc<dyn CommandSource>,
        context: &CommandContext,
    ) -> PimResult {
        struct Reset<'a>(&'a InstallHandler);
        impl Drop for Reset<'_> {
            fn drop(&mut self) {
                *self.0.install_source.lock().unwrap_or_else(|e| e.into_inner()) = None;
            }
        }

        *self.install_source.lock().unwrap() = Some(source.clone());
        self.install_confirm_helper.clear();
        self.install_abort_helper.clear();
        let _reset = Reset(self);
        Installation { handler: self, pim, source }.run(context)
    }

    // ------------------------------------------------
    //               Interfaces for PIM
    // ------------------------------------------------

    pub fn delete_remaining_download_temp(&self, pim: &PluginCommandPimExtension, data_dir: Option<&Path>) {
        let data_dir = match data_dir {
            Some(data_dir) => data_dir.to_path_buf(),
            None => match pim.server_interface().get_data_folder() {
                Ok(data_dir) => data_dir,
                Err(_) => return,
            },
        };
        for entry in fs::read_dir(&data_dir).into_iter().flatten().flatten() {
            let dl_path = entry.path();
            if !entry.file_name().to_string_lossy().starts_with("pim_") || !dl_path.is_dir() {
                continue;
            }
            let delete = || -> std::io::Result<()> {
                let age = SystemTime::now().duration_since(fs::metadata(&dl_path)?.modified()?).unwrap_or_default();
                if age > Duration::from_secs(24 * 60 * 60) {
                    // > 1day
                    fs::remove_dir_all(&dl_path)?;
                    pim.logger().info(format!("Deleting old download temp dir {}", dl_path.display()));
                }
                Ok(())
            };
            if let Err(error) = delete() {
                pim.logger().error(format!("Error deleting renaming download temp dir {}: {error}", dl_path.display()));
            }
        }
    }

    /// For another `install` command while one is going on. Returns if the one that is going on got cancelled,
    /// which it gets if it is of the same command source and still waits for the confirmation
    pub fn try_prepare_for_duplicated_input(
        &self,
        pim: &PluginCommandPimExtension,
        source: &dyn CommandSource,
        op_finished: &Future<()>,
    ) -> bool {
        let sis = self.install_source.lock().unwrap().clone();
        if sis.is_some_and(|sis| sis.source_eq(source)) {
            // Another installation command when waiting for installation
            // Cancel the existing one and perform another installation
            self.install_confirm_helper.set(ConfirmHelperState::Cancelled);
            // if the thread of the operation is blocked at confirm wait, then it will exit soon
            if op_finished.wait(Some(Duration::from_millis(500))) {
                return true;
            }
            pim.log_debug("cmd_install_plugins thread PIM is still alive after join");
        }
        false
    }

    pub fn on_event(&self, source: &dyn CommandSource, event: SubCommandEvent) -> bool {
        let Some(sis) = self.install_source.lock().unwrap().clone() else {
            return false;
        };
        let is_confirm_waiting = self.install_confirm_helper.is_waiting();
        match event {
            SubCommandEvent::Confirm if is_confirm_waiting && source.source_eq(&*sis) => {
                self.install_confirm_helper.set(ConfirmHelperState::Confirmed);
                true
            }
            SubCommandEvent::Abort if source.get_permission_level() >= sis.get_permission_level() => {
                self.install_abort_helper.abort();
                if is_confirm_waiting {
                    self.install_confirm_helper.set(ConfirmHelperState::Aborted);
                }
                true
            }
            _ => false,
        }
    }

    pub fn on_mcdr_stop(&self) {
        self.install_confirm_helper.set(ConfirmHelperState::Aborted);
        self.install_abort_helper.abort();
    }
}

/// One run of the `install` command
struct Installation<'a> {
    handler: &'a InstallHandler,
    pim: &'a PluginCommandPimExtension,
    source: &'a Arc<dyn CommandSource>,
}

impl Installation<'_> {
    fn tr(&self, key: &str, args: Vec<FmtArg>) -> RTextBase {
        self.pim.tr(&format!("install.{key}"), args)
    }

    fn tr_kw(&self, key: &str, kwargs: Vec<(&str, FmtArg)>) -> RTextBase {
        self.pim.tr_kw(&format!("install.{key}"), kwargs)
    }

    /// Tell the command source why it ends here
    fn outer_return<T>(&self, message: RTextBase) -> PimResult<T> {
        self.source.reply(message);
        Err(PimError::OuterReturn)
    }

    fn check_abort(&self) -> PimResult {
        if self.handler.install_abort_helper.is_aborted() {
            return self.outer_return(self.tr("aborted", fmt_args![]));
        }
        Ok(())
    }

    fn run(&self, context: &CommandContext) -> PimResult {
        // 1. Process user input
        let ctx = self.step_parse_input(context)?;
        self.pim.log_debug(format!("pim install ctx: {ctx:?}"));

        // 2. Verify and collect requirements
        let ppr = self.step_parse_plugin_requirements(&ctx)?;

        // 3. Resolve what will be installed
        let cata_meta = self.pim.get_merged_cata_meta(&**self.source);
        let resolution = self.step_resolve(&ctx, &ppr, &cata_meta)?;
        let to_install = self.step_collect_to_install(&ctx, &ppr, &cata_meta, &resolution)?;

        // 4. Install packages and plugins
        self.step_install(&ctx, &cata_meta, &to_install)
    }

    fn step_parse_input(&self, context: &CommandContext) -> PimResult<ParsedContext> {
        let mut input_specifiers = text_list(context, "plugin_specifier");
        for req_file in text_list(context, "requirement_file") {
            match read_mcdr_plugin_requirement_file(Path::new(&req_file)) {
                Ok(file_specifiers) => input_specifiers.extend(file_specifiers),
                Err(error) => {
                    return self.outer_return(
                        self.tr("read_file_error", fmt_args![repr_str(&req_file), error.to_string()]).color(RColor::Red),
                    );
                }
            }
        }
        if input_specifiers.is_empty() {
            return self.outer_return(self.tr("no_input", fmt_args![]).color(RColor::Red));
        }

        let plugin_directories = self.pim.mcdr_server().plugin_manager.plugin_directories();
        let Some(first_directory) = plugin_directories.first() else {
            return self.outer_return(self.tr("no_plugin_directories", fmt_args![]).color(RColor::Red));
        };

        let default_install_dir = match context.get_str("target") {
            None => {
                self.pim.log_debug(
                    "target argument not provided, using the first entry of plugin_directories as the default_install_dir",
                );
                first_directory.clone()
            }
            Some(target) => {
                // ponytail: a target that does not exist is an invalid one. Upstream fails with it
                let target_path = fs::canonicalize(target).ok();
                let is_same = |directory: &PathBuf| target_path.is_some() && fs::canonicalize(directory).ok() == target_path;
                if !plugin_directories.iter().any(is_same) {
                    return self.outer_return(self.tr("invalid_target", fmt_args![target]));
                }
                PathBuf::from(target)
            }
        };

        Ok(ParsedContext {
            input_specifiers,
            default_install_dir,
            do_upgrade: count(context, "upgrade") > 0,
            dry_run: count(context, "dry_run") > 0,
            skip_confirm: count(context, "skip_confirm") > 0,
            no_deps: count(context, "no_deps") > 0,
        })
    }

    fn step_parse_plugin_requirements(&self, ctx: &ParsedContext) -> PimResult<ParsedPluginRequirements> {
        let server = self.pim.mcdr_server();
        let plugin_manager = &server.plugin_manager;
        let mut ppr = ParsedPluginRequirements::default();
        let is_hex = |text: &str| text.chars().all(|c| "0123456789abcdef".contains(c));

        let implicit_plugin_requirement = |plugin: &dyn AbstractPlugin, preferred_version: Option<Version>| {
            if is_packed_plugin(plugin) {
                (as_requirement(plugin, Some(">="), preferred_version), PluginRequirementSource::Existing)
            } else {
                (as_requirement(plugin, Some("=="), preferred_version), PluginRequirementSource::ExistingPinned)
            }
        };

        let mut input_requirements: Vec<PluginRequirement> = Vec::new();
        for s in ctx.input_specifiers.iter().filter(|s| *s != "*") {
            if s.contains(' ') {
                return self.outer_return(self.tr("space_char_not_allowed", fmt_args![repr_str(s)]));
            }
            // <plugin_id><opt><criterion>[@<hash_method>:<hash_hex>]
            // my_plugin==1.2.3@sha256:abc123
            let (req_str, hash_str) = match s.split_once('@') {
                Some((req_str, hash_str)) => (req_str, Some(hash_str.to_lowercase())),
                None => (s.as_str(), None),
            };
            let req = match PluginRequirement::of(req_str) {
                Ok(req) => req,
                Err(error) => return self.outer_return(self.tr("parse_specifier_failed", fmt_args![repr_str(s), error])),
            };
            if let Some(hash_str) = hash_str {
                let is_method =
                    |text: &str| !text.is_empty() && text.chars().all(|c| c.is_ascii_lowercase() || c.is_ascii_digit());
                let (hash_method, hash_hex) = match hash_str.split_once(':') {
                    Some((method, hex)) if is_method(method) && !hex.is_empty() && is_hex(hex) => (method, hex),
                    _ => ("sha256", hash_str.as_str()),
                };
                if hash_method != "sha256" {
                    return self.outer_return(self.tr("hash_method_unsupported", fmt_args![repr_str(hash_method)]));
                }
                if !(10..=64).contains(&hash_hex.len()) || !is_hex(hash_hex) {
                    // len(sha256_hash_hex) == 64
                    return self.outer_return(self.tr("hash_validator_invalid", fmt_args![repr_str(s)]));
                }
                let cris = &req.requirement.criterions;
                if cris.len() != 1 || cris[0].opt != "==" {
                    return self.outer_return(self.tr("hash_validator_unexpected", fmt_args![repr_str(s)]));
                }
                ppr.hash_validators.insert(req.id.clone(), hash_hex.to_string());
            }
            input_requirements.push(req);
        }

        if ctx.input_specifiers.iter().any(|s| s == "*") {
            for plugin in plugin_manager.get_regular_plugins() {
                if is_packed_plugin(&*plugin) {
                    input_requirements.push(as_requirement(&*plugin, None, None));
                }
            }
        }

        let mut unique_requirements: Vec<PluginRequirement> = Vec::new();
        for req in input_requirements {
            if !unique_requirements.contains(&req) {
                unique_requirements.push(req);
            }
        }
        for req in &unique_requirements {
            let Some(plugin) = plugin_manager.get_plugin_from_id(&req.id) else {
                ppr.add(req.clone(), PluginRequirementSource::UserInput);
                continue;
            };
            if plugin.is_builtin() {
                return self.outer_return(self.tr("cannot_install_builtin", fmt_args![plugin.get_id()]));
            }

            // update installed plugin only when necessary, if do_upgrade is not provided
            let preferred_version = (!ctx.do_upgrade).then(|| plugin.get_version());
            if req.requirement.has_criterion() {
                ppr.add(PluginRequirement { preferred_version, ..req.clone() }, PluginRequirementSource::UserInput);
            } else {
                let (requirement, source) = implicit_plugin_requirement(&*plugin, preferred_version);
                ppr.add(requirement, source);
            }
        }

        for plugin in plugin_manager.get_all_plugins() {
            if !unique_requirements.iter().any(|req| req.id == plugin.get_id()) {
                // update installed plugin only when necessary
                let (requirement, source) = implicit_plugin_requirement(&*plugin, Some(plugin.get_version()));
                ppr.add(requirement, source);
            }
        }

        self.pim.log_debug("Generated plugin requirements:");
        for (req, req_src) in &ppr.requirement_sources {
            self.pim.log_debug(format!("  {req} (PluginRequirementSource.{})", req_src.name()));
        }
        Ok(ppr)
    }

    fn step_resolve(
        &self,
        ctx: &ParsedContext,
        ppr: &ParsedPluginRequirements,
        cata_meta: &MetaRegistry,
    ) -> PimResult<PluginResolution> {
        self.source.reply(self.tr("resolving_dependencies", fmt_args![ppr.requirement_sources.len()]));

        if let Some((req, _)) = ppr.requirement_sources.iter().find(|(req, _)| !cata_meta.contains(&req.id)) {
            return self.outer_return(self.tr("unknown_plugin_id", fmt_args![texts::plugin_id(&req.id)]));
        }

        let resolver = PluginDependencyResolver::new(cata_meta).map_err(failed)?;
        let requirements = ppr.requirement_sources.iter().map(|(req, _)| req.clone());
        let result = resolver.resolve(requirements, PluginDependencyResolverArgs { ignore_dependencies: ctx.no_deps });
        let resolution = match result {
            Ok(resolution) => resolution,
            Err(error) => {
                let server = self.pim.mcdr_server();
                let tr = |key: &str, args: Vec<FmtArg>| self.pim.tr(key, args);
                show_resolve_error(&**self.source, &error, &tr, &server.plugin_manager, &|req| ppr.source_of(req));
                return Err(PimError::OuterReturn);
            }
        };

        self.pim.log_debug("Output plugin resolution:");
        for (plugin_id, version) in &resolution {
            self.pim.log_debug(format!("  {plugin_id} {version}"));
        }
        Ok(resolution)
    }

    fn step_collect_to_install(
        &self,
        ctx: &ParsedContext,
        ppr: &ParsedPluginRequirements,
        cata_meta: &MetaRegistry,
        resolution: &PluginResolution,
    ) -> PimResult<ToInstallStuffs> {
        let server = self.pim.mcdr_server();
        let mut to_install = ToInstallStuffs::default();

        for (plugin_id, version) in resolution {
            let plugin = server.plugin_manager.get_plugin_from_id(plugin_id);
            let expected_hash = ppr.hash_validators.get(plugin_id);
            let old_version = plugin.as_ref().map(|plugin| plugin.get_version());
            if old_version.as_ref() != Some(version) {
                if let Some(plugin) = plugin.as_ref().filter(|plugin| !is_packed_plugin(&***plugin)) {
                    let plugin_type_text =
                        self.tr(&format!("cannot_change_not_packed.plugin_types.{}", plugin.get_type().name()), fmt_args![]);
                    return self.outer_return(self.tr("cannot_change_not_packed", fmt_args![plugin_id, plugin_type_text]));
                }
                let release = cata_meta.get(plugin_id).and_then(|plugin_data| plugin_data.releases.get(&version.to_string()));
                let Some(release) = release else {
                    return Err(failed(format!("unexpected to-install plugin {plugin_id} version {version}")));
                };
                if release.is_local {
                    self.pim.logger().warning(format!("Skipping unexpected chosen LocalReleaseData {release:?}"));
                    continue;
                }
                if let Some(expected_hash) =
                    expected_hash.filter(|expected_hash| !release.file_sha256.starts_with(expected_hash.as_str()))
                {
                    let args = fmt_args![texts::candidate(plugin_id, version), expected_hash, &release.file_sha256];
                    return self.outer_return(self.tr("mismatched_hash.catalogue", args).color(RColor::Red));
                }
                let data = PluginToInstallData { version: version.clone(), old_version, release: release.clone() };
                to_install.plugins.insert(plugin_id.clone(), data);
                for req in &release.requirements {
                    if req.trim_start().starts_with("mcdreforged") {
                        self.pim.log_debug(format!("Skipping mcdreforged requirement in requirements of plugin {plugin_id}"));
                    } else {
                        to_install.packages.insert(req.clone(), PluginCandidate::new(plugin_id, version.clone()));
                    }
                }
            } else if let (Some(expected_hash), Some(plugin)) = (expected_hash, plugin.and_then(|plugin| plugin.as_regular())) {
                let current_hash =
                    Some(&plugin).filter(|plugin| is_packed_plugin(&***plugin)).and_then(|plugin| plugin.get_file_sha256());
                if let Some(current_hash) = current_hash.filter(|current_hash| !current_hash.starts_with(expected_hash.as_str()))
                {
                    let args = fmt_args![texts::candidate(plugin_id, plugin.get_version()), expected_hash, current_hash];
                    return self.outer_return(self.tr("mismatched_hash.local", args).color(RColor::Red));
                }
            }
        }

        if to_install.plugins.is_empty() {
            return self.outer_return(self.tr("nothing_to_install", fmt_args![]));
        }

        let change_cnt = to_install.plugins.values().filter(|data| data.old_version.is_some()).count();
        let add_cnt = to_install.plugins.len() - change_cnt;
        let title = |title_key: &str, count_text: RTextBase| {
            let title = self.tr(&format!("install_summary.{title_key}"), fmt_args![]).style(RStyle::Bold);
            RTextBase::format("{} ({}):", &fmt_args![title, count_text], &[]).unwrap_or_else(|error| RText::new(error).into())
        };
        let plugin_count = self.tr_kw(
            "install_summary.plugin_count",
            vec![
                ("new", texts::number(add_cnt).into()),
                ("change", texts::number(change_cnt).into()),
                ("total", texts::number(to_install.plugins.len()).into()),
            ],
        );
        self.source.reply(title("plugin_title", plugin_count));
        self.source.reply("");
        for (plugin_id, data) in &to_install.plugins {
            let (old_text, new_text) = match &data.old_version {
                Some(old_version) => {
                    (RText::new(old_version.to_string()).into(), texts::diff_version(old_version, &data.version))
                }
                None => (RText::new("N/A").color(RColor::DarkGray), texts::version(&data.version)),
            };
            let entry = self.tr("install_summary.plugin_entry", fmt_args![self.pim.browse_cmd(plugin_id), old_text, new_text]);
            self.source.reply(INDENT + entry);
        }
        self.source.reply("");

        if ctx.no_deps {
            self.pim
                .log_debug(format!("Discarded {} python packages requirements since no_deps is on", to_install.packages.len()));
            to_install.packages.clear();
        }

        if !to_install.packages.is_empty() {
            let python_count = self.tr("install_summary.python_count", fmt_args![texts::number(to_install.packages.len())]);
            self.source.reply(title("python_title", python_count));
            self.source.reply("");
            let mut package_requirements: Vec<&String> = to_install.packages.keys().collect();
            package_requirements.sort();
            for req in package_requirements {
                let mut req_text = RText::new(req).color(RColor::Blue);
                if let Some((name, false)) = package_requirement_name(req) {
                    req_text = req_text.c(RClickEvent::open_url(format!("https://pypi.org/project/{name}/")));
                }
                let candidate = &to_install.packages[req];
                let entry = self
                    .tr("install_summary.python_entry", fmt_args![req_text, texts::candidate(&candidate.id, &candidate.version)]);
                self.source.reply(INDENT + entry);
            }
            self.source.reply("");
        }

        Ok(to_install)
    }

    fn step_install(&self, ctx: &ParsedContext, cata_meta: &MetaRegistry, to_install: &ToInstallStuffs) -> PimResult {
        let dry_run_suffix: RTextBase = if ctx.dry_run { self.tr("dry_run_suffix", fmt_args![]) } else { RText::new("").into() };
        if !ctx.skip_confirm {
            let confirm_helper = &self.handler.install_confirm_helper;
            confirm_helper.clear();
            let commands =
                vec![("cmd_confirm", texts::cmd("!!MCDR confirm").into()), ("cmd_abort", texts::cmd("!!MCDR abort").into())];
            self.source.reply(self.tr_kw("confirm_hint", commands) + dry_run_suffix.clone());

            let ok = confirm_helper.wait(CONFIRM_WAIT_TIMEOUT);

            match confirm_helper.get() {
                ConfirmHelperState::Cancelled => return Ok(()),
                ConfirmHelperState::Aborted => {
                    self.source.reply(self.tr("aborted", fmt_args![]));
                    return Ok(());
                }
                _ => {}
            }
            if !ok {
                self.source.reply(self.tr("confirm_timeout", fmt_args![]));
                return Ok(());
            }
        }

        self.check_abort()?;

        // download
        let base_dir = self.pim.server_interface().get_data_folder().map_err(failed)?;
        self.handler.delete_remaining_download_temp(self.pim, Some(&base_dir));

        let download_temp_dir = base_dir.join(format!("pim_{}", std::process::id()));
        self.pim.log_debug(format!("download_temp_dir: {}", download_temp_dir.display()));
        if !ctx.dry_run && download_temp_dir.is_dir() {
            fs::remove_dir_all(&download_temp_dir).map_err(failed)?;
        }

        let mut moved_files = MovedFiles::default();
        let installed = self.install_files(ctx, cata_meta, to_install, &download_temp_dir, &dry_run_suffix, &mut moved_files);
        let result = match installed {
            Err(PimError::OuterReturn) => Err(PimError::OuterReturn),
            Err(PimError::Failed(error)) => {
                let logger = self.pim.logger();
                logger.error(self.tr("installation_error", fmt_args![&error]).color(RColor::Red));
                let rollback = || -> std::io::Result<()> {
                    for new_file in &moved_files.newly_added_files {
                        logger.warning(format!("(rollback) Deleting new file {}", new_file.display()));
                        if new_file.exists() {
                            fs::remove_file(new_file)?;
                        }
                    }
                    for (trash_path, origin_path) in &moved_files.trashbin_files {
                        logger.warning(format!("(rollback) Restoring old plugin {}", origin_path.display()));
                        move_file(trash_path, origin_path)?;
                    }
                    Ok(())
                };
                if let Err(rollback_error) = rollback() {
                    logger.exception("Rollback failed", rollback_error);
                }
                Err(PimError::Failed(error))
            }
            Ok((to_load_paths, to_unload_ids)) => {
                // download done, perform plugin reload
                self.source.reply(self.tr("reloading_plugins", fmt_args![to_install.plugins.len()]) + dry_run_suffix.clone());
                let reloaded = if ctx.dry_run {
                    Ok(())
                } else {
                    let manipulation = PluginManipulation { unload: to_unload_ids, load: to_load_paths, ..Default::default() };
                    self.pim.server_interface().manipulate_plugins(manipulation).map(|_| ()).map_err(PimError::Failed)
                };
                if reloaded.is_ok() {
                    self.source.reply(self.tr("installation_done", fmt_args![]).color(RColor::Green));
                }
                reloaded
            }
        };
        if download_temp_dir.is_dir() {
            let _ = fs::remove_dir_all(&download_temp_dir);
        }
        result
    }

    /// Install the python packages, download the plugins, and put their files in place.
    /// Returns the paths of the plugins to load, and the ids of the plugins to unload
    fn install_files(
        &self,
        ctx: &ParsedContext,
        cata_meta: &MetaRegistry,
        to_install: &ToInstallStuffs,
        download_temp_dir: &Path,
        dry_run_suffix: &RTextBase,
        moved_files: &mut MovedFiles,
    ) -> PimResult<(Vec<PathBuf>, Vec<String>)> {
        let server = self.pim.mcdr_server();
        let config = server.config();
        let abort_helper = &self.handler.install_abort_helper;
        let trashbin_path = download_temp_dir.join("_trashbin");
        // plugin id -> downloaded temp file path
        let mut downloaded_files: HashMap<&String, PathBuf> = HashMap::new();

        // XXX: verify python package feasibility with PackageRequirementResolver.check
        if !to_install.packages.is_empty() {
            let packages: Vec<String> = to_install.packages.keys().cloned().collect();
            self.source.reply(self.tr("installing_package", fmt_args![texts::number(packages.len())]));
            if ctx.dry_run {
                self.source.reply(self.tr("install_package_dry_run", fmt_args![packages.join(", ")]) + dry_run_suffix.clone());
            } else {
                // the python interpreter that the plugins run on
                let python_executable = server.plugin_runtime().and_then(|runtime| runtime.python_executable());
                let python_executable = python_executable.unwrap_or_else(default_python_executable);
                let package_resolver = Arc::new(PackageRequirementResolver::new(packages, python_executable));
                let extra_args =
                    shlex_split(config.plugin_pip_install_extra_args.as_deref().unwrap_or_default()).map_err(failed)?;
                let log_cmd = |cmd: &[String]| {
                    let cmd: Vec<String> = cmd.iter().map(|arg| repr_str(arg)).collect();
                    self.pim.log_debug(format!("pip install cmd: [{}]", cmd.join(", ")));
                };
                let resolver = package_resolver.clone();
                let installed =
                    abort_helper.with_abort_callback(move || resolver.abort(), || package_resolver.install(&extra_args, log_cmd));
                if let Err(error) = installed {
                    if error.downcast_ref::<CalledProcessError>().is_none() {
                        return Err(failed(error));
                    }
                    self.source.reply(self.tr("install_package_failed", fmt_args![error.to_string()]));
                    if self.source.is_console() {
                        self.pim.logger().exception("Python package installation failed", &error);
                    }
                    return Err(PimError::OuterReturn);
                }
            }
        }

        self.check_abort()?;

        self.source.reply(self.tr("downloading_installing_plugin", fmt_args![to_install.plugins.len()]));
        for (plugin_id, data) in &to_install.plugins {
            let download_temp_file = download_temp_dir.join(format!("{plugin_id}.tmp"));
            downloaded_files.insert(plugin_id, download_temp_file.clone());
            let downloading = vec![
                ("candidate", texts::candidate(plugin_id, &data.version).into()),
                ("name", texts::file_name(&data.release.file_name).into()),
                ("hash_quoted", RText::new(format!("({})", data.release.file_sha256)).color(RColor::Gray).into()),
            ];
            self.source.reply(self.tr_kw("downloading_plugin_one", downloading) + dry_run_suffix.clone());
            if !ctx.dry_run {
                fs::create_dir_all(download_temp_dir).map_err(failed)?;
                let replier = CommandSourceReplier::new(self.source.clone());
                let mut downloader = ReleaseDownloader::new(&data.release, download_temp_file, &replier);
                downloader.download_url_override = config.plugin_download_url.clone();
                downloader.download_url_override_kwargs = UrlOverrideArgs {
                    repos_owner: cata_meta.get(plugin_id).map(|plugin_data| plugin_data.repos_owner.clone()),
                    repos_name: cata_meta.get(plugin_id).map(|plugin_data| plugin_data.repos_name.clone()),
                };
                downloader.download_timeout = config.plugin_download_timeout;
                downloader.logger = Some(self.pim.logger());
                let abort_handle = downloader.abort_handle();
                let downloaded = abort_helper.with_abort_callback(
                    move || abort_handle.abort(),
                    || downloader.download(ShowProgressPolicy::IfCostly, ReleaseDownloader::DEFAULT_RETRY_COUNT),
                );
                if let Err(DownloadError::Failed(error)) = downloaded {
                    return Err(failed(error));
                }
                self.check_abort()?;
            }
        }

        self.check_abort()?;

        // do the actual plugin files installation
        let mut to_load_paths: Vec<PathBuf> = Vec::new();
        let mut to_unload_ids: Vec<String> = Vec::new();
        for (plugin_id, data) in &to_install.plugins {
            let plugin = server.plugin_manager.get_plugin_from_id(plugin_id);

            // the target dir to place the new plugin
            let install_target_dir = match &plugin {
                Some(plugin) => {
                    let Some(regular_plugin) = plugin.clone().as_regular().filter(|plugin| is_packed_plugin(&**plugin)) else {
                        return Err(failed(format!("to_install_stuffs.plugins contains a non-packed plugin {}", plugin.repr())));
                    };
                    let path = regular_plugin.file_path();

                    // For existing plugin, install to where the existing plugin is
                    let trash_path = trashbin_path.join(format!("{plugin_id}.tmp"));
                    if !ctx.dry_run {
                        moved_files.trashbin_files.push((trash_path.clone(), path.clone()));
                        fs::create_dir_all(&trashbin_path).map_err(failed)?;
                        regular_plugin.release_file_occupation();
                        move_file(&path, &trash_path).map_err(failed)?;
                    }
                    path.parent().map(Path::to_path_buf).unwrap_or_default()
                }
                // For new plugins, follow the user's argument
                None => ctx.default_install_dir.clone(),
            };

            let file_name = sanitize_filename(&data.release.file_name);
            let mut dst = install_target_dir.join(&file_name);
            if dst.is_file() {
                let (stem, extension) = match file_name.rsplit_once('.') {
                    Some((stem, extension)) => (stem, format!(".{extension}")),
                    None => (file_name.as_str(), String::new()),
                };
                let free_path =
                    (1..=1000).map(|i| install_target_dir.join(format!("{stem}_{i}{extension}"))).find(|path| !path.is_file());
                dst = free_path.ok_or_else(|| {
                    failed(format!("Too many files with name like {file_name} at {}", install_target_dir.display()))
                })?;
            }

            let installing =
                vec![("candidate", texts::candidate(plugin_id, &data.version).into()), ("path", texts::file_path(&dst).into())];
            self.source.reply(self.tr_kw("installing_plugin_one", installing) + dry_run_suffix.clone());
            if !ctx.dry_run {
                moved_files.newly_added_files.push(dst.clone());
                move_file(&downloaded_files[plugin_id], &dst).map_err(failed)?;
            }

            to_load_paths.push(dst);
            if plugin.is_some() {
                to_unload_ids.push(plugin_id.clone());
            }
        }
        Ok((to_load_paths, to_unload_ids))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn inputs() {
        let split = |text: &str| shlex_split(text).unwrap();
        assert_eq!(
            split("  -i https://example.com/simple\t--no-cache-dir \n"),
            ["-i", "https://example.com/simple", "--no-cache-dir"]
        );
        assert_eq!(split(r#"--a="b c" 'd "e"' f\ g "h\"i\j" '' k"#), ["--a=b c", "d \"e\"", "f g", "h\"i\\j", "", "k"]);
        assert!(split("").is_empty());
        assert_eq!(shlex_split("'a"), Err("No closing quotation".to_string()));
        assert_eq!(shlex_split("a\\"), Err("No escaped character".to_string()));

        assert_eq!(sanitize_filename(r#" My:Plugin*v1.0?.mcdr "#), "My_Plugin_v1.0_.mcdr");

        let file_path = std::env::temp_dir().join(format!("mcdr_requirements_{}.txt", std::process::id()));
        fs::write(&file_path, "# the plugins\nfirst>=1.0.0\n\n  second==2.0.0@sha256:abcdef0123  # pinned\r\n*\n").unwrap();
        assert_eq!(
            read_mcdr_plugin_requirement_file(&file_path).unwrap(),
            ["first>=1.0.0", "second==2.0.0@sha256:abcdef0123", "*"]
        );
        fs::remove_file(&file_path).unwrap();
        assert!(read_mcdr_plugin_requirement_file(&file_path).is_err());
    }
}
