//! Port of `mcdreforged/plugin/installer/dependency_resolver.py`.
//!
//! Upstream resolves with the `resolvelib` library. Its resolution algorithm (version 1.2) is ported here as [`Resolution`],
//! for the provider that upstream gives it, so the plugins get resolved to the same versions.

use std::fmt;
use std::path::PathBuf;
use std::process::{Child, Command};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use indexmap::IndexMap;

use super::types::{MetaRegistry, PackageRequirements, PluginId, PluginResolution};
use crate::plugin::meta::version::{Version, VersionParsingError, VersionRequirement};
use crate::utils::pyformat::repr_str;

#[derive(Debug, Clone, PartialEq)]
pub struct PluginRequirement {
    pub id: PluginId,
    pub requirement: VersionRequirement,
    pub preferred_version: Option<Version>,
}

impl PluginRequirement {
    pub fn new(id: impl Into<PluginId>, requirement: VersionRequirement) -> Self {
        Self { id: id.into(), requirement, preferred_version: None }
    }

    /// Parse a requirement like `my_plugin>=1.2.0`
    pub fn of(req_str: &str) -> Result<Self, String> {
        let id_length =
            req_str.bytes().take(64).take_while(|c| c.is_ascii_lowercase() || c.is_ascii_digit() || *c == b'_').count();
        if id_length == 0 {
            return Err(format!("req_str {} does not start with a valid plugin id", repr_str(req_str)));
        }
        let requirement = VersionRequirement::new(&req_str[id_length..]).map_err(|e| e.to_string())?;
        Ok(Self::new(&req_str[..id_length], requirement))
    }

    fn py_repr(&self) -> String {
        let preferred_version = self.preferred_version.as_ref().map_or_else(|| "None".to_string(), version_repr);
        format!(
            "PluginRequirement(id={}, requirement=VersionRequirement({}), preferred_version={preferred_version})",
            repr_str(&self.id),
            repr_str(&self.requirement.to_string()),
        )
    }
}

impl fmt::Display for PluginRequirement {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{}{}", self.id, self.requirement)
    }
}

fn version_repr(version: &Version) -> String {
    format!("Version({})", repr_str(&version.to_string()))
}

#[derive(Debug, Clone, PartialEq)]
pub struct PluginCandidate {
    pub id: PluginId,
    pub version: Version,
}

impl PluginCandidate {
    pub fn new(id: impl Into<PluginId>, version: Version) -> Self {
        Self { id: id.into(), version }
    }

    fn py_repr(&self) -> String {
        format!("PluginCandidate(id={}, version={})", repr_str(&self.id), version_repr(&self.version))
    }
}

impl fmt::Display for PluginCandidate {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{}@{}", self.id, self.version)
    }
}

#[derive(Debug, Clone, PartialEq)]
pub struct PluginVersionInfo {
    pub version: Version,
    pub plugin_requirements: Vec<(PluginId, VersionRequirement)>,
    pub package_requirements: PackageRequirements,
}

#[derive(Debug, Clone, PartialEq)]
pub struct PluginMeta {
    pub id: PluginId,
    /// order: new -> old
    pub versions: Vec<PluginVersionInfo>,
}

pub type PluginMetas = IndexMap<PluginId, PluginMeta>;

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct PluginDependencyResolverArgs {
    pub ignore_dependencies: bool,
}

// ---------------------------------------
//   The resolution, as resolvelib does it
// ---------------------------------------

/// A requirement, and the candidate that it comes from. `parent` is `None` for a requirement that is given to the resolver
#[derive(Debug, Clone, PartialEq)]
pub struct RequirementInformation {
    pub requirement: PluginRequirement,
    pub parent: Option<Arc<PluginCandidate>>,
}

impl RequirementInformation {
    fn py_repr(&self) -> String {
        let parent = self.parent.as_ref().map_or_else(|| "None".to_string(), |parent| parent.py_repr());
        format!("RequirementInformation(requirement={}, parent={parent})", self.requirement.py_repr())
    }
}

type Information = Arc<RequirementInformation>;

#[derive(Debug, Clone)]
pub enum ResolutionError {
    /// There is no set of versions that meets all the requirements. It has the requirements that conflict
    Impossible(Vec<Information>),
    /// Not resolved within the given count of rounds
    TooDeep(usize),
    InconsistentCandidate(String),
}

/// What python shows for the exception
impl fmt::Display for ResolutionError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Impossible(causes) => {
                let causes: Vec<String> = causes.iter().map(|cause| cause.py_repr()).collect();
                write!(f, "[{}]", causes.join(", "))
            }
            Self::TooDeep(round_count) => write!(f, "{round_count}"),
            Self::InconsistentCandidate(message) => f.write_str(message),
        }
    }
}

