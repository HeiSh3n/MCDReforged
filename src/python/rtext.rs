//! The text components for python: the classes of `mcdreforged.minecraft.rtext` and `RTextMCDRTranslation`.
//!
//! Each python object holds the rust value of what it is, and its class tells what kind it is.
//! A component that is put into another one is copied into it, so a later change of it does not reach where it was put

use std::collections::hash_map::DefaultHasher;
use std::collections::HashMap;
use std::hash::{Hash, Hasher};
use std::sync::Arc;

use pyo3::exceptions::{PyKeyError, PyTypeError, PyValueError};
use pyo3::prelude::*;
use pyo3::sync::PyOnceLock;
use pyo3::types::{PyDict, PyList, PySet, PyString, PyTuple, PyType};
use pyo3::IntoPyObjectExt;
use serde_json::Value;

use super::convert::{py_to_value, represent, value_to_py};
use super::Modules;
use crate::logging::MCDReforgedLogger;
use crate::mcdr_server::TranslateArgs;
use crate::minecraft::rtext::{
    FmtArg, MessageText, RClickAction, RClickEvent, RColor, RHoverAction, RHoverEntityName, RHoverEvent, RStyle, RText, RTextArg,
    RTextBase, RTextError, RTextJsonFormat, RTextList, RTextMCDRTranslation, RTextTranslation, Uuid,
};
use crate::plugin::si::server_interface::ServerInterface;
use crate::translation::translation_text::{self, TranslateFunc};

const STYLE: &str = "mcdreforged.minecraft.rtext.style";
const CLICK_EVENT: &str = "mcdreforged.minecraft.rtext.click_event";
const HOVER_EVENT: &str = "mcdreforged.minecraft.rtext.hover_event";
const SCHEMA: &str = "mcdreforged.minecraft.rtext.schema";
const TEXT: &str = "mcdreforged.minecraft.rtext.text";
const TRANSLATION_TEXT: &str = "mcdreforged.translation.translation_text";

pub fn rtext_err(error: RTextError) -> PyErr {
    match error {
        RTextError::Key(message) => PyKeyError::new_err(message),
        RTextError::Value(message) => PyValueError::new_err(message),
        RTextError::Type(message) => PyTypeError::new_err(message),
    }
}

// ------------------------------------------------
//                   Json format
// ------------------------------------------------

pub fn json_format_from_py(obj: &Bound<'_, PyAny>) -> PyResult<RTextJsonFormat> {
    match obj.getattr("name")?.extract::<String>()?.as_str() {
        "V_1_7" => Ok(RTextJsonFormat::V1_7),
        "V_1_21_5" => Ok(RTextJsonFormat::V1_21_5),
        _ => Err(PyValueError::new_err(format!("{}", obj.repr()?))),
    }
}

pub fn json_format_to_py<'py>(py: Python<'py>, json_format: RTextJsonFormat) -> PyResult<Bound<'py, PyAny>> {
    let name = match json_format {
        RTextJsonFormat::V1_7 => "V_1_7",
        RTextJsonFormat::V1_21_5 => "V_1_21_5",
    };
    py.import(SCHEMA)?.getattr("RTextJsonFormat")?.getattr(name)
}

/// The format of the keyword argument `json_format`, which is the default one if it is not given
fn json_format_or_default(json_format: Option<&Bound<'_, PyAny>>) -> PyResult<RTextJsonFormat> {
    json_format.map_or_else(|| Ok(RTextJsonFormat::default()), json_format_from_py)
}

// ------------------------------------------------
//                   Text Color
// ------------------------------------------------

/// Minecraft text colors
#[pyclass(name = "RColor", module = "mcdreforged.minecraft.rtext.style", subclass, frozen)]
pub struct PyRColor {
    pub inner: RColor,
}

#[pymethods]
impl PyRColor {
    /// A factory function to create a RColor object from a valid Minecraft color value
    #[classmethod]
    fn from_mc_value(cls: &Bound<'_, PyType>, value: &str) -> PyResult<Py<PyAny>> {
        color_to_py(cls.py(), RColor::from_mc_value(value).map_err(PyValueError::new_err)?)
    }

    /// Its value in Minecraft text component
    #[getter]
    fn name(&self) -> String {
        self.inner.name()
    }

    /// The red portion of the color in [0, 255]
    #[getter]
    fn r(&self) -> u32 {
        self.inner.r()
    }

    /// The green portion of the color in [0, 255]
    #[getter]
    fn g(&self) -> u32 {
        self.inner.g()
    }

    /// The blue portion of the color in [0, 255]
    #[getter]
    fn b(&self) -> u32 {
        self.inner.b()
    }
}

/// Classic Minecraft text color defined with color name
#[pyclass(name = "RColorClassic", module = "mcdreforged.minecraft.rtext.style", extends = PyRColor, frozen)]
pub struct PyRColorClassic {
    rgb_cache: PyOnceLock<Py<PyAny>>,
}

#[pymethods]
impl PyRColorClassic {
    /// Its code in Minecraft, with "§" prefix
    #[getter]
    fn mc_code(slf: &Bound<'_, Self>) -> &'static str {
        slf.as_super().get().inner.mc_code()
    }

    /// Its code in console, i.e. ANSI escape code
    #[getter]
    fn console_code(slf: &Bound<'_, Self>) -> &'static str {
        slf.as_super().get().inner.console_code()
    }

    /// Converts to the corresponding RColorRGB object with the exact same color
    fn to_rgb(slf: &Bound<'_, Self>) -> PyResult<Py<PyAny>> {
        let py = slf.py();
        let color = slf.as_super().get().inner;
        Ok(slf.get().rgb_cache.get_or_try_init(py, || color_to_py(py, color.to_rgb()))?.clone_ref(py))
    }

    fn __repr__(slf: &Bound<'_, Self>) -> PyResult<String> {
        let (py, color) = (slf.py(), slf.as_super().get().inner);
        represent(
            slf.as_any(),
            &[
                ("name", color.name().into_bound_py_any(py)?),
                ("mc_code", color.mc_code().into_bound_py_any(py)?),
                ("console_code", color.console_code().into_bound_py_any(py)?),
            ],
        )
    }
}

/// Minecraft text color type in hexadecimal color format
#[pyclass(name = "RColorRGB", module = "mcdreforged.minecraft.rtext.style", extends = PyRColor, frozen)]
pub struct PyRColorRGB {
    classic_cache: PyOnceLock<Py<PyAny>>,
}

fn rgb_from_py(rgb_code: &Bound<'_, PyAny>) -> PyResult<RColor> {
    if let Ok(code) = rgb_code.extract::<String>() {
        return RColor::from_code(&code).map_err(PyValueError::new_err);
    }
    match rgb_code.extract::<i64>() {
        Ok(code) => Ok(RColor::Rgb(code as u32)),
        Err(_) => Err(PyTypeError::new_err(format!(
            "Except type (<class 'str'>, <class 'int'>), but found type {}",
            rgb_code.get_type().repr()?
        ))),
    }
}

fn new_rgb(color: RColor) -> PyClassInitializer<PyRColorRGB> {
    PyClassInitializer::from(PyRColor { inner: color }).add_subclass(PyRColorRGB { classic_cache: PyOnceLock::new() })
}

#[pymethods]
impl PyRColorRGB {
    #[new]
    fn py_new(rgb_code: &Bound<'_, PyAny>) -> PyResult<PyClassInitializer<Self>> {
        rgb_from_py(rgb_code).map(new_rgb)
    }

    /// A factory function to create a RColorRGB object using a single RGB code
    #[classmethod]
    fn from_code(cls: &Bound<'_, PyType>, rgb_code: &Bound<'_, PyAny>) -> PyResult<Py<PyAny>> {
        Ok(Py::new(cls.py(), new_rgb(rgb_from_py(rgb_code)?))?.into_any())
    }

    /// A factory function to create a RColorRGB object using 3 RGB values
    #[classmethod]
    fn from_rgb(cls: &Bound<'_, PyType>, red: i64, green: i64, blue: i64) -> PyResult<Py<PyAny>> {
        Ok(Py::new(cls.py(), new_rgb(RColor::Rgb(((red << 16) | (green << 8) | blue) as u32)))?.into_any())
    }

    /// Converts to the RColorClassic object with the closest Euclidean distance in the RGB color space
    fn to_classic(slf: &Bound<'_, Self>) -> PyResult<Py<PyAny>> {
        let py = slf.py();
        let color = slf.as_super().get().inner;
        Ok(slf.get().classic_cache.get_or_try_init(py, || color_to_py(py, color.to_classic()))?.clone_ref(py))
    }

    fn __repr__(slf: &Bound<'_, Self>) -> PyResult<String> {
        let rgb = format!("0x{:06X}", slf.as_super().get().inner.rgb_code());
        represent(slf.as_any(), &[("rgb", rgb.into_bound_py_any(slf.py())?)])
    }
}

/// The python object of the color. The classic ones are always the same objects, the ones that `RColor` has
pub fn color_to_py(py: Python<'_>, color: RColor) -> PyResult<Py<PyAny>> {
    if color.is_classic() {
        Ok(py.get_type::<PyRColor>().getattr(color.name().as_str())?.unbind())
    } else {
        Ok(Py::new(py, new_rgb(color))?.into_any())
    }
}

pub fn color_from_py(obj: &Bound<'_, PyAny>) -> PyResult<RColor> {
    Ok(obj.cast::<PyRColor>()?.get().inner)
}

// ------------------------------------------------
//                   Text Style
// ------------------------------------------------

/// Minecraft text styles
#[pyclass(name = "RStyle", module = "mcdreforged.minecraft.rtext.style", subclass, frozen)]
pub struct PyRStyle {
    pub inner: RStyle,
}

#[pymethods]
impl PyRStyle {
    /// Its value in Minecraft text component
    #[getter]
    fn name(&self) -> &'static str {
        self.inner.name()
    }
}

/// Classic Minecraft text style with corresponding "§"-prefixed formatting code
#[pyclass(name = "RStyleClassic", module = "mcdreforged.minecraft.rtext.style", extends = PyRStyle, frozen)]
pub struct PyRStyleClassic;

#[pymethods]
impl PyRStyleClassic {
    #[getter]
    fn mc_code(slf: &Bound<'_, Self>) -> &'static str {
        slf.as_super().get().inner.mc_code()
    }

    #[getter]
    fn console_code(slf: &Bound<'_, Self>) -> &'static str {
        slf.as_super().get().inner.console_code()
    }

    fn __repr__(slf: &Bound<'_, Self>) -> PyResult<String> {
        let (py, style) = (slf.py(), slf.as_super().get().inner);
        represent(
            slf.as_any(),
            &[
                ("name", style.name().into_bound_py_any(py)?),
                ("mc_code", style.mc_code().into_bound_py_any(py)?),
                ("console_code", style.console_code().into_bound_py_any(py)?),
            ],
        )
    }
}

pub fn style_to_py(py: Python<'_>, style: RStyle) -> PyResult<Py<PyAny>> {
    Ok(py.get_type::<PyRStyle>().getattr(style.name())?.unbind())
}

/// The styles of a style, or of something that gives styles
fn styles_from_py(styles: &Bound<'_, PyAny>) -> PyResult<Vec<RStyle>> {
    if let Ok(style) = styles.cast::<PyRStyle>() {
        return Ok(vec![style.get().inner]);
    }
    let Ok(iterator) = styles.try_iter() else {
        return Err(PyTypeError::new_err(format!("Unsupported style type {}", styles.get_type().repr()?)));
    };
    let mut result = Vec::new();
    for style in iterator {
        result.push(style?.cast::<PyRStyle>()?.get().inner);
    }
    Ok(result)
}

// ------------------------------------------------
//                   Click event
// ------------------------------------------------

/// Minecraft click event actions
#[pyclass(name = "RClickAction", module = "mcdreforged.minecraft.rtext.click_event", frozen)]
pub struct PyRClickAction {
    pub inner: RClickAction,
}

fn click_event_class(py: Python<'_>, action: RClickAction) -> Bound<'_, PyType> {
    match action {
        RClickAction::SuggestCommand => py.get_type::<PyRClickSuggestCommand>(),
        RClickAction::RunCommand => py.get_type::<PyRClickRunCommand>(),
        RClickAction::OpenUrl => py.get_type::<PyRClickOpenUrl>(),
        RClickAction::OpenFile => py.get_type::<PyRClickOpenFile>(),
        RClickAction::CopyToClipboard => py.get_type::<PyRClickCopyToClipboard>(),
        RClickAction::ChangePage => py.get_type::<PyRClickChangePage>(),
        RClickAction::ShowDialog => py.get_type::<PyRClickShowDialog>(),
        RClickAction::Custom => py.get_type::<PyRClickCustom>(),
    }
}

#[pymethods]
impl PyRClickAction {
    #[getter]
    fn name(&self) -> &'static str {
        self.inner.name()
    }

    /// The class of the click event of the action
    #[getter]
    fn event_class<'py>(&self, py: Python<'py>) -> Bound<'py, PyType> {
        click_event_class(py, self.inner)
    }

