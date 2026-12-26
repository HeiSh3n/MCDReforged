//! The plain classes of the plugin API for python: permission levels, preferences, plugin events, plugin metadata.
//! Port of the python side of `permission/permission_level.py`, `preference/preference_manager.py`,
//! `plugin/plugin_event.py`, `plugin/meta/metadata.py`, `plugin/meta/schema.py` and `plugin/type/common.py`

use std::collections::hash_map::DefaultHasher;
use std::hash::{Hash, Hasher};

use pyo3::exceptions::{PyTypeError, PyValueError};
use pyo3::prelude::*;
use pyo3::types::{PyBool, PyDict, PyInt, PyString, PyTuple, PyType};
use pyo3::IntoPyObjectExt;

use super::convert::{py_to_value, represent, value_to_py};
use super::rtext::rtext_to_py;
use super::version::{PyVersion, PyVersionRequirement};
use super::Modules;
use crate::permission::permission_level::{PermissionLevel, PermissionLevelItem, PermissionParam};
use crate::plugin::meta::metadata::{self, Description, Metadata, Person, PluginLinks};
use crate::plugin::plugin_event::{MCDRPluginEvents, PluginEvent};
use crate::plugin::types::common::PluginType;
use crate::preference::PreferenceItem;
use crate::utils::pyformat::repr_str;

const PERMISSION_LEVEL: &str = "mcdreforged.permission.permission_level";
const PREFERENCE_MANAGER: &str = "mcdreforged.preference.preference_manager";
const PLUGIN_EVENT: &str = "mcdreforged.plugin.plugin_event";
const METADATA: &str = "mcdreforged.plugin.meta.metadata";
const SCHEMA: &str = "mcdreforged.plugin.meta.schema";
const PLUGIN_TYPE: &str = "mcdreforged.plugin.type.common";

// ------------------------------------------------
//                 Permission level
// ------------------------------------------------

#[pyclass(name = "PermissionLevelItem", module = "mcdreforged.permission.permission_level", frozen)]
#[derive(Clone, PartialEq, Eq, Hash)]
pub struct PyPermissionLevelItem {
    #[pyo3(get)]
    name: String,
    #[pyo3(get)]
    level: i64,
}

impl From<PermissionLevelItem> for PyPermissionLevelItem {
    fn from(item: PermissionLevelItem) -> Self {
        Self { name: item.name.to_string(), level: item.level.into() }
    }
}

#[pymethods]
impl PyPermissionLevelItem {
    #[new]
    fn py_new(name: String, level: i64) -> Self {
        Self { name, level }
    }

    fn __str__(&self) -> String {
        format!("{} ({})", self.level, self.name)
    }

    fn __repr__(&self) -> String {
        format!("PermissionLevelItem(name={}, level={})", repr_str(&self.name), self.level)
    }

    fn __lt__(&self, other: &Bound<'_, PyAny>) -> bool {
        other.cast::<Self>().is_ok_and(|other| self.level < other.get().level)
    }

    fn __eq__(&self, other: &Bound<'_, PyAny>) -> bool {
        other.cast::<Self>().is_ok_and(|other| self == other.get())
    }

    fn __hash__(&self) -> u64 {
        let mut hasher = DefaultHasher::new();
        self.hash(&mut hasher);
        hasher.finish()
    }
}

/// The permission level of the python object: its name or its number
pub fn permission_param_from_py(value: &Bound<'_, PyAny>) -> PyResult<PermissionParam> {
    if let Ok(name) = value.cast::<PyString>() {
        Ok(PermissionParam::Str(name.to_string()))
    } else if value.is_instance_of::<PyInt>() {
        // a number that is too big is out of range anyway
        Ok(PermissionParam::Int(value.extract::<i64>().unwrap_or(i64::MAX)))
    } else {
        Err(PyTypeError::new_err(format!("Unsupported value for PermissionLevel: {}", value.str()?)))
    }
}

fn permission_level_error(message: String) -> PyErr {
    if message.starts_with("Value ") {
        PyValueError::new_err(message)
    } else {
        PyTypeError::new_err(message)
    }
}

/// The permission levels of MCDR
#[pyclass(name = "PermissionLevel", module = "mcdreforged.permission.permission_level", subclass)]
pub struct PyPermissionLevel;

