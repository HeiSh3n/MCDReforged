//! `serialize`, `deserialize` and `Serializable` for python. Port of `mcdreforged/utils/serializer.py`.
//!
//! It is about python objects and their classes only, so it does what upstream does with the python objects themselves

use pyo3::exceptions::{PyIndexError, PyKeyError, PyTypeError, PyValueError};
use pyo3::prelude::*;
use pyo3::sync::PyOnceLock;
use pyo3::types::{PyBool, PyBytes, PyDict, PyFloat, PyInt, PyList, PySet, PyString, PyTuple, PyType};

use super::convert::represent;
use super::Modules;

const SERIALIZER: &str = "mcdreforged.utils.serializer";

/// `typing.get_type_hints(cls)`, which is tried without the globals of the module of the class if it fails with them
fn type_hints<'py>(cls: &Bound<'py, PyAny>) -> PyResult<Bound<'py, PyDict>> {
    let py = cls.py();
    let get_type_hints = py.import("typing")?.getattr("get_type_hints")?;
    match get_type_hints.call1((cls,)) {
        Ok(hints) => Ok(hints.cast_into()?),
        Err(_) => {
            let kwargs = PyDict::new(py);
            kwargs.set_item("globalns", PyDict::new(py))?;
            Ok(get_type_hints.call((cls,), Some(&kwargs))?.cast_into()?)
        }
    }
}

fn is_public(name: &Bound<'_, PyAny>) -> bool {
    !name.extract::<String>().is_ok_and(|name| name.starts_with('_'))
}

fn getattr_opt<'py>(obj: &Bound<'py, PyAny>, name: &Bound<'py, PyAny>) -> PyResult<Option<Bound<'py, PyAny>>> {
    match obj.hasattr(name.cast::<PyString>()?)? {
        true => Ok(Some(obj.getattr(name.cast::<PyString>()?)?)),
        false => Ok(None),
    }
}

// ------------------------------------------------
//                    serialize
// ------------------------------------------------

fn serialize_object<'py>(obj: &Bound<'py, PyAny>) -> PyResult<Bound<'py, PyAny>> {
    let py = obj.py();
    let class = obj.get_type();
    let basic_classes = [py.get_type::<PyBool>(), py.get_type::<PyInt>(), py.get_type::<PyFloat>(), py.get_type::<PyString>()];
    if obj.is_none() || basic_classes.iter().any(|basic| class.is(basic)) {
        return Ok(obj.clone());
    }
    // an object of a class that inherits one of them becomes one of the class itself
    for basic in &basic_classes {
        if obj.is_instance(basic)? {
            return basic.call1((obj,));
        }
    }
    if obj.is_instance_of::<PyList>() || obj.is_instance_of::<PyTuple>() {
        let list = PyList::empty(py);
        for item in obj.try_iter()? {
            list.append(serialize_object(&item?)?)?;
        }
        return Ok(list.into_any());
    }
    if let Ok(dict) = obj.cast::<PyDict>() {
        let result = PyDict::new(py);
        for (key, value) in dict.iter() {
            result.set_item(key, serialize_object(&value)?)?;
        }
        return Ok(result.into_any());
    }
    if class.is_instance(&py.import("enum")?.getattr("EnumMeta")?)? {
        return obj.getattr("name");
    }
    if obj.is_instance(&py.import("re")?.getattr("Pattern")?)? {
        let pattern = obj.getattr("pattern")?;
        if pattern.is_instance_of::<PyString>() {
            return Ok(pattern);
        } else if pattern.is_instance_of::<PyBytes>() {
            return pattern.call_method1("decode", ("utf8",));
        }
        let message = format!("bad pattern property type for the given Pattern object: {}", pattern.get_type());
        return Err(PyTypeError::new_err(message));
    }
    if obj.is_instance(&py.import("uuid")?.getattr("UUID")?)? {
        return Ok(obj.str()?.into_any());
    }

    let attr_dict = || -> PyResult<Bound<'py, PyDict>> {
        let attrs: Bound<'py, PyDict> = obj.getattr("__dict__")?.call_method0("copy")?.cast_into()?;
        // don't serialize protected fields
        for name in attrs.keys().iter() {
            if !is_public(&name) {
                attrs.del_item(name)?;
            }
        }
        if !obj.is_instance_of::<PySerializable>() {
            return Ok(attrs);
        }
        // the fields in the order of the annotation, with the other ones behind them
        let ordered = PyDict::new(py);
        for name in type_hints(class.as_any())?.keys().iter() {
            if let (true, Some(value)) = (is_public(&name), attrs.get_item(&name)?) {
                ordered.set_item(name, value)?;
            }
        }
        for (name, value) in attrs.iter() {
            if !ordered.contains(&name)? {
                ordered.set_item(name, value)?;
            }
        }
        Ok(ordered)
    };
    match attr_dict() {
        Ok(attrs) => serialize_object(attrs.as_any()),
        Err(_) => Err(PyTypeError::new_err(format!("Unsupported input type {class}"))),
    }
}