    fn __repr__(slf: &Bound<'_, Self>) -> PyResult<String> {
        let (py, action) = (slf.py(), slf.get().inner);
        represent(
            slf.as_any(),
            &[("action", action.name().into_bound_py_any(py)?), ("class", click_event_class(py, action).into_any())],
        )
    }
}

/// Minecraft click event component
#[pyclass(name = "RClickEvent", module = "mcdreforged.minecraft.rtext.click_event", subclass, frozen)]
pub struct PyRClickEvent {
    pub inner: RClickEvent,
}

#[pymethods]
impl PyRClickEvent {
    #[getter]
    fn action(&self, py: Python<'_>) -> PyResult<Py<PyAny>> {
        Ok(py.get_type::<PyRClickAction>().getattr(self.inner.action().name())?.unbind())
    }

    fn to_json_object<'py>(&self, py: Python<'py>, json_format: &Bound<'py, PyAny>) -> PyResult<Bound<'py, PyAny>> {
        value_to_py(py, &self.inner.to_json_object(json_format_from_py(json_format)?))
    }

    #[classmethod]
    fn from_json_object(
        cls: &Bound<'_, PyType>,
        click_event: &Bound<'_, PyAny>,
        json_format: &Bound<'_, PyAny>,
    ) -> PyResult<Py<PyAny>> {
        let click_event = RClickEvent::from_json_object(&py_to_value(click_event)?, json_format_from_py(json_format)?);
        click_event_to_py(cls.py(), click_event.map_err(rtext_err)?)
    }

    /// Create the click event of the class from the value that it has in json
    #[classmethod]
    fn from_json_value(cls: &Bound<'_, PyType>, v: &Bound<'_, PyAny>) -> PyResult<Py<PyAny>> {
        let py = cls.py();
        let Some(action) = RClickAction::ALL.into_iter().find(|action| click_event_class(py, *action).is(cls)) else {
            return Err(PyTypeError::new_err(format!("{} is not a click event with a single value", cls.repr()?)));
        };
        click_event_to_py(py, RClickEvent::from_action_value(action, &py_to_value(v)?).map_err(rtext_err)?)
    }

    /// The value that the click event has in json
    fn get_json_value<'py>(&self, py: Python<'py>, json_format: &Bound<'py, PyAny>) -> PyResult<Bound<'py, PyAny>> {
        let json = self.inner.to_json_object(json_format_from_py(json_format)?);
        let value = json.as_object().and_then(|obj| obj.iter().find(|(key, _)| *key != "action")).map(|(_, value)| value.clone());
        value_to_py(py, &value.unwrap_or(Value::Null))
    }

    fn __eq__(&self, other: &Bound<'_, PyAny>) -> bool {
        other.cast::<PyRClickEvent>().is_ok_and(|other| other.get().inner == self.inner)
    }

    fn __hash__(&self) -> u64 {
        let mut hasher = DefaultHasher::new();
        format!("{:?}", self.inner).hash(&mut hasher);
        hasher.finish()
    }

    fn __repr__(slf: &Bound<'_, Self>) -> PyResult<String> {
        let py = slf.py();
        let fields: Vec<(&str, Bound<'_, PyAny>)> = match &slf.get().inner {
            RClickEvent::SuggestCommand { command } | RClickEvent::RunCommand { command } => {
                vec![("command", command.into_bound_py_any(py)?)]
            }
            RClickEvent::OpenUrl { url } => vec![("url", url.into_bound_py_any(py)?)],
            RClickEvent::OpenFile { path } => vec![("path", path.into_bound_py_any(py)?)],
            RClickEvent::CopyToClipboard { value } => vec![("value", value.into_bound_py_any(py)?)],
            RClickEvent::ChangePage { page } => vec![("page", page.into_bound_py_any(py)?)],
            RClickEvent::ShowDialog { dialog } => vec![("dialog", value_to_py(py, dialog)?)],
            RClickEvent::Custom { id, payload } => {
                vec![("id", id.into_bound_py_any(py)?), ("payload", value_to_py(py, payload.as_ref().unwrap_or(&Value::Null))?)]
            }
        };
        represent(slf.as_any(), &fields)
    }
}

/// A click event class whose only field is a text
macro_rules! click_event_text_class {
    ($class:ident, $name:tt, $variant:ident, $field:ident) => {
        #[pyclass(name = $name, module = "mcdreforged.minecraft.rtext.click_event", extends = PyRClickEvent, frozen)]
        pub struct $class;

        #[pymethods]
        impl $class {
            #[new]
            fn py_new($field: String) -> PyClassInitializer<Self> {
                PyClassInitializer::from(PyRClickEvent { inner: RClickEvent::$variant { $field } }).add_subclass(Self)
            }

            #[getter]
            fn $field(slf: &Bound<'_, Self>) -> String {
                match &slf.as_super().get().inner {
                    RClickEvent::$variant { $field } => $field.clone(),
                    _ => unreachable!("the class is the one of the variant"),
                }
            }
        }
    };
}

click_event_text_class!(PyRClickSuggestCommand, "RClickSuggestCommand", SuggestCommand, command);
click_event_text_class!(PyRClickRunCommand, "RClickRunCommand", RunCommand, command);
click_event_text_class!(PyRClickOpenUrl, "RClickOpenUrl", OpenUrl, url);
click_event_text_class!(PyRClickOpenFile, "RClickOpenFile", OpenFile, path);
click_event_text_class!(PyRClickCopyToClipboard, "RClickCopyToClipboard", CopyToClipboard, value);

#[pyclass(name = "RClickChangePage", module = "mcdreforged.minecraft.rtext.click_event", extends = PyRClickEvent, frozen)]
pub struct PyRClickChangePage;

#[pymethods]
impl PyRClickChangePage {
    #[new]
    fn py_new(page: i64) -> PyClassInitializer<Self> {
        PyClassInitializer::from(PyRClickEvent { inner: RClickEvent::ChangePage { page } }).add_subclass(Self)
    }