#[pymethods]
impl PyPermissionLevel {
    #[classattr]
    const GUEST: i32 = PermissionLevel::GUEST;
    #[classattr]
    const USER: i32 = PermissionLevel::USER;
    #[classattr]
    const HELPER: i32 = PermissionLevel::HELPER;
    #[classattr]
    const ADMIN: i32 = PermissionLevel::ADMIN;
    #[classattr]
    const OWNER: i32 = PermissionLevel::OWNER;
    #[classattr]
    const MAXIMUM_LEVEL: i32 = PermissionLevel::MAXIMUM_LEVEL;
    #[classattr]
    const MINIMUM_LEVEL: i32 = PermissionLevel::MINIMUM_LEVEL;
    #[classattr]
    const MCDR_CONTROL_LEVEL: i32 = PermissionLevel::MCDR_CONTROL_LEVEL;
    #[classattr]
    const PHYSICAL_SERVER_CONTROL_LEVEL: i32 = PermissionLevel::PHYSICAL_SERVER_CONTROL_LEVEL;
    #[classattr]
    const CONSOLE_LEVEL: i32 = PermissionLevel::CONSOLE_LEVEL;
    #[classattr]
    const PLUGIN_LEVEL: i32 = PermissionLevel::PLUGIN_LEVEL;

    #[classattr]
    #[pyo3(name = "INSTANCES")]
    fn instances() -> Vec<PyPermissionLevelItem> {
        PermissionLevel::INSTANCES.into_iter().map(Into::into).collect()
    }

    #[classattr]
    #[pyo3(name = "LEVELS")]
    fn levels() -> Vec<i32> {
        PermissionLevel::LEVELS.to_vec()
    }

    #[classattr]
    #[pyo3(name = "NAMES")]
    fn names() -> Vec<&'static str> {
        PermissionLevel::NAMES.to_vec()
    }

    /// Convert any type of permission level into :class:`PermissionLevelItem`
    ///
    /// :param value: a permission related object
    /// :raise TypeError: if the value is invalid
    /// :raise ValueError: if the value is out of range
    #[staticmethod]
    fn from_value(value: &Bound<'_, PyAny>) -> PyResult<PyPermissionLevelItem> {
        let item = PermissionLevel::from_value(permission_param_from_py(value)?).map_err(permission_level_error)?;
        Ok(item.into())
    }

    /// Fail-proof version of :meth:`from_value`
    #[staticmethod]
    fn get_level(value: &Bound<'_, PyAny>) -> Option<PyPermissionLevelItem> {
        Self::from_value(value).ok()
    }
}

// ------------------------------------------------
//                    Preference
// ------------------------------------------------

pub fn preference_to_py(py: Python<'_>, preference: &PreferenceItem) -> PyResult<Py<PyAny>> {
    let kwargs = PyDict::new(py);
    kwargs.set_item("language", &preference.language)?;
    Ok(py.import(PREFERENCE_MANAGER)?.getattr("PreferenceItem")?.call((), Some(&kwargs))?.unbind())
}

pub fn preference_from_py(obj: &Bound<'_, PyAny>) -> PyResult<PreferenceItem> {
    Ok(PreferenceItem { language: obj.getattr("language")?.extract()? })
}

// ------------------------------------------------
//                   Plugin events
// ------------------------------------------------

/// The abstract base class of plugin event. A plugin event has an :attr:`id` field as its identifier
#[pyclass(name = "PluginEvent", module = "mcdreforged.plugin.plugin_event", subclass, dict)]
pub struct PyPluginEvent {
    /// The id of the plugin event
    #[pyo3(get, set)]
    id: String,
}

#[pymethods]
impl PyPluginEvent {
    #[new]
    #[pyo3(signature = (*_args, **_kwargs))]
    fn py_new(_args: &Bound<'_, PyTuple>, _kwargs: Option<&Bound<'_, PyDict>>) -> Self {
        Self { id: String::new() }
    }

    fn __init__(&mut self, event_id: String) {
        self.id = event_id;
    }