/// A utility function to serialize any object into a json-like python object
#[pyfunction]
fn serialize<'py>(obj: &Bound<'py, PyAny>) -> PyResult<Bound<'py, PyAny>> {
    serialize_object(obj)
}

// ------------------------------------------------
//                   deserialize
// ------------------------------------------------

/// The keyword arguments of `deserialize`
struct Options<'py> {
    error_at_missing: bool,
    error_at_redundancy: bool,
    missing_callback: Option<Bound<'py, PyAny>>,
    redundancy_callback: Option<Bound<'py, PyAny>>,
}

impl<'py> Options<'py> {
    fn from_kwargs(kwargs: Option<&Bound<'py, PyDict>>) -> PyResult<Self> {
        let mut options =
            Self { error_at_missing: false, error_at_redundancy: false, missing_callback: None, redundancy_callback: None };
        for (key, value) in kwargs.into_iter().flat_map(|kwargs| kwargs.iter()) {
            match key.extract::<String>()?.as_str() {
                "error_at_missing" => options.error_at_missing = value.is_truthy()?,
                "error_at_redundancy" => options.error_at_redundancy = value.is_truthy()?,
                "missing_callback" => options.missing_callback = Some(value).filter(|value| !value.is_none()),
                "redundancy_callback" => options.redundancy_callback = Some(value).filter(|value| !value.is_none()),
                key => return Err(PyTypeError::new_err(format!("deserialize() got an unexpected keyword argument '{key}'"))),
            }
        }
        Ok(options)
    }
}

/// The classes that the deserialization checks for
struct Classes<'py> {
    none: Bound<'py, PyType>,
    /// `bool`, `int`, `float`, `str`, `list`, `dict`
    basic: [Bound<'py, PyType>; 6],
    any: Bound<'py, PyAny>,
    union: Bound<'py, PyAny>,
    literal: Bound<'py, PyAny>,
    enum_meta: Bound<'py, PyAny>,
    pattern: Bound<'py, PyAny>,
    uuid: Bound<'py, PyAny>,
}

impl<'py> Classes<'py> {
    fn new(py: Python<'py>) -> PyResult<Self> {
        let typing = py.import("typing")?;
        Ok(Self {
            none: py.None().into_bound(py).get_type(),
            basic: [
                py.get_type::<PyBool>(),
                py.get_type::<PyInt>(),
                py.get_type::<PyFloat>(),
                py.get_type::<PyString>(),
                py.get_type::<PyList>(),
                py.get_type::<PyDict>(),
            ],
            any: typing.getattr("Any")?,
            union: typing.getattr("Union")?,
            literal: typing.getattr("Literal")?,
            enum_meta: py.import("enum")?.getattr("EnumMeta")?,
            pattern: py.import("re")?.getattr("Pattern")?,
            uuid: py.import("uuid")?.getattr("UUID")?,
        })
    }

    fn float(&self) -> &Bound<'py, PyType> {
        &self.basic[2]
    }

    fn list(&self) -> &Bound<'py, PyType> {
        &self.basic[4]
    }

    fn dict(&self) -> &Bound<'py, PyType> {
        &self.basic[5]
    }
}

fn mismatch<T>(data: &Bound<'_, PyAny>, cls: &Bound<'_, PyAny>, expected: &[&Bound<'_, PyAny>]) -> PyResult<T> {
    let found = data.get_type();
    if expected.len() == 1 && expected[0].is(cls) {
        return Err(PyTypeError::new_err(format!(
            "Mismatched input type: expected class {cls} but found data with class {found}"
        )));
    }
    let classes: Vec<String> = expected.iter().map(|class| class.to_string()).collect();
    Err(PyTypeError::new_err(format!(
        "Mismatched input type: expected class {} (deduced from {cls}) but found data with class {found}",
        classes.join(" or ")
    )))
}

/// The type argument of the generic class, like the `int` of `List[int]`
fn type_arg<'py>(cls: &Bound<'py, PyAny>, index: usize) -> PyResult<Bound<'py, PyAny>> {
    let args = match cls.getattr("__args__") {
        Ok(args) => args,
        Err(_) => return Err(PyIndexError::new_err("tuple index out of range")),
    };
    args.get_item(index)
}