impl std::error::Error for ResolutionError {}

#[derive(Debug)]
struct Criterion {
    candidates: Vec<Arc<PluginCandidate>>,
    information: Vec<Information>,
    incompatibilities: Vec<Arc<PluginCandidate>>,
}

type Criteria = IndexMap<PluginId, Arc<Criterion>>;

#[derive(Debug, Clone, Default)]
struct State {
    /// The candidates that are pinned, in the order that they are pinned
    mapping: IndexMap<PluginId, Arc<PluginCandidate>>,
    criteria: Criteria,
    backtrack_causes: Vec<Information>,
}

const OPTIMISTIC_BACKJUMPING_RATIO: f64 = 0.1;

/// A criterion without a candidate left
struct RequirementsConflicted(Arc<Criterion>);

struct Resolution<'a> {
    plugin_metas: &'a PluginMetas,
    args: PluginDependencyResolverArgs,
    states: Vec<State>,
    optimistic_backjumping_ratio: f64,
    save_states: Option<Vec<State>>,
}

impl<'a> Resolution<'a> {
    fn new(plugin_metas: &'a PluginMetas, args: PluginDependencyResolverArgs) -> Self {
        Self {
            plugin_metas,
            args,
            states: Vec::new(),
            optimistic_backjumping_ratio: OPTIMISTIC_BACKJUMPING_RATIO,
            save_states: None,
        }
    }

    // ----- the provider: port of `PluginMetaProvider` -----

    fn find_matches(
        &self,
        identifier: &str,
        requirements: &[&PluginRequirement],
        incompatibilities: &[&Arc<PluginCandidate>],
    ) -> Vec<Arc<PluginCandidate>> {
        let Some(meta) = self.plugin_metas.get(identifier) else {
            return Vec::new();
        };
        let mut candidates: Vec<Arc<PluginCandidate>> = (meta.versions.iter())
            .map(|info| &info.version)
            .filter(|version| !incompatibilities.iter().any(|candidate| candidate.version == **version))
            .filter(|version| requirements.iter().all(|requirement| requirement.requirement.accept(version)))
            .map(|version| Arc::new(PluginCandidate::new(identifier, version.clone())))
            .collect();
        let is_preferred = |candidate: &PluginCandidate| {
            requirements.iter().any(|requirement| requirement.preferred_version.as_ref() == Some(&candidate.version))
        };
        // the preferred ones, then the newest ones, go first
        candidates.sort_by(|a, b| is_preferred(b).cmp(&is_preferred(a)).then_with(|| b.version.compare_to(&a.version).cmp(&0)));
        candidates
    }

    fn is_satisfied_by(requirement: &PluginRequirement, candidate: &PluginCandidate) -> bool {
        requirement.id == candidate.id && requirement.requirement.accept(&candidate.version)
    }

    fn get_dependencies(&self, candidate: &PluginCandidate) -> Vec<PluginRequirement> {
        if self.args.ignore_dependencies {
            return Vec::new();
        }
        let versions = self.plugin_metas.get(&candidate.id).map(|meta| meta.versions.as_slice()).unwrap_or_default();
        let info = versions.iter().find(|info| info.version == candidate.version);
        let requirements = info.map(|info| info.plugin_requirements.as_slice()).unwrap_or_default();
        requirements.iter().map(|(plugin_id, requirement)| PluginRequirement::new(plugin_id, requirement.clone())).collect()
    }

    // ----- the resolution: port of `resolvelib.resolvers.resolution.Resolution` -----

    fn state(&mut self) -> &mut State {
        self.states.last_mut().expect("there is a state")
    }

    fn push_new_state(&mut self) {
        let state = self.states.last().expect("there is a state").clone();
        self.states.push(state);
    }

    fn add_to_criteria(
        &self,
        criteria: &mut Criteria,
        requirement: PluginRequirement,
        parent: Option<Arc<PluginCandidate>>,
    ) -> Result<(), RequirementsConflicted> {
        let identifier = requirement.id.clone();
        let criterion = criteria.get(&identifier);
        let incompatibilities = criterion.map(|criterion| criterion.incompatibilities.clone()).unwrap_or_default();
        let mut requirements: Vec<&PluginRequirement> = criterion
            .iter()
            .flat_map(|criterion| criterion.information.iter().map(|information| &information.requirement))
            .collect();
        requirements.push(&requirement);
        let matches = self.find_matches(&identifier, &requirements, &incompatibilities.iter().collect::<Vec<_>>());

        let mut information = criterion.map(|criterion| criterion.information.clone()).unwrap_or_default();
        information.push(Arc::new(RequirementInformation { requirement, parent }));
        let criterion = Arc::new(Criterion { candidates: matches, information, incompatibilities });
        if criterion.candidates.is_empty() {
            return Err(RequirementsConflicted(criterion));
        }
        criteria.insert(identifier, criterion);
        Ok(())
    }