    fn __repr__(slf: &Bound<'_, Self>) -> PyResult<String> {
        let py = slf.py();
        let mut fields = vec![("id".to_string(), slf.borrow().id.clone().into_bound_py_any(py)?)];
        if let Ok(event) = slf.cast::<PyMCDREvent>() {
            fields.push(("default_method_name".to_string(), event.borrow().default_method_name.clone().into_bound_py_any(py)?));
        }
        // what an object of a class of a plugin has more
        if let Ok(dict) = slf.getattr("__dict__") {
            for (key, value) in dict.cast::<PyDict>()?.iter() {
                fields.push((key.extract()?, value));
            }
        }
        let fields: Vec<(&str, Bound<'_, PyAny>)> = fields.iter().map(|(key, value)| (key.as_str(), value.clone())).collect();
        represent(slf.as_any(), &fields)
    }
}

/// A simple and minimum implementation of :class:`PluginEvent`. All information you need to construct it is only the event id
#[pyclass(name = "LiteralEvent", module = "mcdreforged.plugin.plugin_event", extends = PyPluginEvent, subclass)]
pub struct PyLiteralEvent;

#[pymethods]
impl PyLiteralEvent {
    #[new]
    #[pyo3(signature = (*_args, **_kwargs))]
    fn py_new(_args: &Bound<'_, PyTuple>, _kwargs: Option<&Bound<'_, PyDict>>) -> PyClassInitializer<Self> {
        PyClassInitializer::from(PyPluginEvent { id: String::new() }).add_subclass(Self)
    }
}

/// Plugin event that used in MCDR. Generally, only MCDR is supposed to construct this class
#[pyclass(name = "MCDREvent", module = "mcdreforged.plugin.plugin_event", extends = PyPluginEvent, subclass)]
pub struct PyMCDREvent {
    #[pyo3(get, set)]
    default_method_name: String,
}

#[pymethods]
impl PyMCDREvent {
    #[new]
    #[pyo3(signature = (*_args, **_kwargs))]
    fn py_new(_args: &Bound<'_, PyTuple>, _kwargs: Option<&Bound<'_, PyDict>>) -> PyClassInitializer<Self> {
        PyClassInitializer::from(PyPluginEvent { id: String::new() }).add_subclass(Self { default_method_name: String::new() })
    }

    fn __init__(slf: &Bound<'_, Self>, event_id: String, default_method_name: String) {
        slf.as_super().borrow_mut().id = event_id;
        slf.borrow_mut().default_method_name = default_method_name;
    }
}

fn mcdr_event(py: Python<'_>, event: PluginEvent) -> PyResult<Py<PyMCDREvent>> {
    let default_method_name = event.default_method_name().unwrap_or_default().to_string();
    Py::new(
        py,
        PyClassInitializer::from(PyPluginEvent { id: event.id.to_string() }).add_subclass(PyMCDREvent { default_method_name }),
    )
}

/// A collection of all possible :class:`MCDREvent` objects used in MCDR
#[pyclass(name = "MCDRPluginEvents", module = "mcdreforged.plugin.plugin_event", subclass)]
pub struct PyMCDRPluginEvents;

macro_rules! mcdr_plugin_events {
    ($($name:ident),* $(,)?) => {
        #[pymethods]
        #[allow(non_snake_case)]
        impl PyMCDRPluginEvents {
            $(
                #[classattr]
                fn $name(py: Python<'_>) -> PyResult<Py<PyMCDREvent>> {
                    mcdr_event(py, MCDRPluginEvents::$name)
                }
            )*

            #[classmethod]
            fn get_event_list<'py>(cls: &Bound<'py, PyType>) -> PyResult<Vec<Bound<'py, PyAny>>> {
                [$(stringify!($name)),*].into_iter().map(|name| cls.getattr(name)).collect()
            }

            #[classmethod]
            fn contains_id(_cls: &Bound<'_, PyType>, event_id: &str) -> bool {
                MCDRPluginEvents::contains_id(event_id)
            }
        }
    };
}

mcdr_plugin_events!(
    GENERAL_INFO,
    USER_INFO,
    SERVER_START_PRE,
    SERVER_START,
    SERVER_STARTUP,
    SERVER_STOP,
    MCDR_START,
    MCDR_STOP,
    PLAYER_JOINED,
    PLAYER_LEFT,
    PLUGIN_LOADED,
    PLUGIN_UNLOADED,
);

/// The id of the event: of an event object, or the id itself
pub fn event_id_from_py(event: &Bound<'_, PyAny>) -> PyResult<String> {
    match event.cast::<PyString>() {
        Ok(event_id) => Ok(event_id.to_string()),
        Err(_) => event.getattr("id")?.extract(),
    }
}

// ------------------------------------------------
//                  Plugin metadata
// ------------------------------------------------

/// A person of a plugin: an author, or a maintainer
#[pyclass(name = "Person", module = "mcdreforged.plugin.meta.schema", frozen, eq)]
#[derive(Clone, PartialEq)]
pub struct PyPerson {
    inner: Person,
}