fn is_subclass(cls: &Bound<'_, PyAny>, base: &Bound<'_, PyType>) -> bool {
    cls.cast::<PyType>().is_ok_and(|cls| cls.is_subclass(base).unwrap_or(false))
}

fn deserialize_object<'py>(
    data: &Bound<'py, PyAny>,
    cls: &Bound<'py, PyAny>,
    options: &Options<'py>,
    classes: &Classes<'py>,
) -> PyResult<Bound<'py, PyAny>> {
    let py = data.py();
    // in case None instead of NoneType is passed
    let cls = if cls.is_none() { classes.none.as_any() } else { cls };
    let cls_org = cls.getattr("__origin__").ok().filter(|origin| !origin.is_none());
    let origin_is = |class: &Bound<'py, PyAny>| cls_org.as_ref().is_some_and(|origin| origin.eq(class).unwrap_or(false));
    let origin_inherits = |base: &Bound<'py, PyType>| cls_org.as_ref().is_some_and(|origin| is_subclass(origin, base));
    let is_text = data.is_instance_of::<PyString>();

    // if the target class is Any, then simply return the data
    if cls.is(&classes.any) {
        return Ok(data.clone());
    }

    // Union
    // Unpack Union first since the target class is not confirmed yet
    if origin_is(&classes.union) {
        for possible_cls in cls.getattr("__args__")?.try_iter()? {
            match deserialize_object(data, &possible_cls?, options, classes) {
                Ok(result) => return Ok(result),
                Err(error) if error.is_instance_of::<PyTypeError>(py) || error.is_instance_of::<PyValueError>(py) => {}
                Err(error) => return Err(error),
            }
        }
        let message = format!("Data in type {} cannot match any candidate of target class {cls}", data.get_type());
        return Err(PyTypeError::new_err(message));
    }

    // Element (None, bool, int, float, str, list, dict)
    // For list and dict, since it doesn't have any type hint, we choose to simply return the data
    if cls.is(&classes.none) || classes.basic.iter().any(|basic| cls.is(basic)) {
        if data.get_type().is(cls) {
            return Ok(data.clone());
        }
        // int is ok for float
        if cls.is(classes.float()) {
            if data.is_instance_of::<PyInt>() {
                return classes.float().call1((data,));
            }
            return mismatch(data, cls, &[classes.float().as_any(), classes.basic[1].as_any()]);
        }
        return mismatch(data, cls, &[cls]);
    }

    // Custom class that inherits one of the base class (no generic)
    if classes.basic.iter().any(|basic| is_subclass(cls, basic)) {
        return cls.call1((data,));
    }

    // List (generic with type hint)
    if origin_is(classes.list().as_any()) || origin_inherits(classes.list()) {
        let cls_real =
            cls_org.clone().filter(|origin| origin.is_instance_of::<PyType>()).unwrap_or(classes.list().clone().into_any());
        if !data.is_instance_of::<PyList>() {
            return mismatch(data, cls, &[cls_org.as_ref().unwrap_or(&cls_real)]);
        }
        let element_type = type_arg(cls, 0)?;
        let result = PyList::empty(py);
        for element in data.try_iter()? {
            result.append(deserialize_object(&element?, &element_type, options, classes)?)?;
        }
        return if cls_real.is(classes.list()) { Ok(result.into_any()) } else { cls_real.call1((result,)) };
    }

    // Dict (generic with type hint)
    if origin_is(classes.dict().as_any()) || origin_inherits(classes.dict()) {
        let cls_real =
            cls_org.clone().filter(|origin| origin.is_instance_of::<PyType>()).unwrap_or(classes.dict().clone().into_any());
        let Ok(data_dict) = data.cast::<PyDict>() else {
            return mismatch(data, cls, &[&cls_real]);
        };
        let (key_type, val_type) = (type_arg(cls, 0)?, type_arg(cls, 1)?);
        let result = cls_real.call0()?;
        for (key, value) in data_dict.iter() {
            let key = deserialize_object(&key, &key_type, options, classes)?;
            result.set_item(key, deserialize_object(&value, &val_type, options, classes)?)?;
        }
        return Ok(result);
    }

    // Enum
    if cls.is_instance(&classes.enum_meta)? {
        return if is_text { cls.get_item(data) } else { mismatch(data, cls, &[classes.basic[3].as_any()]) };
    }

    // Literal
    if origin_is(&classes.literal) {
        if cls.getattr("__args__")?.contains(data)? {
            return Ok(data.clone());
        }
        return Err(PyValueError::new_err(format!("Input object {data} doest matches given literal {cls}")));
    }

    // regex
    if cls.eq(&classes.pattern)? {
        if !is_text {
            return mismatch(data, cls, &[classes.basic[3].as_any()]);
        }
        let re = py.import("re")?;
        return match re.call_method1("compile", (data,)) {
            Ok(pattern) => Ok(pattern),
            Err(error) if error.matches(py, re.getattr("error")?)? => {
                Err(PyValueError::new_err(format!("Invalid regular expression {}: {}", data.repr()?, error.value(py))))
            }
            Err(error) => Err(error),
        };
    }

    // UUID
    if cls.eq(&classes.uuid)? {
        if !is_text {
            return mismatch(data, cls, &[classes.basic[3].as_any()]);
        }
        let kwargs = PyDict::new(py);
        kwargs.set_item("hex", data)?;
        return match classes.uuid.call((), Some(&kwargs)) {
            Ok(uuid) => Ok(uuid),
            Err(error) if error.is_instance_of::<PyValueError>(py) => {
                Err(PyValueError::new_err(format!("Invalid uuid expression {}: {}", data.repr()?, error.value(py))))
            }
            Err(error) => Err(error),
        };
    }

    // Object
    if cls.is_instance_of::<PyType>() {
        let Ok(data_dict) = data.cast::<PyDict>() else {
            return mismatch(data, cls, &[classes.dict().as_any()]);
        };
        let Ok(result) = cls.call0() else {
            return Err(PyTypeError::new_err(format!("Failed to construct instance of class {}", cls.get_type())));
        };
        let is_serializable = result.is_instance_of::<PySerializable>();
        let set_result_attr = |attr_name: &Bound<'py, PyAny>, attr_value: Bound<'py, PyAny>| -> PyResult<()> {
            if is_serializable {
                result.call_method1("validate_attribute", (attr_name, &attr_value))?;
            }
            result.call_method1("__setattr__", (attr_name, attr_value))?;
            Ok(())
        };

        let remaining_keys = PySet::new(py, data_dict.keys().iter())?;
        for (attr_name, attr_type) in type_hints(cls)?.iter() {
            if !is_public(&attr_name) {
                continue;
            }
            if let Some(value) = data_dict.get_item(&attr_name)? {
                set_result_attr(&attr_name, deserialize_object(&value, &attr_type, options, classes)?)?;
                remaining_keys.discard(&attr_name)?;
                continue;
            }
            if let Some(missing_callback) = &options.missing_callback {
                missing_callback.call1((data, cls, &attr_name))?;
            }
            if options.error_at_missing {
                return Err(PyValueError::new_err(format!("Missing field {attr_name} for class {cls} in input object {data}")));
            } else if let Some(default) = getattr_opt(cls, &attr_name)? {
                set_result_attr(&attr_name, py.import("copy")?.call_method1("copy", (default,))?)?;
            }
        }
        if let Some(redundancy_callback) = &options.redundancy_callback {
            for (key, value) in data_dict.iter() {
                if remaining_keys.contains(&key)? {
                    redundancy_callback.call1((data, cls, key, value))?;
                }
            }
        }
        if options.error_at_redundancy && !remaining_keys.is_empty() {
            let message = format!("Unknown input attributes {remaining_keys} for class {cls} in input object {data}");
            return Err(PyValueError::new_err(message));
        }
        if is_serializable {
            result.call_method0("on_deserialization")?;
        }
        return Ok(result);
    }

    // Unsupported
    Err(PyTypeError::new_err(format!("Unsupported target class: {cls}")))
}

