//! A more flexible interface for rcon support. It also wrap everything to make sure no error can escape.
//! Port of `mcdreforged/minecraft/rcon/rcon_manager.py`.

use std::sync::{Arc, Mutex};

use super::rcon_connection::RconConnection;
use crate::fmt_args;
use crate::logging::MCDReforgedLogger;
use crate::translation::translator::Translator;

pub struct RconManager {
    logger: MCDReforgedLogger,
    rcon: Mutex<Option<Arc<RconConnection>>>,
    tr: Translator,
}

impl Default for RconManager {
    fn default() -> Self {
        Self::new()
    }
}

impl RconManager {
    pub fn new() -> Self {
        Self { logger: MCDReforgedLogger::get(), rcon: Mutex::new(None), tr: Translator::internal("rcon_manager") }
    }

    fn running_rcon(&self) -> Option<Arc<RconConnection>> {
        self.rcon.lock().unwrap().clone().filter(|rcon| rcon.is_connected())
    }

    pub fn is_running(&self) -> bool {
        self.running_rcon().is_some()
    }

    pub fn connect(&self, address: &str, port: u16, password: &str) {
        if self.is_running() {
            self.disconnect();
        }
        let rcon = Arc::new(RconConnection::new(address, port, password, Some(self.logger.clone())));
        let endpoint = format!("{address}:{port}");
        match rcon.connect() {
            Err(e) => {
                self.logger.exception(self.tr.tr("connect.connection_fail", fmt_args![endpoint, e.to_string()]), &e);
                *self.rcon.lock().unwrap() = None;
            }
            Ok(success) => {
                *self.rcon.lock().unwrap() = Some(rcon);
                if success {
                    self.logger.info(self.tr.tr("connect.connected", fmt_args![]));
                } else {
                    self.logger.error(self.tr.tr("connect.wrong_password", fmt_args![endpoint]));
                }
            }
        }
    }

    pub fn disconnect(&self) {
        if let Some(rcon) = self.running_rcon() {
            rcon.disconnect();
            self.logger.info(self.tr.tr("disconnect.disconnected", fmt_args![]));
        }
        *self.rcon.lock().unwrap() = None;
    }

    /// The result of the command from the server. `None` if rcon is not running, or if it fails
    pub fn send_command(&self, command: &str) -> Option<String> {
        self.running_rcon()?.send_command(command)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::minecraft::rcon::rcon_connection::tests::start_fake_server;

    #[test]
    fn manager() {
        let port = start_fake_server("pw");
        let manager = RconManager::new();
        assert!(!manager.is_running() && manager.send_command("list").is_none());
        manager.connect("127.0.0.1", port, "nope");
        assert!(!manager.is_running());
        manager.connect("127.0.0.1", port, "pw");
        assert!(manager.is_running());
        assert_eq!(manager.send_command("list").as_deref(), Some("got list, 你好"));
        manager.disconnect();
        assert!(!manager.is_running());
        manager.connect("127.0.0.1", 1, "pw");
        assert!(!manager.is_running());
    }
}
