//! Minecraft text components. Port of `mcdreforged/minecraft/rtext/text.py`.

use std::collections::BTreeSet;
use std::fmt;
use std::ops::Add;

use serde_json::{json, Value};

use super::click_event::{RClickAction, RClickEvent};
use super::hover_event::RHoverEvent;
use super::schema::{JsonMap, RTextError, RTextJsonFormat};
use super::style::{RColor, RStyle, CONSOLE_RESET_ALL};
use crate::translation::translation_text::RTextMCDRTranslation;
use crate::utils::pyformat::{self, PyDisplay};
use crate::utils::{json_utils, string_utils};

/// A value that can be applied to a formatter string, see [`RTextBase::format`]
#[derive(Debug, Clone, PartialEq)]
pub enum FmtArg {
    Str(String),
    Int(i64),
    Float(f64),
    Bool(bool),
    RText(RTextBase),
}

impl PyDisplay for FmtArg {
    fn py_str(&self) -> String {
        match self {
            Self::Str(s) => s.clone(),
            Self::Int(i) => i.to_string(),
            Self::Float(f) => pyformat::str_float(*f),
            Self::Bool(b) => if *b { "True" } else { "False" }.to_string(),
            Self::RText(text) => text.to_plain_text(),
        }
    }

    fn py_repr(&self) -> String {
        match self {
            Self::Str(s) => pyformat::repr_str(s),
            Self::RText(text) => format!("{text:?}"),
            other => other.py_str(),
        }
    }
}

macro_rules! impl_fmt_arg_from {
    ($($ty:ty => $variant:ident $(as $cast:ty)?),* $(,)?) => {$(
        impl From<$ty> for FmtArg {
            fn from(value: $ty) -> Self {
                Self::$variant(value $(as $cast)?)
            }
        }
    )*};
}

impl_fmt_arg_from!(
    String => Str, i64 => Int, i32 => Int as i64, u32 => Int as i64, u64 => Int as i64, usize => Int as i64,
    f64 => Float, bool => Bool, RTextBase => RText,
);

impl From<&str> for FmtArg {
    fn from(value: &str) -> Self {
        Self::Str(value.to_string())
    }
}

impl From<&String> for FmtArg {
    fn from(value: &String) -> Self {
        Self::Str(value.clone())
    }
}

impl From<MessageText> for FmtArg {
    fn from(value: MessageText) -> Self {
        match value {
            MessageText::Str(s) => Self::Str(s),
            MessageText::RText(text) => Self::RText(text),
        }
    }
}

/// A plain str or a text component. Port of `mcdreforged.utils.types.message.MessageText`
#[derive(Debug, Clone, PartialEq)]
pub enum MessageText {
    Str(String),
    RText(RTextBase),
}

impl MessageText {
    pub fn to_plain_text(&self) -> String {
        match self {
            Self::Str(s) => s.clone(),
            Self::RText(text) => text.to_plain_text(),
        }
    }

    pub fn into_rtext(self) -> RTextBase {
        match self {
            Self::Str(s) => RTextBase::from(s),
            Self::RText(text) => text,
        }
    }
}

impl fmt::Display for MessageText {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.to_plain_text())
    }
}

impl From<String> for MessageText {
    fn from(value: String) -> Self {
        Self::Str(value)
    }
}

impl From<&str> for MessageText {
    fn from(value: &str) -> Self {
        Self::Str(value.to_string())
    }
}

impl From<RTextBase> for MessageText {
    fn from(value: RTextBase) -> Self {
        Self::RText(value)
    }
}

/// The regular text component
#[derive(Debug, Clone, PartialEq, Default)]
pub struct RText {
    pub text: String,
    pub color: Option<RColor>,
    pub styles: BTreeSet<RStyle>,
    pub click_event: Option<RClickEvent>,
    pub hover_event: Option<RHoverEvent>,
}

impl RText {
    pub fn new(text: impl Into<String>) -> Self {
        Self { text: text.into(), ..Self::default() }
    }