/// A utility function to deserialize a json-like object into an object in given class
#[pyfunction]
#[pyo3(signature = (data, cls, **kwargs))]
fn deserialize<'py>(
    data: &Bound<'py, PyAny>,
    cls: &Bound<'py, PyAny>,
    kwargs: Option<&Bound<'py, PyDict>>,
) -> PyResult<Bound<'py, PyAny>> {
    deserialize_object(data, cls, &Options::from_kwargs(kwargs)?, &Classes::new(data.py())?)
}

// ------------------------------------------------
//                   Serializable
// ------------------------------------------------

/// An abstract class for easy serializing / deserializing.
/// Inherit it and declare the fields of your class with type annotations, that's all you need to do
#[pyclass(name = "Serializable", module = "mcdreforged.utils.serializer", subclass, dict)]
pub struct PySerializable;

/// The annotations of the public fields of the class. It is the same dict every time for a class
fn field_annotations<'py>(cls: &Bound<'py, PyType>) -> PyResult<Bound<'py, PyDict>> {
    static CACHE: PyOnceLock<Py<PyAny>> = PyOnceLock::new();
    let py = cls.py();
    let cache =
        CACHE.get_or_try_init(py, || py.import("weakref")?.getattr("WeakKeyDictionary")?.call0().map(Bound::unbind))?.bind(py);
    if let Ok(annotations) = cache.get_item(cls) {
        return Ok(annotations.cast_into()?);
    }
    let annotations = PyDict::new(py);
    for (attr_name, attr_type) in type_hints(cls.as_any())?.iter() {
        if is_public(&attr_name) {
            annotations.set_item(attr_name, attr_type)?;
        }
    }
    cache.set_item(cls, &annotations)?;
    Ok(annotations)
}

