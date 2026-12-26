//! The plugin installer: the plugin catalogue, what resolves the versions to install, and the downloader.
//! Port of `mcdreforged/plugin/installer/`.

pub mod catalogue_access;
pub mod dependency_resolver;
pub mod downloader;
pub mod meta_holder;
pub mod types;