    fn remove_information_from_criteria(criteria: &mut Criteria, parents: &[PluginId]) {
        if parents.is_empty() {
            return;
        }
        for criterion in criteria.values_mut() {
            let keeps =
                |information: &&Information| information.parent.as_ref().is_none_or(|parent| !parents.contains(&parent.id));
            *criterion = Arc::new(Criterion {
                candidates: criterion.candidates.clone(),
                information: criterion.information.iter().filter(keeps).cloned().collect(),
                incompatibilities: criterion.incompatibilities.clone(),
            });
        }
    }

    fn is_current_pin_satisfying(state: &State, name: &str, criterion: &Criterion) -> bool {
        state.mapping.get(name).is_some_and(|current_pin| {
            criterion.information.iter().all(|information| Self::is_satisfied_by(&information.requirement, current_pin))
        })
    }

    fn get_updated_criteria(&self, candidate: &Arc<PluginCandidate>) -> Result<Criteria, RequirementsConflicted> {
        let mut criteria = self.states.last().expect("there is a state").criteria.clone();
        for requirement in self.get_dependencies(candidate) {
            self.add_to_criteria(&mut criteria, requirement, Some(candidate.clone()))?;
        }
        Ok(criteria)
    }

    /// Returns the criteria that make it fail. It is empty if a candidate got pinned
    fn attempt_to_pin_criterion(&mut self, name: &str) -> Result<Vec<Arc<Criterion>>, ResolutionError> {
        let criterion = self.state().criteria[name].clone();
        let mut causes: Vec<Arc<Criterion>> = Vec::new();
        for candidate in &criterion.candidates {
            let criteria = match self.get_updated_criteria(candidate) {
                Ok(criteria) => criteria,
                Err(RequirementsConflicted(criterion)) => {
                    causes.push(criterion);
                    continue;
                }
            };
            // Check the newly-pinned candidate actually works. This should always pass under normal circumstances
            if !criterion.information.iter().all(|information| Self::is_satisfied_by(&information.requirement, candidate)) {
                let requirements: Vec<String> = criterion.information.iter().map(|i| i.requirement.py_repr()).collect();
                let message = format!("Provided candidate {} does not satisfy {}", candidate.py_repr(), requirements.join(", "));
                return Err(ResolutionError::InconsistentCandidate(message));
            }
            let state = self.state();
            state.criteria.extend(criteria);
            // Put newly-pinned candidate at the end of the mapping
            state.mapping.shift_remove(name);
            state.mapping.insert(name.to_string(), candidate.clone());
            return Ok(Vec::new());
        }
        // All candidates tried, nothing works
        Ok(causes)
    }

    fn patch_criteria(&mut self, incompatibilities_from_broken: Vec<(PluginId, Vec<Arc<PluginCandidate>>)>) -> bool {
        // Create a new state from the last known-to-work one, and apply the previously gathered incompatibility information
        for (key, mut incompatibilities) in incompatibilities_from_broken {
            if incompatibilities.is_empty() {
                continue;
            }
            let Some(criterion) = self.state().criteria.get(&key).cloned() else {
                continue;
            };
            let requirements: Vec<&PluginRequirement> = criterion.information.iter().map(|i| &i.requirement).collect();
            let all_incompatibilities: Vec<&Arc<PluginCandidate>> =
                criterion.incompatibilities.iter().chain(incompatibilities.iter()).collect();
            let candidates = self.find_matches(&key, &requirements, &all_incompatibilities);
            if candidates.is_empty() {
                return false;
            }
            incompatibilities.extend(criterion.incompatibilities.iter().cloned());
            let information = criterion.information.clone();
            self.state().criteria.insert(key, Arc::new(Criterion { candidates, information, incompatibilities }));
        }
        true
    }

    fn rollback_states(&mut self) {
        self.optimistic_backjumping_ratio = 0.0;
        if let Some(save_states) = self.save_states.take().filter(|states| !states.is_empty()) {
            self.states = save_states;
        }
    }

