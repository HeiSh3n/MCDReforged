//! What the plugin installer commands are made of. Port of `mcdreforged/plugin/builtin/mcdr/commands/pim_internal/`.

pub mod handler_browse;
pub mod handler_check_update;
pub mod handler_freeze;
pub mod handler_install;

use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Condvar, Mutex};
use std::time::Duration;

use indexmap::IndexMap;

use crate::command::command_source::CommandSource;
use crate::constants::core;
use crate::fmt_args;
use crate::minecraft::rtext::{FmtArg, RTextBase};
use crate::plugin::installer::dependency_resolver::{PluginRequirement, RequirementInformation, ResolutionError};
use crate::plugin::installer::types::{MetaRegistry, PluginData, ReleaseData};
use crate::plugin::meta::metadata::Description;
use crate::plugin::meta::version::{Version, VersionRequirement};
use crate::plugin::plugin_manager::PluginManager;
use crate::plugin::types::common::PluginType;
use crate::plugin::types::plugin::AbstractPlugin;

pub const INDENT: &str = "    ";
pub const CONFIRM_WAIT_TIMEOUT: Duration = Duration::from_secs(60);

/// Why a command of the plugin installer ends early
#[derive(Debug)]
pub enum PimError {
    /// It has told the command source why already. Upstream has the exception `OuterReturn` for it
    OuterReturn,
    /// Something went wrong
    Failed(String),
}

pub type PimResult<T = ()> = Result<T, PimError>;

/// Where a plugin requirement comes from
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PluginRequirementSource {
    UserInput,
    Existing,
    ExistingPinned,
}

impl PluginRequirementSource {
    pub fn name(self) -> &'static str {
        match self {
            Self::UserInput => "user_input",
            Self::Existing => "existing",
            Self::ExistingPinned => "existing_pinned",
        }
    }
}

// ---------------------
//   abort_helper.py
// ---------------------

type AbortCallback = Arc<dyn Fn() + Send + Sync>;

#[derive(Default)]
struct AbortState {
    callbacks: Vec<(usize, AbortCallback)>,
    aborted: bool,
    id_counter: usize,
}

/// Tells what is going on to stop
#[derive(Default)]
pub struct AbortHelper(Mutex<AbortState>);

impl AbortHelper {
    pub fn abort(&self) {
        let callbacks: Vec<AbortCallback> = {
            let mut state = self.0.lock().unwrap();
            state.aborted = true;
            state.callbacks.iter().map(|(_, callback)| callback.clone()).collect()
        };
        for callback in callbacks {
            callback();
        }
    }

    pub fn clear(&self) {
        *self.0.lock().unwrap() = AbortState::default();
    }

    pub fn is_aborted(&self) -> bool {
        self.0.lock().unwrap().aborted
    }

    /// Run the function. The callback is called if it gets aborted in the meantime
    pub fn with_abort_callback<T>(&self, callback: impl Fn() + Send + Sync + 'static, func: impl FnOnce() -> T) -> T {
        struct Registration<'a>(&'a AbortHelper, usize);
        impl Drop for Registration<'_> {
            fn drop(&mut self) {
                self.0 .0.lock().unwrap().callbacks.retain(|(key, _)| *key != self.1);
            }
        }

        let _registration = {
            let mut state = self.0.lock().unwrap();
            let key = state.id_counter;
            state.id_counter += 1;
            state.callbacks.push((key, Arc::new(callback)));
            Registration(self, key)
        };
        func()
    }
}

// ---------------------
//   confirm_helper.py
// ---------------------

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ConfirmHelperState {
    /// pre-waiting
    None,
    Waiting,
    /// post-waiting
    Confirmed,
    /// post-waiting
    Aborted,
    /// post-waiting (abort silently)
    Cancelled,
}

/// Waits for what the user decides
pub struct ConfirmHelper {
    /// The state, and if it got set while waiting
    state: Mutex<(ConfirmHelperState, bool)>,
    changed: Condvar,
    is_waiting: AtomicBool,
}

impl Default for ConfirmHelper {
    fn default() -> Self {
        Self { state: Mutex::new((ConfirmHelperState::None, false)), changed: Condvar::new(), is_waiting: AtomicBool::new(false) }
    }
}

impl ConfirmHelper {
    /// Returns false if it timed out
    pub fn wait(&self, timeout: Duration) -> bool {
        let mut state = self.state.lock().unwrap();
        state.0 = ConfirmHelperState::Waiting;
        self.is_waiting.store(true, Ordering::Relaxed);
        let (state, _) = self.changed.wait_timeout_while(state, timeout, |state| !state.1).unwrap();
        self.is_waiting.store(false, Ordering::Relaxed);
        state.1
    }

    pub fn is_waiting(&self) -> bool {
        self.is_waiting.load(Ordering::Relaxed)
    }

    /// It does nothing if it is not waiting
    pub fn set(&self, new_state: ConfirmHelperState) {
        let mut state = self.state.lock().unwrap();
        if state.0 == ConfirmHelperState::Waiting {
            *state = (new_state, true);
            self.changed.notify_all();
        }
    }

