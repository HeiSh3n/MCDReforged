//! `Info` and what is around it for python. Port of the python side of `mcdreforged/info_reactor/`:
//! `info.py`, `server_information.py` and `info_filter.py`

use std::sync::{Arc, RwLock, RwLockReadGuard, RwLockWriteGuard};

use pyo3::exceptions::{PyNotImplementedError, PyTypeError, PyValueError};
use pyo3::prelude::*;
use pyo3::types::{PyBool, PyDict, PyTuple};
use pyo3::IntoPyObjectExt;

use super::command_source::source_to_py;
use super::convert::represent;
use super::exception::{IllegalCallError, IllegalStateError};
use super::server_interface::server_interface_to_py;
use super::{Modules, PythonError};
use crate::info_reactor::info::{Info, InfoActionFlag, InfoSource};
use crate::info_reactor::info_filter::InfoFilter;
use crate::info_reactor::server_information::ServerInformation;
use crate::logging::MCDReforgedLogger;

const INFO: &str = "mcdreforged.info_reactor.info";
const INFO_FILTER: &str = "mcdreforged.info_reactor.info_filter";
const SERVER_INFORMATION: &str = "mcdreforged.info_reactor.server_information";

fn info_source_to_py(py: Python<'_>, source: InfoSource) -> PyResult<Bound<'_, PyAny>> {
    py.import(INFO)?.getattr("InfoSource")?.call1((source as i64,))
}

fn info_source_from_py(obj: &Bound<'_, PyAny>) -> PyResult<InfoSource> {
    match obj.extract::<i64>() {
        Ok(0) => Ok(InfoSource::Server),
        Ok(1) => Ok(InfoSource::Console),
        _ => Err(PyValueError::new_err(format!("{} is not a valid InfoSource", obj.repr()?))),
    }
}

fn action_flag_to_py(py: Python<'_>, flag: InfoActionFlag) -> PyResult<Bound<'_, PyAny>> {
    py.import(INFO)?.getattr("InfoActionFlag")?.call1((flag.bits(),))
}

fn action_flag_from_py(obj: &Bound<'_, PyAny>) -> PyResult<InfoActionFlag> {
    let value = obj.getattr("value").and_then(|value| value.extract::<u8>());
    value.map(InfoActionFlag::from_bits).map_err(|_| PyTypeError::new_err("action_flag should be an InfoActionFlag"))
}

/// An :class:`Info` instance contains the parsed result from the server or from the console
#[pyclass(name = "Info", module = "mcdreforged.info_reactor.info", frozen, dict)]
pub struct PyInfo {
    /// What python reads and changes. It has the action flag of the info that MCDR processes, if there is one
    fields: RwLock<Info>,
    /// The info that MCDR processes
    shared: Option<Arc<Info>>,
}

impl PyInfo {
    /// For an info that is not processed by MCDR yet, like what a handler makes
    pub fn new(info: Info) -> Self {
        Self { fields: RwLock::new(info), shared: None }
    }

    /// For an info that MCDR processes. What a plugin does to its action flag is what MCDR sees
    pub fn shared(info: &Arc<Info>) -> Self {
        Self { fields: RwLock::new(info.detached_copy()), shared: Some(info.clone()) }
    }

    fn read(&self) -> RwLockReadGuard<'_, Info> {
        self.fields.read().unwrap_or_else(|poisoned| poisoned.into_inner())
    }

    fn write(&self) -> RwLockWriteGuard<'_, Info> {
        self.fields.write().unwrap_or_else(|poisoned| poisoned.into_inner())
    }

    /// The info as python has it now, with its own action flag
    pub fn to_info(&self) -> Info {
        self.read().clone()
    }

    fn finalized(&self) -> PyResult<&Arc<Info>> {
        self.shared.as_ref().ok_or_else(|| {
            IllegalStateError::new_err("This info instance has not been finalized, the API you called is not available yet")
        })
    }
}