    /// Perform backjumping: go back to a state before the conflict, with the broken candidates marked as incompatible.
    /// Returns true if there is a state to go on with
    fn backjump(&mut self, causes: &[Information]) -> Result<bool, ResolutionError> {
        let impossible = || ResolutionError::Impossible(causes.to_vec());
        let parents = causes.iter().filter_map(|cause| cause.parent.as_ref().map(|parent| parent.id.clone()));
        let incompatible_deps: Vec<PluginId> = parents.chain(causes.iter().map(|cause| cause.requirement.id.clone())).collect();

        while self.states.len() >= 3 {
            // Remove the state that triggered backtracking
            self.states.pop();

            // Optimistically backtrack to a state that caused the incompatibility
            let (broken_state, name, candidate) = loop {
                // Retrieve the last candidate pin and known incompatibilities
                let mut broken_state = self.states.pop().ok_or_else(impossible)?;
                let (name, candidate) = broken_state.mapping.pop().ok_or_else(impossible)?;
                let optimistic = self.optimistic_backjumping_ratio != 0.0;
                // Only backjump if the current broken state is an incompatible dependency
                if !optimistic && !incompatible_deps.contains(&name) {
                    break (broken_state, name, candidate);
                }
                // On the first time a non-safe backjump is done the state is saved, so it can be restored later
                // if the resolution fails
                if optimistic && self.save_states.is_none() && !incompatible_deps.contains(&name) {
                    self.save_states = Some(self.states.clone());
                }
                // If the current dependencies and the incompatible dependencies overlap,
                // then a state that caused incompatibility is found
                let depends_on_incompatible =
                    self.get_dependencies(&candidate).iter().any(|dependency| incompatible_deps.contains(&dependency.id));
                // Or, fallback: there are no pins left in the broken state
                if depends_on_incompatible || broken_state.mapping.is_empty() {
                    break (broken_state, name, candidate);
                }
                // Guarantee that the root state is not backtracked beyond
                if self.states.len() <= 1 {
                    return Err(impossible());
                }
            };

            let mut incompatibilities_from_broken: Vec<(PluginId, Vec<Arc<PluginCandidate>>)> =
                broken_state.criteria.iter().map(|(key, criterion)| (key.clone(), criterion.incompatibilities.clone())).collect();
            // Also mark the newly known incompatibility
            incompatibilities_from_broken.push((name, vec![candidate]));

            self.push_new_state();
            // Backup was successful, resume resolution
            if self.patch_criteria(incompatibilities_from_broken) {
                return Ok(true);
            }
            // The previous state cannot recover from the incompatibility, back up again
        }
        // No way to backtrack anymore
        Ok(false)
    }

    /// The information of the criteria, each one once
    fn extract_causes(criteria: &[Arc<Criterion>]) -> Vec<Information> {
        let mut causes: Vec<Information> = Vec::new();
        for information in criteria.iter().flat_map(|criterion| criterion.information.iter()) {
            if !causes.iter().any(|cause| Arc::ptr_eq(cause, information)) {
                causes.push(information.clone());
            }
        }
        causes
    }

    fn resolve(
        &mut self,
        requirements: impl IntoIterator<Item = PluginRequirement>,
        max_rounds: usize,
    ) -> Result<State, ResolutionError> {
        self.states = vec![State::default()];
        let mut criteria = Criteria::new();
        for requirement in requirements {
            if let Err(RequirementsConflicted(criterion)) = self.add_to_criteria(&mut criteria, requirement, None) {
                return Err(ResolutionError::Impossible(criterion.information.clone()));
            }
        }
        self.state().criteria = criteria;

        // The root state is saved as a sentinel so the first ever pin can be backtracked if it fails
        self.push_new_state();

        // (the round that the optimistic backjumping starts at, the count of the rounds that it may take)
        let mut optimistic_backjumping: Option<(usize, usize)> = None;

        for round_index in 0..max_rounds {
            // Handle if optimistic backjumping has been running for too long
            if self.optimistic_backjumping_ratio != 0.0 && self.save_states.is_some() {
                match optimistic_backjumping {
                    None => {
                        let cutoff = ((max_rounds - round_index) as f64 * self.optimistic_backjumping_ratio) as usize;
                        optimistic_backjumping = Some((round_index, cutoff));
                        if cutoff == 0 {
                            self.rollback_states();
                            continue;
                        }
                    }
                    Some((start_round, cutoff)) => {
                        if round_index - start_round >= cutoff {
                            self.rollback_states();
                            continue;
                        }
                    }
                }
            }

            let state = self.states.last().expect("there is a state");
            let unsatisfied_names: Vec<PluginId> = (state.criteria.iter())
                .filter(|(key, criterion)| !Self::is_current_pin_satisfying(state, key, criterion))
                .map(|(key, _)| key.clone())
                .collect();
            // All criteria are accounted for. Nothing more to pin, we are done!
            let Some(name) = unsatisfied_names.first() else {
                return Ok(self.states.pop().expect("there is a state"));
            };
            let satisfied_names: Vec<PluginId> =
                state.criteria.keys().filter(|key| !unsatisfied_names.contains(key)).cloned().collect();

            // The provider has no preference among the unsatisfied ones, so it is the first one that gets resolved
            let failure_criterion = self.attempt_to_pin_criterion(name)?;

            if !failure_criterion.is_empty() {
                let causes = Self::extract_causes(&failure_criterion);
                let has_saved_states = |this: &Self| this.save_states.as_ref().is_some_and(|states| !states.is_empty());
                let optimistic = |this: &Self| this.optimistic_backjumping_ratio != 0.0 && has_saved_states(this);
                let (success, failed_optimistic_backjumping) = match self.backjump(&causes) {
                    Ok(success) => (success, !success && optimistic(self)),
                    Err(ResolutionError::Impossible(_)) if optimistic(self) => (false, true),
                    Err(error) => return Err(error),
                };
                if failed_optimistic_backjumping && has_saved_states(self) {
                    self.rollback_states();
                } else {
                    self.state().backtrack_causes = causes;
                    // Dead ends everywhere. Give up
                    if !success {
                        return Err(ResolutionError::Impossible(self.state().backtrack_causes.clone()));
                    }
                }
            } else {
                // Discard as information sources any invalidated names (unsatisfied names that were previously satisfied)
                let state = self.state();
                let newly_unsatisfied_names: Vec<PluginId> = (state.criteria.iter())
                    .filter(|(key, criterion)| {
                        satisfied_names.contains(key) && !Self::is_current_pin_satisfying(state, key, criterion)
                    })
                    .map(|(key, _)| key.clone())
                    .collect();
                Self::remove_information_from_criteria(&mut state.criteria, &newly_unsatisfied_names);
                // Pinning was successful. Push a new state to do another pin
                self.push_new_state();
            }
        }
        Err(ResolutionError::TooDeep(max_rounds))
    }
}