    fn classic_style_codes(&self, color_code: fn(RColor) -> &'static str, style_code: fn(RStyle) -> &'static str) -> String {
        let mut codes = String::new();
        if let Some(color) = self.color {
            codes.push_str(color_code(color));
        }
        for style in &self.styles {
            codes.push_str(style_code(*style));
        }
        codes
    }

    fn console_style_codes(&self) -> String {
        self.classic_style_codes(RColor::console_code, RStyle::console_code)
    }

    fn legacy_style_codes(&self) -> String {
        self.classic_style_codes(RColor::mc_code, RStyle::mc_code)
    }

    fn to_json_map(&self, json_format: RTextJsonFormat) -> JsonMap {
        let mut obj = JsonMap::new();
        obj.insert("text".into(), json!(self.text));
        if let Some(color) = self.color {
            obj.insert("color".into(), json!(color.name()));
        }
        for style in &self.styles {
            obj.insert(style.name().into(), json!(true));
        }
        if let Some(click_event) = &self.click_event {
            obj.insert(json_format.click_event_key().into(), click_event.to_json_object(json_format));
        }
        if let Some(hover_event) = &self.hover_event {
            obj.insert(json_format.hover_event_key().into(), hover_event.to_json_object(json_format));
        }
        obj
    }
}

/// A translation argument of [`RTextTranslation`]: a text component, or a json value that is kept as-is
#[derive(Debug, Clone, PartialEq)]
pub enum RTextArg {
    Text(RTextBase),
    Raw(Value),
}

/// The translation text component, translated by the Minecraft client.
/// It's almost the same as [`RText`]: `base.text` is the translation key
#[derive(Debug, Clone, PartialEq)]
pub struct RTextTranslation {
    pub base: RText,
    pub args: Vec<RTextArg>,
    pub fallback: Option<String>,
}

impl RTextTranslation {
    /// Like upstream, the default color is [`RColor::Reset`]
    pub fn new(translation_key: impl Into<String>) -> Self {
        Self { base: RText { color: Some(RColor::Reset), ..RText::new(translation_key) }, args: Vec::new(), fallback: None }
    }

    pub fn translation_key(&self) -> &str {
        &self.base.text
    }

    /// Set the translation arguments
    pub fn arg(mut self, args: impl IntoIterator<Item = RTextArg>) -> Self {
        self.args = args.into_iter().collect();
        self
    }

    /// Set the translation fallback, i.e. the text to use if the translation is unknown (Minecraft >= 1.19.4)
    pub fn fallback(mut self, fallback: impl Into<String>) -> Self {
        self.fallback = Some(fallback.into());
        self
    }
}

/// A list of text components, a compound text component
#[derive(Debug, Clone, PartialEq)]
pub struct RTextList {
    pub header: Box<RTextBase>,
    pub header_empty: bool,
    pub children: Vec<RTextBase>,
}

impl Default for RTextList {
    fn default() -> Self {
        Self { header: Box::new(RTextBase::Text(RText::new(""))), header_empty: true, children: Vec::new() }
    }
}

impl RTextList {
    pub fn new(children: impl IntoIterator<Item = RTextBase>) -> Self {
        Self { children: children.into_iter().collect(), ..Self::default() }
    }

    pub fn append(&mut self, text: impl Into<RTextBase>) -> &mut Self {
        self.children.push(text.into());
        self
    }

    pub fn is_empty(&self) -> bool {
        self.children.is_empty()
    }

    pub(crate) fn set_header_text(&mut self, header_text: RTextBase) {
        *self.header = header_text;
        self.header_empty = false;
    }

    fn styling_header(&self) -> Option<&RText> {
        match &*self.header {
            RTextBase::Text(text) => Some(text),
            RTextBase::Translation(text) => Some(&text.base),
            RTextBase::List(list) => list.styling_header(),
            RTextBase::McdrTranslation(_) => None,
        }
    }
}

