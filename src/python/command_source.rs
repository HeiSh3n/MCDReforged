//! The command sources for python. Port of the python side of `mcdreforged/command/command_source.py`.
//!
//! A command source of rust is given to python as an object of the class of its kind,
//! and an object of a class that a plugin made is a command source for rust with [`PyObjectSource`]

use std::any::Any;
use std::fmt;
use std::sync::Arc;

use pyo3::exceptions::PyNotImplementedError;
use pyo3::prelude::*;
use pyo3::types::{PyDict, PyTuple};

use super::exception::IllegalCallError;
use super::info::shared_info_to_py;
use super::rtext::{message_from_py, message_to_py, PyLanguageContext};
use super::server_interface::{server_interface_to_py, PyServerInterface};
use super::types::{preference_from_py, preference_to_py};
use super::Modules;
use crate::command::command_source::{CommandSource, PluginCommandSource, ReplyOptions};
use crate::logging::MCDReforgedLogger;
use crate::minecraft::rtext::MessageText;
use crate::plugin::si::server_interface::ServerInterface;
use crate::preference::PreferenceItem;

const COMMAND_SOURCE: &str = "mcdreforged.command.command_source";

/// CommandSource is an abstracted command executor model. It provides several methods for command execution
#[pyclass(name = "CommandSource", module = "mcdreforged.command.command_source", subclass, dict)]
pub struct PyCommandSource {
    /// The command source of rust that it is. An object of a class of a plugin has none
    pub inner: Option<Arc<dyn CommandSource>>,
}

fn not_implemented<T>() -> PyResult<T> {
    Err(PyNotImplementedError::new_err(""))
}

#[pymethods]
impl PyCommandSource {
    #[new]
    #[pyo3(signature = (*_args, **_kwargs))]
    fn py_new(_args: &Bound<'_, PyTuple>, _kwargs: Option<&Bound<'_, PyDict>>) -> Self {
        Self { inner: None }
    }

    /// If the command source is a player command source
    #[getter]
    fn is_player(slf: &Bound<'_, Self>) -> bool {
        slf.is_instance_of::<PyPlayerCommandSource>() || slf.borrow().inner.as_ref().is_some_and(|inner| inner.is_player())
    }

    /// If the command source is a console command source
    #[getter]
    fn is_console(slf: &Bound<'_, Self>) -> bool {
        slf.is_instance_of::<PyConsoleCommandSource>() || slf.borrow().inner.as_ref().is_some_and(|inner| inner.is_console())
    }

    /// Return the server interface instance
    fn get_server(&self, py: Python<'_>) -> PyResult<Py<PyAny>> {
        match self.inner.as_ref().and_then(|inner| inner.get_server()) {
            Some(server_interface) => server_interface_to_py(py, &server_interface),
            None => not_implemented(),
        }
    }

    /// Return the preference of the command source. By default, the default preference of MCDR is returned
    fn get_preference(&self, py: Python<'_>) -> PyResult<Py<PyAny>> {
        match &self.inner {
            Some(inner) => preference_to_py(py, &inner.get_preference()),
            None if ServerInterface::get_instance().is_some() => preference_to_py(py, &PreferenceItem::default_preference()),
            None => Err(IllegalCallError::new_err("Cannot get default preference when MCDR is not running")),
        }
    }

    /// A quick helper method to use the language value in preference to create a context
    /// with :meth:`RTextMCDRTranslation.language_context`
    fn preferred_language_context(slf: &Bound<'_, Self>) -> PyResult<PyLanguageContext> {
        let language = slf.call_method0("get_preference")?.getattr("language")?.extract()?;
        Ok(PyLanguageContext::new(language))
    }

    /// Return the permission level that the command source has
    fn get_permission_level(&self) -> PyResult<i32> {
        match &self.inner {
            Some(inner) => Ok(inner.get_permission_level()),
            None => not_implemented(),
        }
    }

    /// A helper method for testing permission requirement
    fn has_permission(slf: &Bound<'_, Self>, level: i64) -> PyResult<bool> {
        Ok(slf.call_method0("get_permission_level")?.extract::<i64>()? >= level)
    }