/// Gives the key of the pinned candidate that is the parent of an information. The key is `None` for the root
type KeyOf<'f, 's> = dyn Fn(&Option<Arc<PluginCandidate>>) -> Option<Option<&'s PluginId>> + 'f;

/// The pinned candidates that the given requirements lead to. Port of `resolvelib.resolvers.resolution._build_result`
fn build_result(state: &State) -> PluginResolution {
    // the candidates that are the parent of an information are the ones that got pinned, the same objects
    let key_of = |parent: &Option<Arc<PluginCandidate>>| -> Option<Option<&PluginId>> {
        match parent {
            None => Some(None),
            Some(parent) => state.mapping.iter().find(|(_, candidate)| Arc::ptr_eq(candidate, parent)).map(|(key, _)| Some(key)),
        }
    };
    // `visiting` is not in resolvelib, which does not end if plugins depend on each other in a circle
    fn has_route_to_root<'s>(
        state: &'s State,
        key: Option<&'s PluginId>,
        key_of: &KeyOf<'_, 's>,
        connected: &mut Vec<Option<&'s PluginId>>,
        visiting: &mut Vec<Option<&'s PluginId>>,
    ) -> bool {
        if connected.contains(&key) {
            return true;
        }
        let Some(criterion) = key.and_then(|key| state.criteria.get(key)).filter(|_| !visiting.contains(&key)) else {
            return false;
        };
        visiting.push(key);
        let has_route = criterion.information.iter().filter_map(|information| key_of(&information.parent)).any(|parent_key| {
            connected.contains(&parent_key) || has_route_to_root(state, parent_key, key_of, connected, visiting)
        });
        visiting.pop();
        if has_route {
            connected.push(key);
        }
        has_route
    }

    let mut connected: Vec<Option<&PluginId>> = vec![None];
    for key in state.criteria.keys() {
        has_route_to_root(state, Some(key), &key_of, &mut connected, &mut Vec::new());
    }
    (state.mapping.iter())
        .filter(|(key, _)| connected.contains(&Some(*key)))
        .map(|(key, candidate)| (key.clone(), candidate.version.clone()))
        .collect()
}

pub struct PluginDependencyResolver {
    plugin_metas: PluginMetas,
}

impl PluginDependencyResolver {
    pub const MAX_ROUNDS: usize = 10000;

    pub fn new(meta_cache: &MetaRegistry) -> Result<Self, VersionParsingError> {
        let mut plugin_metas = PluginMetas::new();
        for (plugin_id, plugin) in &meta_cache.plugins {
            let mut versions: Vec<PluginVersionInfo> = Vec::new();
            for (version_str, release) in &plugin.releases {
                let info = PluginVersionInfo {
                    version: Version::new(version_str)?,
                    plugin_requirements: (release.dependencies.iter())
                        .map(|(plugin_id, requirement)| Ok((plugin_id.clone(), VersionRequirement::new(requirement)?)))
                        .collect::<Result<_, VersionParsingError>>()?,
                    package_requirements: release.requirements.clone(),
                };
                // like a dict of upstream: an equal version takes the place of the one that is there
                match versions.iter_mut().find(|existing| existing.version == info.version) {
                    Some(existing) => *existing = info,
                    None => versions.push(info),
                }
            }
            plugin_metas.insert(plugin_id.clone(), PluginMeta { id: plugin_id.clone(), versions });
        }
        Ok(Self { plugin_metas })
    }

