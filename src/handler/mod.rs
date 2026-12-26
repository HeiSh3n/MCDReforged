//! Server handlers. Port of `mcdreforged/handler/`.

pub mod abstract_server_handler;
pub mod basic;
pub mod minecraft;
pub mod proxy;
pub mod server_handler;
pub mod server_handler_manager;

pub use basic::BasicHandler;
pub use minecraft::MinecraftHandler;
pub use proxy::{BungeecordHandler, VelocityHandler};
pub use server_handler::ServerHandler;