    #[getter]
    fn page(slf: &Bound<'_, Self>) -> i64 {
        match &slf.as_super().get().inner {
            RClickEvent::ChangePage { page } => *page,
            _ => unreachable!("the class is the one of the variant"),
        }
    }
}

#[pyclass(name = "RClickShowDialog", module = "mcdreforged.minecraft.rtext.click_event", extends = PyRClickEvent, frozen)]
pub struct PyRClickShowDialog;

#[pymethods]
impl PyRClickShowDialog {
    #[new]
    fn py_new(dialog: &Bound<'_, PyAny>) -> PyResult<PyClassInitializer<Self>> {
        let inner = RClickEvent::from_action_value(RClickAction::ShowDialog, &py_to_value(dialog)?).map_err(rtext_err)?;
        Ok(PyClassInitializer::from(PyRClickEvent { inner }).add_subclass(Self))
    }

    #[getter]
    fn dialog<'py>(slf: &Bound<'py, Self>) -> PyResult<Bound<'py, PyAny>> {
        match &slf.as_super().get().inner {
            RClickEvent::ShowDialog { dialog } => value_to_py(slf.py(), dialog),
            _ => unreachable!("the class is the one of the variant"),
        }
    }
}

#[pyclass(name = "RClickCustom", module = "mcdreforged.minecraft.rtext.click_event", extends = PyRClickEvent, frozen)]
pub struct PyRClickCustom;

#[pymethods]
impl PyRClickCustom {
    #[new]
    #[pyo3(signature = (id, payload=None))]
    fn py_new(id: String, payload: Option<&Bound<'_, PyAny>>) -> PyResult<PyClassInitializer<Self>> {
        let payload = payload.map(py_to_value).transpose()?.filter(|payload| !payload.is_null());
        Ok(PyClassInitializer::from(PyRClickEvent { inner: RClickEvent::Custom { id, payload } }).add_subclass(Self))
    }

    #[getter]
    fn id(slf: &Bound<'_, Self>) -> String {
        match &slf.as_super().get().inner {
            RClickEvent::Custom { id, .. } => id.clone(),
            _ => unreachable!("the class is the one of the variant"),
        }
    }

    #[getter]
    fn payload<'py>(slf: &Bound<'py, Self>) -> PyResult<Bound<'py, PyAny>> {
        match &slf.as_super().get().inner {
            RClickEvent::Custom { payload, .. } => value_to_py(slf.py(), payload.as_ref().unwrap_or(&Value::Null)),
            _ => unreachable!("the class is the one of the variant"),
        }
    }
}

pub fn click_event_to_py(py: Python<'_>, click_event: RClickEvent) -> PyResult<Py<PyAny>> {
    let action = click_event.action();
    let base = PyClassInitializer::from(PyRClickEvent { inner: click_event });
    Ok(match action {
        RClickAction::SuggestCommand => Py::new(py, base.add_subclass(PyRClickSuggestCommand))?.into_any(),
        RClickAction::RunCommand => Py::new(py, base.add_subclass(PyRClickRunCommand))?.into_any(),
        RClickAction::OpenUrl => Py::new(py, base.add_subclass(PyRClickOpenUrl))?.into_any(),
        RClickAction::OpenFile => Py::new(py, base.add_subclass(PyRClickOpenFile))?.into_any(),
        RClickAction::CopyToClipboard => Py::new(py, base.add_subclass(PyRClickCopyToClipboard))?.into_any(),
        RClickAction::ChangePage => Py::new(py, base.add_subclass(PyRClickChangePage))?.into_any(),
        RClickAction::ShowDialog => Py::new(py, base.add_subclass(PyRClickShowDialog))?.into_any(),
        RClickAction::Custom => Py::new(py, base.add_subclass(PyRClickCustom))?.into_any(),
    })
}

pub fn click_event_from_py(obj: &Bound<'_, PyAny>) -> PyResult<RClickEvent> {
    Ok(obj.cast::<PyRClickEvent>()?.get().inner.clone())
}

// ------------------------------------------------
//                   Hover event
// ------------------------------------------------

/// Minecraft hover event actions
#[pyclass(name = "RHoverAction", module = "mcdreforged.minecraft.rtext.hover_event", frozen)]
pub struct PyRHoverAction {
    pub inner: RHoverAction,
}

fn hover_event_class(py: Python<'_>, action: RHoverAction) -> Bound<'_, PyType> {
    match action {
        RHoverAction::ShowText => py.get_type::<PyRHoverText>(),
        RHoverAction::ShowEntity => py.get_type::<PyRHoverEntity>(),
        RHoverAction::ShowItem => py.get_type::<PyRHoverItem>(),
    }
}

#[pymethods]
impl PyRHoverAction {
    #[getter]
    fn name(&self) -> &'static str {
        self.inner.name()
    }

    /// The class of the hover event of the action
    #[getter]
    fn event_class<'py>(&self, py: Python<'py>) -> Bound<'py, PyType> {
        hover_event_class(py, self.inner)
    }

    fn __repr__(slf: &Bound<'_, Self>) -> PyResult<String> {
        let (py, action) = (slf.py(), slf.get().inner);
        represent(
            slf.as_any(),
            &[("action", action.name().into_bound_py_any(py)?), ("class", hover_event_class(py, action).into_any())],
        )
    }
}

/// Minecraft hover event component
#[pyclass(name = "RHoverEvent", module = "mcdreforged.minecraft.rtext.hover_event", subclass, frozen)]
pub struct PyRHoverEvent {
    pub inner: RHoverEvent,
}

fn uuid_to_py<'py>(py: Python<'py>, uuid: &Uuid) -> PyResult<Bound<'py, PyAny>> {
    py.import("uuid")?.getattr("UUID")?.call1((uuid.to_string(),))
}

fn entity_name_to_py<'py>(py: Python<'py>, name: Option<&RHoverEntityName>) -> PyResult<Bound<'py, PyAny>> {
    Ok(match name {
        None => py.None().into_bound(py),
        Some(RHoverEntityName::Str(name)) => name.into_bound_py_any(py)?,
        Some(RHoverEntityName::Text(text)) => rtext_to_py(py, (**text).clone())?.into_bound(py),
    })
}