/// Create a [`RTextBase`] list component from anything that can be converted into a text component
///
/// ```
/// use mcdreforged::rtext_list;
/// use mcdreforged::minecraft::rtext::RText;
/// let text = rtext_list!["foo", RText::new("bar"), 3];
/// assert_eq!(text.to_plain_text(), "foobar3");
/// ```
#[macro_export]
macro_rules! rtext_list {
    ($($item:expr),* $(,)?) => {
        $crate::minecraft::rtext::RTextBase::List($crate::minecraft::rtext::RTextList::new([
            $($crate::minecraft::rtext::RTextBase::from($item)),*
        ]))
    };
}

/// A Minecraft text component, i.e. any of the component types.
/// It's the counterpart of the upstream abstract base class `RTextBase`
#[derive(Debug, Clone, PartialEq)]
pub enum RTextBase {
    Text(RText),
    Translation(RTextTranslation),
    List(RTextList),
    McdrTranslation(RTextMCDRTranslation),
}

impl RTextBase {
    // ------------------------------------------------
    //                    Outputs
    // ------------------------------------------------

    /// Return a json object representing its data, in the default json format
    pub fn to_json_object(&self) -> Value {
        self.to_json_object_with(RTextJsonFormat::default())
    }

    pub fn to_json_object_with(&self, json_format: RTextJsonFormat) -> Value {
        match self {
            Self::Text(text) => Value::Object(text.to_json_map(json_format)),
            Self::Translation(text) => {
                let mut obj = text.base.to_json_map(json_format);
                obj.shift_remove("text");
                obj.insert("translate".into(), json!(text.translation_key()));
                if !text.args.is_empty() {
                    let args = text.args.iter().map(|arg| match arg {
                        RTextArg::Text(text) => text.to_json_object(),
                        RTextArg::Raw(value) => value.clone(),
                    });
                    obj.insert("with".into(), Value::Array(args.collect()));
                }
                if let Some(fallback) = &text.fallback {
                    obj.insert("fallback".into(), json!(fallback));
                }
                Value::Object(obj)
            }
            Self::List(list) => {
                let header = if list.header_empty { json!("") } else { list.header.to_json_object_with(json_format) };
                let children = list.children.iter().map(|child| child.to_json_object_with(json_format));
                Value::Array(std::iter::once(header).chain(children).collect())
            }
            Self::McdrTranslation(text) => text.get_translated_text().to_json_object_with(json_format),
        }
    }

    /// Return a json formatted str representing its data.
    /// It can be used as the second parameter in Minecraft command `/tellraw <target> <message>` and more
    pub fn to_json_str(&self) -> String {
        self.to_json_str_with(RTextJsonFormat::default())
    }

    pub fn to_json_str_with(&self, json_format: RTextJsonFormat) -> String {
        json_utils::dumps_compact(&self.to_json_object_with(json_format))
    }

    /// Return a plain text for console display. Click event and hover event will be ignored
    pub fn to_plain_text(&self) -> String {
        match self {
            Self::Text(text) => text.text.clone(),
            Self::Translation(text) => text.translation_key().to_string(),
            Self::List(list) => list.children.iter().map(Self::to_plain_text).collect(),
            Self::McdrTranslation(text) => text.get_translated_text().to_plain_text(),
        }
    }

    fn to_styled_text(&self, codes: fn(&RText) -> String, tail: &str, render: fn(&Self) -> String) -> String {
        let wrap = |head: String, body: String| {
            let tail = if head.is_empty() { "" } else { tail };
            head + &body + tail
        };
        match self {
            Self::Text(text) => wrap(codes(text), self.to_plain_text()),
            Self::Translation(text) => wrap(codes(&text.base), self.to_plain_text()),
            Self::List(list) => {
                let head = list.styling_header().map(codes).unwrap_or_default();
                list.children.iter().map(|child| wrap(head.clone(), render(child))).collect()
            }
            Self::McdrTranslation(text) => render(&text.get_translated_text()),
        }
    }

    /// Return a colored text stained with ANSI escape code for console display.
    /// Click event and hover event will be ignored
    pub fn to_colored_text(&self) -> String {
        self.to_styled_text(RText::console_style_codes, CONSOLE_RESET_ALL, Self::to_colored_text)
    }