    pub fn with_metas(plugin_metas: PluginMetas) -> Self {
        Self { plugin_metas }
    }

    pub fn resolve(
        &self,
        requirements: impl IntoIterator<Item = PluginRequirement>,
        args: PluginDependencyResolverArgs,
    ) -> Result<PluginResolution, ResolutionError> {
        let state = Resolution::new(&self.plugin_metas, args).resolve(requirements, Self::MAX_ROUNDS)?;
        Ok(build_result(&state))
    }
}

// ---------------------------
//   The python packages
// ---------------------------

/// The command failed. Port of what `subprocess.CalledProcessError` shows
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CalledProcessError {
    pub cmd: Vec<String>,
    pub returncode: Option<i32>,
}

impl fmt::Display for CalledProcessError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        let cmd: Vec<String> = self.cmd.iter().map(|arg| repr_str(arg)).collect();
        match self.returncode {
            Some(code) => write!(f, "Command '[{}]' returned non-zero exit status {code}.", cmd.join(", ")),
            None => write!(f, "Command '[{}]' died with a signal.", cmd.join(", ")),
        }
    }
}

impl std::error::Error for CalledProcessError {}

/// The python interpreter to run pip with, if the one that the plugins run on is not known: the one that is found by its name
pub fn default_python_executable() -> PathBuf {
    PathBuf::from(if cfg!(windows) { "python" } else { "python3" })
}

/// The name of the package that the requirement is for, and if the requirement is for an url. `None` if it is not a valid one.
// ponytail: reads the name, the extras and what the rest starts with, instead of the whole PEP 508 grammar.
// It tells a requirement from an option of pip, and gives the name for a link. Port the grammar if more is needed
pub fn package_requirement_name(requirement: &str) -> Option<(&str, bool)> {
    let requirement = requirement.trim();
    let is_name_char = |c: char| c.is_ascii_alphanumeric() || "._-".contains(c);
    let name = &requirement[..requirement.find(|c| !is_name_char(c)).unwrap_or(requirement.len())];
    let is_alphanumeric = |c: char| c.is_ascii_alphanumeric();
    if !name.starts_with(is_alphanumeric) || !name.ends_with(is_alphanumeric) {
        return None;
    }
    let mut rest = requirement[name.len()..].trim_start();
    if rest.starts_with('[') {
        rest = rest[rest.find(']')? + 1..].trim_start();
    }
    let is_url = rest.starts_with('@');
    (is_url || rest.is_empty() || rest.starts_with(['(', '<', '>', '=', '!', '~', ';'])).then_some((name, is_url))
}

/// Installs python packages with pip
pub struct PackageRequirementResolver {
    pub package_requirements: PackageRequirements,
    python_executable: PathBuf,
    install_proc: Mutex<Option<Child>>,
}

impl PackageRequirementResolver {
    /// `python_executable`: the python interpreter whose pip does the installation
    pub fn new(package_requirements: PackageRequirements, python_executable: PathBuf) -> Self {
        Self { package_requirements, python_executable, install_proc: Mutex::new(None) }
    }

    /// `pre_run_callback`: gets the command right before it runs
    pub fn install(
        &self,
        extra_args: &[String],
        pre_run_callback: impl FnOnce(&[String]),
    ) -> Result<(), Box<dyn std::error::Error + Send + Sync>> {
        if self.package_requirements.is_empty() {
            return Ok(());
        }
        let mut cmd: Vec<String> = vec![self.python_executable.display().to_string()];
        cmd.extend(["-m", "pip", "install", "--disable-pip-version-check"].map(str::to_string));
        cmd.extend(self.package_requirements.iter().cloned());
        cmd.extend(extra_args.iter().cloned());
        pre_run_callback(&cmd);

        {
            let mut install_proc = self.install_proc.lock().unwrap();
            if install_proc.is_some() {
                return Err("concurrent call".into());
            }
            // pip gets no input: the input of MCDR belongs to its console, which is waiting for it.
            // On windows a process that touches an input that another process is waiting on hangs
            let mut command = Command::new(&cmd[0]);
            command.args(&cmd[1..]).stdin(std::process::Stdio::null());
            *install_proc = Some(command.spawn()?);
        }
        // the process is polled, so it stays reachable for `abort`
        let status = loop {
            let mut install_proc = self.install_proc.lock().unwrap();
            match install_proc.as_mut().expect("the process is set").try_wait() {
                Ok(None) => {}
                result => {
                    *install_proc = None;
                    break result?.expect("the process has exited");
                }
            }
            drop(install_proc);
            std::thread::sleep(Duration::from_millis(50));
        };
        if !status.success() {
            return Err(CalledProcessError { cmd, returncode: status.code() }.into());
        }
        Ok(())
    }