fn optional_to_py<'py, T: IntoPyObject<'py>>(py: Python<'py>, value: Option<T>) -> PyResult<Bound<'py, PyAny>> {
    match value {
        Some(value) => value.into_bound_py_any(py),
        None => Ok(py.None().into_bound(py)),
    }
}

#[pymethods]
impl PyRHoverEvent {
    #[getter]
    fn action(&self, py: Python<'_>) -> PyResult<Py<PyAny>> {
        Ok(py.get_type::<PyRHoverAction>().getattr(self.inner.action().name())?.unbind())
    }

    fn to_json_object<'py>(&self, py: Python<'py>, json_format: &Bound<'py, PyAny>) -> PyResult<Bound<'py, PyAny>> {
        value_to_py(py, &self.inner.to_json_object(json_format_from_py(json_format)?))
    }

    #[classmethod]
    fn from_json_object(
        cls: &Bound<'_, PyType>,
        hover_event: &Bound<'_, PyAny>,
        json_format: &Bound<'_, PyAny>,
    ) -> PyResult<Py<PyAny>> {
        let hover_event = RHoverEvent::from_json_object(&py_to_value(hover_event)?, json_format_from_py(json_format)?);
        hover_event_to_py(cls.py(), hover_event.map_err(rtext_err)?)
    }

    fn __eq__(&self, other: &Bound<'_, PyAny>) -> bool {
        other.cast::<PyRHoverEvent>().is_ok_and(|other| other.get().inner == self.inner)
    }

    fn __repr__(slf: &Bound<'_, Self>) -> PyResult<String> {
        let py = slf.py();
        let fields: Vec<(&str, Bound<'_, PyAny>)> = match &slf.get().inner {
            RHoverEvent::Text { text } => vec![("text", rtext_to_py(py, (**text).clone())?.into_bound(py))],
            RHoverEvent::Entity { id, uuid, name } => vec![
                ("id", id.into_bound_py_any(py)?),
                ("uuid", uuid_to_py(py, uuid)?),
                ("name", entity_name_to_py(py, name.as_ref())?),
            ],
            RHoverEvent::Item { id, count, components } => vec![
                ("id", id.into_bound_py_any(py)?),
                ("count", optional_to_py(py, *count)?),
                ("components", value_to_py(py, &components.clone().map_or(Value::Null, Value::Object))?),
            ],
        };
        represent(slf.as_any(), &fields)
    }
}

#[pyclass(name = "RHoverText", module = "mcdreforged.minecraft.rtext.hover_event", extends = PyRHoverEvent, frozen)]
pub struct PyRHoverText;

#[pymethods]
impl PyRHoverText {
    #[new]
    fn py_new(text: &Bound<'_, PyAny>) -> PyResult<PyClassInitializer<Self>> {
        Ok(PyClassInitializer::from(PyRHoverEvent { inner: RHoverEvent::text(rtext_from_py(text)?) }).add_subclass(Self))
    }

    #[getter]
    fn text(slf: &Bound<'_, Self>) -> PyResult<Py<PyAny>> {
        match &slf.as_super().get().inner {
            RHoverEvent::Text { text } => rtext_to_py(slf.py(), (**text).clone()),
            _ => unreachable!("the class is the one of the variant"),
        }
    }
}

#[pyclass(name = "RHoverEntity", module = "mcdreforged.minecraft.rtext.hover_event", extends = PyRHoverEvent, frozen)]
pub struct PyRHoverEntity;

#[pymethods]
impl PyRHoverEntity {
    #[new]
    #[pyo3(signature = (id, uuid, name=None))]
    fn py_new(id: String, uuid: &Bound<'_, PyAny>, name: Option<&Bound<'_, PyAny>>) -> PyResult<PyClassInitializer<Self>> {
        let uuid = Uuid::parse(&uuid.str()?.to_string()).map_err(rtext_err)?;
        let name = match name {
            None => None,
            Some(name) => Some(match name.extract::<String>() {
                Ok(name) => RHoverEntityName::Str(name),
                Err(_) => RHoverEntityName::Text(Box::new(rtext_from_py(name)?)),
            }),
        };
        Ok(PyClassInitializer::from(PyRHoverEvent { inner: RHoverEvent::Entity { id, uuid, name } }).add_subclass(Self))
    }

    #[getter]
    fn id(slf: &Bound<'_, Self>) -> String {
        match &slf.as_super().get().inner {
            RHoverEvent::Entity { id, .. } => id.clone(),
            _ => unreachable!("the class is the one of the variant"),
        }
    }

    #[getter]
    fn uuid<'py>(slf: &Bound<'py, Self>) -> PyResult<Bound<'py, PyAny>> {
        match &slf.as_super().get().inner {
            RHoverEvent::Entity { uuid, .. } => uuid_to_py(slf.py(), uuid),
            _ => unreachable!("the class is the one of the variant"),
        }
    }

    #[getter]
    fn name<'py>(slf: &Bound<'py, Self>) -> PyResult<Bound<'py, PyAny>> {
        match &slf.as_super().get().inner {
            RHoverEvent::Entity { name, .. } => entity_name_to_py(slf.py(), name.as_ref()),
            _ => unreachable!("the class is the one of the variant"),
        }
    }
}

#[pyclass(name = "RHoverItem", module = "mcdreforged.minecraft.rtext.hover_event", extends = PyRHoverEvent, frozen)]
pub struct PyRHoverItem;

#[pymethods]
impl PyRHoverItem {
    #[new]
    #[pyo3(signature = (id, count=None, components=None))]
    fn py_new(id: String, count: Option<i64>, components: Option<&Bound<'_, PyAny>>) -> PyResult<PyClassInitializer<Self>> {
        let components = match components.map(py_to_value).transpose()? {
            None | Some(Value::Null) => None,
            Some(Value::Object(components)) => Some(components),
            Some(_) => return Err(PyTypeError::new_err("components should be a dict")),
        };
        Ok(PyClassInitializer::from(PyRHoverEvent { inner: RHoverEvent::Item { id, count, components } }).add_subclass(Self))
    }

    #[getter]
    fn id(slf: &Bound<'_, Self>) -> String {
        match &slf.as_super().get().inner {
            RHoverEvent::Item { id, .. } => id.clone(),
            _ => unreachable!("the class is the one of the variant"),
        }
    }

    #[getter]
    fn count<'py>(slf: &Bound<'py, Self>) -> PyResult<Bound<'py, PyAny>> {
        match &slf.as_super().get().inner {
            RHoverEvent::Item { count, .. } => optional_to_py(slf.py(), *count),
            _ => unreachable!("the class is the one of the variant"),
        }
    }

    #[getter]
    fn components<'py>(slf: &Bound<'py, Self>) -> PyResult<Bound<'py, PyAny>> {
        match &slf.as_super().get().inner {
            RHoverEvent::Item { components, .. } => value_to_py(slf.py(), &components.clone().map_or(Value::Null, Value::Object)),
            _ => unreachable!("the class is the one of the variant"),
        }
    }
}

pub fn hover_event_to_py(py: Python<'_>, hover_event: RHoverEvent) -> PyResult<Py<PyAny>> {
    let action = hover_event.action();
    let base = PyClassInitializer::from(PyRHoverEvent { inner: hover_event });
    Ok(match action {
        RHoverAction::ShowText => Py::new(py, base.add_subclass(PyRHoverText))?.into_any(),
        RHoverAction::ShowEntity => Py::new(py, base.add_subclass(PyRHoverEntity))?.into_any(),
        RHoverAction::ShowItem => Py::new(py, base.add_subclass(PyRHoverItem))?.into_any(),
    })
}

// ------------------------------------------------
//                 Text components
// ------------------------------------------------

/// An abstract base class of Minecraft text component
#[pyclass(name = "RTextBase", module = "mcdreforged.minecraft.rtext.text", subclass, dict)]
pub struct PyRTextBase {
    pub inner: RTextBase,
}

/// If the object is of one of the classes of text components here, and not of a class of a plugin that inherits one
fn is_builtin_rtext(obj: &Bound<'_, PyAny>) -> bool {
    let (py, class) = (obj.py(), obj.get_type());
    class.is(py.get_type::<PyRText>())
        || class.is(py.get_type::<PyRTextList>())
        || class.is(py.get_type::<PyRTextTranslation>())
        || class.is(py.get_type::<PyRTextMCDRTranslation>())
}

/// The text of `str(obj)`
fn text_of(obj: &Bound<'_, PyAny>) -> PyResult<String> {
    match obj.extract::<String>() {
        Ok(text) => Ok(text),
        Err(_) => Ok(obj.str()?.to_string()),
    }
}

/// The text component of the object, like `RTextBase.from_any` of upstream. What is not a text component is the text of a `RText`
pub fn rtext_from_py(obj: &Bound<'_, PyAny>) -> PyResult<RTextBase> {
    let Ok(text) = obj.cast::<PyRTextBase>() else {
        return Ok(RText::new(text_of(obj)?).into());
    };
    if is_builtin_rtext(obj) {
        return Ok(text.borrow().inner.clone());
    }
    // a class of a plugin: what it gives as json is what it is
    let json = py_to_value(&obj.call_method0("to_json_object")?)?;
    RTextBase::from_json_object(&json, None).map_err(rtext_err)
}

/// The message of the object: the text of it, or the text component that it is
pub fn message_from_py(obj: &Bound<'_, PyAny>) -> PyResult<MessageText> {
    if obj.is_instance_of::<PyRTextBase>() {
        Ok(MessageText::RText(rtext_from_py(obj)?))
    } else {
        Ok(MessageText::Str(text_of(obj)?))
    }
}

pub fn message_to_py(py: Python<'_>, message: MessageText) -> PyResult<Py<PyAny>> {
    match message {
        MessageText::Str(text) => text.into_py_any(py),
        MessageText::RText(text) => rtext_to_py(py, text),
    }
}

fn fmt_arg_to_py(py: Python<'_>, arg: &FmtArg) -> PyResult<Py<PyAny>> {
    match arg {
        FmtArg::Str(value) => value.into_py_any(py),
        FmtArg::Int(value) => value.into_py_any(py),
        FmtArg::Float(value) => value.into_py_any(py),
        FmtArg::Bool(value) => value.into_py_any(py),
        FmtArg::RText(value) => rtext_to_py(py, value.clone()),
    }
}

