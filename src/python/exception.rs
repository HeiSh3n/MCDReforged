//! The exceptions of `mcdreforged/utils/exception.py` for python

use pyo3::exceptions::{PyException, PyRuntimeError};
use pyo3::prelude::*;

use super::Modules;

const EXCEPTION: &str = "mcdreforged.utils.exception";

pyo3::create_exception!(mcdreforged.utils.exception, ServerStartError, PyRuntimeError);
pyo3::create_exception!(mcdreforged.utils.exception, IllegalCallError, PyRuntimeError);
pyo3::create_exception!(mcdreforged.utils.exception, IllegalStateError, PyRuntimeError);
pyo3::create_exception!(mcdreforged.utils.exception, IllegalPluginStructure, PyException);
pyo3::create_exception!(mcdreforged.utils.exception, BrokenMetadata, PyException);
pyo3::create_exception!(mcdreforged.utils.exception, MetadataNotSet, PyException);
pyo3::create_exception!(mcdreforged.utils.exception, SelfJoinError, PyRuntimeError);

pub fn register(modules: &Modules<'_>) -> PyResult<()> {
    let py = modules.py();
    modules.add(EXCEPTION, "ServerStartError", py.get_type::<ServerStartError>())?;
    modules.add(EXCEPTION, "IllegalCallError", py.get_type::<IllegalCallError>())?;
    modules.add(EXCEPTION, "IllegalStateError", py.get_type::<IllegalStateError>())?;
    modules.add(EXCEPTION, "IllegalPluginStructure", py.get_type::<IllegalPluginStructure>())?;
    modules.add(EXCEPTION, "BrokenMetadata", py.get_type::<BrokenMetadata>())?;
    modules.add(EXCEPTION, "MetadataNotSet", py.get_type::<MetadataNotSet>())?;
    modules.add(EXCEPTION, "SelfJoinError", py.get_type::<SelfJoinError>())?;
    modules.export(EXCEPTION, "mcdreforged.api.exception", &["IllegalCallError", "IllegalStateError"], true)?;
    Ok(())
}