#[pymethods]
impl PyInfo {
    #[new]
    #[pyo3(signature = (source, raw_content, id=None, hour=None, min=None, sec=None, content=None, player=None, logging_level=None, action_flag=None))]
    #[allow(clippy::too_many_arguments)]
    fn py_new(
        source: &Bound<'_, PyAny>,
        raw_content: String,
        id: Option<u64>,
        hour: Option<i64>,
        min: Option<i64>,
        sec: Option<i64>,
        content: Option<String>,
        player: Option<String>,
        logging_level: Option<String>,
        action_flag: Option<&Bound<'_, PyAny>>,
    ) -> PyResult<Self> {
        let mut info = Info::new(info_source_from_py(source)?, raw_content);
        if let Some(id) = id {
            info.id = id;
        }
        (info.hour, info.min, info.sec) = (hour, min, sec);
        (info.content, info.player, info.logging_level) = (content, player, logging_level);
        if let Some(action_flag) = action_flag {
            info.action_flag.set(action_flag_from_py(action_flag)?);
        }
        Ok(Self::new(info))
    }

    /// The type of the info: from the server, or from the console
    #[getter]
    fn source<'py>(&self, py: Python<'py>) -> PyResult<Bound<'py, PyAny>> {
        info_source_to_py(py, self.read().source)
    }

    #[setter]
    fn set_source(&self, source: &Bound<'_, PyAny>) -> PyResult<()> {
        self.write().source = info_source_from_py(source)?;
        Ok(())
    }

    /// Very raw unparsed content from the server stdout / stderr. It's also the content to be echoed to the console stdout
    #[getter]
    fn raw_content(&self) -> String {
        self.read().raw_content.clone()
    }

    #[setter]
    fn set_raw_content(&self, raw_content: String) {
        self.write().raw_content = raw_content;
    }

    /// A monotonously increasing unique id
    #[getter]
    fn id(&self) -> u64 {
        self.read().id
    }

    #[setter]
    fn set_id(&self, id: u64) {
        self.write().id = id;
    }

    /// Time information from the parsed text - hour
    #[getter]
    fn hour(&self) -> Option<i64> {
        self.read().hour
    }

    #[setter]
    fn set_hour(&self, hour: Option<i64>) {
        self.write().hour = hour;
    }

    /// Time information from the parsed text - minute
    #[getter]
    fn min(&self) -> Option<i64> {
        self.read().min
    }

    #[setter]
    fn set_min(&self, min: Option<i64>) {
        self.write().min = min;
    }

    /// Time information from the parsed text - second
    #[getter]
    fn sec(&self) -> Option<i64> {
        self.read().sec
    }

    #[setter]
    fn set_sec(&self, sec: Option<i64>) {
        self.write().sec = sec;
    }

    /// The parsed message text. If the text is sent by a player it will be what the player said.
    /// Otherwise it will be the content that removes stuffs like timestamp or thread name
    #[getter]
    fn content(&self) -> Option<String> {
        self.read().content.clone()
    }

    #[setter]
    fn set_content(&self, content: Option<String>) {
        self.write().content = content;
    }

    /// The name of the player. If it's not sent by a player the value will be None
    #[getter]
    fn player(&self) -> Option<String> {
        self.read().player.clone()
    }

    #[setter]
    fn set_player(&self, player: Option<String>) {
        self.write().player = player;
    }

    /// The logging level of the server's output, such as ``"INFO"`` or ``"WARN"``
    #[getter]
    fn logging_level(&self) -> Option<String> {
        self.read().logging_level.clone()
    }

    #[setter]
    fn set_logging_level(&self, logging_level: Option<String>) {
        self.write().logging_level = logging_level;
    }

    /// A flag variable controlling what actions MCDR will do next with this Info object
    #[getter]
    fn action_flag<'py>(&self, py: Python<'py>) -> PyResult<Bound<'py, PyAny>> {
        action_flag_to_py(py, self.read().action_flag.get())
    }

    #[setter]
    fn set_action_flag(&self, action_flag: &Bound<'_, PyAny>) -> PyResult<()> {
        self.read().action_flag.set(action_flag_from_py(action_flag)?);
        Ok(())
    }

    /// If the source of the info is from the console
    #[getter]
    fn is_from_console(&self) -> bool {
        self.read().is_from_console()
    }

    /// If the source of the info is from the server
    #[getter]
    fn is_from_server(&self) -> bool {
        self.read().is_from_server()
    }

    /// If the source is from a player in the server
    #[getter]
    fn is_player(&self) -> bool {
        self.read().is_player()
    }

    /// If the source is from a user, i.e. if the source is from the console or from a player in the server
    #[getter]
    fn is_user(&self) -> bool {
        self.read().is_user()
    }

    /// Return the server interface instance
    fn get_server(&self, py: Python<'_>) -> PyResult<Py<PyAny>> {
        match self.finalized()?.get_server() {
            Some(server_interface) => server_interface_to_py(py, &server_interface),
            None => Err(IllegalStateError::new_err("MCDR is not running")),
        }
    }

    /// Extract a command source object from this object:
    ///
    /// * :class:`ConsoleCommandSource` if this info is from console
    /// * :class:`PlayerCommandSource` if this info is from a player in the server
    /// * Otherwise: return None
    fn get_command_source(&self, py: Python<'_>) -> PyResult<Option<Py<PyAny>>> {
        self.finalized()?.get_command_source().map(|source| source_to_py(py, source)).transpose()
    }

    /// The same to method :meth:`get_command_source`, but it raises a :class:`IllegalCallError` if it can't extract a command source
    fn to_command_source(&self, py: Python<'_>) -> PyResult<Py<PyAny>> {
        self.get_command_source(py)?.ok_or_else(|| IllegalCallError::new_err(""))
    }

    /// Representing if MCDR should send the content to the standard input stream of the server
    /// if this info is input from the console
    fn should_send_to_server(&self) -> bool {
        self.read().should_send_to_server()
    }

    /// Prevent this info from being sent to the standard input stream of the server
    fn cancel_send_to_server(&self) {
        self.read().cancel_send_to_server();
    }

    fn __eq__(slf: &Bound<'_, Self>, other: &Bound<'_, PyAny>) -> bool {
        if slf.as_any().is(other) {
            return true;
        }
        let Ok(other) = other.cast::<PyInfo>() else {
            return false;
        };
        slf.get().to_info() == other.get().to_info()
    }

    fn __repr__(slf: &Bound<'_, Self>) -> PyResult<String> {
        let py = slf.py();
        let info = slf.get().to_info();
        let fields = [
            ("source", info_source_to_py(py, info.source)?),
            ("raw_content", info.raw_content.into_bound_py_any(py)?),
            ("id", info.id.into_bound_py_any(py)?),
            ("hour", info.hour.into_bound_py_any(py)?),
            ("min", info.min.into_bound_py_any(py)?),
            ("sec", info.sec.into_bound_py_any(py)?),
            ("content", info.content.into_bound_py_any(py)?),
            ("player", info.player.into_bound_py_any(py)?),
            ("logging_level", info.logging_level.into_bound_py_any(py)?),
            ("action_flag", action_flag_to_py(py, info.action_flag.get())?),
        ];
        represent(slf.as_any(), &fields)
    }
}