#[pymethods]
impl PyPerson {
    #[new]
    #[pyo3(signature = (name, email=None, homepage=None))]
    fn py_new(name: String, email: Option<String>, homepage: Option<String>) -> Self {
        Self { inner: Person { name, email, homepage } }
    }

    #[getter]
    fn name(&self) -> &str {
        &self.inner.name
    }

    #[getter]
    fn email(&self) -> Option<&str> {
        self.inner.email.as_deref()
    }

    #[getter]
    fn homepage(&self) -> Option<&str> {
        self.inner.homepage.as_deref()
    }

    /// The person as a dict
    #[pyo3(signature = (**_kwargs))]
    fn model_dump<'py>(&self, py: Python<'py>, _kwargs: Option<&Bound<'_, PyDict>>) -> PyResult<Bound<'py, PyAny>> {
        value_to_py(py, &serde_json::json!(self.inner))
    }

    fn __repr__(&self) -> String {
        let text = |value: &Option<String>| value.as_deref().map_or_else(|| "None".to_string(), repr_str);
        let (email, homepage) = (text(&self.inner.email), text(&self.inner.homepage));
        format!("Person(name={}, email={email}, homepage={homepage})", repr_str(&self.inner.name))
    }
}

/// The links of a plugin
#[pyclass(name = "PluginLinks", module = "mcdreforged.plugin.meta.schema", frozen, eq)]
#[derive(Clone, PartialEq)]
pub struct PyPluginLinks {
    inner: PluginLinks,
}

#[pymethods]
impl PyPluginLinks {
    #[new]
    #[pyo3(signature = (homepage=None, source=None, documentation=None, issues=None))]
    fn py_new(homepage: Option<String>, source: Option<String>, documentation: Option<String>, issues: Option<String>) -> Self {
        Self { inner: PluginLinks { homepage, source, documentation, issues } }
    }

    #[getter]
    fn homepage(&self) -> Option<&str> {
        self.inner.homepage.as_deref()
    }

    #[getter]
    fn source(&self) -> Option<&str> {
        self.inner.source.as_deref()
    }

    #[getter]
    fn documentation(&self) -> Option<&str> {
        self.inner.documentation.as_deref()
    }

    #[getter]
    fn issues(&self) -> Option<&str> {
        self.inner.issues.as_deref()
    }

    /// The links as a dict
    #[pyo3(signature = (**_kwargs))]
    fn model_dump<'py>(&self, py: Python<'py>, _kwargs: Option<&Bound<'_, PyDict>>) -> PyResult<Bound<'py, PyAny>> {
        value_to_py(py, &serde_json::json!(self.inner))
    }

    fn __repr__(&self) -> String {
        let text = |value: &Option<String>| value.as_deref().map_or_else(|| "None".to_string(), repr_str);
        let links = &self.inner;
        format!(
            "PluginLinks(homepage={}, source={}, documentation={}, issues={})",
            text(&links.homepage),
            text(&links.source),
            text(&links.documentation),
            text(&links.issues)
        )
    }
}

/// The metadata of a MCDR plugin
#[pyclass(name = "Metadata", module = "mcdreforged.plugin.meta.metadata", frozen, dict)]
pub struct PyMetadata {
    pub inner: Metadata,
}

impl PyMetadata {
    fn create_from(data: &Bound<'_, PyAny>) -> PyResult<Self> {
        let Ok(data) = data.cast::<PyDict>() else {
            return Err(PyTypeError::new_err(format!("the metadata should be a dict, not {}", data.get_type())));
        };
        // the text components in it are the text that they show, like in upstream
        let plain = PyDict::new(data.py());
        for (key, value) in data.iter() {
            match value.hasattr("to_plain_text")? {
                true => plain.set_item(key, value.call_method0("to_plain_text")?)?,
                false => plain.set_item(key, value)?,
            }
        }
        let serde_json::Value::Object(map) = py_to_value(plain.as_any())? else { unreachable!("a dict is an object") };
        let error = |message: String| match message.contains("Invalid entry point") || message.contains("not found in metadata") {
            true => PyValueError::new_err(message),
            false => PyTypeError::new_err(message),
        };
        Ok(Self { inner: Metadata::create(&map, None).map_err(error)? })
    }
}

#[pymethods]
impl PyMetadata {
    #[classattr]
    const FALLBACK_VERSION: &'static str = metadata::FALLBACK_VERSION;