/// The python object of the text component, of the class of its kind
pub fn rtext_to_py(py: Python<'_>, text: RTextBase) -> PyResult<Py<PyAny>> {
    Ok(match &text {
        RTextBase::Text(_) => {
            Py::new(py, PyClassInitializer::from(PyRTextBase { inner: text }).add_subclass(PyRText))?.into_any()
        }
        RTextBase::Translation(_) => {
            let init =
                PyClassInitializer::from(PyRTextBase { inner: text }).add_subclass(PyRText).add_subclass(PyRTextTranslation);
            Py::new(py, init)?.into_any()
        }
        RTextBase::List(_) => {
            Py::new(py, PyClassInitializer::from(PyRTextBase { inner: text }).add_subclass(PyRTextList))?.into_any()
        }
        RTextBase::McdrTranslation(translation) => {
            let args: Vec<Py<PyAny>> = translation.args.iter().map(|arg| fmt_arg_to_py(py, arg)).collect::<PyResult<_>>()?;
            let kwargs = PyDict::new(py);
            for (key, value) in &translation.kwargs {
                kwargs.set_item(key, fmt_arg_to_py(py, value)?)?;
            }
            let subclass = PyRTextMCDRTranslation {
                translation_key: translation.translation_key.clone(),
                args: PyTuple::new(py, args)?.unbind(),
                kwargs: kwargs.unbind(),
            };
            Py::new(py, PyClassInitializer::from(PyRTextBase { inner: text }).add_subclass(subclass))?.into_any()
        }
    })
}

/// Port of `RTextBase.format`, with the formatting of python
pub fn rtext_format(
    py: Python<'_>,
    fmt: &str,
    args: &Bound<'_, PyTuple>,
    kwargs: Option<&Bound<'_, PyDict>>,
) -> PyResult<RTextBase> {
    let mut rtext_elements: Vec<(String, RTextBase)> = Vec::new();
    let mut placeholder_of = |value: &Bound<'_, PyAny>| -> PyResult<Option<String>> {
        if !value.is_instance_of::<PyRTextBase>() {
            return Ok(None);
        }
        let placeholder = format!("@@MCDR#RText.FMT#PH#{}@@", rtext_elements.len());
        rtext_elements.push((placeholder.clone(), rtext_from_py(value)?));
        Ok(Some(placeholder))
    };
    let mut new_args: Vec<Bound<'_, PyAny>> = Vec::new();
    for arg in args.iter() {
        new_args.push(match placeholder_of(&arg)? {
            Some(placeholder) => placeholder.into_bound_py_any(py)?,
            None => arg,
        });
    }
    let new_kwargs = PyDict::new(py);
    for (key, value) in kwargs.into_iter().flat_map(|kwargs| kwargs.iter()) {
        match placeholder_of(&value)? {
            Some(placeholder) => new_kwargs.set_item(key, placeholder)?,
            None => new_kwargs.set_item(key, value)?,
        }
    }
    let formatted: String =
        PyString::new(py, fmt).call_method("format", PyTuple::new(py, new_args)?, Some(&new_kwargs))?.extract()?;

    let mut texts: Vec<MessageText> = vec![MessageText::Str(formatted)];
    for (placeholder, rtext) in rtext_elements {
        let mut new_texts: Vec<MessageText> = Vec::new();
        for text in texts {
            match text {
                MessageText::Str(text) => {
                    for (j, element) in text.split(placeholder.as_str()).enumerate() {
                        if j > 0 {
                            new_texts.push(MessageText::RText(rtext.clone()));
                        }
                        if !element.is_empty() {
                            new_texts.push(MessageText::Str(element.to_string()));
                        }
                    }
                }
                text => new_texts.push(text),
            }
        }
        texts = new_texts;
    }
    Ok(RTextBase::List(RTextList::new(texts.into_iter().map(MessageText::into_rtext))))
}

/// The text component that the python object holds right now
fn inner_of(slf: &Bound<'_, PyRTextBase>) -> RTextBase {
    slf.borrow().inner.clone()
}

fn rtext_repr(slf: &Bound<'_, PyRTextBase>) -> PyResult<String> {
    let py = slf.py();
    let text_fields = |text: &RText| -> PyResult<Vec<(&'static str, Bound<'_, PyAny>)>> {
        let styles = PySet::empty(py)?;
        for style in &text.styles {
            styles.add(style_to_py(py, *style)?)?;
        }
        Ok(vec![
            (
                "color",
                match text.color {
                    Some(color) => color_to_py(py, color)?.into_bound(py),
                    None => py.None().into_bound(py),
                },
            ),
            ("styles", styles.into_any()),
            (
                "click_event",
                match &text.click_event {
                    Some(click_event) => click_event_to_py(py, click_event.clone())?.into_bound(py),
                    None => py.None().into_bound(py),
                },
            ),
            (
                "hover_event",
                match &text.hover_event {
                    Some(hover_event) => hover_event_to_py(py, hover_event.clone())?.into_bound(py),
                    None => py.None().into_bound(py),
                },
            ),
        ])
    };
    let fields: Vec<(&str, Bound<'_, PyAny>)> = match &inner_of(slf) {
        RTextBase::Text(text) => {
            let mut fields = vec![("text", text.text.as_str().into_bound_py_any(py)?)];
            fields.extend(text_fields(text)?);
            fields
        }
        RTextBase::Translation(translation) => {
            let args: Vec<Bound<'_, PyAny>> = (translation.args.iter())
                .map(|arg| match arg {
                    RTextArg::Text(text) => Ok(rtext_to_py(py, text.clone())?.into_bound(py)),
                    RTextArg::Raw(value) => value_to_py(py, value),
                })
                .collect::<PyResult<_>>()?;
            let mut fields = vec![
                ("key", translation.base.text.as_str().into_bound_py_any(py)?),
                ("args", PyTuple::new(py, args)?.into_any()),
                ("fallback", optional_to_py(py, translation.fallback.as_deref())?),
            ];
            fields.extend(text_fields(&translation.base)?);
            fields
        }
        RTextBase::List(list) => {
            let children: Vec<Py<PyAny>> =
                list.children.iter().map(|child| rtext_to_py(py, child.clone())).collect::<PyResult<_>>()?;
            let header = match list.header_empty {
                true => py.None().into_bound(py),
                false => rtext_to_py(py, (*list.header).clone())?.into_bound(py),
            };
            vec![("header", header), ("children", PyList::new(py, children)?.into_any())]
        }
        RTextBase::McdrTranslation(_) => {
            vec![
                ("translation_key", slf.getattr("translation_key")?),
                ("args", slf.getattr("args")?),
                ("kwargs", slf.getattr("kwargs")?),
            ]
        }
    };
    represent(slf.as_any(), &fields)
}

#[pymethods]
impl PyRTextBase {
    #[new]
    #[pyo3(signature = (*_args, **_kwargs))]
    fn py_new(_args: &Bound<'_, PyTuple>, _kwargs: Option<&Bound<'_, PyDict>>) -> Self {
        Self { inner: RText::new("").into() }
    }

    /// Return an object representing its data that can be serialized into json string
    #[pyo3(signature = (*, json_format=None))]
    fn to_json_object<'py>(slf: &Bound<'py, Self>, json_format: Option<&Bound<'py, PyAny>>) -> PyResult<Bound<'py, PyAny>> {
        value_to_py(slf.py(), &inner_of(slf).to_json_object_with(json_format_or_default(json_format)?))
    }

    /// Return a json formatted str representing its data
    #[pyo3(signature = (*, json_format=None))]
    fn to_json_str(slf: &Bound<'_, Self>, json_format: Option<&Bound<'_, PyAny>>) -> PyResult<String> {
        if is_builtin_rtext(slf.as_any()) {
            return Ok(inner_of(slf).to_json_str_with(json_format_or_default(json_format)?));
        }
        // a class of a plugin gives its own json object
        let py = slf.py();
        let kwargs = PyDict::new(py);
        if let Some(json_format) = json_format {
            kwargs.set_item("json_format", json_format)?;
        }
        let json = py_to_value(&slf.call_method("to_json_object", (), Some(&kwargs))?)?;
        Ok(json.to_string())
    }

    /// Return a plain text for console display
    fn to_plain_text(slf: &Bound<'_, Self>) -> String {
        inner_of(slf).to_plain_text()
    }

    /// Return a colorful text for console display
    fn to_colored_text(slf: &Bound<'_, Self>) -> String {
        inner_of(slf).to_colored_text()
    }

    /// Return a str with "§"-prefixed formatting codes
    fn to_legacy_text(slf: &Bound<'_, Self>) -> String {
        inner_of(slf).to_legacy_text()
    }

    /// Return a copy version of itself
    fn copy(slf: &Bound<'_, Self>) -> PyResult<Py<PyAny>> {
        rtext_to_py(slf.py(), inner_of(slf))
    }

    fn __copy__(slf: &Bound<'_, Self>) -> PyResult<Py<PyAny>> {
        slf.call_method0("copy").map(Bound::unbind)
    }

    fn __deepcopy__(slf: &Bound<'_, Self>, _memo: &Bound<'_, PyAny>) -> PyResult<Py<PyAny>> {
        slf.call_method0("copy").map(Bound::unbind)
    }

    /// Set the color of the text and return the text component itself
    fn set_color<'py>(slf: Bound<'py, Self>, color: &Bound<'py, PyAny>) -> PyResult<Bound<'py, Self>> {
        let color = color_from_py(color)?;
        slf.borrow_mut().inner.set_color(color);
        Ok(slf)
    }

