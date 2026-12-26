//! The server interfaces for python. Port of the python side of `mcdreforged/plugin/si/server_interface.py`
//! and `mcdreforged/plugin/si/plugin_server_interface.py`.
//!
//! What the server interfaces of rust do may wait for other threads, which may wait for python:
//! python is let go of while they work

use std::collections::HashMap;
use std::io::Read;
use std::ops::Deref;
use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};

use pyo3::exceptions::{PyAssertionError, PyRuntimeError, PyTypeError, PyValueError};
use pyo3::prelude::*;
use pyo3::types::{PyBytes, PyCFunction, PyDict, PyString, PyTuple, PyType};
use pyo3::IntoPyObjectExt;

use super::command::{node_of, PyLiteral};
use super::command_source::{source_from_py, source_to_py, PyCommandSource};
use super::convert::{py_to_value, value_to_py};
use super::event_loop;
use super::exception::{IllegalCallError, IllegalStateError, MetadataNotSet};
use super::handler::{PyServerHandler, PythonServerHandler};
use super::info::{server_information_to_py, shared_info_to_py, PyInfo, PyInfoFilter, PythonInfoFilter};
use super::logger::logger_to_py;
use super::rtext::{message_from_py, message_to_py, rtext_from_py, translate, PyRTextMCDRTranslation};
use super::runtime::{current_plugin, ContextGuard};
use super::types::{
    event_id_from_py, metadata_to_py, permission_param_from_py, plugin_type_to_py, preference_from_py, preference_to_py,
    PyPluginEvent,
};
use super::{Modules, PythonError};
use crate::command::builder::nodes::Literal;
use crate::fmt_args;
use crate::logging::MCDReforgedLogger;
use crate::mcdr_server::TranslateArgs;
use crate::minecraft::rtext::MessageText;
use crate::plugin::plugin_event::{EventArg, EventCallback, EventListener, FutureEventCallback, PluginEvent};
use crate::plugin::plugin_registry::DEFAULT_LISTENER_PRIORITY;
use crate::plugin::si::plugin_server_interface::PluginServerInterface;
use crate::plugin::si::server_interface::{PluginManipulation, ServerInterface};
use crate::plugin::si::simple_config_handler::{ConfigError, FileFormat, SimpleConfigHandler};
use crate::plugin::types::plugin::PluginRef;
use crate::preference::PreferenceSource;
use crate::utils::future::{Future, TaskError};

const SERVER_INTERFACE: &str = "mcdreforged.plugin.si.server_interface";
const PLUGIN_SERVER_INTERFACE: &str = "mcdreforged.plugin.si.plugin_server_interface";

/// The server interface of rust that a server interface of python is
#[derive(Clone)]
enum Handle {
    Basic(Arc<ServerInterface>),
    Plugin(Arc<PluginServerInterface>),
}

impl Deref for Handle {
    type Target = ServerInterface;

    fn deref(&self) -> &ServerInterface {
        match self {
            Self::Basic(server_interface) => server_interface,
            Self::Plugin(server_interface) => server_interface,
        }
    }
}

fn runtime_error(message: String) -> PyErr {
    PyRuntimeError::new_err(message)
}

/// The plugin operations block the thread that asks for them, which the event loop cannot afford
fn plugin_operation_thread_check(py: Python<'_>) -> PyResult<()> {
    match event_loop::is_on_thread(py) {
        true => Err(runtime_error("You can not perform plugin operations directly on the AsyncTaskExecutor thread".to_string())),
        false => Ok(()),
    }
}

/// An argument of an event, for the listeners of python
pub fn event_arg_to_py(py: Python<'_>, arg: &EventArg) -> PyResult<Py<PyAny>> {
    match arg {
        EventArg::None => Ok(py.None()),
        EventArg::Bool(value) => value.into_py_any(py),
        EventArg::Int(value) => value.into_py_any(py),
        EventArg::Float(value) => value.into_py_any(py),
        EventArg::Str(value) => value.into_py_any(py),
        EventArg::Info(info) => shared_info_to_py(py, info),
        EventArg::Object(object) => match object.downcast_ref::<Py<PyAny>>() {
            Some(object) => Ok(object.clone_ref(py)),
            None => Ok(py.None()),
        },
    }
}

fn event_args_to_py<'py>(
    py: Python<'py>,
    server_interface: &Arc<PluginServerInterface>,
    args: &[EventArg],
) -> PyResult<Bound<'py, PyTuple>> {
    let mut call_args = vec![plugin_server_interface_to_py(py, server_interface)?];
    for arg in args {
        call_args.push(event_arg_to_py(py, arg)?);
    }
    PyTuple::new(py, call_args)
}

/// The event listener that a function of python is: it gets the server interface of the plugin, and the arguments of the event.
/// A coroutine function runs in the event loop, and the listener is done when the coroutine is done
pub fn event_listener(plugin: PluginRef, callback: &Bound<'_, PyAny>, priority: i32) -> PyResult<EventListener> {
    let py = callback.py();
    let is_coroutine = py.import("inspect")?.call_method1("iscoroutinefunction", (callback,))?.is_truthy()?;
    let callback = callback.clone().unbind();
    if !is_coroutine {
        let callback: EventCallback = Arc::new(move |server_interface, args| {
            Python::attach(|py| {
                let call = || -> PyResult<()> {
                    let _context = ContextGuard::enter(py)?;
                    callback.bind(py).call1(event_args_to_py(py, server_interface, args)?)?;
                    Ok(())
                };
                call().map_err(|error| Arc::new(PythonError(error)) as TaskError)
            })
        });
        return Ok(EventListener::new(plugin, callback, priority));
    }

    let callback: FutureEventCallback = Arc::new(move |server_interface, args| {
        let future = Future::new();
        Python::attach(|py| {
            let what = || format!("Error invoking async listener of {}", server_interface.plugin().get_name());
            let submit = || -> PyResult<()> {
                // the coroutine works for the plugin as well: it takes the context of who gives it to the event loop
                let _context = ContextGuard::enter(py)?;
                let coroutine = callback.bind(py).call1(event_args_to_py(py, server_interface, args)?)?;
                let done = future.clone();
                event_loop::on_done(&event_loop::submit(py, &coroutine)?, what(), move || {
                    done.set_result(());
                })
            };
            if let Err(error) = submit() {
                MCDReforgedLogger::get().exception(what(), PythonError(error));
                future.set_result(());
            }
        });
        future
    });
    Ok(EventListener::new_future(plugin, callback, priority))
}

// ------------------------------------------------
//                  ServerInterface
// ------------------------------------------------

/// ServerInterface is the interface with lots of API for plugins to interact with the server.
/// Its subclass :class:`PluginServerInterface` contains extra APIs for plugins to control the plugin itself
#[pyclass(name = "ServerInterface", module = "mcdreforged.plugin.si.server_interface", frozen, subclass, dict)]
pub struct PyServerInterface {
    handle: Handle,
}

impl PyServerInterface {
    /// Do something with the server interface of rust, with python let go of:
    /// what it does may wait for another thread, which may wait for python
    fn with<T: Send>(&self, py: Python<'_>, func: impl FnOnce(&ServerInterface) -> T + Send) -> T {
        let handle = self.handle.clone();
        py.detach(move || func(&handle))
    }

    /// The MCDR server that the server interface belongs to, if it is still there
    pub fn mcdr_server(&self) -> Option<Arc<crate::mcdr_server::MCDReforgedServer>> {
        self.handle.mcdr_server.upgrade()
    }
}

pub fn server_interface_to_py(py: Python<'_>, server_interface: &Arc<ServerInterface>) -> PyResult<Py<PyAny>> {
    Ok(Py::new(py, PyServerInterface { handle: Handle::Basic(server_interface.clone()) })?.into_any())
}

