//! The python runtime of MCDR: what makes the plugins, the custom handlers and the custom info reactors out of python code.
//! It is the python side of [`PluginRuntime`]

use std::ffi::CString;
use std::path::{Path, PathBuf};
use std::sync::Arc;

use pyo3::exceptions::PyTypeError;
use pyo3::prelude::*;
use pyo3::sync::PyOnceLock;
use pyo3::types::{PyModule, PyType};

use super::handler::{PyServerHandler, PythonServerHandler};
use super::info::shared_info_to_py;
use super::plugin::PythonPlugin;
use super::server_interface::server_interface_to_py;
use super::{event_loop, PythonError};
use crate::handler::ServerHandler;
use crate::info_reactor::abstract_info_reactor::AbstractInfoReactor;
use crate::info_reactor::info::Info;
use crate::logging::MCDReforgedLogger;
use crate::mcdr_server::{MCDReforgedServer, ServerHandle};
use crate::plugin::plugin_manager::PluginManager;
use crate::plugin::plugin_runtime::{PluginRuntime, ThreadStack};
use crate::plugin::types::common::PluginType;
use crate::plugin::types::plugin::{PluginRef, PluginResult, RegularPlugin};
use crate::utils::future::TaskError;

/// The python packages that upstream needs, and so has installed next to it: the names in its `requirements.txt`.
/// This port does not need them, but a plugin may use one of them without naming it in its own requirements
const UPSTREAM_PYTHON_PACKAGES: &[&str] = &[
    "colorama",
    "colorlog",
    "packaging",
    "parse",
    "pathspec",
    "prompt-toolkit",
    "psutil",
    "pydantic",
    "requests",
    "resolvelib",
    "ruamel.yaml",
    "typing-extensions",
    "wcwidth",
];

/// How long the coroutines of the plugins have to finish when MCDR stops, in seconds
const EVENT_LOOP_STOP_TIMEOUT_SEC: f64 = 10.0;

static HELPER: PyOnceLock<Py<PyModule>> = PyOnceLock::new();

/// The python code of the runtime, as a module
pub fn helper(py: Python<'_>) -> PyResult<&Bound<'_, PyModule>> {
    let module = HELPER.get_or_try_init(py, || -> PyResult<Py<PyModule>> {
        let code = CString::new(include_str!("prelude/runtime.py"))?;
        Ok(PyModule::from_code(py, &code, c"mcdreforged_runtime.py", c"mcdreforged_runtime")?.unbind())
    })?;
    Ok(module.bind(py))
}

// ------------------------------------------------
//                  Plugin context
// ------------------------------------------------

/// The plugin that python works for, as what the context variable of python has
#[pyclass(frozen)]
struct PluginContext {
    plugin: PluginRef,
}

/// The plugin that the current thread works for, or that the current task of the event loop works for.
///
/// Rust knows the plugin of the thread, which is not enough for python: a coroutine runs in the thread of the event loop,
/// among the coroutines of other plugins. So python has a context variable for it, like upstream does
pub fn current_plugin(py: Python<'_>) -> Option<PluginRef> {
    if let Some(plugin) = PluginManager::get_plugin_in_current_context() {
        return Some(plugin);
    }
    let value = helper(py).ok()?.getattr("current_plugin").ok()?.call_method0("get").ok()?;
    Some(value.cast::<PluginContext>().ok()?.get().plugin.clone())
}

/// Python does not know the threads that rust made, and calls them `Dummy-1` and so on.
/// Tell it the name that the thread has here, like `TaskExecutor`.
///
/// It is to be done each time that the thread comes to python: python forgets the thread when the thread leaves
pub fn name_thread(py: Python<'_>) {
    static THREADING: PyOnceLock<(Py<PyAny>, Py<PyAny>)> = PyOnceLock::new();
    if matches!(std::thread::current().name(), None | Some("main")) {
        return; // a thread that python made, or the one that python has as the main thread
    }
    let rename = || -> PyResult<()> {
        let (current_thread, dummy_thread_class) = THREADING.get_or_try_init(py, || -> PyResult<_> {
            let threading = py.import("threading")?;
            Ok((threading.getattr("current_thread")?.unbind(), threading.getattr("_DummyThread")?.unbind()))
        })?;
        let thread = current_thread.bind(py).call0()?;
        if thread.is_instance(dummy_thread_class.bind(py))? {
            thread.setattr("name", crate::logging::current_thread_name())?;
        }
        Ok(())
    };
    let _ = rename();
}

/// While it lives, python knows the plugin that the thread works for. What python starts in the meantime,
/// like a coroutine that it gives to the event loop, works for the plugin as well
pub struct ContextGuard<'py> {
    reset: Option<(Bound<'py, PyAny>, Bound<'py, PyAny>)>,
}

