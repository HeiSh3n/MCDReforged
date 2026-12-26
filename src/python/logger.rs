//! The logger for python. Port of the python side of `mcdreforged/logging/`.
//!
//! The logger of python is a `logging.Logger`, like the one of upstream: python code is what uses it.
//! Its records go to the logger of rust, which is what writes to the console and to the log file

use pyo3::prelude::*;

use super::Modules;
use crate::constants::core;
use crate::logging::{self, DebugOption, Level, MCDReforgedLogger, SyncStdout};

const LOGGER: &str = "mcdreforged.logging.logger";
const STREAM_HANDLER: &str = "mcdreforged.logging.stream_handler";

#[pyfunction]
#[pyo3(name = "_emit")]
fn emit(py: Python<'_>, plugin_id: Option<String>, level: i64, message: String, thread_name: String) {
    let logger = match &plugin_id {
        Some(plugin_id) => MCDReforgedLogger::for_plugin(plugin_id),
        None => MCDReforgedLogger::get(),
    };
    let level = Level::from_number(level);
    // the console might be what another thread that waits for python holds
    py.detach(|| logger.log_as_thread(level, &message, &thread_name));
}

#[pyfunction]
#[pyo3(name = "_should_log_debug")]
fn should_log_debug(option: Option<&Bound<'_, PyAny>>) -> PyResult<bool> {
    let option = match option {
        Some(option) => DebugOption::from_name(&option.str()?.to_string().to_lowercase()),
        None => None,
    };
    Ok(logging::should_log_debug(option))
}

#[pyfunction]
#[pyo3(name = "_write_stdout")]
fn write_stdout(py: Python<'_>, text: String) {
    py.detach(|| SyncStdout::write_direct(&text));
}

/// The logger of python: the one of the plugin, or the one of MCDR
pub fn logger_to_py<'py>(py: Python<'py>, plugin_id: Option<&str>) -> PyResult<Bound<'py, PyAny>> {
    py.import(LOGGER)?.getattr("MCDReforgedLogger")?.call_method1("get", (plugin_id,))
}

/// The logger of rust for what gets a logger of python: the one of the plugin if it is a logger of MCDR
pub fn logger_from_py(logger: &Bound<'_, PyAny>) -> MCDReforgedLogger {
    let plugin_id = logger.getattr("console_handler").and_then(|handler| handler.getattr("plugin_id"));
    match plugin_id.and_then(|plugin_id| plugin_id.extract::<Option<String>>()) {
        Ok(Some(plugin_id)) => MCDReforgedLogger::for_plugin(&plugin_id),
        _ => MCDReforgedLogger::get(),
    }
}

pub fn register(modules: &Modules<'_>) -> PyResult<()> {
    let module = modules.module(LOGGER)?;
    module.add_function(wrap_pyfunction!(emit, &module)?)?;
    module.add_function(wrap_pyfunction!(should_log_debug, &module)?)?;
    modules.add(LOGGER, "_NAME_SHORT", core::NAME_SHORT)?;
    modules.add(LOGGER, "_PACKAGE_NAME", core::PACKAGE_NAME)?;
    modules.run(LOGGER, include_str!("prelude/logger.py"))?;

    let module = modules.module(STREAM_HANDLER)?;
    module.add_function(wrap_pyfunction!(write_stdout, &module)?)?;
    modules.run(STREAM_HANDLER, include_str!("prelude/logger_stream_handler.py"))?;

    modules.export(LOGGER, "mcdreforged.api.types", &["MCDReforgedLogger"], true)?;
    modules.export(STREAM_HANDLER, "mcdreforged.api.types", &["SyncStdoutStreamHandler"], true)?;
    Ok(())
}