pub fn plugin_server_interface_to_py(py: Python<'_>, server_interface: &Arc<PluginServerInterface>) -> PyResult<Py<PyAny>> {
    let base = PyServerInterface { handle: Handle::Plugin(server_interface.clone()) };
    let subclass = PyPluginServerInterface { psi: server_interface.clone() };
    Ok(Py::new(py, PyClassInitializer::from(base).add_subclass(subclass))?.into_any())
}

fn si(py: Python<'_>) -> PyResult<Py<PyAny>> {
    match ServerInterface::get_instance() {
        Some(server_interface) => server_interface_to_py(py, &server_interface),
        None => Err(runtime_error("get ServerInterface failed, MCDR is not running".to_string())),
    }
}

fn optional_text(value: Option<&Bound<'_, PyAny>>) -> PyResult<Option<String>> {
    value.filter(|value| !value.is_none()).map(|value| value.extract()).transpose()
}

#[pymethods]
impl PyServerInterface {
    /// An identifier field for you to check if the object you are accessing is the real ServerInterface or another ServerInterface
    #[classattr]
    const MCDR: bool = true;

    /// A nice logger for you to log message to the console
    #[getter]
    fn logger<'py>(&self, py: Python<'py>) -> PyResult<Bound<'py, PyAny>> {
        let plugin = match &self.handle {
            Handle::Plugin(server_interface) => Some(server_interface.plugin()),
            Handle::Basic(_) => current_plugin(py),
        };
        logger_to_py(py, plugin.and_then(|plugin| plugin.try_get_id()).as_deref())
    }

    // ------------------------
    //    Instance Getters
    // ------------------------

    /// A class method, for plugins to get a ServerInterface instance anywhere as long as MCDR is running
    #[staticmethod]
    fn get_instance(py: Python<'_>) -> PyResult<Option<Py<PyAny>>> {
        ServerInterface::get_instance().map(|server_interface| server_interface_to_py(py, &server_interface)).transpose()
    }

    /// Return the ServerInterface instance
    fn as_basic_server_interface(&self, py: Python<'_>) -> PyResult<Py<PyAny>> {
        si(py)
    }

    /// Return the PluginServerInterface instance for the plugin in the current context, or None if there is not one
    fn as_plugin_server_interface(slf: &Bound<'_, Self>) -> PyResult<Option<Py<PyAny>>> {
        if slf.is_instance_of::<PyPluginServerInterface>() {
            return Ok(Some(slf.clone().into_any().unbind()));
        }
        let plugin = current_plugin(slf.py());
        plugin.map(|plugin| plugin_server_interface_to_py(slf.py(), &plugin.base().server_interface)).transpose()
    }

    /// Get the ServerInterface instance
    ///
    /// :raise RuntimeError: if MCDR is not running
    #[staticmethod]
    #[pyo3(name = "si")]
    fn py_si(py: Python<'_>) -> PyResult<Py<PyAny>> {
        si(py)
    }

    /// Get the ServerInterface instance, or None if MCDR is not running
    #[staticmethod]
    fn si_opt(py: Python<'_>) -> PyResult<Option<Py<PyAny>>> {
        Self::get_instance(py)
    }

    /// Get the PluginServerInterface instance of the plugin in the current context
    ///
    /// :raise RuntimeError: if MCDR is not running, or there is no plugin in the current context
    #[staticmethod]
    fn psi(py: Python<'_>) -> PyResult<Py<PyAny>> {
        si(py)?;
        match Self::psi_opt(py)? {
            Some(server_interface) => Ok(server_interface),
            None => {
                let thread = py.import("threading")?.call_method0("current_thread")?;
                let message = "get PluginServerInterface failed, current thread {} does not contain enough plugin context";
                Err(runtime_error(message.replace("{}", &thread.str()?.to_string())))
            }
        }
    }

    /// Get the PluginServerInterface instance of the plugin in the current context, or None if there is not one
    #[staticmethod]
    fn psi_opt(py: Python<'_>) -> PyResult<Option<Py<PyAny>>> {
        if ServerInterface::get_instance().is_none() {
            return Ok(None);
        }
        current_plugin(py).map(|plugin| plugin_server_interface_to_py(py, &plugin.base().server_interface)).transpose()
    }

    // ------------------------
    //          Utils
    // ------------------------

    /// Return a translated text corresponded to the translation key and format the text with given args and kwargs
    ///
    /// If the translation key is not recognized, the return value will be the translation key itself
    ///
    /// :param translation_key: The key of the translation
    /// :param args: The args to be formatted
    /// :keyword _mcdr_tr_language: Specific language to be used in this translation,
    ///     or the language that MCDR is using will be used
    /// :param kwargs: The kwargs to be formatted
    #[pyo3(signature = (translation_key, *args, **kwargs))]
    fn tr<'py>(
        &self,
        py: Python<'py>,
        translation_key: &str,
        args: &Bound<'py, PyTuple>,
        kwargs: Option<&Bound<'py, PyDict>>,
    ) -> PyResult<Bound<'py, PyAny>> {
        let kwargs = match kwargs {
            Some(kwargs) => kwargs.copy()?,
            None => PyDict::new(py),
        };
        let pop = |name: &str| -> PyResult<Option<Bound<'py, PyAny>>> {
            let value = kwargs.get_item(name)?;
            if value.is_some() {
                kwargs.del_item(name)?;
            }
            Ok(value)
        };
        let language = optional_text(pop("_mcdr_tr_language")?.as_ref())?;
        let fallback_language = pop("_mcdr_tr_fallback_language")?.map(|value| optional_text(Some(&value))).transpose()?;
        let allow_failure = pop("_mcdr_tr_allow_failure")?.map(|value| value.is_truthy()).transpose()?;
        let options = TranslateArgs {
            language: language.as_deref(),
            fallback_language: fallback_language.as_ref().map(|language| language.as_deref()),
            allow_failure: allow_failure.unwrap_or(true),
        };
        translate(py, translation_key, args, Some(&kwargs), options)
    }

    /// Return a :class:`RTextMCDRTranslation` component, that only translates itself right before displaying or serializing
    ///
    /// Using this method instead of :meth:`tr` allows you to display your texts in the language of whom reads them
    #[pyo3(signature = (translation_key, *args, **kwargs))]
    fn rtr<'py>(
        &self,
        py: Python<'py>,
        translation_key: &Bound<'py, PyAny>,
        args: &Bound<'py, PyTuple>,
        kwargs: Option<&Bound<'py, PyDict>>,
    ) -> PyResult<Bound<'py, PyAny>> {
        let mut call_args = vec![translation_key.clone()];
        call_args.extend(args.iter());
        py.get_type::<PyRTextMCDRTranslation>().call(PyTuple::new(py, call_args)?, kwargs)
    }

    /// Check if the given translation exists
    ///
    /// :param translation_key: The key of the translation
    /// :keyword language: Optional, the language to check. The language of MCDR if it is not given
    /// :keyword no_auto_fallback: When set to True, MCDR will not fall back to other languages
    #[pyo3(signature = (translation_key, *, language=None, no_auto_fallback=false))]
    fn has_translation(&self, py: Python<'_>, translation_key: &str, language: Option<&str>, no_auto_fallback: bool) -> bool {
        self.with(py, |si| si.has_translation(translation_key, language, no_auto_fallback))
    }

    // ------------------------
    //      Server Control
    // ------------------------

    /// Start the server. Return if the action succeed: False if the server is running or being started by other plugin
    fn start(&self, py: Python<'_>) -> bool {
        let handle = self.handle.clone();
        py.detach(move || handle.start())
    }

    /// Soft shutting down the server by sending the correct stop command to the server
    ///
    /// This option will not stop MCDR. MCDR will keep running unless :meth:`exit` is invoked
    fn stop(&self, py: Python<'_>) -> bool {
        let handle = self.handle.clone();
        py.detach(move || handle.stop())
    }

    /// Kill the entire server process group. A hard shutting down
    fn kill(&self, py: Python<'_>) -> bool {
        let handle = self.handle.clone();
        py.detach(move || handle.kill())
    }

    /// Wait until the server is stopped
    fn wait_until_stop(&self, py: Python<'_>) {
        let handle = self.handle.clone();
        py.detach(move || handle.wait_until_stop());
    }

    /// Wait until the server is able to start. In other words, wait until the server is stopped
    fn wait_for_start(&self, py: Python<'_>) {
        let handle = self.handle.clone();
        py.detach(move || handle.wait_for_start());
    }

    /// Restart the server: :meth:`stop`, :meth:`wait_for_start` and then :meth:`start`
    fn restart(&self, py: Python<'_>) -> bool {
        let handle = self.handle.clone();
        py.detach(move || handle.restart())
    }

    /// Soft stop the server and exit MCDR
    fn stop_exit(&self, py: Python<'_>) -> bool {
        let handle = self.handle.clone();
        py.detach(move || handle.stop_exit())
    }

    /// Exit MCDR when the server is stopped. Return False if the server is running
    fn exit(&self, py: Python<'_>) -> bool {
        let handle = self.handle.clone();
        py.detach(move || handle.exit())
    }

    /// Set the flag that indicates if MCDR should exit when the server has stopped
    fn set_exit_after_stop_flag(&self, py: Python<'_>, flag_value: bool) {
        self.with(py, |si| si.set_exit_after_stop_flag(flag_value));
    }

    /// Return if the server is running
    fn is_server_running(&self, py: Python<'_>) -> bool {
        self.with(py, |si| si.is_server_running())
    }

    /// Return if the server has started up
    fn is_server_startup(&self, py: Python<'_>) -> bool {
        self.with(py, |si| si.is_server_startup())
    }

    /// Return if MCDR's rcon is running
    fn is_rcon_running(&self, py: Python<'_>) -> bool {
        self.with(py, |si| si.is_rcon_running())
    }

    /// Return the pid of the server process, or None if the server is stopped
    fn get_server_pid(&self, py: Python<'_>) -> Option<u32> {
        self.with(py, |si| si.get_server_pid())
    }

    /// Return a list of pid of all processes in the server's process group
    fn get_server_pid_all(&self, py: Python<'_>) -> Vec<u32> {
        let handle = self.handle.clone();
        py.detach(move || handle.get_server_pid_all())
    }

    /// Return a :class:`ServerInformation` object indicating the information of the current server
    fn get_server_information(&self, py: Python<'_>) -> PyResult<Py<PyAny>> {
        server_information_to_py(py, &self.with(py, |si| si.get_server_information()))
    }

    // ------------------------
    //     Text Interaction
    // ------------------------

    /// Execute a server command by sending the command content to server's standard input stream
    ///
    /// :param text: The content of the command you want to send
    /// :keyword encoding: The encoding method for the text. Leave it empty to use the encoding method of MCDR's configuration
    #[pyo3(signature = (text, *, encoding=None))]
    fn execute(&self, py: Python<'_>, text: String, encoding: Option<String>) {
        let handle = self.handle.clone();
        py.detach(move || handle.execute_with(&text, encoding.as_deref()));
    }

    /// Use command like ``/tellraw`` to send the message to the specific player
    #[pyo3(signature = (player, text, *, encoding=None))]
    fn tell(&self, py: Python<'_>, player: String, text: &Bound<'_, PyAny>, encoding: Option<String>) -> PyResult<()> {
        let (handle, text) = (self.handle.clone(), message_from_py(text)?);
        py.detach(move || handle.tell(&player, text, encoding.as_deref()));
        Ok(())
    }

    /// Use command like ``/tellraw @a`` to send the message to broadcast the message in game
    #[pyo3(signature = (text, *, encoding=None))]
    fn say(&self, py: Python<'_>, text: &Bound<'_, PyAny>, encoding: Option<String>) -> PyResult<()> {
        let (handle, text) = (self.handle.clone(), message_from_py(text)?);
        py.detach(move || handle.say(text, encoding.as_deref()));
        Ok(())
    }

    /// Broadcast the message in game and to the console
    #[pyo3(signature = (text, *, encoding=None))]
    fn broadcast(&self, py: Python<'_>, text: &Bound<'_, PyAny>, encoding: Option<String>) -> PyResult<()> {
        let (handle, text) = (self.handle.clone(), message_from_py(text)?);
        py.detach(move || handle.broadcast(text, encoding.as_deref()));
        Ok(())
    }

    /// Reply to the source of the Info
    ///
    /// If the Info is from a player, then use tell to reply the player;
    /// if the Info is from the console, then use the logger of MCDR to output to the console
    ///
    /// :raise IllegalCallError: If the Info is not from a user
    #[pyo3(signature = (info, text, *, encoding=None, console_text=None))]
    fn reply(
        &self,
        py: Python<'_>,
        info: &Bound<'_, PyAny>,
        text: &Bound<'_, PyAny>,
        encoding: Option<&Bound<'_, PyAny>>,
        console_text: Option<&Bound<'_, PyAny>>,
    ) -> PyResult<()> {
        let source = info.call_method0("get_command_source")?;
        if source.is_none() {
            return Err(IllegalCallError::new_err("Cannot reply to the given info instance"));
        }
        let kwargs = PyDict::new(py);
        kwargs.set_item("encoding", encoding)?;
        kwargs.set_item("console_text", console_text)?;
        source.call_method("reply", (text,), Some(&kwargs))?;
        Ok(())
    }

    // ------------------------
    //      Plugin Queries
    // ------------------------

    /// Return the metadata of the specified plugin, or None if the plugin doesn't exist
    fn get_plugin_metadata(&self, py: Python<'_>, plugin_id: &str) -> PyResult<Option<Py<PyAny>>> {
        self.with(py, |si| si.get_plugin_metadata(plugin_id)).map(|metadata| metadata_to_py(py, &metadata)).transpose()
    }

    /// Return the type of the specified plugin, or None if the plugin doesn't exist
    fn get_plugin_type(&self, py: Python<'_>, plugin_id: &str) -> PyResult<Option<Py<PyAny>>> {
        self.with(py, |si| si.get_plugin_type(plugin_id)).map(|plugin_type| plugin_type_to_py(py, plugin_type)).transpose()
    }

    /// Return the file path of the specified plugin, or None if the plugin doesn't exist
    fn get_plugin_file_path(&self, py: Python<'_>, plugin_id: &str) -> Option<String> {
        self.with(py, |si| si.get_plugin_file_path(plugin_id))
    }

    /// Return if the file of the specified plugin has been changed since it was loaded, or None if the plugin doesn't exist
    fn is_plugin_file_changed(&self, py: Python<'_>, plugin_id: &str) -> Option<bool> {
        self.with(py, |si| si.is_plugin_file_changed(plugin_id))
    }

    /// Return the entrypoint module instance of the specified plugin, or None if the plugin doesn't exist
    fn get_plugin_instance(&self, py: Python<'_>, plugin_id: &str) -> Option<Py<PyAny>> {
        let instance = self.with(py, |si| si.get_plugin_instance(plugin_id))?;
        instance.downcast_ref::<Py<PyAny>>().map(|module| module.clone_ref(py))
    }

    /// Return a list containing all **loaded** plugin id like ``["my_plugin", "another_plugin"]``
    fn get_plugin_list(&self, py: Python<'_>) -> Vec<String> {
        self.with(py, |si| si.get_plugin_list())
    }

    /// Return a list containing all **unloaded** plugin file path like ``["plugins/MyPlugin.mcdr"]``
    fn get_unloaded_plugin_list(&self, py: Python<'_>) -> Vec<String> {
        let handle = self.handle.clone();
        py.detach(move || handle.get_unloaded_plugin_list())
    }

    /// Return a list containing all **disabled** plugin file path like ``["plugins/MyPlugin.mcdr.disabled"]``
    fn get_disabled_plugin_list(&self, py: Python<'_>) -> Vec<String> {
        let handle = self.handle.clone();
        py.detach(move || handle.get_disabled_plugin_list())
    }

    /// Return a dict containing metadatas of all loaded plugin with (plugin_id, metadata) as (key, value)
    fn get_all_metadata<'py>(&self, py: Python<'py>) -> PyResult<Bound<'py, PyDict>> {
        let result = PyDict::new(py);
        for (plugin_id, metadata) in self.with(py, |si| si.get_all_metadata()) {
            result.set_item(plugin_id, metadata_to_py(py, &metadata)?)?;
        }
        Ok(result)
    }

    // ------------------------
    //     Plugin Operations
    // ------------------------

    /// Load a plugin from the given file path. Return if the plugin gets loaded successfully
    fn load_plugin(&self, py: Python<'_>, plugin_file_path: PathBuf) -> PyResult<bool> {
        plugin_operation_thread_check(py)?;
        let handle = self.handle.clone();
        py.detach(move || handle.load_plugin(plugin_file_path)).map_err(runtime_error)
    }

    /// Enable an unloaded plugin from the given path. Return if the plugin gets enabled successfully
    fn enable_plugin(&self, py: Python<'_>, plugin_file_path: PathBuf) -> PyResult<bool> {
        plugin_operation_thread_check(py)?;
        let handle = self.handle.clone();
        py.detach(move || handle.enable_plugin(plugin_file_path)).map_err(runtime_error)
    }

    /// Reload a plugin specified by plugin id. Return None if the plugin is not loaded
    fn reload_plugin(&self, py: Python<'_>, plugin_id: String) -> PyResult<Option<bool>> {
        plugin_operation_thread_check(py)?;
        let handle = self.handle.clone();
        py.detach(move || handle.reload_plugin(&plugin_id)).map_err(runtime_error)
    }

    /// Unload a plugin specified by plugin id. Return None if the plugin is not loaded
    fn unload_plugin(&self, py: Python<'_>, plugin_id: String) -> PyResult<Option<bool>> {
        plugin_operation_thread_check(py)?;
        let handle = self.handle.clone();
        py.detach(move || handle.unload_plugin(&plugin_id)).map_err(runtime_error)
    }

    /// Disable an unloaded plugin from the given path. Return None if the plugin is not loaded
    fn disable_plugin(&self, py: Python<'_>, plugin_id: String) -> PyResult<Option<bool>> {
        plugin_operation_thread_check(py)?;
        let handle = self.handle.clone();
        py.detach(move || handle.disable_plugin(&plugin_id)).map_err(runtime_error)
    }

    /// Reload all plugins, load all new plugins and then unload all removed plugins
    fn refresh_all_plugins(&self, py: Python<'_>) -> PyResult<()> {
        plugin_operation_thread_check(py)?;
        let handle = self.handle.clone();
        py.detach(move || handle.refresh_all_plugins()).map_err(runtime_error)
    }

    /// Reload all changed plugins, load all new plugins and then unload all removed plugins
    fn refresh_changed_plugins(&self, py: Python<'_>) -> PyResult<()> {
        plugin_operation_thread_check(py)?;
        let handle = self.handle.clone();
        py.detach(move || handle.refresh_changed_plugins()).map_err(runtime_error)
    }

    /// A highly-customizable plugin manipulate API that provides fine-grain control on what to manipulate
    ///
    /// :keyword load: An optional list of plugin file paths to load
    /// :keyword unload: An optional list of plugin IDs to unload
    /// :keyword reload: An optional list of plugin IDs to reload
    /// :keyword enable: An optional list of plugin file paths to enable
    /// :keyword disable: An optional list of plugin IDs to disable
    /// :return: If all the operations have succeeded
    #[pyo3(signature = (*, load=None, unload=None, reload=None, enable=None, disable=None))]
    fn manipulate_plugins(
        &self,
        py: Python<'_>,
        load: Option<Vec<PathBuf>>,
        unload: Option<Vec<String>>,
        reload: Option<Vec<String>>,
        enable: Option<Vec<PathBuf>>,
        disable: Option<Vec<String>>,
    ) -> PyResult<bool> {
        plugin_operation_thread_check(py)?;
        let handle = self.handle.clone();
        let manipulation = PluginManipulation {
            load: load.unwrap_or_default(),
            unload: unload.unwrap_or_default(),
            reload: reload.unwrap_or_default(),
            enable: enable.unwrap_or_default(),
            disable: disable.unwrap_or_default(),
        };
        py.detach(move || handle.manipulate_plugins(manipulation)).map_err(runtime_error)
    }

    /// Dispatch an event to all loaded plugins
    ///
    /// :param event: The event to dispatch. It needs to be a :class:`PluginEvent` instance.
    ///     For simple usage, you can create a :class:`LiteralEvent` instance for this argument
    /// :param args: The argument that will be used to invoke the event listeners. A server interface is prepended to them
    /// :keyword on_executor_thread: If the event is dispatched in the task executor thread
    #[pyo3(signature = (event, args, *, on_executor_thread=true))]
    fn dispatch_event(
        &self,
        py: Python<'_>,
        event: &Bound<'_, PyAny>,
        args: &Bound<'_, PyAny>,
        on_executor_thread: bool,
    ) -> PyResult<()> {
        if !event.is_instance_of::<PyPluginEvent>() {
            return Err(PyTypeError::new_err(format!("event should be a PluginEvent, but found {}", event.get_type())));
        }
        let event = PluginEvent::literal(event_id_from_py(event)?);
        let mut event_args = Vec::new();
        for arg in args.try_iter()? {
            event_args.push(EventArg::Object(Arc::new(arg?.unbind())));
        }
        let handle = self.handle.clone();
        py.detach(move || handle.dispatch_event(&event, event_args, on_executor_thread)).map_err(PyValueError::new_err)
    }

    // ------------------------
    //      Configuration
    // ------------------------

    /// Return the current language MCDR is using
    fn get_mcdr_language(&self, py: Python<'_>) -> String {
        self.with(py, |si| si.get_mcdr_language())
    }

    /// Return the current config of MCDR as a dict
    fn get_mcdr_config<'py>(&self, py: Python<'py>) -> PyResult<Bound<'py, PyAny>> {
        value_to_py(py, &serde_json::Value::Object(self.with(py, |si| si.get_mcdr_config())))
    }

    /// Modify the configuration of MCDR. The modification will be written to the disk and take effect immediately
    ///
    /// :param changes: A dict storing the changes: the key is the path to the config value,
    ///     as a tuple of str or as a str joined with ``.``, and the value is the config value to set
    fn modify_mcdr_config(&self, py: Python<'_>, changes: &Bound<'_, PyDict>) -> PyResult<()> {
        let mut values = Vec::new();
        for (key, value) in changes.iter() {
            let path = match key.cast::<PyString>() {
                Ok(path) => path.to_string(),
                Err(_) => key.extract::<Vec<String>>()?.join("."),
            };
            values.push((path, py_to_value(&value)?));
        }
        let handle = self.handle.clone();
        py.detach(move || {
            let changes: Vec<(&str, serde_json::Value)> =
                values.iter().map(|(path, value)| (path.as_str(), value.clone())).collect();
            handle.modify_mcdr_config(&changes)
        })
        .map_err(PyValueError::new_err)
    }

    /// Reload the configuration of MCDR from its config file, and apply it
    #[pyo3(signature = (*, log=false))]
    fn reload_config_file(&self, py: Python<'_>, log: bool) -> PyResult<()> {
        let handle = self.handle.clone();
        py.detach(move || handle.reload_config_file(log)).map_err(runtime_error)
    }

    // ------------------------
    //       Permission
    // ------------------------

    /// Return an int indicating permission level number the given object has
    ///
    /// The object could be a str indicating the name of a player, an :class:`Info` instance or a command source
    ///
    /// :raise TypeError: If the object is not supported
    fn get_permission_level(&self, py: Python<'_>, obj: &Bound<'_, PyAny>) -> PyResult<i64> {
        let mut obj = obj.clone();
        if obj.is_instance_of::<PyInfo>() {
            obj = obj.call_method0("get_command_source")?;
            if obj.is_none() {
                return Err(PyTypeError::new_err("The Info instance is not from a user"));
            }
        }
        if obj.is_instance_of::<PyCommandSource>() {
            obj.call_method0("get_permission_level")?.extract()
        } else if let Ok(player) = obj.cast::<PyString>() {
            let (handle, player) = (self.handle.clone(), player.to_string());
            py.detach(move || handle.get_permission_level(player.as_str())).map(Into::into).map_err(runtime_error)
        } else {
            Err(PyTypeError::new_err(format!("Unsupported permission level querying for type {}", obj.get_type())))
        }
    }

    /// Set the permission level of the given player
    ///
    /// :param player: The name of the player that you want to set his/her permission level
    /// :param value: The target permission level you want to set the player to. Available examples: ``1``, ``'1'``, ``'user'``
    /// :raise TypeError: If the value parameter doesn't properly represent a permission level
    fn set_permission_level(&self, py: Python<'_>, player: String, value: &Bound<'_, PyAny>) -> PyResult<()> {
        let no_level = |_| PyTypeError::new_err("Parameter level needs to be a permission related value");
        let (handle, value) = (self.handle.clone(), permission_param_from_py(value).map_err(no_level)?);
        py.detach(move || handle.set_permission_level(&player, value)).map_err(PyTypeError::new_err)
    }

    /// Reload the permission file of MCDR
    fn reload_permission_file(&self, py: Python<'_>) -> PyResult<()> {
        let handle = self.handle.clone();
        py.detach(move || handle.reload_permission_file()).map_err(runtime_error)
    }

    // ------------------------
    //         Command
    // ------------------------

    /// Return a simple plugin command source for e.g. command execution
    ///
    /// It's not player or console, it has maximum permission level, it uses the logger of MCDR for replying
    fn get_plugin_command_source(&self, py: Python<'_>) -> PyResult<Py<PyAny>> {
        source_to_py(py, self.with(py, |si| si.get_plugin_command_source()))
    }

    /// Return a player command source for e.g. command execution
    fn get_player_command_source(&self, py: Python<'_>, player: &str) -> PyResult<Py<PyAny>> {
        source_to_py(py, self.with(py, |si| si.get_player_command_source(player)))
    }

    /// Return a console command source for e.g. command execution
    fn get_console_command_source(&self, py: Python<'_>) -> PyResult<Py<PyAny>> {
        source_to_py(py, self.with(py, |si| si.get_console_command_source()))
    }

    /// Execute a single command using the command system of MCDR
    ///
    /// :param command: The command you want to execute
    /// :param source: The command source that is used to execute the command.
    ///     If it's not specified, MCDR will use :meth:`get_plugin_command_source` to get a fallback command source
    #[pyo3(signature = (command, source=None))]
    fn execute_command(&self, py: Python<'_>, command: &Bound<'_, PyAny>, source: Option<&Bound<'_, PyAny>>) -> PyResult<()> {
        let Ok(command) = command.cast::<PyString>() else {
            return Err(PyTypeError::new_err(format!("command should be a str, but found {}", command.get_type())));
        };
        let source = match source.filter(|source| !source.is_none()) {
            Some(source) if source.is_instance_of::<PyCommandSource>() => Some(source_from_py(source)),
            Some(source) => {
                return Err(PyTypeError::new_err(format!("source should be a CommandSource, but found {}", source.get_type())))
            }
            None => None,
        };
        let (handle, command) = (self.handle.clone(), command.to_string());
        py.detach(move || handle.execute_command(&command, source));
        Ok(())
    }

    // ------------------------
    //        Preference
    // ------------------------

    /// Return the MCDR preference of the given object. The object can be a str indicating the name of a player,
    /// or a command source. For command source, only player and console command sources are supported
    ///
    /// :raise TypeError: If the type of the given object is not supported for preference querying
    fn get_preference(&self, py: Python<'_>, obj: &Bound<'_, PyAny>) -> PyResult<Py<PyAny>> {
        let preference = if let Ok(player) = obj.cast::<PyString>() {
            let player = player.to_string();
            self.with(py, |si| si.get_preference(player.as_str()))
        } else if obj.is_instance_of::<PyCommandSource>() {
            let source = source_from_py(obj);
            self.with(py, |si| si.get_preference(PreferenceSource::Source(source.as_ref())))
        } else {
            let message = format!("Unsupported object type during preference querying: {}", obj.get_type());
            return Err(PyTypeError::new_err(message));
        };
        preference_to_py(py, &preference.map_err(|error| PyTypeError::new_err(error.to_string()))?)
    }

    /// Return the default MCDR preference
    fn get_default_preference(&self, py: Python<'_>) -> PyResult<Py<PyAny>> {
        preference_to_py(py, &self.with(py, |si| si.get_default_preference()))
    }

    /// Set the MCDR preference of the given object. The object can be a str indicating the name of a player,
    /// or a command source. For command source, only player and console command sources are supported
    ///
    /// :raise TypeError: If the type of the given object is not supported for preference querying
    fn set_preference(&self, py: Python<'_>, obj: &Bound<'_, PyAny>, preference: &Bound<'_, PyAny>) -> PyResult<()> {
        let preference = preference_from_py(preference)?;
        let handle = self.handle.clone();
        let result = if let Ok(player) = obj.cast::<PyString>() {
            let player = player.to_string();
            py.detach(move || handle.set_preference(player.as_str(), preference))
        } else if obj.is_instance_of::<PyCommandSource>() {
            let source = source_from_py(obj);
            py.detach(move || handle.set_preference(PreferenceSource::Source(source.as_ref()), preference))
        } else {
            let message = format!("Unsupported object type during preference querying: {}", obj.get_type());
            return Err(PyTypeError::new_err(message));
        };
        result.map_err(|error| PyTypeError::new_err(error.to_string()))
    }

    // ------------------------
    //           Misc
    // ------------------------

    /// Return if the current thread is the task executor thread
    fn is_on_executor_thread(&self, py: Python<'_>) -> bool {
        self.with(py, |si| si.is_on_executor_thread())
    }

    /// Return if the current thread is the async task executor thread, which is where the coroutines run
    fn is_on_async_executor_thread(&self, py: Python<'_>) -> bool {
        event_loop::is_on_thread(py) || self.with(py, |si| si.is_on_async_executor_thread())
    }

    /// Return the asyncio event loop that the coroutines of the plugins run on
    fn get_event_loop<'py>(&self, py: Python<'py>) -> PyResult<Bound<'py, PyAny>> {
        event_loop::get(py)
    }

    /// Send command to the server through rcon connection
    ///
    /// :return: The result that server returned from rcon. Return None if rcon is not running or rcon query failed
    fn rcon_query(&self, py: Python<'_>, command: String) -> Option<String> {
        let handle = self.handle.clone();
        py.detach(move || handle.rcon_query(&command))
    }

    /// Schedule a callback task to be run in task executor thread, or a coroutine to be run in the event loop
    ///
    /// :param callable_: The callable object or the coroutine to be run. The callable should accept 0 parameter
    /// :keyword block: If blocks until the callable finished execution
    /// :keyword timeout: The timeout of the blocking operation if ``block=True``
    /// :return: A future object representing the task
    #[pyo3(signature = (callable_, *, block=false, timeout=None))]
    fn schedule_task<'py>(
        &self,
        py: Python<'py>,
        callable_: &Bound<'py, PyAny>,
        block: bool,
        timeout: Option<f64>,
    ) -> PyResult<Bound<'py, PyAny>> {
        let inspect = py.import("inspect")?;
        let future = if inspect.call_method1("iscoroutine", (callable_,))?.is_truthy()? {
            event_loop::submit(py, callable_)?
        } else if inspect.call_method1("iscoroutinefunction", (callable_,))?.is_truthy()? {
            event_loop::submit(py, &callable_.call0()?)?
        } else if callable_.is_callable() {
            let future = py.import("concurrent.futures")?.getattr("Future")?.call0()?;
            let (callable, task_future) = (callable_.clone().unbind(), future.clone().unbind());
            let task = move || {
                Python::attach(|py| {
                    super::runtime::name_thread(py);
                    let run = || -> PyResult<()> {
                        let task_future = task_future.bind(py);
                        if !task_future.call_method0("set_running_or_notify_cancel")?.is_truthy()? {
                            return Ok(());
                        }
                        match callable.bind(py).call0() {
                            Ok(result) => task_future.call_method1("set_result", (result,))?,
                            Err(error) => task_future.call_method1("set_exception", (error.into_value(py),))?,
                        };
                        Ok(())
                    };
                    if let Err(error) = run() {
                        MCDReforgedLogger::get().exception("Error running a scheduled task", PythonError(error));
                    }
                });
            };
            let handle = self.handle.clone();
            py.detach(move || drop(handle.schedule_task(task, false, None)));
            future
        } else {
            return Err(PyTypeError::new_err(callable_.get_type().unbind()));
        };
        if block {
            // like `future_utils.wait` of upstream: wait for it, whatever its outcome is
            if let Err(error) = future.call_method1("exception", (timeout,)) {
                let futures = py.import("concurrent.futures")?;
                let expected = [futures.getattr("CancelledError")?, futures.getattr("TimeoutError")?];
                if !expected.iter().any(|class| error.matches(py, class).unwrap_or(false)) {
                    return Err(error);
                }
            }
        }
        Ok(future)
    }
}

