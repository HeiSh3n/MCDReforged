//! Minecraft text components. Port of `mcdreforged/minecraft/rtext/`.

pub mod click_event;
pub mod hover_event;
pub mod schema;
pub mod style;
pub mod text;

pub use click_event::{RAction, RClickAction, RClickEvent};
pub use hover_event::{RHoverAction, RHoverEntityName, RHoverEvent, Uuid};
pub use schema::{RTextError, RTextJsonFormat};
pub use style::{RColor, RStyle};
pub use text::{FmtArg, MessageText, RText, RTextArg, RTextBase, RTextBuilder, RTextList, RTextTranslation};

pub use crate::translation::translation_text::RTextMCDRTranslation;