    #[classattr]
    #[pyo3(name = "PLUGIN_ID_REGEX")]
    fn plugin_id_regex(py: Python<'_>) -> PyResult<Py<PyAny>> {
        Ok(py.import("re")?.call_method1("compile", ("[a-z][a-z0-9_]{0,63}",))?.unbind())
    }

    #[classattr]
    #[pyo3(name = "PLUGIN_ID_REGEX_OLD")]
    fn plugin_id_regex_old(py: Python<'_>) -> PyResult<Py<PyAny>> {
        Ok(py.import("re")?.call_method1("compile", ("[a-z0-9_]{1,64}",))?.unbind())
    }

    /// Create the metadata from the dict of what a plugin declares, like its ``PLUGIN_METADATA``
    #[new]
    fn py_new(data: &Bound<'_, PyAny>) -> PyResult<Self> {
        Self::create_from(data)
    }

    #[classmethod]
    #[pyo3(signature = (data, *, plugin=None))]
    fn create(_cls: &Bound<'_, PyType>, data: &Bound<'_, PyAny>, plugin: Option<&Bound<'_, PyAny>>) -> PyResult<Self> {
        let _ = plugin;
        Self::create_from(data)
    }

    /// The id of the plugin. Should match regexp ``[a-z][a-z0-9_]{0,63}``
    #[getter]
    fn id(&self) -> &str {
        &self.inner.id
    }

    /// The version of the plugin, in a less restrictive semver format
    #[getter]
    fn version(&self) -> PyVersion {
        PyVersion { inner: self.inner.version.clone() }
    }

    /// The name of the plugin
    #[getter]
    fn name(&self) -> &str {
        &self.inner.name
    }

    /// The description of the plugin: a str, or a dict from the language to the description in it
    #[getter]
    fn description<'py>(&self, py: Python<'py>) -> PyResult<Bound<'py, PyAny>> {
        match &self.inner.description {
            None => Ok(py.None().into_bound(py)),
            Some(Description::Text(text)) => text.into_bound_py_any(py),
            Some(Description::Translations(translations)) => {
                let dict = PyDict::new(py);
                for (language, text) in translations {
                    dict.set_item(language, text)?;
                }
                Ok(dict.into_any())
            }
        }
    }

    /// The authors of the plugin
    #[getter]
    fn authors(&self) -> Option<Vec<PyPerson>> {
        self.inner.authors.as_ref().map(|persons| persons.iter().map(|person| PyPerson { inner: person.clone() }).collect())
    }

    /// The maintainers of the plugin
    #[getter]
    fn maintainers(&self) -> Option<Vec<PyPerson>> {
        self.inner.maintainers.as_ref().map(|persons| persons.iter().map(|person| PyPerson { inner: person.clone() }).collect())
    }

    /// The links related to the plugin
    #[getter]
    fn links(&self) -> Option<PyPluginLinks> {
        self.inner.links.clone().map(|inner| PyPluginLinks { inner })
    }

    /// The license of the plugin
    #[getter]
    fn license(&self) -> Option<&str> {
        self.inner.license.as_deref()
    }

    /// A dict of dependencies the plugin relies on: the id of the dependent plugin -> the version requirement
    #[getter]
    fn dependencies<'py>(&self, py: Python<'py>) -> PyResult<Bound<'py, PyDict>> {
        let dict = PyDict::new(py);
        for (plugin_id, requirement) in &self.inner.dependencies {
            dict.set_item(plugin_id, PyVersionRequirement { inner: requirement.clone() })?;
        }
        Ok(dict)
    }

    /// The entrypoint module of the plugin
    #[getter]
    fn entrypoint(&self) -> &str {
        &self.inner.entrypoint
    }

    #[getter]
    fn archive_name(&self) -> Option<&str> {
        self.inner.archive_name.as_deref()
    }

    #[getter]
    fn resources(&self) -> Option<Vec<String>> {
        self.inner.resources.clone()
    }

    /// The author names of the plugin. Deprecated: use :attr:`authors` instead
    #[getter]
    fn author(&self) -> Option<Vec<String>> {
        self.inner.authors.as_ref().map(|authors| authors.iter().map(|person| person.name.clone()).collect())
    }

    /// The homepage of the plugin. Deprecated: use :attr:`links` instead
    #[getter]
    fn link(&self) -> Option<&str> {
        self.inner.links.as_ref()?.homepage.as_deref()
    }

    /// Return a translated plugin description in str
    ///
    /// :param lang: Optional, the language to translate to. When not specified it will use the language of MCDR
    // it gets its name `get_description` when the class is put in its module: here the name is the one of the getter of `description`
    #[pyo3(name = "_get_description", signature = (lang=None))]
    fn get_description(&self, lang: Option<&str>) -> Option<String> {
        self.inner.get_description(lang)
    }

    /// Return a translated plugin description in :class:`RTextBase`
    ///
    /// :raise ValueError: if :attr:`description` is None
    fn get_description_rtext(&self, py: Python<'_>) -> PyResult<Py<PyAny>> {
        match self.inner.get_description_rtext() {
            Some(text) => rtext_to_py(py, text),
            None => Err(PyValueError::new_err("description is None")),
        }
    }

    /// Create a dict present of this metadata object
    fn to_dict<'py>(&self, py: Python<'py>) -> PyResult<Bound<'py, PyAny>> {
        value_to_py(py, &serde_json::Value::Object(self.inner.to_dict()))
    }

    fn __eq__(&self, other: &Bound<'_, PyAny>) -> bool {
        other.cast::<Self>().is_ok_and(|other| self.inner == other.get().inner)
    }

    fn __hash__(&self) -> u64 {
        let mut hasher = DefaultHasher::new();
        (&self.inner.id, self.inner.version.to_string()).hash(&mut hasher);
        hasher.finish()
    }

    fn __repr__(slf: &Bound<'_, Self>) -> PyResult<String> {
        let names = [
            "id",
            "version",
            "name",
            "description",
            "authors",
            "maintainers",
            "links",
            "license",
            "dependencies",
            "entrypoint",
            "archive_name",
            "resources",
        ];
        let fields = names.iter().map(|name| Ok((*name, slf.getattr(*name)?))).collect::<PyResult<Vec<_>>>()?;
        represent(slf.as_any(), &fields)
    }
}

