//! Json values to python objects and back

use pyo3::exceptions::PyTypeError;
use pyo3::prelude::*;
use pyo3::types::{PyBool, PyDict, PyFloat, PyInt, PyList, PyString, PyTuple};
use pyo3::IntoPyObjectExt;
use serde_json::Value;

/// The python object of a json value: what `json.loads` gives
pub fn value_to_py<'py>(py: Python<'py>, value: &Value) -> PyResult<Bound<'py, PyAny>> {
    Ok(match value {
        Value::Null => py.None().into_bound(py),
        Value::Bool(b) => b.into_bound_py_any(py)?,
        Value::Number(n) => match (n.as_i64(), n.as_u64()) {
            (Some(i), _) => i.into_bound_py_any(py)?,
            (None, Some(u)) => u.into_bound_py_any(py)?,
            (None, None) => n.as_f64().unwrap_or(f64::NAN).into_bound_py_any(py)?,
        },
        Value::String(s) => PyString::new(py, s).into_any(),
        Value::Array(items) => {
            let list = PyList::empty(py);
            for item in items {
                list.append(value_to_py(py, item)?)?;
            }
            list.into_any()
        }
        Value::Object(map) => {
            let dict = PyDict::new(py);
            for (key, item) in map {
                dict.set_item(key, value_to_py(py, item)?)?;
            }
            dict.into_any()
        }
    })
}

/// The json value of a python object: what `json.dumps` accepts
pub fn py_to_value(obj: &Bound<'_, PyAny>) -> PyResult<Value> {
    if obj.is_none() {
        Ok(Value::Null)
    } else if let Ok(b) = obj.cast::<PyBool>() {
        Ok(Value::Bool(b.is_true()))
    } else if obj.is_instance_of::<PyInt>() {
        match (obj.extract::<i64>(), obj.extract::<u64>()) {
            (Ok(i), _) => Ok(Value::from(i)),
            (Err(_), Ok(u)) => Ok(Value::from(u)),
            (Err(_), Err(_)) => Ok(Value::from(obj.extract::<f64>()?)),
        }
    } else if obj.is_instance_of::<PyFloat>() {
        Ok(Value::from(obj.extract::<f64>()?))
    } else if obj.is_instance_of::<PyString>() {
        Ok(Value::String(obj.extract()?))
    } else if let Ok(dict) = obj.cast::<PyDict>() {
        let mut map = serde_json::Map::new();
        for (key, item) in dict.iter() {
            let key = match key.extract::<String>() {
                Ok(key) => key,
                // like `json.dumps`, the keys that are not text become text
                Err(_) => match py_to_value(&key)? {
                    Value::Null => "null".to_string(),
                    Value::Bool(b) => b.to_string(),
                    Value::Number(n) => n.to_string(),
                    _ => {
                        return Err(PyTypeError::new_err(format!(
                            "keys must be str, int, float, bool or None, not {}",
                            type_name(&key)
                        )))
                    }
                },
            };
            map.insert(key, py_to_value(&item)?);
        }
        Ok(Value::Object(map))
    } else if let Ok(list) = obj.cast::<PyList>() {
        list.iter().map(|item| py_to_value(&item)).collect::<PyResult<Vec<Value>>>().map(Value::Array)
    } else if let Ok(tuple) = obj.cast::<PyTuple>() {
        tuple.iter().map(|item| py_to_value(&item)).collect::<PyResult<Vec<Value>>>().map(Value::Array)
    } else {
        Err(PyTypeError::new_err(format!("Object of type {} is not JSON serializable", type_name(obj))))
    }
}

/// The name of the class of the object
pub fn type_name(obj: &Bound<'_, PyAny>) -> String {
    obj.get_type().name().map(|name| name.to_string()).unwrap_or_else(|_| "?".to_string())
}

/// `ClassName(key=value, ...)`, like `class_utils.represent` of upstream
pub fn represent(obj: &Bound<'_, PyAny>, fields: &[(&str, Bound<'_, PyAny>)]) -> PyResult<String> {
    let mut parts = Vec::new();
    for (key, value) in fields {
        parts.push(format!("{key}={}", value.repr()?));
    }
    Ok(format!("{}({})", type_name(obj), parts.join(", ")))
}
