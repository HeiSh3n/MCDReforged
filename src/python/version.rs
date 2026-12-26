//! The versions and the version requirements for python. Port of the python side of `mcdreforged/plugin/meta/version.py`.

use std::collections::hash_map::DefaultHasher;
use std::hash::{Hash, Hasher};

use pyo3::basic::CompareOp;
use pyo3::exceptions::{PyTypeError, PyValueError};
use pyo3::prelude::*;
use pyo3::types::{PyString, PyTuple};

use super::convert::type_name;
use super::Modules;
use crate::plugin::meta::version::{self as version, Criterion, ExtraElement, Version, VersionRequirement};

const VERSION: &str = "mcdreforged.plugin.meta.version";

pyo3::create_exception!(mcdreforged.plugin.meta.version, VersionParsingError, PyValueError);

fn parsing_err(error: version::VersionParsingError) -> PyErr {
    VersionParsingError::new_err(error.0)
}

/// The pre-release part or the build part of a version
#[pyclass(name = "_ExtraElement", module = "mcdreforged.plugin.meta.version", frozen)]
pub struct PyExtraElement {
    inner: ExtraElement,
}

#[pymethods]
impl PyExtraElement {
    #[getter]
    fn body(&self) -> &str {
        &self.inner.body
    }

    #[getter]
    fn num(&self) -> Option<i128> {
        self.inner.num
    }

    fn __str__(&self) -> String {
        self.inner.to_string()
    }

    fn __lt__(&self, other: &Bound<'_, PyAny>) -> PyResult<bool> {
        let Ok(other) = other.cast::<PyExtraElement>() else {
            return Err(PyTypeError::new_err(""));
        };
        Ok(self.inner.lt(&other.get().inner))
    }

    fn __hash__(&self) -> u64 {
        let mut hasher = DefaultHasher::new();
        (&self.inner.body, self.inner.num).hash(&mut hasher);
        hasher.finish()
    }
}

/// A version container that stores semver like version string
#[pyclass(name = "Version", module = "mcdreforged.plugin.meta.version", frozen, subclass)]
pub struct PyVersion {
    pub inner: Version,
}

#[pymethods]
impl PyVersion {
    #[classattr]
    const WILDCARDS: (&'static str, &'static str, &'static str) = ("*", "x", "X");

    #[classattr]
    const WILDCARD: i64 = Version::WILDCARD;

    #[new]
    #[pyo3(signature = (version_str, *, allow_wildcard=true))]
    fn py_new(version_str: &Bound<'_, PyAny>, allow_wildcard: bool) -> PyResult<Self> {
        let Ok(version_str) = version_str.cast::<PyString>() else {
            return Err(VersionParsingError::new_err("Invalid input version string"));
        };
        Ok(Self { inner: Version::parse(&version_str.to_string(), allow_wildcard).map_err(parsing_err)? })
    }

    #[getter]
    fn component<'py>(&self, py: Python<'py>) -> PyResult<Bound<'py, PyTuple>> {
        PyTuple::new(py, &self.inner.component)
    }

    #[getter]
    fn has_wildcard(&self) -> bool {
        self.inner.has_wildcard
    }

    #[getter]
    fn pre(&self) -> Option<PyExtraElement> {
        self.inner.pre.clone().map(|inner| PyExtraElement { inner })
    }

    #[getter]
    fn build(&self) -> Option<PyExtraElement> {
        self.inner.build.clone().map(|inner| PyExtraElement { inner })
    }

    fn __str__(&self) -> String {
        self.inner.to_string()
    }

    fn __repr__(slf: &Bound<'_, Self>) -> String {
        format!("{}({})", type_name(slf.as_any()), crate::utils::pyformat::repr_str(&slf.get().inner.to_string()))
    }

    fn __getitem__(&self, index: usize) -> i64 {
        self.inner.get(index)
    }

    fn __richcmp__(&self, other: &Bound<'_, PyAny>, op: CompareOp) -> PyResult<bool> {
        let Ok(other) = other.cast::<PyVersion>() else {
            return match op {
                CompareOp::Eq => Ok(false),
                CompareOp::Ne => Ok(true),
                _ => Err(PyTypeError::new_err(format!("Cannot compare between instances of Version and {}", type_name(other)))),
            };
        };
        let (a, b) = (&self.inner, &other.get().inner);
        Ok(match op {
            CompareOp::Lt => a.lt(b),
            CompareOp::Le => a == b || a.lt(b),
            CompareOp::Eq => a == b,
            CompareOp::Ne => a != b,
            CompareOp::Gt => b.lt(a),
            CompareOp::Ge => b == a || b.lt(a),
        })
    }

    /// -1, 0 or 1: if it is less than, the same as, or greater than the other one
    fn compare_to(&self, other: &Bound<'_, PyAny>) -> PyResult<i32> {
        if self.__richcmp__(other, CompareOp::Lt)? {
            Ok(-1)
        } else if self.__richcmp__(other, CompareOp::Gt)? {
            Ok(1)
        } else {
            Ok(0)
        }
    }

    fn __hash__(&self) -> u64 {
        let mut hasher = DefaultHasher::new();
        self.inner.to_string().hash(&mut hasher);
        hasher.finish()
    }
}