    pub fn abort(&self) {
        if let Some(proc) = self.install_proc.lock().unwrap().as_mut() {
            let _ = proc.kill();
        }
    }
}

#[cfg(test)]
mod tests {
    use serde_json::Value;

    use super::*;
    use crate::plugin::installer::types::tests::{plugin, registry};

    fn requirement(text: &str) -> PluginRequirement {
        PluginRequirement::of(text).unwrap()
    }

    fn resolution_of(result: Result<PluginResolution, ResolutionError>) -> Vec<String> {
        result.unwrap().iter().map(|(plugin_id, version)| format!("{plugin_id}@{version}")).collect()
    }

    #[test]
    fn package_requirements() {
        assert_eq!(package_requirement_name("requests"), Some(("requests", false)));
        assert_eq!(package_requirement_name(" ruamel.yaml>=0.17,<1"), Some(("ruamel.yaml", false)));
        assert_eq!(
            package_requirement_name("some-package[extra1,extra2] ~= 1.0; python_version < '3.11'"),
            Some(("some-package", false))
        );
        assert_eq!(package_requirement_name("package @ https://example.com/package.whl"), Some(("package", true)));
        assert_eq!(package_requirement_name("-r other.txt"), None);
        assert_eq!(package_requirement_name("what is this"), None);
        assert_eq!(package_requirement_name(""), None);
        assert_eq!(
            CalledProcessError { cmd: vec!["python".into(), "-m".into()], returncode: Some(1) }.to_string(),
            "Command '['python', '-m']' returned non-zero exit status 1."
        );
    }

    #[test]
    fn requirements() {
        let req = requirement("my_plugin>=1.2.0 <2");
        assert_eq!((req.id.as_str(), req.requirement.criterions.len(), &req.preferred_version), ("my_plugin", 2, &None));
        assert_eq!(req.to_string(), "my_plugin>=1.2.0 <2");
        assert_eq!(requirement("abc").to_string(), "abc");
        assert_eq!(requirement("abc==1.0").requirement.criterions[0].opt, "==");
        assert_eq!(PluginRequirement::of(">=1.0").unwrap_err(), "req_str '>=1.0' does not start with a valid plugin id");
        assert!(PluginRequirement::of("Abc").is_err() && PluginRequirement::of("abc>=what").is_err());
        assert_eq!(PluginCandidate::new("abc", Version::new("1.0.0").unwrap()).to_string(), "abc@1.0.0");
    }

    #[test]
    fn resolving() {
        let catalogue = registry(vec![
            plugin("app", &[("2.0.0", &[("lib", ">=2.0.0")]), ("1.0.0", &[("lib", "^1.0.0")])]),
            plugin("lib", &[("2.1.0", &[]), ("2.0.0", &[]), ("1.5.0", &[]), ("1.0.0", &[])]),
            plugin("tool", &[("1.0.0", &[("lib", "<2.0.0"), ("nothing", "*")]), ("0.9.0", &[("lib", "<2.0.0")])]),
        ]);
        let resolver = PluginDependencyResolver::new(&catalogue).unwrap();
        let resolve = |requirements: &[PluginRequirement], ignore_dependencies: bool| {
            resolver.resolve(requirements.to_vec(), PluginDependencyResolverArgs { ignore_dependencies })
        };

        // the newest versions that fit
        assert_eq!(resolution_of(resolve(&[requirement("app")], false)), ["app@2.0.0", "lib@2.1.0"]);
        assert_eq!(resolution_of(resolve(&[requirement("app<2")], false)), ["app@1.0.0", "lib@1.5.0"]);
        // app 2 does not go with the tool, and the newest tool needs a plugin that does not exist
        assert_eq!(
            resolution_of(resolve(&[requirement("app"), requirement("tool")], false)),
            ["app@1.0.0", "tool@0.9.0", "lib@1.5.0"]
        );
        assert_eq!(resolution_of(resolve(&[requirement("app"), requirement("tool")], true)), ["app@2.0.0", "tool@1.0.0"]);
        // a version that is preferred is taken if it fits, like the version of a plugin that is installed
        let mut preferred = requirement("lib>=1.0.0");
        preferred.preferred_version = Some(Version::new("1.5.0").unwrap());
        assert_eq!(resolution_of(resolve(std::slice::from_ref(&preferred), false)), ["lib@1.5.0"]);
        // it gives way to what another plugin needs. The lib is pinned again then, after the app
        assert_eq!(resolution_of(resolve(&[preferred, requirement("app>=2")], false)), ["app@2.0.0", "lib@2.1.0"]);

        // what cannot be resolved, and why
        let Err(ResolutionError::Impossible(causes)) = resolve(&[requirement("app>=2"), requirement("tool")], false) else {
            panic!("it is impossible");
        };
        let causes: Vec<String> = (causes.iter())
            .map(|cause| {
                format!(
                    "{} <- {}",
                    cause.requirement,
                    cause.parent.as_ref().map_or("user".to_string(), |parent| parent.to_string())
                )
            })
            .collect();
        assert_eq!(causes, ["lib>=2.0.0 <- app@2.0.0", "lib<2.0.0 <- tool@1.0.0", "lib<2.0.0 <- tool@0.9.0"]);
        let error = resolve(&[requirement("nothing")], false).unwrap_err();
        assert_eq!(
            error.to_string(),
            "[RequirementInformation(requirement=PluginRequirement(id='nothing', requirement=VersionRequirement(''), \
             preferred_version=None), parent=None)]"
        );
        assert_eq!(ResolutionError::TooDeep(10000).to_string(), "10000");

        // plugins that depend on each other
        let circle = registry(vec![plugin("a", &[("1.0.0", &[("b", "*")])]), plugin("b", &[("1.0.0", &[("a", "*")])])]);
        let resolver = PluginDependencyResolver::new(&circle).unwrap();
        assert_eq!(resolution_of(resolver.resolve([requirement("a")], Default::default())), ["a@1.0.0", "b@1.0.0"]);
        // a bad version in the catalogue
        assert!(PluginDependencyResolver::new(&registry(vec![plugin("a", &[("1.0.0", &[("b", "what")])])])).is_err());
    }