    /// Just like the `has_permission`, but this time it is a greater than judgment
    fn has_permission_higher_than(slf: &Bound<'_, Self>, level: i64) -> PyResult<bool> {
        Ok(slf.call_method0("get_permission_level")?.extract::<i64>()? > level)
    }

    /// Send a message to the command source
    #[pyo3(signature = (message, **kwargs))]
    fn reply(slf: &Bound<'_, Self>, message: &Bound<'_, PyAny>, kwargs: Option<&Bound<'_, PyDict>>) -> PyResult<()> {
        let Some(inner) = slf.borrow().inner.clone() else {
            return not_implemented();
        };
        let message = message_from_py(message)?;
        let mut options = ReplyOptions::default();
        if let Some(kwargs) = kwargs {
            if let Some(encoding) = kwargs.get_item("encoding")? {
                options.encoding = encoding.extract()?;
            }
            if let Some(console_text) = kwargs.get_item("console_text")?.filter(|console_text| !console_text.is_none()) {
                options.console_text = Some(message_from_py(&console_text)?);
            }
        }
        slf.py().detach(move || inner.reply_with(message, options));
        Ok(())
    }

    fn __eq__(slf: &Bound<'_, Self>, other: &Bound<'_, PyAny>) -> bool {
        if slf.as_any().is(other) {
            return true;
        }
        let Ok(other) = other.cast::<PyCommandSource>() else {
            return false;
        };
        match (&slf.borrow().inner, &other.borrow().inner) {
            (Some(a), Some(b)) => a.source_eq(b.as_ref()),
            _ => false,
        }
    }

    fn __str__(slf: &Bound<'_, Self>) -> PyResult<String> {
        match &slf.borrow().inner {
            Some(inner) => Ok(inner.to_string()),
            None => Ok(slf.repr()?.to_string()),
        }
    }

    fn __repr__(slf: &Bound<'_, Self>) -> String {
        match &slf.borrow().inner {
            Some(inner) => inner.repr(),
            None => format!("<{} object at {:p}>", super::convert::type_name(slf.as_any()), slf.as_ptr()),
        }
    }
}

/// A command source that is from an info: what a player said, or what is input in the console
#[pyclass(name = "InfoCommandSource", module = "mcdreforged.command.command_source", extends = PyCommandSource, subclass)]
pub struct PyInfoCommandSource;

#[pymethods]
impl PyInfoCommandSource {
    #[new]
    #[pyo3(signature = (*_args, **_kwargs))]
    fn py_new(_args: &Bound<'_, PyTuple>, _kwargs: Option<&Bound<'_, PyDict>>) -> PyClassInitializer<Self> {
        PyClassInitializer::from(PyCommandSource { inner: None }).add_subclass(Self)
    }

    /// Return the Info instance that this command source is created from
    fn get_info(slf: &Bound<'_, Self>) -> PyResult<Py<PyAny>> {
        match slf.as_super().borrow().inner.as_ref().and_then(|inner| inner.get_info()) {
            Some(info) => shared_info_to_py(slf.py(), &info),
            None => not_implemented(),
        }
    }
}

/// Player command source: the command source that represents a player
#[pyclass(name = "PlayerCommandSource", module = "mcdreforged.command.command_source", extends = PyInfoCommandSource, subclass)]
pub struct PyPlayerCommandSource;

#[pymethods]
impl PyPlayerCommandSource {
    #[new]
    #[pyo3(signature = (*_args, **_kwargs))]
    fn py_new(_args: &Bound<'_, PyTuple>, _kwargs: Option<&Bound<'_, PyDict>>) -> PyClassInitializer<Self> {
        PyInfoCommandSource::py_new(_args, _kwargs).add_subclass(Self)
    }

    /// The name of the player
    #[getter]
    fn player(slf: &Bound<'_, Self>) -> PyResult<String> {
        match slf.as_super().as_super().borrow().inner.as_ref().and_then(|inner| inner.player()) {
            Some(player) => Ok(player.to_string()),
            None => not_implemented(),
        }
    }
}