    /// Return a colored text stained with classic "§"-prefixed Minecraft formatting code.
    /// Click event and hover event will be ignored
    pub fn to_legacy_text(&self) -> String {
        self.to_styled_text(RText::legacy_style_codes, RColor::Reset.mc_code(), Self::to_legacy_text)
    }

    // ------------------------------------------------
    //                    Setters
    // ------------------------------------------------

    /// Apply a change on the component that holds the style of this component
    fn style_mut(&mut self, apply: &mut dyn FnMut(&mut RText)) {
        match self {
            Self::Text(text) => apply(text),
            Self::Translation(text) => apply(&mut text.base),
            Self::List(list) => {
                list.header.style_mut(apply);
                list.header_empty = false;
            }
            Self::McdrTranslation(_) => unreachable!("RTextMCDRTranslation records its style changes instead"),
        }
    }

    /// Set the color of the text
    pub fn set_color(&mut self, color: RColor) -> &mut Self {
        match self {
            Self::McdrTranslation(text) => text.push_post_process(PostProcess::Color(color)),
            _ => self.style_mut(&mut |text| text.color = Some(color)),
        }
        self
    }

    /// Set the styles of the text
    pub fn set_styles(&mut self, styles: impl IntoIterator<Item = RStyle>) -> &mut Self {
        let styles: BTreeSet<RStyle> = styles.into_iter().collect();
        match self {
            Self::McdrTranslation(text) => text.push_post_process(PostProcess::Styles(styles)),
            _ => self.style_mut(&mut |text| text.styles = styles.clone()),
        }
        self
    }

    /// Set the click event
    pub fn set_click_event(&mut self, click_event: RClickEvent) -> &mut Self {
        match self {
            Self::McdrTranslation(text) => text.push_post_process(PostProcess::ClickEvent(click_event)),
            _ => self.style_mut(&mut |text| text.click_event = Some(click_event.clone())),
        }
        self
    }

    /// Set the click event by providing the action type and the action value.
    /// It works for click actions that accept exactly 1 argument
    pub fn set_click_event_by_action(&mut self, action: RClickAction, value: impl Into<Value>) -> Result<&mut Self, RTextError> {
        Ok(self.set_click_event(RClickEvent::from_action_value(action, &value.into())?))
    }

    /// Set the hover event
    pub fn set_hover_event(&mut self, hover_event: RHoverEvent) -> &mut Self {
        match self {
            Self::McdrTranslation(text) => text.push_post_process(PostProcess::HoverEvent(hover_event)),
            _ => self.style_mut(&mut |text| text.hover_event = Some(hover_event.clone())),
        }
        self
    }

    /// Set the hover text
    pub fn set_hover_text(&mut self, text: impl Into<RTextBase>) -> &mut Self {
        self.set_hover_event(RHoverEvent::text(text))
    }

    // ------------------------------------------------
    //                    Factories
    // ------------------------------------------------

    /// Just like `str::join`, it concatenates any number of texts with the divider
    pub fn join<T: Into<RTextBase>>(divider: impl Into<RTextBase>, texts: impl IntoIterator<Item = T>) -> RTextBase {
        let divider = divider.into();
        let mut result = RTextList::default();
        for (i, item) in texts.into_iter().enumerate() {
            if i > 0 {
                result.append(divider.clone());
            }
            result.append(item);
        }
        Self::List(result)
    }