    /// Set the styles of the text and return the text component itself
    fn set_styles<'py>(slf: Bound<'py, Self>, styles: &Bound<'py, PyAny>) -> PyResult<Bound<'py, Self>> {
        let styles = styles_from_py(styles)?;
        slf.borrow_mut().inner.set_styles(styles);
        Ok(slf)
    }

    /// Set the click event, with the event itself, or with its action and its value
    #[pyo3(signature = (arg1=None, arg2=None, /, *, event=None, action=None, value=None))]
    fn set_click_event<'py>(
        slf: Bound<'py, Self>,
        arg1: Option<&Bound<'py, PyAny>>,
        arg2: Option<&Bound<'py, PyAny>>,
        event: Option<&Bound<'py, PyAny>>,
        action: Option<&Bound<'py, PyAny>>,
        value: Option<&Bound<'py, PyAny>>,
    ) -> PyResult<Bound<'py, Self>> {
        let by_action_and_value = |action: &Bound<'py, PyAny>, value: &Bound<'py, PyAny>| -> PyResult<RClickEvent> {
            let action = action.cast::<PyRClickAction>()?.get().inner;
            RClickEvent::from_action_value(action, &py_to_value(value)?).map_err(rtext_err)
        };
        let is_event = |obj: &Bound<'py, PyAny>| obj.is_instance_of::<PyRClickEvent>();
        let is_action = |obj: &Bound<'py, PyAny>| obj.is_instance_of::<PyRClickAction>();
        let click_event = match (arg1, arg2, event, action, value) {
            (Some(event), None, None, None, None) if is_event(event) => click_event_from_py(event)?,
            (None, None, Some(event), None, None) if is_event(event) => click_event_from_py(event)?,
            (Some(action), Some(value), None, None, None) if is_action(action) => by_action_and_value(action, value)?,
            (None, None, None, Some(action), Some(value)) if is_action(action) => by_action_and_value(action, value)?,
            _ => {
                let repr = |obj: Option<&Bound<'py, PyAny>>| obj.map_or_else(|| "<unset>".to_string(), |obj| format!("{obj:?}"));
                return Err(PyTypeError::new_err(format!(
                    "Unexpected argument combination: arg1={}, arg2={}, event={}, action={}, value={}",
                    repr(arg1),
                    repr(arg2),
                    repr(event),
                    repr(action),
                    repr(value)
                )));
            }
        };
        slf.borrow_mut().inner.set_click_event(click_event);
        Ok(slf)
    }

    fn _set_click_event_direct<'py>(slf: Bound<'py, Self>, click_event: &Bound<'py, PyAny>) -> PyResult<Bound<'py, Self>> {
        let click_event = click_event_from_py(click_event)?;
        slf.borrow_mut().inner.set_click_event(click_event);
        Ok(slf)
    }

    /// Set the hover event
    fn set_hover_event<'py>(slf: Bound<'py, Self>, hover_event: &Bound<'py, PyAny>) -> PyResult<Bound<'py, Self>> {
        let hover_event = hover_event.cast::<PyRHoverEvent>()?.get().inner.clone();
        slf.borrow_mut().inner.set_hover_event(hover_event);
        Ok(slf)
    }

    /// Set the hover text
    #[pyo3(signature = (*args))]
    fn set_hover_text<'py>(slf: Bound<'py, Self>, args: &Bound<'py, PyTuple>) -> PyResult<Bound<'py, Self>> {
        for arg in args.iter() {
            if arg.is_instance_of::<PyRHoverEvent>() {
                return Err(PyTypeError::new_err(format!(
                    "Argument can not be a RHoverEvent, got {arg:?}. If you want to directly set the hover event, use `set_hover_event` instead"
                )));
            }
        }
        let text = match args.len() {
            1 => rtext_from_py(&args.get_item(0)?)?,
            _ => RTextBase::List(RTextList::new(args.iter().map(|arg| rtext_from_py(&arg)).collect::<PyResult<Vec<_>>>()?)),
        };
        slf.borrow_mut().inner.set_hover_text(text);
        Ok(slf)
    }

    fn __str__(slf: &Bound<'_, Self>) -> PyResult<String> {
        slf.call_method0("to_plain_text")?.extract()
    }

    fn __add__(slf: &Bound<'_, Self>, other: &Bound<'_, PyAny>) -> PyResult<Py<PyAny>> {
        let list = RTextList::new([rtext_from_py(slf.as_any())?, rtext_from_py(other)?]);
        rtext_to_py(slf.py(), RTextBase::List(list))
    }

    fn __radd__(slf: &Bound<'_, Self>, other: &Bound<'_, PyAny>) -> PyResult<Py<PyAny>> {
        let list = RTextList::new([rtext_from_py(other)?, rtext_from_py(slf.as_any())?]);
        rtext_to_py(slf.py(), RTextBase::List(list))
    }

    fn __eq__(slf: &Bound<'_, Self>, other: &Bound<'_, PyAny>) -> bool {
        match other.cast::<PyRTextBase>() {
            Ok(other) => slf.get_type().is(other.get_type()) && inner_of(slf) == inner_of(other),
            Err(_) => false,
        }
    }

    fn __repr__(slf: &Bound<'_, Self>) -> PyResult<String> {
        rtext_repr(slf)
    }

    /// Convert anything into a RTextBase component. If it's already a RTextBase component, it is returned as-is
    #[staticmethod]
    fn from_any(text: &Bound<'_, PyAny>) -> PyResult<Py<PyAny>> {
        if text.is_instance_of::<PyRTextBase>() {
            return Ok(text.clone().unbind());
        }
        rtext_to_py(text.py(), rtext_from_py(text)?)
    }

    /// Join the items with the divider, like `str.join`
    #[staticmethod]
    fn join(divider: &Bound<'_, PyAny>, iterable: &Bound<'_, PyAny>) -> PyResult<Py<PyAny>> {
        let mut result = RTextList::default();
        for (i, item) in iterable.try_iter()?.enumerate() {
            if i > 0 {
                result.append(rtext_from_py(divider)?);
            }
            result.append(rtext_from_py(&item?)?);
        }
        rtext_to_py(divider.py(), RTextBase::List(result))
    }

    /// Format the text components, like `str.format`
    #[staticmethod]
    #[pyo3(signature = (fmt, *args, **kwargs))]
    fn format(fmt: &Bound<'_, PyAny>, args: &Bound<'_, PyTuple>, kwargs: Option<&Bound<'_, PyDict>>) -> PyResult<Py<PyAny>> {
        let py = fmt.py();
        rtext_to_py(py, rtext_format(py, &fmt.extract::<String>()?, args, kwargs)?)
    }

    /// Convert a json object into a RTextBase component
    #[classmethod]
    #[pyo3(signature = (data, *, json_format=None))]
    fn from_json_object(
        cls: &Bound<'_, PyType>,
        data: &Bound<'_, PyAny>,
        json_format: Option<&Bound<'_, PyAny>>,
    ) -> PyResult<Py<PyAny>> {
        let json_format = json_format.map(json_format_from_py).transpose()?;
        let data = match py_to_value(data) {
            Ok(data) if !data.is_null() && !data.is_number() && !data.is_boolean() => data,
            _ => return Err(PyTypeError::new_err(format!("Unsupported data {data:?}"))),
        };
        rtext_to_py(cls.py(), RTextBase::from_json_object(&data, json_format).map_err(rtext_err)?)
    }
}

/// The regular text component class
#[pyclass(name = "RText", module = "mcdreforged.minecraft.rtext.text", extends = PyRTextBase, subclass)]
pub struct PyRText;

fn new_rtext(text: &Bound<'_, PyAny>, color: Option<&Bound<'_, PyAny>>, styles: Option<&Bound<'_, PyAny>>) -> PyResult<RText> {
    let mut rtext = RText::new(text_of(text)?);
    if let Some(color) = color {
        rtext.color = Some(color_from_py(color)?);
    }
    if let Some(styles) = styles {
        rtext.styles = styles_from_py(styles)?.into_iter().collect();
    }
    Ok(rtext)
}

#[pymethods]
impl PyRText {
    #[new]
    #[pyo3(signature = (*_args, **_kwargs))]
    fn py_new(_args: &Bound<'_, PyTuple>, _kwargs: Option<&Bound<'_, PyDict>>) -> PyClassInitializer<Self> {
        PyClassInitializer::from(PyRTextBase { inner: RText::new("").into() }).add_subclass(Self)
    }

    /// Create a RText object with specific text, color and style
    #[pyo3(signature = (text, color=None, styles=None))]
    fn __init__(
        slf: &Bound<'_, Self>,
        text: &Bound<'_, PyAny>,
        color: Option<&Bound<'_, PyAny>>,
        styles: Option<&Bound<'_, PyAny>>,
    ) -> PyResult<()> {
        slf.as_super().borrow_mut().inner = new_rtext(text, color, styles)?.into();
        Ok(())
    }
}

/// The translation text component class. It's almost the same as RText
#[pyclass(name = "RTextTranslation", module = "mcdreforged.minecraft.rtext.text", extends = PyRText, subclass)]
pub struct PyRTextTranslation;