/// The python object of an info that is not processed by MCDR yet
pub fn info_to_py(py: Python<'_>, info: Info) -> PyResult<Py<PyAny>> {
    Ok(Py::new(py, PyInfo::new(info))?.into_any())
}

/// The python object of an info that MCDR processes
pub fn shared_info_to_py(py: Python<'_>, info: &Arc<Info>) -> PyResult<Py<PyAny>> {
    Ok(Py::new(py, PyInfo::shared(info))?.into_any())
}

/// The info of the python object, as python has it now
pub fn info_from_py(obj: &Bound<'_, PyAny>) -> PyResult<Info> {
    match obj.cast::<PyInfo>() {
        Ok(info) => Ok(info.get().to_info()),
        Err(_) => Err(PyTypeError::new_err(format!("an Info object is needed, not {}", obj.repr()?))),
    }
}

// ------------------------------------------------
//                Server information
// ------------------------------------------------

/// Information of the current server, inferred from the output of the server
#[pyclass(name = "ServerInformation", module = "mcdreforged.info_reactor.server_information", subclass, dict)]
#[derive(Clone, Default)]
pub struct PyServerInformation {
    /// Server version name, e.g. ``"1.15.2"``, ``"1.17 Release Candidate 1"``
    #[pyo3(get, set)]
    version: Option<String>,
    /// Server IP address, e.g. ``"127.0.0.1"``
    #[pyo3(get, set)]
    ip: Option<String>,
    /// Server port, e.g. ``25565``
    #[pyo3(get, set)]
    port: Option<u32>,
}

#[pymethods]
impl PyServerInformation {
    #[new]
    #[pyo3(signature = (*_args, **_kwargs))]
    fn py_new(_args: &Bound<'_, PyTuple>, _kwargs: Option<&Bound<'_, PyDict>>) -> Self {
        Self::default()
    }

