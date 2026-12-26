//! The python side of MCDR: the interpreter that the plugins run on, and the `mcdreforged` module that they import.
//!
//! Upstream is a python package, so its plugins import its classes. Here the classes are made of the rust ones,
//! and are put into modules with the names of the upstream ones

use std::ffi::CString;
use std::fmt;
use std::sync::OnceLock;

use pyo3::prelude::*;
use pyo3::types::{PyDict, PyList, PyModule};
use pyo3::PyClass;

use crate::constants::core;

pub mod command;
pub mod command_source;
pub mod convert;
pub mod event_loop;
pub mod exception;
pub mod handler;
pub mod info;
pub mod logger;
pub mod plugin;
pub mod rcon;
pub mod rtext;
pub mod runtime;
pub mod serializer;
pub mod server_interface;
pub mod types;
pub mod version;

/// An exception of python, as an error of rust. It shows with its traceback
#[derive(Debug)]
pub struct PythonError(pub PyErr);

impl fmt::Display for PythonError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        let text = Python::attach(|py| {
            let value = self.0.value(py);
            let format = || -> PyResult<String> {
                // the traceback is taken from the error: before python 3.12 the exception object may not have it
                let args = (value.get_type(), value, self.0.traceback(py));
                let lines: Vec<String> = py.import("traceback")?.call_method1("format_exception", args)?.extract()?;
                Ok(lines.concat())
            };
            format().unwrap_or_else(|_| self.0.to_string())
        });
        f.write_str(text.trim_end())
    }
}

impl std::error::Error for PythonError {}

/// The modules that are being made, by their names
pub struct Modules<'py> {
    py: Python<'py>,
    sys_modules: Bound<'py, PyDict>,
}

impl<'py> Modules<'py> {
    pub fn py(&self) -> Python<'py> {
        self.py
    }

    /// The module with the name, like `mcdreforged.api.rtext`. It gets created with its parents if it is not there
    pub fn module(&self, name: &str) -> PyResult<Bound<'py, PyModule>> {
        if let Some(module) = self.sys_modules.get_item(name)? {
            return Ok(module.cast_into()?);
        }
        let module = PyModule::new(self.py, name)?;
        // a package, with nothing to find in the file system
        module.setattr("__path__", PyList::empty(self.py))?;
        self.sys_modules.set_item(name, &module)?;
        if let Some((parent, child)) = name.rsplit_once('.') {
            self.module(parent)?.setattr(child, &module)?;
        }
        Ok(module)
    }

    /// Put the value into the module
    pub fn add(&self, module: &str, name: &str, value: impl IntoPyObject<'py>) -> PyResult<()> {
        self.module(module)?.setattr(name, value)
    }

    /// Put the class into the module
    pub fn add_class<T: PyClass>(&self, module: &str) -> PyResult<()> {
        self.module(module)?.add_class::<T>()
    }

    /// Run python code as the code of the module: what it defines is in the module
    pub fn run(&self, module: &str, code: &str) -> PyResult<()> {
        let module = self.module(module)?;
        self.py.run(&CString::new(code)?, Some(&module.dict()), None)
    }

    /// What the module has with the name
    pub fn get(&self, module: &str, name: &str) -> PyResult<Bound<'py, PyAny>> {
        self.module(module)?.getattr(name)
    }

    /// Make the names of a module available in another one as well, and set its `__all__` if asked to
    pub fn export(&self, from: &str, to: &str, names: &[&str], set_all: bool) -> PyResult<()> {
        let (from, to) = (self.module(from)?, self.module(to)?);
        for name in names {
            to.setattr(*name, from.getattr(*name)?)?;
        }
        if set_all {
            let all = match to.getattr("__all__") {
                Ok(all) => all.cast_into::<PyList>()?,
                Err(_) => PyList::empty(self.py),
            };
            for name in names {
                all.append(*name)?;
            }
            to.setattr("__all__", all)?;
        }
        Ok(())
    }
}

fn create_modules(py: Python<'_>) -> PyResult<()> {
    let modules = Modules { py, sys_modules: py.import("sys")?.getattr("modules")?.cast_into()? };
    let constants = "mcdreforged.constants.core_constant";
    modules.add(constants, "NAME_SHORT", core::NAME_SHORT)?;
    modules.add(constants, "NAME", core::NAME)?;
    modules.add(constants, "PACKAGE_NAME", core::PACKAGE_NAME)?;
    modules.add(constants, "VERSION", core::VERSION)?;
    modules.add(constants, "VERSION_PYPI", core::VERSION_PYPI)?;
    modules.add(constants, "GITHUB_URL", core::GITHUB_URL)?;

    modules.add("mcdreforged", "__version__", core::VERSION_PYPI)?;

    exception::register(&modules)?;
    rtext::register(&modules)?;
    command_source::register(&modules)?;
    info::register(&modules)?;
    handler::register(&modules)?;
    command::register(&modules)?;
    serializer::register(&modules)?;
    version::register(&modules)?;
    types::register(&modules)?;
    logger::register(&modules)?;
    rcon::register(&modules)?;
    server_interface::register(&modules)?;

    const INFO_REACTOR: &str = "mcdreforged.info_reactor.abstract_info_reactor";
    modules.run(INFO_REACTOR, include_str!("prelude/abstract_info_reactor.py"))?;

    // the decorators are python code: they are about python functions and threads
    const DECORATOR: &str = "mcdreforged.api.decorator";
    const EVENT_LISTENER: &str = "mcdreforged.api.decorator.event_listener";
    modules.export("mcdreforged.plugin.plugin_event", EVENT_LISTENER, &["PluginEvent"], false)?;
    modules.export("mcdreforged.plugin.si.server_interface", EVENT_LISTENER, &["ServerInterface"], false)?;
    modules.run(EVENT_LISTENER, include_str!("prelude/decorator_event_listener.py"))?;
    modules.export(EVENT_LISTENER, DECORATOR, &["event_listener"], true)?;
    modules.run("mcdreforged.api.decorator.new_thread", include_str!("prelude/decorator_new_thread.py"))?;
    modules.run("mcdreforged.api.decorator.spam_proof", include_str!("prelude/decorator_spam_proof.py"))?;
    modules.export("mcdreforged.api.decorator.new_thread", DECORATOR, &["new_thread", "FunctionThread"], true)?;
    modules.export("mcdreforged.api.decorator.spam_proof", DECORATOR, &["spam_proof"], true)?;

    // the module with everything of the api modules, which the top module has as well
    const API_MODULES: &[&str] = &["command", "decorator", "event", "exception", "rcon", "rtext", "types", "utils"];
    for api_module in API_MODULES {
        let api_module = format!("mcdreforged.api.{api_module}");
        let names: Vec<String> = modules.get(&api_module, "__all__")?.extract()?;
        let names: Vec<&str> = names.iter().map(String::as_str).collect();
        modules.export(&api_module, "mcdreforged.api.all", &names, true)?;
        modules.export(&api_module, "mcdreforged", &names, true)?;
    }
    Ok(())
}

/// Start the python interpreter, with the `mcdreforged` module in it. It does it once
pub fn initialize() -> Result<(), String> {
    static RESULT: OnceLock<Result<(), String>> = OnceLock::new();
    RESULT
        .get_or_init(|| {
            Python::initialize();
            Python::attach(|py| create_modules(py).map_err(|error| error.to_string()))
        })
        .clone()
}