    /// Just like python's `str.format`, it uses the args and kwargs to build a formatted text component based on the formatter
    ///
    /// ```
    /// use mcdreforged::minecraft::rtext::*;
    /// let args = [RText::new("1").color(RColor::Blue).into(), "2".into()];
    /// let text = RTextBase::format("a={},b={},c={c}", &args, &[("c".to_string(), 3.into())]).unwrap();
    /// assert_eq!(text.to_plain_text(), "a=1,b=2,c=3");
    /// ```
    pub fn format(fmt: &str, args: &[FmtArg], kwargs: &[(String, FmtArg)]) -> Result<RTextBase, String> {
        let mut rtext_elements: Vec<(String, RTextBase)> = Vec::new();
        let mut hide_rtext = |arg: &FmtArg| match arg {
            FmtArg::RText(text) => {
                let placeholder = format!("@@MCDR#RText.FMT#PH#{}@@", rtext_elements.len());
                rtext_elements.push((placeholder.clone(), text.clone()));
                FmtArg::Str(placeholder)
            }
            other => other.clone(),
        };
        let args: Vec<FmtArg> = args.iter().map(&mut hide_rtext).collect();
        let kwargs: Vec<(String, FmtArg)> = kwargs.iter().map(|(key, value)| (key.clone(), hide_rtext(value))).collect();

        let mut texts: Vec<MessageText> = vec![MessageText::Str(pyformat::format(fmt, &args, &kwargs)?)];
        for (placeholder, rtext) in rtext_elements {
            let mut new_texts = Vec::new();
            for text in texts {
                match text {
                    MessageText::Str(text) => {
                        for (j, ele) in text.split(&placeholder).enumerate() {
                            if j > 0 {
                                new_texts.push(MessageText::RText(rtext.clone()));
                            }
                            if !ele.is_empty() {
                                new_texts.push(MessageText::Str(ele.to_string()));
                            }
                        }
                    }
                    other => new_texts.push(other),
                }
            }
            texts = new_texts;
        }
        Ok(Self::List(RTextList::new(texts.into_iter().map(MessageText::into_rtext))))
    }

    /// Convert a json object into a text component.
    /// `json_format` can be `None` for auto-detection
    pub fn from_json_object(data: &Value, json_format: Option<RTextJsonFormat>) -> Result<RTextBase, RTextError> {
        match data {
            Value::String(text) => Ok(Self::from(text.as_str())),
            Value::Array(items) => {
                let mut text = RTextList::default();
                let mut components = items.iter().map(|item| Self::from_json_object(item, json_format));
                if let Some(header) = components.next() {
                    let header = header?;
                    if items[0] != "" {
                        text.set_header_text(header);
                    }
                    text.children = components.collect::<Result<_, _>>()?;
                }
                Ok(Self::List(text))
            }
            Value::Object(obj) => Self::from_json_dict(obj, json_format),
            _ => Err(RTextError::Type(format!("Unsupported data {data}"))),
        }
    }

    fn from_json_dict(data: &JsonMap, json_format: Option<RTextJsonFormat>) -> Result<RTextBase, RTextError> {
        // like python's str(), but for the json value
        let to_str = |value: &Value| match value {
            Value::String(s) => s.clone(),
            other => other.to_string(),
        };
        let from_json_objects = |values: &Value| -> Result<Vec<RTextBase>, RTextError> {
            let values = values.as_array().ok_or_else(|| RTextError::Type(format!("Expected a list, got {values}")))?;
            values.iter().map(|value| Self::from_json_object(value, None)).collect()
        };

        let mut text: RTextBase = if let Some(text) = data.get("text") {
            RText::new(to_str(text)).into()
        } else if let Some(key) = data.get("translate") {
            let tr_args = match data.get("with") {
                Some(tr_args) => from_json_objects(tr_args)?,
                None => Vec::new(),
            };
            RTextTranslation::new(to_str(key)).arg(tr_args.into_iter().map(RTextArg::Text)).into()
        } else {
            return Err(RTextError::Value(format!("No method to create RText from {}", Value::Object(data.clone()))));
        };
        if let Some(siblings @ Value::Array(_)) = data.get("extra") {
            let mut text_list = RTextList::default();
            text_list.set_header_text(text);
            text_list.children = from_json_objects(siblings)?;
            text = Self::List(text_list);
        }

        text.set_styles(RStyle::ALL.into_iter().filter(|style| data.get(style.name()).is_some_and(json_utils::is_truthy)));
        if let Some(Value::String(color)) = data.get("color") {
            if let Ok(color) = RColor::from_mc_value(color) {
                text.set_color(color);
            }
        }

        // Like upstream, a missing key inside the event object is tolerated, other problems are not
        fn tolerate_missing_key<T>(result: Result<T, RTextError>) -> Result<Option<T>, RTextError> {
            match result {
                Ok(value) => Ok(Some(value)),
                Err(RTextError::Key(_)) => Ok(None),
                Err(e) => Err(e),
            }
        }
        let json_format = json_format.unwrap_or_else(|| RTextJsonFormat::guess(data));
        if let Some(click_event @ Value::Object(_)) = data.get(json_format.click_event_key()) {
            if let Some(click_event) = tolerate_missing_key(RClickEvent::from_json_object(click_event, json_format))? {
                text.set_click_event(click_event);
            }
        }
        if let Some(hover_event @ Value::Object(_)) = data.get(json_format.hover_event_key()) {
            if let Some(hover_event) = tolerate_missing_key(RHoverEvent::from_json_object(hover_event, json_format))? {
                text.set_hover_event(hover_event);
            }
        }
        Ok(text)
    }
}