// ------------------------------------------------
//               PluginServerInterface
// ------------------------------------------------

/// The root nodes of the commands that the plugins registered, by the id of the plugin.
/// The command tree of rust knows the nodes of python only weakly, so they are kept here while the plugin is loaded
static REGISTERED_NODES: Mutex<Option<HashMap<String, Vec<Py<PyAny>>>>> = Mutex::new(None);

/// Let go of the python objects that are kept for the plugin. It is for when the plugin gets unloaded
pub fn release_plugin(plugin_id: &str) {
    let nodes = REGISTERED_NODES.lock().unwrap().as_mut().and_then(|nodes| nodes.remove(plugin_id));
    Python::attach(|_py| drop(nodes));
}

fn config_error(error: ConfigError) -> PyErr {
    match error {
        ConfigError::Io(error) => error.into(),
        ConfigError::Other(message) => PyValueError::new_err(message),
    }
}

fn file_format_from_py(file_format: Option<&Bound<'_, PyAny>>) -> PyResult<Option<FileFormat>> {
    let Some(file_format) = file_format.filter(|file_format| !file_format.is_none()) else {
        return Ok(None);
    };
    match file_format.str()?.to_string().as_str() {
        "json" => Ok(Some(FileFormat::Json)),
        "yaml" => Ok(Some(FileFormat::Yaml)),
        other => Err(PyValueError::new_err(format!("invalid file format {other:?}"))),
    }
}