    fn clear(&mut self) {
        *self = Self::default();
    }

    fn copy(&self) -> Self {
        self.clone()
    }

    fn __getstate__(&self) -> (Option<String>, Option<String>, Option<u32>) {
        (self.version.clone(), self.ip.clone(), self.port)
    }

    fn __setstate__(&mut self, state: (Option<String>, Option<String>, Option<u32>)) {
        (self.version, self.ip, self.port) = state;
    }

    fn __repr__(slf: &Bound<'_, Self>) -> PyResult<String> {
        let py = slf.py();
        let this = slf.borrow().clone();
        let fields = [
            ("version", this.version.into_bound_py_any(py)?),
            ("ip", this.ip.into_bound_py_any(py)?),
            ("port", this.port.into_bound_py_any(py)?),
        ];
        represent(slf.as_any(), &fields)
    }
}

pub fn server_information_to_py(py: Python<'_>, information: &ServerInformation) -> PyResult<Py<PyAny>> {
    let information = information.clone();
    let information = PyServerInformation { version: information.version, ip: information.ip, port: information.port };
    Ok(Py::new(py, information)?.into_any())
}

/// The server information of the python object: whatever has what a server information has
pub fn server_information_from_py(obj: &Bound<'_, PyAny>) -> PyResult<ServerInformation> {
    Ok(ServerInformation {
        version: obj.getattr("version")?.extract()?,
        ip: obj.getattr("ip")?.extract()?,
        port: obj.getattr("port")?.extract()?,
    })
}

// ------------------------------------------------
//                    Info filter
// ------------------------------------------------

/// The base class of the info filters of plugins
#[pyclass(name = "InfoFilter", module = "mcdreforged.info_reactor.info_filter", subclass)]
pub struct PyInfoFilter;

#[pymethods]
impl PyInfoFilter {
    #[new]
    #[pyo3(signature = (*_args, **_kwargs))]
    fn py_new(_args: &Bound<'_, PyTuple>, _kwargs: Option<&Bound<'_, PyDict>>) -> Self {
        Self
    }

    /// Filter an info object from the server output, check if it should be discarded
    ///
    /// :param info: The info object, which is parsed from server output, to check
    /// :return: False: discard the info object; other: do nothing
    fn filter_server_info(&self, _info: &Bound<'_, PyAny>) -> PyResult<Option<bool>> {
        Err(PyNotImplementedError::new_err(""))
    }
}

/// The info filter of a plugin, which is a python object
pub struct PythonInfoFilter {
    object: Py<PyAny>,
}

impl PythonInfoFilter {
    pub fn new(object: &Bound<'_, PyAny>) -> Self {
        Self { object: object.clone().unbind() }
    }
}

impl InfoFilter for PythonInfoFilter {
    fn filter_server_info(&self, info: &Info) -> Option<bool> {
        Python::attach(|py| {
            // the filter gets the action flag of the info itself, to tell what MCDR does with the info
            let filter = || -> PyResult<Option<bool>> {
                let info = info_to_py(py, info.detached_copy())?;
                let result = self.object.bind(py).call_method1("filter_server_info", (info,))?;
                Ok(result.cast::<PyBool>().ok().map(|result| result.is_true()))
            };
            filter().unwrap_or_else(|error| {
                MCDReforgedLogger::get().exception("Error when filtering a server info", PythonError(error));
                None
            })
        })
    }

    fn repr(&self) -> String {
        Python::attach(|py| self.object.bind(py).repr().map(|text| text.to_string())).unwrap_or_else(|_| "?".to_string())
    }
}

pub fn register(modules: &Modules<'_>) -> PyResult<()> {
    modules.run(INFO, include_str!("prelude/info_enums.py"))?;
    modules.add_class::<PyInfo>(INFO)?;
    modules.add_class::<PyServerInformation>(SERVER_INFORMATION)?;
    modules.add_class::<PyInfoFilter>(INFO_FILTER)?;
    modules.export(INFO, "mcdreforged.api.types", &["Info", "InfoSource", "InfoActionFlag"], true)?;
    modules.export(INFO_FILTER, "mcdreforged.api.types", &["InfoFilter"], true)?;
    modules.export(SERVER_INFORMATION, "mcdreforged.api.types", &["ServerInformation"], true)?;
    Ok(())
}