pub fn metadata_to_py(py: Python<'_>, metadata: &Metadata) -> PyResult<Py<PyAny>> {
    Ok(Py::new(py, PyMetadata { inner: metadata.clone() })?.into_any())
}

// ------------------------------------------------
//                    Plugin type
// ------------------------------------------------

pub fn plugin_type_to_py(py: Python<'_>, plugin_type: PluginType) -> PyResult<Py<PyAny>> {
    Ok(py.import(PLUGIN_TYPE)?.getattr("PluginType")?.getattr(plugin_type.name())?.unbind())
}

/// A boolean of python, and nothing else: what `isinstance(value, bool)` tells
pub fn is_bool(value: &Bound<'_, PyAny>) -> bool {
    value.is_instance_of::<PyBool>()
}

pub fn register(modules: &Modules<'_>) -> PyResult<()> {
    modules.add_class::<PyPermissionLevelItem>(PERMISSION_LEVEL)?;
    modules.add_class::<PyPermissionLevel>(PERMISSION_LEVEL)?;
    modules.run(PREFERENCE_MANAGER, include_str!("prelude/preference_item.py"))?;
    modules.add_class::<PyPluginEvent>(PLUGIN_EVENT)?;
    modules.add_class::<PyLiteralEvent>(PLUGIN_EVENT)?;
    modules.add_class::<PyMCDREvent>(PLUGIN_EVENT)?;
    modules.add_class::<PyMCDRPluginEvents>(PLUGIN_EVENT)?;
    modules.add_class::<PyPerson>(SCHEMA)?;
    modules.add_class::<PyPluginLinks>(SCHEMA)?;
    modules.add_class::<PyMetadata>(METADATA)?;
    let metadata = modules.get(METADATA, "Metadata")?;
    metadata.setattr("get_description", metadata.getattr("_get_description")?)?;
    modules.run(PLUGIN_TYPE, include_str!("prelude/plugin_type.py"))?;

    modules.export(PERMISSION_LEVEL, "mcdreforged.api.types", &["PermissionLevel"], true)?;
    modules.export(PREFERENCE_MANAGER, "mcdreforged.api.types", &["PreferenceItem"], true)?;
    modules.export(METADATA, "mcdreforged.api.types", &["Metadata"], true)?;
    modules.export(PLUGIN_TYPE, "mcdreforged.api.types", &["PluginType"], true)?;
    modules.export(PLUGIN_EVENT, "mcdreforged.api.event", &["PluginEvent", "LiteralEvent", "MCDRPluginEvents"], true)?;
    Ok(())
}
