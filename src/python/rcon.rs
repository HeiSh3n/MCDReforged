//! The rcon client for python. Port of the python side of `mcdreforged/minecraft/rcon/rcon_connection.py`

use std::sync::Arc;

use pyo3::exceptions::{PyException, PyOSError};
use pyo3::prelude::*;
use pyo3::types::PyTuple;

use super::logger::logger_from_py;
use super::Modules;
use crate::minecraft::rcon::rcon_connection::{RconConnection, RconError};

const RCON_CONNECTION: &str = "mcdreforged.minecraft.rcon.rcon_connection";

pyo3::create_exception!(mcdreforged.minecraft.rcon.rcon_connection, RconException, PyException);
pyo3::create_exception!(mcdreforged.minecraft.rcon.rcon_connection, RconAuthenticationFail, RconException);
pyo3::create_exception!(mcdreforged.minecraft.rcon.rcon_connection, RconIncompleteReadError, RconException);

fn rcon_error(error: RconError) -> PyErr {
    match error {
        RconError::AuthenticationFail => RconAuthenticationFail::new_err("RCON authentication failed"),
        RconError::IncompleteRead(message) => RconIncompleteReadError::new_err(message),
        RconError::Io(error) => error.into(),
        error => PyOSError::new_err(error.to_string()),
    }
}

/// The address of a rcon server, and its password
#[pyclass(name = "RconConnectionConfig", module = "mcdreforged.minecraft.rcon.rcon_connection", frozen)]
pub struct PyRconConnectionConfig {
    #[pyo3(get)]
    address: String,
    #[pyo3(get)]
    port: u16,
    #[pyo3(get)]
    password: String,
}

/// A simply rcon client for connect to any Minecraft servers that supports rcon protocol
#[pyclass(name = "RconConnection", module = "mcdreforged.minecraft.rcon.rcon_connection", frozen, subclass, dict)]
pub struct PyRconConnection {
    inner: Arc<RconConnection>,
    /// It's used to output some warning information like failing to receive a packet
    #[pyo3(get)]
    logger: Option<Py<PyAny>>,
}

#[pymethods]
impl PyRconConnection {
    #[classattr]
    const CONNECT_TIMEOUT_SEC: u64 = RconConnection::CONNECT_TIMEOUT_SEC;
    #[classattr]
    const READ_WRITE_TIMEOUT_SEC: u64 = RconConnection::READ_WRITE_TIMEOUT_SEC;
    #[classattr]
    const BUFFER_SIZE: u64 = 4096;

    /// Create a rcon client instance
    ///
    /// :param address: The address of the rcon server
    /// :param port: The port if the rcon server
    /// :param password: The password of the rcon connection
    /// :keyword logger: Optional, an instance of ``logging.Logger``.
    ///     It's used to output some warning information like failing to receive a packet
    #[new]
    #[pyo3(signature = (address, port, password, *, logger=None))]
    fn py_new(address: String, port: u16, password: String, logger: Option<Bound<'_, PyAny>>) -> Self {
        let logger = logger.filter(|logger| !logger.is_none());
        let inner = RconConnection::new(address, port, password, logger.as_ref().map(logger_from_py));
        Self { inner: Arc::new(inner), logger: logger.map(Bound::unbind) }
    }

    #[getter]
    fn config(&self) -> PyRconConnectionConfig {
        let config = self.inner.config.clone();
        PyRconConnectionConfig { address: config.address, port: config.port, password: config.password }
    }

    /// Start a connection to the rcon server and try to log in. If login success it will return True, otherwise False
    fn connect(&self, py: Python<'_>) -> PyResult<bool> {
        let inner = self.inner.clone();
        py.detach(move || inner.connect()).map_err(rcon_error)
    }

    /// Disconnect from the server
    fn disconnect(&self, py: Python<'_>) {
        let inner = self.inner.clone();
        py.detach(move || inner.disconnect());
    }

    /// Send command to the rcon server
    ///
    /// :param command: The command you want to send to the server
    /// :param max_retry_time: The maximum retry time of the operation
    /// :return: The command execution result from the server, or None if *max_retry_time* retries exceeded
    #[pyo3(signature = (command, max_retry_time=3))]
    fn send_command(&self, py: Python<'_>, command: String, max_retry_time: usize) -> Option<String> {
        let inner = self.inner.clone();
        py.detach(move || inner.send_command_with(&command, max_retry_time))
    }

    fn __enter__<'py>(slf: &Bound<'py, Self>) -> PyResult<Bound<'py, Self>> {
        let inner = slf.get().inner.clone();
        slf.py().detach(move || inner.connect_strict()).map_err(rcon_error)?;
        Ok(slf.clone())
    }

    #[pyo3(signature = (*_args))]
    fn __exit__(&self, py: Python<'_>, _args: &Bound<'_, PyTuple>) -> bool {
        self.disconnect(py);
        false
    }
}

pub fn register(modules: &Modules<'_>) -> PyResult<()> {
    let py = modules.py();
    modules.add(RCON_CONNECTION, "RconException", py.get_type::<RconException>())?;
    modules.add(RCON_CONNECTION, "RconAuthenticationFail", py.get_type::<RconAuthenticationFail>())?;
    modules.add(RCON_CONNECTION, "RconIncompleteReadError", py.get_type::<RconIncompleteReadError>())?;
    modules.add_class::<PyRconConnectionConfig>(RCON_CONNECTION)?;
    modules.add_class::<PyRconConnection>(RCON_CONNECTION)?;
    modules.run(RCON_CONNECTION, include_str!("prelude/rcon_async.py"))?;
    modules.export(RCON_CONNECTION, "mcdreforged.api.rcon", &["RconConnection", "AsyncRconConnection"], true)?;
    Ok(())
}