impl<'py> ContextGuard<'py> {
    pub fn enter(py: Python<'py>) -> PyResult<Self> {
        name_thread(py);
        let Some(plugin) = PluginManager::get_plugin_in_current_context() else {
            return Ok(Self { reset: None });
        };
        let variable = helper(py)?.getattr("current_plugin")?;
        let token = variable.call_method1("set", (PluginContext { plugin },))?;
        Ok(Self { reset: Some((variable, token)) })
    }
}

impl Drop for ContextGuard<'_> {
    fn drop(&mut self) {
        if let Some((variable, token)) = self.reset.take() {
            let _ = variable.call_method1("reset", (token,));
        }
    }
}

// ------------------------------------------------
//                   Info reactor
// ------------------------------------------------

/// An info reactor of python, for the core
struct PythonInfoReactor {
    reactor: Py<PyAny>,
    name: String,
}

impl PythonInfoReactor {
    fn call(&self, method: &str) {
        Python::attach(|py| {
            if let Err(error) = self.reactor.bind(py).call_method0(method) {
                MCDReforgedLogger::get()
                    .exception(format!("Error in {method} of info reactor {}", self.name), PythonError(error));
            }
        });
    }
}

impl AbstractInfoReactor for PythonInfoReactor {
    fn name(&self) -> String {
        self.name.clone()
    }

    fn react(&self, info: &Arc<Info>) -> Result<(), TaskError> {
        Python::attach(|py| {
            let react = || -> PyResult<()> {
                self.reactor.bind(py).call_method1("react", (shared_info_to_py(py, info)?,))?;
                Ok(())
            };
            react().map_err(|error| Arc::new(PythonError(error)) as TaskError)
        })
    }

    fn on_server_start(&self) {
        self.call("on_server_start");
    }

    fn on_server_stop(&self) {
        self.call("on_server_stop");
    }
}

// ------------------------------------------------
//                     Runtime
// ------------------------------------------------

/// The python interpreter that is embedded in MCDR, as what the core loads the plugins with
pub struct PythonRuntime {
    python_version: String,
    python_executable: Option<PathBuf>,
    missing_upstream_packages: Vec<String>,
}

impl PythonRuntime {
    /// Start the interpreter, and make it ready for the plugins.
    /// It fails if the interpreter cannot work, like when the standard library of python is not found
    pub fn new() -> Result<Arc<Self>, String> {
        super::initialize()?;
        Python::attach(|py| -> PyResult<Arc<Self>> {
            let helper = helper(py)?;
            let write_stdout = py.import("mcdreforged.logging.stream_handler")?.getattr("_write_stdout")?;
            helper.call_method1("setup", (write_stdout,))?;
            Ok(Arc::new(Self {
                python_version: helper.call_method0("python_version")?.extract()?,
                python_executable: helper.call_method0("python_executable")?.extract()?,
                missing_upstream_packages: helper.call_method1("missing_packages", (UPSTREAM_PYTHON_PACKAGES,))?.extract()?,
            }))
        })
        .map_err(|error| PythonError(error).to_string())
    }
}