/// Console command source: the command source that represents the console
#[pyclass(name = "ConsoleCommandSource", module = "mcdreforged.command.command_source", extends = PyInfoCommandSource, subclass)]
pub struct PyConsoleCommandSource;

#[pymethods]
impl PyConsoleCommandSource {
    #[new]
    #[pyo3(signature = (*_args, **_kwargs))]
    fn py_new(_args: &Bound<'_, PyTuple>, _kwargs: Option<&Bound<'_, PyDict>>) -> PyClassInitializer<Self> {
        PyInfoCommandSource::py_new(_args, _kwargs).add_subclass(Self)
    }
}

/// Plugin command source: the command source that represents a MCDR plugin
#[pyclass(name = "PluginCommandSource", module = "mcdreforged.command.command_source", extends = PyCommandSource, subclass)]
pub struct PyPluginCommandSource;

#[pymethods]
impl PyPluginCommandSource {
    /// :param server: The server interface of MCDR. With it, the object is the plugin command source of MCDR
    /// :param plugin: Not used: plugin objects are internals of MCDR that python does not get
    #[new]
    #[pyo3(signature = (*args, **kwargs))]
    fn py_new(args: &Bound<'_, PyTuple>, kwargs: Option<&Bound<'_, PyDict>>) -> PyResult<PyClassInitializer<Self>> {
        let server = match args.get_item(0) {
            Ok(server) => Some(server),
            Err(_) => kwargs.map(|kwargs| kwargs.get_item("server")).transpose()?.flatten(),
        };
        let mcdr_server = server.and_then(|server| server.cast_into::<PyServerInterface>().ok()?.get().mcdr_server());
        let inner = mcdr_server.map(|server| Arc::new(PluginCommandSource::new(&server, None)) as Arc<dyn CommandSource>);
        Ok(PyClassInitializer::from(PyCommandSource { inner }).add_subclass(Self))
    }
}

/// A python object as a command source: an object of a class of a plugin, or whatever is given as the command source
pub struct PyObjectSource {
    object: Py<PyAny>,
    player: Option<String>,
}

impl PyObjectSource {
    fn new(object: &Bound<'_, PyAny>) -> Self {
        let is_player = object.getattr("is_player").and_then(|value| value.is_truthy()).unwrap_or(false);
        let player = is_player.then(|| object.getattr("player").and_then(|player| player.extract::<String>()).ok()).flatten();
        Self { object: object.clone().unbind(), player }
    }

    fn flag(&self, name: &str) -> bool {
        Python::attach(|py| self.object.bind(py).getattr(name).and_then(|value| value.is_truthy()).unwrap_or(false))
    }
}

impl fmt::Display for PyObjectSource {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        let text = Python::attach(|py| self.object.bind(py).str().map(|text| text.to_string()));
        f.write_str(&text.unwrap_or_else(|_| "?".to_string()))
    }
}

impl CommandSource for PyObjectSource {
    fn is_player(&self) -> bool {
        self.flag("is_player")
    }

    fn is_console(&self) -> bool {
        self.flag("is_console")
    }

    fn get_server(&self) -> Option<Arc<ServerInterface>> {
        Python::attach(|py| {
            let server = self.object.bind(py).call_method0("get_server").ok()?;
            Some(server.cast::<PyServerInterface>().ok()?.get().mcdr_server()?.basic_server_interface.clone())
        })
    }

    fn get_permission_level(&self) -> i32 {
        Python::attach(|py| {
            let level = self.object.bind(py).call_method0("get_permission_level").and_then(|level| level.extract::<i32>());
            level.unwrap_or_else(|error| {
                MCDReforgedLogger::get()
                    .exception("Failed to get the permission level of a command source", super::PythonError(error));
                0
            })
        })
    }