    pub fn get(&self) -> ConfirmHelperState {
        self.state.lock().unwrap().0
    }

    pub fn clear(&self) {
        *self.state.lock().unwrap() = (ConfirmHelperState::None, false);
    }
}

// ------------
//   texts.py
// ------------

pub mod texts {
    use std::path::Path;

    use crate::minecraft::rtext::{RClickEvent, RColor, RStyle, RText, RTextBase, RTextBuilder};
    use crate::plugin::meta::version::Version;
    use crate::rtext_list;

    pub fn candidate(plugin_id: &str, version: impl ToString) -> RTextBase {
        rtext_list![self::plugin_id(plugin_id), RText::new("@").color(RColor::Gray), self::version(version)]
    }

    /// A command that is put into the chat bar when it is clicked
    pub fn cmd(s: &str) -> RTextBase {
        RText::new(s).color(RColor::Gray).c(RClickEvent::suggest_command(s))
    }

    /// The new version, with the part that is not the same as the base version highlighted
    pub fn diff_version(base: &Version, new: &Version) -> RTextBase {
        let (s1, s2): (Vec<char>, Vec<char>) = (base.to_string().chars().collect(), new.to_string().chars().collect());
        let length = s1.len().min(s2.len());
        // like upstream, the last char is highlighted if there is no difference
        let i = (0..length).find(|i| s1[*i] != s2[*i]).unwrap_or(length.saturating_sub(1));
        let text = |chars: &[char]| RText::new(chars.iter().collect::<String>());
        if i == 0 {
            text(&s2).color(RColor::Gold)
        } else {
            RTextBase::from(text(&s2[..i])) + text(&s2[i..]).color(RColor::DarkAqua)
        }
    }

    pub fn file_name(name: &str) -> RTextBase {
        RText::new(name).color(RColor::DarkAqua)
    }

    pub fn file_path(path: &Path) -> RTextBase {
        let path = path.display().to_string();
        RText::new(&path).color(RColor::DarkAqua).h(path)
    }

    pub fn number(n: usize) -> RTextBase {
        RText::new(n.to_string()).color(RColor::Yellow)
    }

    pub fn plugin_id(plugin_id: &str) -> RTextBase {
        RText::new(plugin_id).color(RColor::Yellow)
    }

    pub fn url(s: &str, url: &str, underlined: bool) -> RTextBase {
        let text = RText::new(s).color(RColor::Blue).c(RClickEvent::open_url(url));
        if underlined {
            text.style(RStyle::Underlined)
        } else {
            text
        }
    }

    pub fn version(version: impl ToString) -> RTextBase {
        RText::new(version.to_string()).color(RColor::Gold)
    }
}

// ----------------
//   pim_utils.py
// ----------------

pub fn is_packed_plugin(plugin: &dyn AbstractPlugin) -> bool {
    plugin.get_type() == PluginType::Packed
}

/// The requirement for the plugin with its version, like `>=1.2.0` with the operator `>=`, or any version without an operator
pub fn as_requirement(plugin: &dyn AbstractPlugin, op: Option<&str>, preferred_version: Option<Version>) -> PluginRequirement {
    let requirement = op.map(|op| format!("{op}{}", plugin.get_version())).unwrap_or_default();
    let requirement = VersionRequirement::new(&requirement).unwrap_or_else(|_| VersionRequirement { criterions: Vec::new() });
    PluginRequirement { id: plugin.get_id(), requirement, preferred_version }
}

/// Tell the command source why the plugins cannot be resolved.
///
/// * `pim_tr`: translates the keys of the plugin installer
/// * `req_src_getter`: gives where a requirement comes from
pub fn show_resolve_error(
    source: &dyn CommandSource,
    err: &ResolutionError,
    pim_tr: &dyn Fn(&str, Vec<FmtArg>) -> RTextBase,
    plugin_manager: &PluginManager,
    req_src_getter: &dyn Fn(&PluginRequirement) -> Option<PluginRequirementSource>,
) {
    let ResolutionError::Impossible(causes) = err else {
        source.reply(pim_tr("install.resolution.error", fmt_args![err.to_string()]));
        return;
    };
    source.reply(pim_tr("install.resolution.impossible", fmt_args![]));
    source.reply("");
    let mut showed_causes: Vec<&RequirementInformation> = Vec::new();
    for cause in causes {
        if showed_causes.contains(&&**cause) {
            continue;
        }
        showed_causes.push(cause);
        let cause_req = &cause.requirement;
        let line = match req_src_getter(cause_req).filter(|_| cause.parent.is_none()) {
            None => {
                let parent = cause.parent.as_ref().map_or_else(|| "None".to_string(), |parent| parent.to_string());
                pim_tr("install.resolution.impossible_requirements", fmt_args![parent, cause_req.to_string()])
            }
            Some(req_src) => {
                let args = match req_src {
                    PluginRequirementSource::UserInput => fmt_args![cause_req.to_string()],
                    PluginRequirementSource::Existing | PluginRequirementSource::ExistingPinned => {
                        match plugin_manager.get_plugin_from_id(&cause_req.id) {
                            // this plugin was unloaded in another thread?
                            None => fmt_args![&cause_req.id, "?"],
                            Some(plugin) => fmt_args![plugin.get_id(), plugin.get_version().to_string()],
                        }
                    }
                };
                pim_tr(&format!("install.resolution.source_reason.{}", req_src.name()), args)
            }
        };
        source.reply(INDENT + line);
    }
    source.reply("");
}