/// `pydantic.BaseModel`, if pydantic is there
fn pydantic_base_model(py: Python<'_>) -> Option<Bound<'_, PyAny>> {
    py.import("pydantic").and_then(|pydantic| pydantic.getattr("BaseModel")).ok()
}

fn serializable_class(py: Python<'_>) -> PyResult<Bound<'_, PyAny>> {
    py.import("mcdreforged.utils.serializer")?.getattr("Serializable")
}

/// Port of `misc_utils.contains_unset_default_fields`: if the model, or a model inside it, has a field that was not given
fn contains_unset_default_fields(model: &Bound<'_, PyAny>, base_model: &Bound<'_, PyAny>) -> PyResult<bool> {
    let fields_set = model.getattr("model_fields_set")?;
    for field_name in model.get_type().getattr("model_fields")?.try_iter()? {
        let field_name = field_name?;
        if !fields_set.contains(&field_name)? {
            return Ok(true);
        }
        let Ok(value) = model.getattr(field_name.cast::<PyString>()?) else { continue };
        let items: Vec<Bound<'_, PyAny>> = if value.is_instance(base_model)? {
            vec![value]
        } else if let Ok(dict) = value.cast::<PyDict>() {
            dict.values().iter().collect()
        } else if value.is_instance_of::<pyo3::types::PyList>()
            || value.is_instance_of::<PyTuple>()
            || value.is_instance_of::<pyo3::types::PySet>()
        {
            value.try_iter()?.collect::<PyResult<_>>()?
        } else {
            Vec::new()
        };
        for item in items {
            if item.is_instance(base_model)? && contains_unset_default_fields(&item, base_model)? {
                return Ok(true);
            }
        }
    }
    Ok(false)
}

/// Derived from :class:`ServerInterface`, PluginServerInterface adds the ability for plugins to control the plugin itself
/// on the basis of ServerInterface
#[pyclass(name = "PluginServerInterface", module = "mcdreforged.plugin.si.plugin_server_interface", extends = PyServerInterface, frozen)]
pub struct PyPluginServerInterface {
    psi: Arc<PluginServerInterface>,
}

impl PyPluginServerInterface {
    fn config_handler(
        &self,
        file_name: Option<&str>,
        file_format: Option<&Bound<'_, PyAny>>,
        in_data_folder: bool,
    ) -> PyResult<SimpleConfigHandler> {
        let parent_dir = if in_data_folder { self.psi.get_data_folder()? } else { PathBuf::from(".") };
        SimpleConfigHandler::new(file_name, file_format_from_py(file_format)?, parent_dir).map_err(PyValueError::new_err)
    }
}

#[pymethods]
impl PyPluginServerInterface {
    // ------------------------
    //     Plugin Registry
    // ------------------------

    /// Register an event listener for the current plugin
    ///
    /// :param event: The id of the event, or a :class:`PluginEvent` instance. It indicates the target event for the plugin to listen
    /// :param callback: The callback listener method for the event
    /// :param priority: The priority of the listener. It will be set to the default value ``1000`` if it's not specified
    #[pyo3(signature = (event, callback, priority=None))]
    fn register_event_listener(
        &self,
        event: &Bound<'_, PyAny>,
        callback: &Bound<'_, PyAny>,
        priority: Option<i32>,
    ) -> PyResult<()> {
        let event = PluginEvent::literal(event_id_from_py(event)?);
        let plugin = self.psi.plugin();
        let listener = event_listener(plugin.clone(), callback, priority.unwrap_or(DEFAULT_LISTENER_PRIORITY))?;
        let result = callback.py().detach(move || plugin.register_event_listener(&event, listener));
        result.map_err(|error| IllegalStateError::new_err(error.0))
    }

    /// Register a command for the current plugin
    ///
    /// :param root_node: the root node of your command tree. It should be a :class:`Literal` node
    /// :keyword allow_duplicates: If set to False (default), a warning will be printed if duplicated command root node is found.
    ///     If set to True, the warning will not be printed
    #[pyo3(signature = (root_node, *, allow_duplicates=false))]
    fn register_command(&self, py: Python<'_>, root_node: &Bound<'_, PyAny>, allow_duplicates: bool) -> PyResult<()> {
        if !root_node.is_instance_of::<PyLiteral>() {
            return Err(PyTypeError::new_err(format!("root_node should be a Literal, but found {}", root_node.get_type())));
        }
        let (psi, node) = (self.psi.clone(), Literal::from_node(node_of(root_node)?));
        let result = py.detach(move || psi.register_command(node, allow_duplicates));
        result.map_err(|error| IllegalStateError::new_err(error.0))?;
        if let Ok(metadata) = self.psi.get_self_metadata() {
            let mut nodes = REGISTERED_NODES.lock().unwrap();
            nodes.get_or_insert_with(HashMap::new).entry(metadata.id.clone()).or_default().push(root_node.clone().unbind());
        }
        Ok(())
    }

    /// Register a help message for the current plugin, which is used in ``!!help`` command
    ///
    /// :param prefix: The help command of your plugin
    /// :param message: A neat command description. It can be a str or a text component,
    ///     or a dict maps from language to description message
    /// :param permission: The minimum permission level for the user to see this help message
    #[pyo3(signature = (prefix, message, permission=0))]
    fn register_help_message(&self, py: Python<'_>, prefix: String, message: &Bound<'_, PyAny>, permission: i32) -> PyResult<()> {
        let message = match message.is_instance_of::<PyDict>() {
            true => rtext_from_py(&py.get_type::<PyRTextMCDRTranslation>().call_method1("from_translation_dict", (message,))?)?,
            false => message_from_py(message)?.into_rtext(),
        };
        let psi = self.psi.clone();
        let result = py.detach(move || psi.register_help_message(&prefix, message, permission));
        result.map_err(|error| IllegalStateError::new_err(error.0))
    }

    /// Register a translation mapping for a specific language for the current plugin
    ///
    /// :param language: The language of this translation, e.g. ``"en_us"``
    /// :param mapping: A dict which maps translation keys into translated text. The translation key could be expressed
    ///     as node name which under root node or the path of a nested node
    fn register_translation(&self, py: Python<'_>, language: String, mapping: &Bound<'_, PyAny>) -> PyResult<()> {
        let serde_json::Value::Object(mapping) = py_to_value(mapping)? else {
            return Err(PyTypeError::new_err("mapping should be a dict"));
        };
        let psi = self.psi.clone();
        let result = py.detach(move || psi.register_translation(&language, &mapping));
        result.map_err(|error| IllegalStateError::new_err(error.0))
    }

    /// Register a plugin-provided server handler
    ///
    /// The server handler will override the configured server handler of MCDR, within the lifecycle of the current plugin
    fn register_server_handler(&self, py: Python<'_>, server_handler: &Bound<'_, PyAny>) -> PyResult<()> {
        if !server_handler.is_instance_of::<PyServerHandler>() {
            let message = format!("server_handler should be a ServerHandler, but found {}", server_handler.get_type());
            return Err(PyTypeError::new_err(message));
        }
        let (psi, server_handler) = (self.psi.clone(), Arc::new(PythonServerHandler::new(server_handler)));
        let result = py.detach(move || psi.register_server_handler(server_handler));
        result.map_err(|error| IllegalStateError::new_err(error.0))
    }

    /// Register an info filter, which can be used to discard some unwanted server output
    fn register_info_filter(&self, py: Python<'_>, info_filter: &Bound<'_, PyAny>) -> PyResult<()> {
        if !info_filter.is_instance_of::<PyInfoFilter>() {
            let message = format!("info_filter should be an InfoFilter, but found {}", info_filter.get_type());
            return Err(PyTypeError::new_err(message));
        }
        let (psi, info_filter) = (self.psi.clone(), Arc::new(PythonInfoFilter::new(info_filter)));
        let result = py.detach(move || psi.register_info_filter(info_filter));
        result.map_err(|error| IllegalStateError::new_err(error.0))
    }

    // ------------------------
    //      Plugin Utils
    // ------------------------

    /// Return the metadata of the plugin itself
    fn get_self_metadata(&self, py: Python<'_>) -> PyResult<Py<PyAny>> {
        let metadata = self.psi.get_self_metadata().map_err(|error| MetadataNotSet::new_err(error.0))?;
        metadata_to_py(py, &metadata)
    }

    /// Return a unified data directory path for the current plugin
    ///
    /// The path of the folder will be ``"config/plugin_id"/`` where ``plugin_id`` is the id of the current plugin.
    /// If the directory does not exist, create it
    fn get_data_folder(&self) -> PyResult<String> {
        Ok(self.psi.get_data_folder()?.to_string_lossy().into_owned())
    }

    /// Open a file inside the plugin with readonly binary mode
    ///
    /// :param relative_file_path: The related file path in your plugin to the file you want to open
    /// :return: A un-decoded bytes file-like object
    /// :raise FileNotFoundError: if the plugin is not a multi file plugin (that is, a solo plugin)
    fn open_bundled_file<'py>(&self, py: Python<'py>, relative_file_path: String) -> PyResult<Bound<'py, PyAny>> {
        let psi = self.psi.clone();
        let content = py.detach(move || -> std::io::Result<Vec<u8>> {
            let mut content = Vec::new();
            psi.open_bundled_file(&relative_file_path)?.read_to_end(&mut content)?;
            Ok(content)
        })?;
        py.import("io")?.getattr("BytesIO")?.call1((PyBytes::new(py, &content),))
    }

    /// A simple method to load a dict or a list type config from a json or yaml file
    ///
    /// Default config is supported. Missing key-values in the loaded config object will be filled using the default config
    ///
    /// :param file_name: The name of the config file. If it's not specified, ``config.json`` or ``config.yml`` is used
    /// :param default_config: A dict contains the default config. It's required when the config file is missing
    /// :keyword in_data_folder: If True, the parent directory of file operating is the data folder of the plugin
    /// :keyword echo_in_console: If logging messages in console about config loading
    /// :keyword source_to_reply: The command source for replying logging messages
    /// :keyword target_class: A class derived from :class:`Serializable` or a pydantic model.
    ///     When specified the loaded config data will be deserialized to an instance of it, which will be returned
    /// :keyword encoding: The encoding method to read the config file. Default ``"utf8"``
    /// :keyword file_format: The syntax format of the config file: ``"json"`` or ``"yaml"``
    /// :keyword failure_policy: The policy of handling a config loading error: ``"regen"`` (default) or ``"raise"``
    /// :keyword data_processor: A callback function that processes the data read from the config file.
    ///     It should return True if the data is changed and needs to be saved
    #[pyo3(signature = (
        file_name=None, default_config=None, *, in_data_folder=true, echo_in_console=true, source_to_reply=None,
        target_class=None, encoding="utf8", file_format=None, failure_policy="regen", data_processor=None,
        pydantic_model_validate_kwargs=None,
    ))]
    #[allow(clippy::too_many_arguments)]
    fn load_config_simple<'py>(
        slf: &Bound<'py, Self>,
        file_name: Option<&str>,
        default_config: Option<&Bound<'py, PyAny>>,
        in_data_folder: bool,
        echo_in_console: bool,
        source_to_reply: Option<&Bound<'py, PyAny>>,
        target_class: Option<&Bound<'py, PyAny>>,
        encoding: &str,
        file_format: Option<&Bound<'py, PyAny>>,
        failure_policy: &str,
        data_processor: Option<&Bound<'py, PyAny>>,
        pydantic_model_validate_kwargs: Option<&Bound<'py, PyDict>>,
    ) -> PyResult<Bound<'py, PyAny>> {
        let py = slf.py();
        let this = slf.get();
        let none = |value: Option<&Bound<'py, PyAny>>| value.filter(|value| !value.is_none()).cloned();
        let (default_config, source_to_reply) = (none(default_config), none(source_to_reply));
        let (target_class, data_processor) = (none(target_class), none(data_processor));
        let config_handler = this.config_handler(file_name, file_format, in_data_folder)?;

        let log = |message: MessageText| -> PyResult<()> {
            let message = message_to_py(py, message)?;
            let mut to_console = echo_in_console;
            if let Some(source) = &source_to_reply {
                if source.is_instance_of::<PyCommandSource>() {
                    source.call_method1("reply", (&message,))?;
                }
                // don't do double-echo if the source is a console command source
                to_console &= !source.getattr("is_console")?.is_truthy()?;
            }
            if to_console {
                slf.getattr("logger")?.call_method1("info", (&message,))?;
            }
            Ok(())
        };
        let log_failed = |error: String| log(this.psi.tr.tr("load_config_simple.failed", fmt_args![error]));
        let error_text = |error: &PyErr| error.value(py).str().map(|text| text.to_string()).unwrap_or_default();

        let mut needs_save = false;
        let mut read_data: Option<Bound<'py, PyAny>> = None;
        let encoding_name = encoding.to_string();
        match py.detach(|| config_handler.load(&encoding_name)) {
            Ok(value) => {
                let data = value_to_py(py, &value)?;
                if let Some(data_processor) = &data_processor {
                    needs_save |= data_processor.call1((&data,))?.is_truthy()?;
                }
                read_data = Some(data);
            }
            Err(error) => {
                // non file-read error, raise it
                if failure_policy == "raise" && !matches!(error, ConfigError::Io(_)) {
                    return Err(config_error(error));
                }
                // no default config and cannot read config file, raise the error
                if default_config.is_none() && target_class.is_none() {
                    return Err(config_error(error));
                }
                needs_save = true;
                log_failed(error.to_string())?;
            }
        }

        let base_model = pydantic_base_model(py);
        let is_pydantic = match (&target_class, &base_model) {
            (Some(target_class), Some(base_model)) => {
                target_class.is_instance_of::<PyType>() && target_class.cast::<PyType>()?.is_subclass(base_model)?
            }
            _ => false,
        };
        let result_config: Bound<'py, PyAny> = match (&target_class, read_data) {
            (Some(target_class), read_data) if is_pydantic => match read_data {
                None => target_class.call0()?, // read failed, use default
                Some(read_data) => {
                    let kwargs = match pydantic_model_validate_kwargs {
                        Some(kwargs) => kwargs.clone(),
                        None => {
                            let kwargs = PyDict::new(py);
                            kwargs.set_item("strict", true)?;
                            kwargs
                        }
                    };
                    match target_class.call_method("model_validate", (read_data,), Some(&kwargs)) {
                        Ok(config) => {
                            needs_save |= contains_unset_default_fields(&config, base_model.as_ref().expect("is pydantic"))?;
                            config
                        }
                        Err(error) if failure_policy == "raise" => return Err(error),
                        Err(error) => {
                            needs_save = true;
                            log_failed(error_text(&error))?;
                            target_class.call0()?
                        }
                    }
                }
            },
            (Some(target_class), read_data) => {
                let imperfect = Arc::new(AtomicBool::new(false));
                let flag = imperfect.clone();
                let set_imperfect = PyCFunction::new_closure(py, None, None, move |_args, _kwargs| {
                    flag.store(true, Ordering::Relaxed);
                })?;
                let deserialize = || -> PyResult<Bound<'py, PyAny>> {
                    match read_data {
                        None => target_class.call_method0("get_default"), // read failed, use default
                        Some(read_data) => {
                            if !read_data.is_instance_of::<PyDict>() {
                                return Err(PyTypeError::new_err("read_data must be a dict"));
                            }
                            let kwargs = PyDict::new(py);
                            kwargs.set_item("missing_callback", &set_imperfect)?;
                            kwargs.set_item("redundancy_callback", &set_imperfect)?;
                            target_class.call_method("deserialize", (read_data,), Some(&kwargs))
                        }
                    }
                };
                match deserialize() {
                    Ok(config) => {
                        needs_save |= imperfect.load(Ordering::Relaxed);
                        config
                    }
                    Err(error) if failure_policy == "raise" => return Err(error),
                    Err(error) => {
                        needs_save = true;
                        log_failed(error_text(&error))?;
                        target_class.call_method0("get_default")?
                    }
                }
            }
            // read failed, use default
            (None, None) => match &default_config {
                Some(default_config) => default_config.call_method0("copy")?,
                // should already been handled (raising exception) above
                None => return Err(PyAssertionError::new_err("default_config cannot be None")),
            },
            (None, Some(read_data)) => {
                if let (Ok(result_config), Some(default_config)) = (read_data.cast::<PyDict>(), &default_config) {
                    // Notes: support level-1 nesting only
                    // constructing the result config based on the given default config
                    for item in default_config.call_method0("items")?.try_iter()? {
                        let (key, value): (Bound<'py, PyAny>, Bound<'py, PyAny>) = item?.extract()?;
                        if !result_config.contains(&key)? {
                            result_config.set_item(&key, &value)?;
                            let args = fmt_args![key.str()?.to_string(), value.repr()?.to_string()];
                            log(this.psi.tr.tr("load_config_simple.key_missed", args))?;
                            needs_save = true;
                        }
                    }
                    // remove unexpected keys
                    for key in result_config.keys() {
                        if !default_config.contains(&key)? {
                            result_config.del_item(&key)?;
                        }
                    }
                }
                read_data
            }
        };

        log(this.psi.tr.tr("load_config_simple.succeed", fmt_args![]))?;
        if needs_save {
            let kwargs = PyDict::new(py);
            kwargs.set_item("file_name", file_name)?;
            kwargs.set_item("file_format", file_format)?;
            kwargs.set_item("in_data_folder", in_data_folder)?;
            slf.call_method("save_config_simple", (&result_config,), Some(&kwargs))?;
        }
        Ok(result_config)
    }

    /// A simple method to save your dict or list or :class:`Serializable` type config to a json or yaml file
    ///
    /// :param config: The config instance to be saved
    /// :param file_name: The name of the config file. If it's not specified, ``config.json`` or ``config.yml`` is used
    /// :keyword in_data_folder: If True, the parent directory of file operating is the data folder of the plugin
    /// :keyword encoding: The encoding method to write the config file. Default ``"utf8"``
    /// :keyword file_format: The syntax format of the config file: ``"json"`` or ``"yaml"``
    #[pyo3(signature = (config, file_name=None, *, in_data_folder=true, encoding="utf8", file_format=None, pydantic_model_dump_kwargs=None))]
    #[allow(clippy::too_many_arguments)]
    fn save_config_simple(
        &self,
        py: Python<'_>,
        config: &Bound<'_, PyAny>,
        file_name: Option<&str>,
        in_data_folder: bool,
        encoding: &str,
        file_format: Option<&Bound<'_, PyAny>>,
        pydantic_model_dump_kwargs: Option<&Bound<'_, PyDict>>,
    ) -> PyResult<()> {
        let data = if config.is_instance(&serializable_class(py)?)? {
            config.call_method0("serialize")?
        } else if pydantic_base_model(py).is_some_and(|base_model| config.is_instance(&base_model).unwrap_or(false)) {
            let kwargs = match pydantic_model_dump_kwargs {
                Some(kwargs) => kwargs.copy()?,
                None => PyDict::new(py),
            };
            kwargs.set_item("mode", "json")?;
            config.call_method("model_dump", (), Some(&kwargs))?
        } else {
            config.clone()
        };
        let (config_handler, data) = (self.config_handler(file_name, file_format, in_data_folder)?, py_to_value(&data)?);
        let encoding = encoding.to_string();
        py.detach(move || config_handler.save(&data, &encoding)).map_err(config_error)
    }
}

pub fn register(modules: &Modules<'_>) -> PyResult<()> {
    modules.add_class::<PyServerInterface>(SERVER_INTERFACE)?;
    modules.add_class::<PyPluginServerInterface>(PLUGIN_SERVER_INTERFACE)?;
    modules.export(SERVER_INTERFACE, "mcdreforged.api.types", &["ServerInterface"], true)?;
    modules.export(PLUGIN_SERVER_INTERFACE, "mcdreforged.api.types", &["PluginServerInterface"], true)?;
    Ok(())
}