    fn reply_with(&self, message: MessageText, options: ReplyOptions) {
        Python::attach(|py| {
            let reply = || -> PyResult<()> {
                let kwargs = PyDict::new(py);
                if let Some(encoding) = options.encoding {
                    kwargs.set_item("encoding", encoding)?;
                }
                if let Some(console_text) = options.console_text {
                    kwargs.set_item("console_text", message_to_py(py, console_text)?)?;
                }
                self.object.bind(py).call_method("reply", (message_to_py(py, message)?,), Some(&kwargs))?;
                Ok(())
            };
            if let Err(error) = reply() {
                MCDReforgedLogger::get().exception("Failed to reply to a command source", super::PythonError(error));
            }
        });
    }

    fn as_any(&self) -> &dyn Any {
        self
    }

    fn repr(&self) -> String {
        Python::attach(|py| self.object.bind(py).repr().map(|text| text.to_string())).unwrap_or_else(|_| "?".to_string())
    }

    fn player(&self) -> Option<&str> {
        self.player.as_deref()
    }

    fn get_preference(&self) -> PreferenceItem {
        Python::attach(|py| {
            let preference =
                self.object.bind(py).call_method0("get_preference").and_then(|preference| preference_from_py(&preference));
            preference.unwrap_or_else(|_| PreferenceItem::default_preference())
        })
    }

    fn source_eq(&self, other: &dyn CommandSource) -> bool {
        let Some(other) = other.as_any().downcast_ref::<PyObjectSource>() else {
            return false;
        };
        Python::attach(|py| self.object.bind(py).eq(other.object.bind(py)).unwrap_or(false))
    }
}

/// The python object of the command source
pub fn source_to_py(py: Python<'_>, source: Arc<dyn CommandSource>) -> PyResult<Py<PyAny>> {
    if let Some(object) = source.as_any().downcast_ref::<PyObjectSource>() {
        return Ok(object.object.clone_ref(py));
    }
    let (is_player, is_console) = (source.is_player() && source.player().is_some(), source.is_console());
    let is_plugin = source.as_any().is::<PluginCommandSource>();
    let base = PyClassInitializer::from(PyCommandSource { inner: Some(source) });
    Ok(if is_player {
        Py::new(py, base.add_subclass(PyInfoCommandSource).add_subclass(PyPlayerCommandSource))?.into_any()
    } else if is_console {
        Py::new(py, base.add_subclass(PyInfoCommandSource).add_subclass(PyConsoleCommandSource))?.into_any()
    } else if is_plugin {
        Py::new(py, base.add_subclass(PyPluginCommandSource))?.into_any()
    } else {
        Py::new(py, base)?.into_any()
    })
}

/// The command source of the python object
pub fn source_from_py(object: &Bound<'_, PyAny>) -> Arc<dyn CommandSource> {
    if let Ok(source) = object.cast::<PyCommandSource>() {
        // an object of a class of a plugin answers by itself, even if it has a command source of rust inside
        let (py, class) = (object.py(), object.get_type());
        let classes = [
            py.get_type::<PyCommandSource>(),
            py.get_type::<PyInfoCommandSource>(),
            py.get_type::<PyPlayerCommandSource>(),
            py.get_type::<PyConsoleCommandSource>(),
            py.get_type::<PyPluginCommandSource>(),
        ];
        if classes.iter().any(|mcdr_class| class.is(mcdr_class)) {
            if let Some(inner) = &source.borrow().inner {
                return inner.clone();
            }
        }
    }
    Arc::new(PyObjectSource::new(object))
}

pub fn register(modules: &Modules<'_>) -> PyResult<()> {
    modules.add_class::<PyCommandSource>(COMMAND_SOURCE)?;
    modules.add_class::<PyInfoCommandSource>(COMMAND_SOURCE)?;
    modules.add_class::<PyPlayerCommandSource>(COMMAND_SOURCE)?;
    modules.add_class::<PyConsoleCommandSource>(COMMAND_SOURCE)?;
    modules.add_class::<PyPluginCommandSource>(COMMAND_SOURCE)?;
    let names = ["CommandSource", "InfoCommandSource", "PlayerCommandSource", "ConsoleCommandSource", "PluginCommandSource"];
    modules.export(COMMAND_SOURCE, "mcdreforged.api.types", &names, true)?;
    Ok(())
}