// --------------------------
//   local_meta_registry.py
// --------------------------

/// The plugins that are loaded, each with its version as its only release
pub fn local_meta_registry(plugin_manager: &PluginManager) -> MetaRegistry {
    let mut plugins: IndexMap<String, PluginData> = IndexMap::new();
    for plugin in plugin_manager.get_all_plugins() {
        let Ok(meta) = plugin.get_metadata() else {
            continue;
        };
        let version = meta.version.to_string();
        let description = match &meta.description {
            Some(Description::Text(text)) => IndexMap::from([(core::DEFAULT_LANGUAGE.to_string(), text.clone())]),
            Some(Description::Translations(translations)) => translations.clone(),
            None => IndexMap::new(),
        };
        let release = ReleaseData {
            version: version.clone(),
            tag_name: String::new(),
            url: String::new(),
            created_at: chrono::Local::now().naive_local(),
            dependencies: IndexMap::new(),
            requirements: Vec::new(),
            asset_id: 0,
            file_name: String::new(),
            file_size: 0,
            file_url: String::new(),
            file_sha256: String::new(),
            is_local: true,
        };
        let plugin_data = PluginData {
            id: meta.id.clone(),
            name: Some(meta.name.clone()),
            repos_url: "*local*".to_string(),
            repos_owner: "*local*".to_string(),
            repos_name: "*local*".to_string(),
            latest_version: Some(version.clone()),
            description,
            releases: IndexMap::from([(version, release)]),
        };
        plugins.insert(meta.id.clone(), plugin_data);
    }
    MetaRegistry::new(plugins)
}

#[cfg(test)]
mod tests {
    use std::sync::atomic::AtomicUsize;
    use std::thread;

    use super::*;

    #[test]
    fn helpers() {
        let abort_helper = AbortHelper::default();
        let count = Arc::new(AtomicUsize::new(0));
        let counter = count.clone();
        let result = abort_helper.with_abort_callback(
            move || {
                counter.fetch_add(1, Ordering::Relaxed);
            },
            || {
                assert!(!abort_helper.is_aborted());
                abort_helper.abort();
                abort_helper.is_aborted()
            },
        );
        assert!(result);
        // the callback is gone after the function
        abort_helper.abort();
        assert_eq!(count.load(Ordering::Relaxed), 1);
        abort_helper.clear();
        assert!(!abort_helper.is_aborted());

        let confirm_helper = Arc::new(ConfirmHelper::default());
        // it is not waiting yet, so it is not set
        confirm_helper.set(ConfirmHelperState::Confirmed);
        assert_eq!(confirm_helper.get(), ConfirmHelperState::None);
        assert!(!confirm_helper.wait(Duration::from_millis(10)));
        assert_eq!((confirm_helper.get(), confirm_helper.is_waiting()), (ConfirmHelperState::Waiting, false));
        confirm_helper.clear();

        let waiter = confirm_helper.clone();
        let handle = thread::spawn(move || waiter.wait(Duration::from_secs(30)));
        while !confirm_helper.is_waiting() {
            thread::sleep(Duration::from_millis(1));
        }
        confirm_helper.set(ConfirmHelperState::Aborted);
        confirm_helper.set(ConfirmHelperState::Confirmed);
        assert!(handle.join().unwrap());
        assert_eq!(confirm_helper.get(), ConfirmHelperState::Aborted);
    }

    #[test]
    fn version_texts() {
        let diff = |base: &str, new: &str| {
            texts::diff_version(&Version::new(base).unwrap(), &Version::new(new).unwrap()).to_colored_text()
        };
        let (gold, aqua) =
            (crate::minecraft::rtext::RColor::Gold.console_code(), crate::minecraft::rtext::RColor::DarkAqua.console_code());
        assert!(diff("1.2.3", "2.0.0").starts_with(&format!("{gold}2.0.0")));
        assert!(diff("1.2.3", "1.3.0").starts_with(&format!("1.{aqua}3.0")));
        assert!(diff("1.2.3", "1.2.3").starts_with(&format!("1.2.{aqua}3")));
        assert!(diff("1.2", "1.2.3").starts_with(&format!("1.{aqua}2.3")));
        assert_eq!(texts::candidate("abc", "1.0.0").to_plain_text(), "abc@1.0.0");
        assert_eq!(texts::cmd("!!MCDR confirm").to_plain_text(), "!!MCDR confirm");
    }
}