/// The version of the object, which is a version, or the text of one
pub fn version_from_py(obj: &Bound<'_, PyAny>) -> PyResult<Version> {
    match obj.cast::<PyVersion>() {
        Ok(version) => Ok(version.get().inner.clone()),
        Err(_) => Version::new(&obj.extract::<String>()?).map_err(parsing_err),
    }
}

/// One of the criterions of a version requirement
#[pyclass(name = "Criterion", module = "mcdreforged.plugin.meta.version", frozen)]
pub struct PyCriterion {
    inner: Criterion,
}

#[pymethods]
impl PyCriterion {
    #[getter]
    fn opt(&self) -> String {
        self.inner.opt.to_string()
    }

    #[getter]
    fn base_version(&self) -> PyVersion {
        PyVersion { inner: self.inner.base_version.clone() }
    }

    #[getter]
    fn is_default(&self) -> bool {
        self.inner.is_default
    }

    fn test(&self, target: &Bound<'_, PyAny>) -> PyResult<bool> {
        Ok(self.inner.test(&version_from_py(target)?))
    }

    fn __str__(&self) -> String {
        self.inner.to_string()
    }
}

/// A version requirement tester
#[pyclass(name = "VersionRequirement", module = "mcdreforged.plugin.meta.version", frozen, subclass)]
pub struct PyVersionRequirement {
    pub inner: VersionRequirement,
}

#[pymethods]
impl PyVersionRequirement {
    #[new]
    fn py_new(requirements: &Bound<'_, PyAny>) -> PyResult<Self> {
        let Ok(text) = requirements.cast::<PyString>() else {
            let message = format!("Requirements should be a str, not {}", type_name(requirements));
            return Err(VersionParsingError::new_err(message));
        };
        Ok(Self { inner: VersionRequirement::new(&text.to_string()).map_err(parsing_err)? })
    }

    #[getter]
    fn criterions(&self) -> Vec<PyCriterion> {
        self.inner.criterions.iter().map(|criterion| PyCriterion { inner: criterion.clone() }).collect()
    }

    fn has_criterion(&self) -> bool {
        self.inner.has_criterion()
    }

    /// If the version, or the version of the text, fits the requirement
    fn accept(&self, version: &Bound<'_, PyAny>) -> PyResult<bool> {
        Ok(self.inner.accept(&version_from_py(version)?))
    }

    fn __str__(&self) -> String {
        self.inner.to_string()
    }

    fn __repr__(slf: &Bound<'_, Self>) -> String {
        format!("{}({})", type_name(slf.as_any()), crate::utils::pyformat::repr_str(&slf.get().inner.to_string()))
    }

    fn __hash__(&self) -> u64 {
        let mut hasher = DefaultHasher::new();
        self.inner.to_string().hash(&mut hasher);
        hasher.finish()
    }

    fn __eq__(&self, other: &Bound<'_, PyAny>) -> bool {
        other.cast::<PyVersionRequirement>().is_ok_and(|other| {
            let (a, b) = (&self.inner.criterions, &other.get().inner.criterions);
            a.len() == b.len()
                && a.iter()
                    .zip(b)
                    .all(|(a, b)| a.opt == b.opt && a.base_version == b.base_version && a.is_default == b.is_default)
        })
    }
}

pub fn register(modules: &Modules<'_>) -> PyResult<()> {
    let py = modules.py();
    modules.add_class::<PyExtraElement>(VERSION)?;
    modules.add_class::<PyVersion>(VERSION)?;
    modules.add_class::<PyCriterion>(VERSION)?;
    modules.add_class::<PyVersionRequirement>(VERSION)?;
    modules.add(VERSION, "VersionParsingError", py.get_type::<VersionParsingError>())?;
    modules.add(VERSION, "DEFAULT_CRITERION_OPERATOR", version::DEFAULT_CRITERION_OPERATOR)?;
    modules.add(
        VERSION,
        "__all__",
        vec!["Version", "VersionRequirement", "VersionParsingError", "Criterion", "DEFAULT_CRITERION_OPERATOR"],
    )?;
    modules.export(VERSION, "mcdreforged.api.types", &["Version", "VersionRequirement"], true)?;
    Ok(())
}