/// Set the fields of the object to what the provider gives for them.
/// A field that it gives nothing for gets a copy of the default value of the class, if asked to
fn set_attributes<'py>(
    slf: &Bound<'py, PyAny>,
    value_provider: impl Fn(&Bound<'py, PyAny>) -> PyResult<Option<Bound<'py, PyAny>>>,
    copy_default: bool,
) -> PyResult<()> {
    let cls = slf.get_type();
    for attr_name in field_annotations(&cls)?.keys().iter() {
        let mut value = value_provider(&attr_name)?;
        if let (None, true, Some(default)) = (&value, copy_default, getattr_opt(cls.as_any(), &attr_name)?) {
            value = Some(slf.py().import("copy")?.call_method1("copy", (default,))?);
        }
        if let Some(value) = value {
            slf.setattr(attr_name.cast::<PyString>()?, value)?;
        }
    }
    Ok(())
}

#[pymethods]
impl PySerializable {
    #[new]
    #[pyo3(signature = (*_args, **_kwargs))]
    fn py_new(_args: &Bound<'_, PyTuple>, _kwargs: Option<&Bound<'_, PyDict>>) -> Self {
        Self
    }

    /// Create a Serializable object with given field values.
    /// Unspecified public fields with default value in the type annotation will be set to a copy of the default value
    #[pyo3(signature = (**kwargs))]
    fn __init__(slf: &Bound<'_, Self>, kwargs: Option<&Bound<'_, PyDict>>) -> PyResult<()> {
        let cls = slf.get_type();
        let annotations = field_annotations(&cls)?;
        for key in kwargs.into_iter().flat_map(|kwargs| kwargs.keys().iter()) {
            if !annotations.contains(&key)? {
                return Err(PyKeyError::new_err(format!("Unknown key received in __init__ of class {cls}: {key}")));
            }
        }
        set_attributes(slf.as_any(), |attr_name| kwargs.map_or(Ok(None), |kwargs| kwargs.get_item(attr_name)), true)
    }