/// A style change recorded by a [`RTextMCDRTranslation`], to be applied on the translated text
#[derive(Debug, Clone, PartialEq)]
pub(crate) enum PostProcess {
    Color(RColor),
    Styles(BTreeSet<RStyle>),
    ClickEvent(RClickEvent),
    HoverEvent(RHoverEvent),
}

impl PostProcess {
    pub(crate) fn apply(&self, text: &mut RTextBase) {
        match self {
            Self::Color(color) => text.set_color(*color),
            Self::Styles(styles) => text.set_styles(styles.iter().copied()),
            Self::ClickEvent(click_event) => text.set_click_event(click_event.clone()),
            Self::HoverEvent(hover_event) => text.set_hover_event(hover_event.clone()),
        };
    }
}

/// The chaining style setters, for every type of text component. All of them return a [`RTextBase`]
///
/// ```
/// use mcdreforged::minecraft::rtext::*;
/// let text = RText::new("click me").color(RColor::Green).c(RClickEvent::run_command("/say hi")).h("some hover text");
/// assert_eq!(text.to_plain_text(), "click me");
/// ```
pub trait RTextBuilder: Into<RTextBase> {
    fn color(self, color: RColor) -> RTextBase {
        let mut text = self.into();
        text.set_color(color);
        text
    }

    fn styles(self, styles: impl IntoIterator<Item = RStyle>) -> RTextBase {
        let mut text = self.into();
        text.set_styles(styles);
        text
    }

    fn style(self, style: RStyle) -> RTextBase {
        self.styles([style])
    }

    /// The short form of [`RTextBase::set_click_event`]
    fn c(self, click_event: RClickEvent) -> RTextBase {
        let mut text = self.into();
        text.set_click_event(click_event);
        text
    }

    /// The short form of [`RTextBase::set_hover_text`]
    fn h(self, hover_text: impl Into<RTextBase>) -> RTextBase {
        let mut text = self.into();
        text.set_hover_text(hover_text);
        text
    }
}

impl RTextBuilder for RTextBase {}
impl RTextBuilder for RText {}
impl RTextBuilder for RTextTranslation {}
impl RTextBuilder for RTextList {}
impl RTextBuilder for RTextMCDRTranslation {}

impl fmt::Display for RTextBase {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.to_plain_text())
    }
}

macro_rules! impl_rtext_from {
    ($($ty:ty => $variant:ident),* $(,)?) => {$(
        impl From<$ty> for RTextBase {
            fn from(value: $ty) -> Self {
                Self::$variant(value)
            }
        }
    )*};
}

impl_rtext_from!(RText => Text, RTextTranslation => Translation, RTextList => List, RTextMCDRTranslation => McdrTranslation);

macro_rules! impl_rtext_from_display {
    ($($ty:ty),* $(,)?) => {$(
        impl From<$ty> for RTextBase {
            fn from(value: $ty) -> Self {
                Self::Text(RText::new(value.to_string()))
            }
        }
    )*};
}