impl PythonRuntime {
    /// What to tell the user if python packages that come with upstream are not installed: a plugin may need them
    pub fn missing_upstream_packages_notice(&self) -> Option<String> {
        if self.missing_upstream_packages.is_empty() {
            return None;
        }
        let python = self.python_executable.as_ref().map_or_else(|| "python".to_string(), |path| path.display().to_string());
        let packages = self.missing_upstream_packages.join(" ");
        Some(format!(
            "Python packages that come with the python version of {} are not installed: {packages}. \
             A plugin that uses one of them without naming it in its requirements cannot be loaded. \
             To install them: \"{python}\" -m pip install {packages}",
            crate::constants::core::NAME
        ))
    }
}

fn task_error(error: PyErr) -> TaskError {
    Arc::new(PythonError(error))
}

impl PluginRuntime for PythonRuntime {
    fn python_version(&self) -> String {
        self.python_version.clone()
    }

    fn python_executable(&self) -> Option<PathBuf> {
        self.python_executable.clone()
    }

    fn load_server_handler(&self, class_path: &str) -> Result<Arc<dyn ServerHandler>, TaskError> {
        Python::attach(|py| -> PyResult<Arc<dyn ServerHandler>> {
            let handler = helper(py)?.call_method1("load_class", (class_path,))?.call0()?;
            if !handler.is_instance_of::<PyServerHandler>() {
                return Err(PyTypeError::new_err(format!("Wrong server handler type: {}", handler.get_type())));
            }
            Ok(Arc::new(PythonServerHandler::new(&handler)))
        })
        .map_err(task_error)
    }

    fn load_info_reactor(
        &self,
        class_path: &str,
        mcdr_server: &Arc<MCDReforgedServer>,
    ) -> Result<Arc<dyn AbstractInfoReactor>, TaskError> {
        Python::attach(|py| -> PyResult<Arc<dyn AbstractInfoReactor>> {
            let class = helper(py)?.call_method1("load_class", (class_path,))?;
            let base = py.import("mcdreforged.info_reactor.abstract_info_reactor")?.getattr("AbstractInfoReactor")?;
            let is_reactor_class = match class.cast::<PyType>() {
                Ok(class) => class.is_subclass(&base)?,
                Err(_) => false,
            };
            if !is_reactor_class {
                return Err(PyTypeError::new_err(format!("Wrong reactor class type: {}", class.repr()?)));
            }
            // the internal server object of upstream is not there: the reactor gets the server interface
            let reactor = class.call1((server_interface_to_py(py, &mcdr_server.basic_server_interface)?,))?;
            let name = class.getattr("__name__")?.extract()?;
            Ok(Arc::new(PythonInfoReactor { reactor: reactor.unbind(), name }))
        })
        .map_err(task_error)
    }

    fn thread_stacks(&self) -> Vec<ThreadStack> {
        Python::attach(|py| -> PyResult<Vec<ThreadStack>> {
            name_thread(py);
            let stacks: Vec<(String, u64, bool, Vec<String>)> = helper(py)?.call_method0("thread_stacks")?.extract()?;
            Ok(stacks.into_iter().map(|(name, id, native, lines)| ThreadStack { name, id, native, lines }).collect())
        })
        .unwrap_or_default()
    }

    fn probe_coroutine_executor(&self, callback: Box<dyn FnOnce() + Send>) -> bool {
        Python::attach(|py| event_loop::probe(py, callback)).unwrap_or(false)
    }

    fn stop(&self) {
        Python::attach(|py| {
            if let Err(error) = event_loop::stop(py, EVENT_LOOP_STOP_TIMEOUT_SEC) {
                MCDReforgedLogger::get().exception("Error stopping the event loop of python", PythonError(error));
            }
        });
    }

    fn create_regular_plugin(
        &self,
        mcdr_server: &ServerHandle,
        file_path: &Path,
        plugin_type: PluginType,
    ) -> PluginResult<Arc<dyn RegularPlugin>> {
        Ok(PythonPlugin::create(mcdr_server, file_path, plugin_type)?)
    }
}