#[pymethods]
impl PyRTextTranslation {
    #[new]
    #[pyo3(signature = (*_args, **_kwargs))]
    fn py_new(_args: &Bound<'_, PyTuple>, _kwargs: Option<&Bound<'_, PyDict>>) -> PyClassInitializer<Self> {
        PyClassInitializer::from(PyRTextBase { inner: RTextTranslation::new("").into() }).add_subclass(PyRText).add_subclass(Self)
    }

    /// Create a RTextTranslation component with a translation key, and optionally a color and styles.
    /// The color is `RColor.reset` if it is not given
    #[pyo3(signature = (translation_key, *args, **kwargs))]
    fn __init__(
        slf: &Bound<'_, Self>,
        translation_key: &Bound<'_, PyAny>,
        args: &Bound<'_, PyTuple>,
        kwargs: Option<&Bound<'_, PyDict>>,
    ) -> PyResult<()> {
        let given = |index: usize, name: &str| -> PyResult<Option<Bound<'_, PyAny>>> {
            match args.get_item(index) {
                Ok(value) => Ok(Some(value)),
                Err(_) => kwargs.map_or(Ok(None), |kwargs| kwargs.get_item(name)),
            }
        };
        let (color, styles) = (given(0, "color")?, given(1, "styles")?);
        let color_given = color.is_some();
        let mut base =
            new_rtext(translation_key, color.as_ref().filter(|c| !c.is_none()), styles.as_ref().filter(|s| !s.is_none()))?;
        if !color_given {
            base.color = Some(RColor::Reset);
        }
        slf.as_super().as_super().borrow_mut().inner =
            RTextBase::Translation(RTextTranslation { base, args: Vec::new(), fallback: None });
        Ok(())
    }

    /// Set the translation arguments
    #[pyo3(signature = (*args))]
    fn arg<'py>(slf: Bound<'py, Self>, args: &Bound<'py, PyTuple>) -> PyResult<Bound<'py, Self>> {
        let mut new_args = Vec::new();
        for arg in args.iter() {
            new_args.push(if arg.is_instance_of::<PyRTextBase>() {
                RTextArg::Text(rtext_from_py(&arg)?)
            } else {
                // what json cannot have is kept as its text
                RTextArg::Raw(py_to_value(&arg).or_else(|_| text_of(&arg).map(Value::String))?)
            });
        }
        if let RTextBase::Translation(translation) = &mut slf.as_super().as_super().borrow_mut().inner {
            translation.args = new_args;
        }
        Ok(slf)
    }

    /// Set the translation fallback, i.e. the text to use if the translation is unknown
    fn fallback<'py>(slf: Bound<'py, Self>, fallback: String) -> Bound<'py, Self> {
        if let RTextBase::Translation(translation) = &mut slf.as_super().as_super().borrow_mut().inner {
            translation.fallback = Some(fallback);
        }
        slf
    }
}

/// A list of RTextBase objects, a compound text component
#[pyclass(name = "RTextList", module = "mcdreforged.minecraft.rtext.text", extends = PyRTextBase, subclass)]
pub struct PyRTextList;

#[pymethods]
impl PyRTextList {
    #[new]
    #[pyo3(signature = (*_args, **_kwargs))]
    fn py_new(_args: &Bound<'_, PyTuple>, _kwargs: Option<&Bound<'_, PyDict>>) -> PyClassInitializer<Self> {
        PyClassInitializer::from(PyRTextBase { inner: RTextList::default().into() }).add_subclass(Self)
    }

    /// Use the given objects to create a RTextList
    #[pyo3(signature = (*args))]
    fn __init__(slf: &Bound<'_, Self>, args: &Bound<'_, PyTuple>) -> PyResult<()> {
        let children = args.iter().map(|arg| rtext_from_py(&arg)).collect::<PyResult<Vec<_>>>()?;
        slf.as_super().borrow_mut().inner = RTextList::new(children).into();
        Ok(())
    }

    /// Add several objects to the end of the list
    #[pyo3(signature = (*args))]
    fn append<'py>(slf: Bound<'py, Self>, args: &Bound<'py, PyTuple>) -> PyResult<Bound<'py, Self>> {
        let children = args.iter().map(|arg| rtext_from_py(&arg)).collect::<PyResult<Vec<_>>>()?;
        if let RTextBase::List(list) = &mut slf.as_super().borrow_mut().inner {
            list.children.extend(children);
        }
        Ok(slf)
    }

    /// Return if the list is empty
    fn is_empty(slf: &Bound<'_, Self>) -> bool {
        matches!(&slf.as_super().borrow().inner, RTextBase::List(list) if list.is_empty())
    }

    /// Set the header text of the list
    fn set_header_text<'py>(slf: Bound<'py, Self>, header_text: &Bound<'py, PyAny>) -> PyResult<Bound<'py, Self>> {
        let header_text = rtext_from_py(header_text)?;
        if let RTextBase::List(list) = &mut slf.as_super().borrow_mut().inner {
            list.set_header_text(header_text);
        }
        Ok(slf)
    }

    /// A copy of the header text
    #[getter]
    fn header(slf: &Bound<'_, Self>) -> PyResult<Py<PyAny>> {
        match inner_of(slf.as_super()) {
            RTextBase::List(list) => rtext_to_py(slf.py(), *list.header),
            _ => Ok(slf.py().None()),
        }
    }

    #[getter]
    fn header_empty(slf: &Bound<'_, Self>) -> bool {
        matches!(&slf.as_super().borrow().inner, RTextBase::List(list) if list.header_empty)
    }

    /// Copies of the text components in the list
    #[getter]
    fn children(slf: &Bound<'_, Self>) -> PyResult<Vec<Py<PyAny>>> {
        match inner_of(slf.as_super()) {
            RTextBase::List(list) => list.children.into_iter().map(|child| rtext_to_py(slf.py(), child)).collect(),
            _ => Ok(Vec::new()),
        }
    }
}

// ------------------------------------------------
//               MCDR translation text
// ------------------------------------------------

/// Translate the key to the language with the translations of MCDR, and apply the args with the formatting of python.
/// Without a running MCDR the result is the key
pub fn translate<'py>(
    py: Python<'py>,
    translation_key: &str,
    args: &Bound<'py, PyTuple>,
    kwargs: Option<&Bound<'py, PyDict>>,
    options: TranslateArgs,
) -> PyResult<Bound<'py, PyAny>> {
    let use_rtext = args.iter().any(|arg| arg.is_instance_of::<PyRTextBase>())
        || kwargs.is_some_and(|kwargs| kwargs.values().iter().any(|value| value.is_instance_of::<PyRTextBase>()));
    let key_itself = || -> PyResult<Bound<'py, PyAny>> {
        match use_rtext {
            true => Ok(rtext_to_py(py, RText::new(translation_key).into())?.into_bound(py)),
            false => translation_key.into_bound_py_any(py),
        }
    };
    let Some(server) = ServerInterface::get_instance().and_then(|si| si.mcdr_server.upgrade()) else {
        return key_itself();
    };
    let Some(formatter) = server.translation_formatter(translation_key, options) else {
        let language = options.language.map(str::to_string).unwrap_or_else(|| server.get_language());
        if !options.allow_failure {
            return Err(PyKeyError::new_err(format!("Translation key {translation_key:?} not found with language {language}")));
        }
        server.logger.error(format!("Error translate text {translation_key:?} to language {language}"));
        return key_itself();
    };
    let result = match use_rtext {
        true => rtext_format(py, &formatter, args, kwargs).and_then(|text| Ok(rtext_to_py(py, text)?.into_bound(py))),
        false => PyString::new(py, &formatter).call_method("format", args, kwargs),
    };
    result.map_err(|error| {
        let kwargs = kwargs.map_or_else(|| "{}".to_string(), |kwargs| format!("{kwargs:?}"));
        PyValueError::new_err(format!(
            "Failed to apply args {args:?} and kwargs {kwargs} to translated_text {formatter}: {error}"
        ))
    })
}

/// The translator of a translation text of python: it translates with the python function if there is one,
/// with MCDR otherwise, and applies the python args
fn python_translator(args: Py<PyTuple>, kwargs: Py<PyDict>, translator: Option<Py<PyAny>>) -> TranslateFunc {
    Arc::new(move |translation_key, _, _, language| {
        Python::attach(|py| {
            let translated = || -> PyResult<MessageText> {
                let (args, kwargs) = (args.bind(py), kwargs.bind(py));
                let translated = match &translator {
                    Some(translator) => {
                        let mut call_args = vec![translation_key.into_bound_py_any(py)?];
                        call_args.extend(args.iter());
                        let kwargs = kwargs.copy()?;
                        kwargs.set_item("_mcdr_tr_language", language)?;
                        translator.bind(py).call(PyTuple::new(py, call_args)?, Some(&kwargs))?
                    }
                    None => {
                        let options = TranslateArgs { language: Some(language), ..Default::default() };
                        translate(py, translation_key, args, Some(kwargs), options)?
                    }
                };
                message_from_py(&translated)
            };
            translated().unwrap_or_else(|error| {
                MCDReforgedLogger::get()
                    .error(format!("Failed to translate {translation_key:?} to language {language}: {error}"));
                MessageText::Str(translation_key.to_string())
            })
        })
    })
}

