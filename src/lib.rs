//! MCDReforged, Rust port.
//!
//! This crate is a port of the Python project MCDReforged
//! (<https://github.com/MCDReforged/MCDReforged>, by Fallen_Breath and contributors)
//! and is distributed under the same license, LGPL-3.0-only.
//! The module layout follows the upstream Python package so the two can be compared.

// The command errors carry the context that upstream reports, which makes them big. They are not on a hot path
#![allow(clippy::result_large_err, clippy::large_enum_variant)]

pub mod cli;
pub mod command;
pub mod constants;
pub mod executor;
pub mod handler;
pub mod info_reactor;
pub mod logging;
pub mod mcdr_config;
pub mod mcdr_server;
pub mod mcdr_state;
pub mod minecraft;
pub mod permission;
pub mod plugin;
pub mod preference;
pub mod process;
pub mod python;
pub mod translation;
pub mod utils;