impl_rtext_from_display!(&str, String, &String, char, i32, i64, u32, u64, usize);

impl From<f64> for RTextBase {
    fn from(value: f64) -> Self {
        Self::Text(RText::new(pyformat::str_float(value)))
    }
}

impl From<MessageText> for RTextBase {
    fn from(value: MessageText) -> Self {
        value.into_rtext()
    }
}

impl<T: Into<RTextBase>> Add<T> for RTextBase {
    type Output = RTextBase;

    fn add(self, other: T) -> RTextBase {
        Self::List(RTextList::new([self, other.into()]))
    }
}

impl Add<RTextBase> for &str {
    type Output = RTextBase;

    fn add(self, other: RTextBase) -> RTextBase {
        RTextBase::List(RTextList::new([self.into(), other]))
    }
}

/// Remove the "§"-prefixed formatting codes, see [`string_utils::clean_minecraft_color_code`]
pub fn clean_legacy_codes(text: &str) -> String {
    string_utils::clean_minecraft_color_code(text)
}

/// Port of `tests/rtext/test_rtext.py`, plus the RText api tests in `test_click_event.py` and `test_hover_event.py`
#[cfg(test)]
mod tests {
    use super::*;
    use crate::minecraft::rtext::RTextJsonFormat::{V1_21_5, V1_7};

    const RED: &str = "\x1b[91m";
    const YELLOW: &str = "\x1b[93m";
    const BLUE: &str = "\x1b[94m";
    const BRIGHT: &str = "\x1b[1m";
    const RESET: &str = "\x1b[0m";

    fn foo_bar_baz() -> RTextBase {
        rtext_list!["foo", RText::new("bar").color(RColor::Yellow), "baz"]
    }

    #[test]
    fn to_plain_text() {
        assert_eq!("foo", RTextBase::from(RText::new("foo")).to_plain_text());
        assert_eq!("foo", RText::new("foo").color(RColor::Red).to_plain_text());
        assert_eq!("foo", RText::new("foo").color(RColor::Red).style(RStyle::Bold).to_plain_text());

        let mut text = foo_bar_baz();
        assert_eq!("foobarbaz", text.to_plain_text());
        assert_eq!("foobarbaz", text.set_color(RColor::Blue).to_plain_text());
        assert_eq!("foobarbaz", text.set_color(RColor::Blue).set_styles([RStyle::Italic]).to_plain_text());
        assert_eq!("foobarbaz", text.to_string());
    }

    #[test]
    fn to_colored_text() {
        assert_eq!("foo", RTextBase::from("foo").to_colored_text());
        assert_eq!(format!("{RED}foo{RESET}"), RText::new("foo").color(RColor::Red).to_colored_text());
        assert_eq!(
            format!("{RED}{BRIGHT}foo{RESET}"),
            RText::new("foo").color(RColor::Red).style(RStyle::Bold).to_colored_text()
        );

        let mut text = foo_bar_baz();
        assert_eq!(format!("foo{YELLOW}bar{RESET}baz"), text.to_colored_text());
        let s = format!("{BLUE}foo{RESET}{BLUE}{YELLOW}bar{RESET}{RESET}{BLUE}baz{RESET}");
        assert_eq!(s, text.set_color(RColor::Blue).to_colored_text());
        assert_eq!(s, text.set_color(RColor::Blue).set_styles([RStyle::Italic]).to_colored_text());
    }

    #[test]
    fn to_legacy_text() {
        assert_eq!("foo", RTextBase::from("foo").to_legacy_text());
        assert_eq!("§cfoo§r", RText::new("foo").color(RColor::Red).to_legacy_text());
        assert_eq!("§c§lfoo§r", RText::new("foo").color(RColor::Red).style(RStyle::Bold).to_legacy_text());

        let mut text = foo_bar_baz();
        assert_eq!("foo§ebar§rbaz", text.to_legacy_text());
        assert_eq!("§9foo§r§9§ebar§r§r§9baz§r", text.set_color(RColor::Blue).to_legacy_text());
        assert_eq!("§9§ofoo§r§9§o§ebar§r§r§9§obaz§r", text.set_color(RColor::Blue).set_styles([RStyle::Italic]).to_legacy_text());
    }

