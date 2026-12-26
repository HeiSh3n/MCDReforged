//! Some customized errors. Port of `mcdreforged/utils/exception.py`.

use std::fmt;

macro_rules! message_error {
    ($($(#[$meta:meta])* $name:ident),* $(,)?) => {
        $(
            $(#[$meta])*
            #[derive(Debug, Clone, PartialEq, Eq, Default)]
            pub struct $name(pub String);

            impl $name {
                pub fn new(message: impl Into<String>) -> Self {
                    Self(message.into())
                }
            }

            impl fmt::Display for $name {
                fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
                    f.write_str(&self.0)
                }
            }

            impl std::error::Error for $name {}
        )*
    };
}

message_error!(
    /// Fail to start the server
    ServerStartError,
    /// The function call is illegal due to some reasons
    IllegalCallError,
    IllegalStateError,
    IllegalPluginStructure,
    /// When the metadata of a plugin is invalid
    BrokenMetadata,
    /// If the metadata of a plugin has not been set yet
    MetadataNotSet,
    /// infinity join
    SelfJoinError,
);