/// The translation text component used in MCDR
#[pyclass(name = "RTextMCDRTranslation", module = "mcdreforged.translation.translation_text", extends = PyRTextBase, subclass)]
pub struct PyRTextMCDRTranslation {
    translation_key: String,
    args: Py<PyTuple>,
    kwargs: Py<PyDict>,
}

#[pymethods]
impl PyRTextMCDRTranslation {
    #[new]
    #[pyo3(signature = (*_args, **_kwargs))]
    fn py_new(py: Python<'_>, _args: &Bound<'_, PyTuple>, _kwargs: Option<&Bound<'_, PyDict>>) -> PyClassInitializer<Self> {
        let subclass =
            Self { translation_key: String::new(), args: PyTuple::empty(py).unbind(), kwargs: PyDict::new(py).unbind() };
        PyClassInitializer::from(PyRTextBase { inner: RTextMCDRTranslation::new("", Vec::new(), Vec::new()).into() })
            .add_subclass(subclass)
    }

    /// Create a RTextMCDRTranslation component with necessary parameters for translation
    #[pyo3(signature = (translation_key, *args, **kwargs))]
    fn __init__(
        slf: &Bound<'_, Self>,
        translation_key: String,
        args: &Bound<'_, PyTuple>,
        kwargs: Option<&Bound<'_, PyDict>>,
    ) -> PyResult<()> {
        let py = slf.py();
        let kwargs = kwargs.map_or_else(|| PyDict::new(py), Clone::clone);
        let translator = python_translator(args.clone().unbind(), kwargs.clone().unbind(), None);
        slf.as_super().borrow_mut().inner =
            RTextMCDRTranslation::new(translation_key.as_str(), Vec::new(), Vec::new()).set_translator(translator).into();
        let mut this = slf.borrow_mut();
        this.translation_key = translation_key;
        this.args = args.clone().unbind();
        this.kwargs = kwargs.unbind();
        Ok(())
    }

    #[getter]
    fn translation_key(&self) -> &str {
        &self.translation_key
    }

    #[getter]
    fn args(&self, py: Python<'_>) -> Py<PyTuple> {
        self.args.clone_ref(py)
    }

    #[getter]
    fn kwargs(&self, py: Python<'_>) -> Py<PyDict> {
        self.kwargs.clone_ref(py)
    }

    /// Set the function that translates the key: `(translation_key, *args, _mcdr_tr_language, **kwargs) -> text`
    fn set_translator<'py>(slf: Bound<'py, Self>, translate_function: Py<PyAny>) -> Bound<'py, Self> {
        let py = slf.py();
        let translator = {
            let this = slf.borrow();
            python_translator(this.args.clone_ref(py), this.kwargs.clone_ref(py), Some(translate_function))
        };
        if let RTextBase::McdrTranslation(translation) = &mut slf.as_super().borrow_mut().inner {
            *translation = translation.clone().set_translator(translator);
        }
        slf
    }

    /// Create a translation text from a `language -> text` mapping
    #[classmethod]
    fn from_translation_dict(cls: &Bound<'_, PyType>, translation_dict: &Bound<'_, PyDict>) -> PyResult<Py<PyAny>> {
        let mut mapping: HashMap<String, MessageText> = HashMap::new();
        for (language, text) in translation_dict.iter() {
            mapping.insert(language.extract()?, message_from_py(&text)?);
        }
        rtext_to_py(cls.py(), RTextMCDRTranslation::from_translation_dict(mapping).into())
    }

    /// Create a context where all RTextMCDRTranslation will use the given language to translate within
    #[classmethod]
    fn language_context(_cls: &Bound<'_, PyType>, language: String) -> PyLanguageContext {
        PyLanguageContext { language }
    }

    fn copy(slf: &Bound<'_, Self>) -> PyResult<Py<PyAny>> {
        let py = slf.py();
        let this = slf.borrow();
        let subclass = Self {
            translation_key: this.translation_key.clone(),
            args: this.args.clone_ref(py),
            kwargs: this.kwargs.clone_ref(py),
        };
        Ok(Py::new(py, PyClassInitializer::from(PyRTextBase { inner: inner_of(slf.as_super()) }).add_subclass(subclass))?
            .into_any())
    }
}

/// What `RTextMCDRTranslation.language_context` gives: the language is the one to translate to inside the `with` block
#[pyclass(name = "LanguageContext", module = "mcdreforged.translation.translation_text", frozen)]
pub struct PyLanguageContext {
    language: String,
}

impl PyLanguageContext {
    pub fn new(language: String) -> Self {
        Self { language }
    }
}

#[pymethods]
impl PyLanguageContext {
    fn __enter__(&self) {
        translation_text::push_language_context(self.language.clone());
    }

    #[pyo3(signature = (*_args))]
    fn __exit__(&self, _args: &Bound<'_, PyTuple>) -> bool {
        translation_text::pop_language_context();
        false
    }
}

// ------------------------------------------------
//                    The modules
// ------------------------------------------------

pub fn register(modules: &Modules<'_>) -> PyResult<()> {
    let py = modules.py();
    modules.run(SCHEMA, include_str!("prelude/rtext_schema.py"))?;

    // colors and styles
    modules.add_class::<PyRColor>(STYLE)?;
    modules.add_class::<PyRColorClassic>(STYLE)?;
    modules.add_class::<PyRColorRGB>(STYLE)?;
    modules.add_class::<PyRStyle>(STYLE)?;
    modules.add_class::<PyRStyleClassic>(STYLE)?;
    let color_class = py.get_type::<PyRColor>();
    for color in RColor::classic_colors() {
        let init =
            PyClassInitializer::from(PyRColor { inner: color }).add_subclass(PyRColorClassic { rgb_cache: PyOnceLock::new() });
        color_class.setattr(color.name().as_str(), Py::new(py, init)?)?;
    }
    let style_class = py.get_type::<PyRStyle>();
    for style in RStyle::ALL {
        let init = PyClassInitializer::from(PyRStyle { inner: style }).add_subclass(PyRStyleClassic);
        style_class.setattr(style.name(), Py::new(py, init)?)?;
    }

    // click events
    modules.add_class::<PyRClickAction>(CLICK_EVENT)?;
    modules.add(CLICK_EVENT, "RAction", py.get_type::<PyRClickAction>())?;
    modules.add_class::<PyRClickEvent>(CLICK_EVENT)?;
    let click_action_class = py.get_type::<PyRClickAction>();
    for action in RClickAction::ALL {
        click_action_class.setattr(action.name(), Py::new(py, PyRClickAction { inner: action })?)?;
        let event_class = click_event_class(py, action);
        modules.add(CLICK_EVENT, &event_class.name()?.to_string(), event_class)?;
    }

    // hover events
    modules.add_class::<PyRHoverAction>(HOVER_EVENT)?;
    modules.add_class::<PyRHoverEvent>(HOVER_EVENT)?;
    let hover_action_class = py.get_type::<PyRHoverAction>();
    for action in RHoverAction::ALL {
        hover_action_class.setattr(action.name(), Py::new(py, PyRHoverAction { inner: action })?)?;
        let event_class = hover_event_class(py, action);
        modules.add(HOVER_EVENT, &event_class.name()?.to_string(), event_class)?;
    }

    // text components
    modules.add_class::<PyRTextBase>(TEXT)?;
    modules.add_class::<PyRText>(TEXT)?;
    modules.add_class::<PyRTextTranslation>(TEXT)?;
    modules.add_class::<PyRTextList>(TEXT)?;
    let text_base_class = py.get_type::<PyRTextBase>();
    text_base_class.setattr("c", text_base_class.getattr("set_click_event")?)?;
    text_base_class.setattr("h", text_base_class.getattr("set_hover_text")?)?;
    modules.add_class::<PyRTextMCDRTranslation>(TRANSLATION_TEXT)?;

    let api = "mcdreforged.api.rtext";
    modules.export(STYLE, api, &["RColor", "RColorRGB", "RColorClassic", "RStyle", "RStyleClassic"], true)?;
    let click_events = ["RClickSuggestCommand", "RClickRunCommand", "RClickOpenUrl", "RClickOpenFile", "RClickCopyToClipboard"];
    modules.export(CLICK_EVENT, api, &["RClickAction", "RAction", "RClickEvent"], true)?;
    modules.export(CLICK_EVENT, api, &click_events, true)?;
    modules.export(HOVER_EVENT, api, &["RHoverAction", "RHoverEvent", "RHoverText", "RHoverEntity", "RHoverItem"], true)?;
    modules.export(TEXT, api, &["RTextBase", "RText", "RTextTranslation", "RTextList"], true)?;
    modules.export(TRANSLATION_TEXT, api, &["RTextMCDRTranslation"], true)?;
    modules.export(SCHEMA, api, &["RTextJsonFormat"], true)?;
    Ok(())
}