    /// The fields of the object, which is what `copy` and `pickle` take of it
    fn __getstate__<'py>(slf: &Bound<'py, Self>) -> PyResult<Bound<'py, PyAny>> {
        slf.getattr("__dict__")?.call_method0("copy")
    }

    /// A helper method to extract field annotations of the class. Only public fields will be extracted
    #[classmethod]
    fn get_field_annotations<'py>(cls: &Bound<'py, PyType>) -> PyResult<Bound<'py, PyDict>> {
        field_annotations(cls)
    }

    /// Serialize itself into a dict via function `serialize`
    fn serialize<'py>(slf: &Bound<'py, Self>) -> PyResult<Bound<'py, PyAny>> {
        serialize_object(slf.as_any())
    }

    /// Deserialize a dict into an object of this class via function `deserialize`
    #[classmethod]
    #[pyo3(signature = (data, **kwargs))]
    fn deserialize<'py>(
        cls: &Bound<'py, PyType>,
        data: &Bound<'py, PyAny>,
        kwargs: Option<&Bound<'py, PyDict>>,
    ) -> PyResult<Bound<'py, PyAny>> {
        deserialize_object(data, cls.as_any(), &Options::from_kwargs(kwargs)?, &Classes::new(cls.py())?)
    }

    /// Create an object of this class with default values
    #[classmethod]
    fn get_default<'py>(cls: &Bound<'py, PyType>) -> PyResult<Bound<'py, PyAny>> {
        cls.call0()
    }

    /// Merge attributes from another instance into the current one
    fn merge_from(slf: &Bound<'_, Self>, other: &Bound<'_, PyAny>) -> PyResult<()> {
        set_attributes(slf.as_any(), |attr_name| getattr_opt(other, attr_name), false)
    }

    /// Make a copy of the object. Only fields declared in the class annotation will be copied.
    /// By default, a deep copy will be made
    #[pyo3(signature = (*, deep=true))]
    fn copy<'py>(slf: &Bound<'py, Self>, deep: bool) -> PyResult<Bound<'py, PyAny>> {
        let py = slf.py();
        let value_provider = |attr_name: &Bound<'py, PyAny>| -> PyResult<Option<Bound<'py, PyAny>>> {
            let Some(value) = getattr_opt(slf.as_any(), attr_name)? else {
                return Ok(None);
            };
            if !deep {
                return Ok(Some(value));
            }
            if value.is_instance_of::<PySerializable>() {
                return value.call_method0("copy").map(Some);
            }
            let options = Options::from_kwargs(None)?;
            deserialize_object(&serialize_object(&value)?, value.get_type().as_any(), &options, &Classes::new(py)?).map(Some)
        };
        let other = slf.call_method0("get_default")?;
        set_attributes(&other, value_provider, false)?;
        Ok(other)
    }

    /// A method that will be invoked before setting value to an attribute during the deserialization
    #[pyo3(signature = (attr_name, attr_value, **kwargs))]
    fn validate_attribute(
        &self,
        attr_name: &Bound<'_, PyAny>,
        attr_value: &Bound<'_, PyAny>,
        kwargs: Option<&Bound<'_, PyDict>>,
    ) {
        let _ = (attr_name, attr_value, kwargs);
    }

    /// Invoked after being fully deserialized
    #[pyo3(signature = (**kwargs))]
    fn on_deserialization(&self, kwargs: Option<&Bound<'_, PyDict>>) {
        let _ = kwargs;
    }

    /// Two Serializable are equal if they are of the same type, and the values of the fields of the annotation are the same
    fn __eq__(slf: &Bound<'_, Self>, other: &Bound<'_, PyAny>) -> PyResult<bool> {
        if slf.is(other) {
            return Ok(true);
        }
        if !other.is_instance(&slf.get_type())? {
            return Ok(false);
        }
        for attr_name in field_annotations(&slf.get_type())?.keys().iter() {
            match (getattr_opt(slf.as_any(), &attr_name)?, getattr_opt(other, &attr_name)?) {
                (None, None) => {}
                (Some(a), Some(b)) if !a.ne(&b)? => {}
                _ => return Ok(false),
            }
        }
        Ok(true)
    }

    fn __repr__(slf: &Bound<'_, Self>) -> PyResult<String> {
        let names: Vec<String> =
            field_annotations(&slf.get_type())?.keys().iter().map(|name| name.extract()).collect::<PyResult<_>>()?;
        let mut fields: Vec<(&str, Bound<'_, PyAny>)> = Vec::new();
        for name in &names {
            if let Ok(value) = slf.getattr(name.as_str()) {
                fields.push((name.as_str(), value));
            }
        }
        represent(slf.as_any(), &fields)
    }
}

pub fn register(modules: &Modules<'_>) -> PyResult<()> {
    let module = modules.module(SERIALIZER)?;
    module.add_function(wrap_pyfunction!(serialize, &module)?)?;
    module.add_function(wrap_pyfunction!(deserialize, &module)?)?;
    module.add_class::<PySerializable>()?;

    let names = ["serialize", "deserialize", "Serializable"];
    modules.export(SERIALIZER, "mcdreforged.api.utils.serializer", &names, true)?;
    modules.export(SERIALIZER, "mcdreforged.api.utils", &names, true)?;
    Ok(())
}