    #[test]
    fn click_event_api() {
        let text = RText::new("foo").c(RClickEvent::suggest_command("/say something"));
        let js_1_7 = json!({"text": "foo", "clickEvent": {"action": "suggest_command", "value": "/say something"}});
        let js_1_21_5 = json!({"text": "foo", "click_event": {"action": "suggest_command", "command": "/say something"}});
        assert_eq!(text.to_json_object_with(V1_7), js_1_7);
        assert_eq!(text.to_json_object_with(V1_21_5), js_1_21_5);

        let mut other = RTextBase::from("foo");
        other.set_click_event_by_action(RClickAction::SuggestCommand, "/say something").unwrap();
        assert_eq!(text, other);
        assert_eq!(text, RTextBase::from_json_object(&js_1_7, None).unwrap());
        assert_eq!(text, RTextBase::from_json_object(&js_1_21_5, None).unwrap());
    }

    #[test]
    fn hover_event_api() {
        let mut text = RTextBase::from("foo");
        text.set_hover_event(RHoverEvent::text(RText::new("bar")));
        let js_1_7 = json!({"text": "foo", "hoverEvent": {"action": "show_text", "value": {"text": "bar"}}});
        let js_1_21_5 = json!({"text": "foo", "hover_event": {"action": "show_text", "value": {"text": "bar"}}});
        assert_eq!(text.to_json_object_with(V1_7), js_1_7);
        assert_eq!(text.to_json_object_with(V1_21_5), js_1_21_5);

        assert_eq!(text, RText::new("foo").h(RText::new("bar")));
        assert_eq!(text, RTextBase::from_json_object(&js_1_7, None).unwrap());
        assert_eq!(text, RTextBase::from_json_object(&js_1_21_5, None).unwrap());
    }

    #[test]
    fn json_str() {
        let text = rtext_list!["a", RText::new("b").color(RColor::Red).style(RStyle::Bold)];
        assert_eq!(text.to_json_str(), r#"["",{"text":"a"},{"text":"b","color":"red","bold":true}]"#);
        assert_eq!(text, RTextBase::from_json_object(&text.to_json_object(), None).unwrap());

        let text: RTextBase = RTextTranslation::new("some.key").arg([RTextArg::Raw(json!(1))]).fallback("fb").into();
        assert_eq!(text.to_json_str(), r#"{"color":"reset","translate":"some.key","with":[1],"fallback":"fb"}"#);
        assert_eq!(text.to_plain_text(), "some.key");

        let data = json!({"translate": "k", "with": ["x"], "extra": [{"text": "y", "italic": true}], "color": "#00AAFF"});
        let text = RTextBase::from_json_object(&data, None).unwrap();
        assert_eq!(
            text.to_json_str(),
            r##"[{"color":"#00AAFF","translate":"k","with":[{"text":"x"}]},{"text":"y","italic":true}]"##
        );
        assert!(RTextBase::from_json_object(&json!({"nope": 1}), None).is_err());
        assert!(RTextBase::from_json_object(&json!(1), None).is_err());
    }

    #[test]
    fn join_format_add() {
        let text = RTextBase::join(",", [RTextBase::from(RText::new("1")), "2".into(), 3.into()]);
        assert_eq!(text.to_plain_text(), "1,2,3");

        let blue = RText::new("1").color(RColor::Blue);
        let text = RTextBase::format("a={},b={},c={c}", &[blue.clone().into(), "2".into()], &[("c".into(), 3.into())]).unwrap();
        assert_eq!(text.to_plain_text(), "a=1,b=2,c=3");
        assert_eq!(text, rtext_list!["a=", blue.clone(), ",b=2,c=3"]);

        assert_eq!((blue.clone() + "x").to_plain_text(), "1x");
        assert_eq!(("x" + blue).to_plain_text(), "x1");
    }
}