    /// The cases are what upstream, with resolvelib, resolves random catalogues to.
    /// See `tests/fixtures/installer/gen_resolver_cases.py`
    #[test]
    fn same_as_upstream() {
        let cases: Vec<Value> =
            serde_json::from_str(include_str!("../../../tests/fixtures/installer/resolver_cases.json")).unwrap();
        assert_eq!(cases.len(), 300);
        let text = |value: &Value| value.as_str().unwrap().to_string();
        let (mut resolved, mut impossible) = (0, 0);
        for (index, case) in cases.iter().enumerate() {
            let mut plugin_metas = PluginMetas::new();
            for plugin in case["plugins"].as_array().unwrap() {
                let versions = (plugin[1].as_array().unwrap().iter())
                    .map(|release| PluginVersionInfo {
                        version: Version::new(release[0].as_str().unwrap()).unwrap(),
                        plugin_requirements: (release[1].as_array().unwrap().iter())
                            .map(|dependency| {
                                (text(&dependency[0]), VersionRequirement::new(dependency[1].as_str().unwrap()).unwrap())
                            })
                            .collect(),
                        package_requirements: Vec::new(),
                    })
                    .collect();
                plugin_metas.insert(text(&plugin[0]), PluginMeta { id: text(&plugin[0]), versions });
            }
            let requirements: Vec<PluginRequirement> = (case["requirements"].as_array().unwrap().iter())
                .map(|requirement| PluginRequirement {
                    id: text(&requirement[0]),
                    requirement: VersionRequirement::new(requirement[1].as_str().unwrap()).unwrap(),
                    preferred_version: requirement[2].as_str().map(|version| Version::new(version).unwrap()),
                })
                .collect();
            let args = PluginDependencyResolverArgs { ignore_dependencies: case["ignore_dependencies"].as_bool().unwrap() };
            let result = PluginDependencyResolver::with_metas(plugin_metas).resolve(requirements, args);

            let expected = &case["result"];
            if expected.get("recursion_error").is_some() {
                // upstream does not get to an end with these plugins, which depend on each other in a circle
                assert!(result.is_ok(), "case {index}: {result:?}");
            } else if let Some(resolution) = expected.get("resolution") {
                let resolution: Vec<String> =
                    resolution.as_array().unwrap().iter().map(|pair| format!("{}@{}", text(&pair[0]), text(&pair[1]))).collect();
                assert!(result.is_ok(), "case {index}: {result:?}, expected {resolution:?}");
                assert_eq!(resolution_of(result), resolution, "case {index}");
                resolved += 1;
            } else {
                let Err(ResolutionError::Impossible(causes)) = &result else {
                    panic!("case {index}: {result:?}, expected {expected}");
                };
                let causes: Vec<Value> = (causes.iter())
                    .map(|cause| {
                        serde_json::json!([cause.requirement.to_string(), cause.parent.as_ref().map(|parent| parent.to_string())])
                    })
                    .collect();
                assert_eq!(Value::Array(causes), expected["impossible"], "case {index}");
                assert_eq!(result.unwrap_err().to_string(), text(&expected["error"]), "case {index}");
                impossible += 1;
            }
        }
        assert_eq!((resolved, impossible), (231, 68));
    }
}
