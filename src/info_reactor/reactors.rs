//! The info reactors of MCDR. Port of `mcdreforged/info_reactor/impl/`.

use std::sync::Arc;

use super::abstract_info_reactor::AbstractInfoReactor;
use super::info::Info;
use crate::logging::DebugOption;
use crate::mcdr_server::ServerHandle;
use crate::mcdr_state::MCDReforgedFlag;
use crate::plugin::plugin_event::MCDRPluginEvents;
use crate::plugin::plugin_manager::DispatchEventPolicy;
use crate::utils::future::{task_error, TaskError};

/// Port of `general_reactor.py`: runs the commands, and dispatches the info events
pub struct GeneralReactor(pub ServerHandle);

impl AbstractInfoReactor for GeneralReactor {
    fn name(&self) -> String {
        "GeneralReactor".to_string()
    }

    fn react(&self, info: &Arc<Info>) -> Result<(), TaskError> {
        let server = self.0.get();
        if let (Some(content), Some(command_source)) = (&info.content, info.get_command_source()) {
            server.command_manager.execute_command(content, command_source);
        }

        // The subsequent code flow needs to check the `cancel_send_to_server` status of the `info`,
        // so the `dispatch_event` calls here cannot be delayed with `DispatchEventPolicy::AlwaysNewTask`
        let dp_ensure_on_thread = DispatchEventPolicy::EnsureOnThread;
        let _ = server.plugin_manager.dispatch_event_with(
            &MCDRPluginEvents::GENERAL_INFO,
            vec![info.clone().into()],
            dp_ensure_on_thread,
            false,
        );

        if info.is_user() {
            let _ = server.plugin_manager.dispatch_event_with(
                &MCDRPluginEvents::USER_INFO,
                vec![info.clone().into()],
                dp_ensure_on_thread,
                false,
            );
        }
        Ok(())
    }
}

/// Port of `player_reactor.py`: tells when a player joins or leaves
pub struct PlayerReactor(pub ServerHandle);

impl AbstractInfoReactor for PlayerReactor {
    fn name(&self) -> String {
        "PlayerReactor".to_string()
    }

    fn react(&self, info: &Arc<Info>) -> Result<(), TaskError> {
        if !info.is_from_server() {
            return Ok(());
        }
        let server = self.0.get();
        let handler = server.server_handler_manager.get_current_handler();

        // on_player_joined
        if let Some(player) = handler.parse_player_joined(info) {
            server.logger.mdebug("Player joined detected", Some(DebugOption::Reactor));
            server.permission_manager.touch_player(&player).map_err(task_error)?;
            server.plugin_manager.dispatch_event(&MCDRPluginEvents::PLAYER_JOINED, vec![player.into(), info.clone().into()]);
        }

        // on_player_left
        if let Some(player) = handler.parse_player_left(info) {
            server.logger.mdebug("Player left detected", Some(DebugOption::Reactor));
            server.plugin_manager.dispatch_event(&MCDRPluginEvents::PLAYER_LEFT, vec![player.into()]);
        }
        Ok(())
    }
}

/// Port of `server_reactor.py`: follows the state of the server
pub struct ServerReactor(pub ServerHandle);

impl AbstractInfoReactor for ServerReactor {
    fn name(&self) -> String {
        "ServerReactor".to_string()
    }

    fn on_server_start(&self) {
        self.0.get().server_information.lock().unwrap().clear();
    }

    fn react(&self, info: &Arc<Info>) -> Result<(), TaskError> {
        if !info.is_from_server() {
            return Ok(());
        }
        let server = self.0.get();
        let handler = server.server_handler_manager.get_current_handler();

        if handler.test_server_startup_done(info) {
            server.logger.mdebug("Server startup detected", Some(DebugOption::Reactor));
            server.add_flag(MCDReforgedFlag::SERVER_STARTUP);
            server.plugin_manager.dispatch_event(&MCDRPluginEvents::SERVER_STARTUP, vec![]);
        }

        if let Some(version) = handler.parse_server_version(info) {
            server.logger.mdebug(format!("Server version detected: {version}"), Some(DebugOption::Reactor));
            server.server_information.lock().unwrap().version = Some(version);
        }

        if let Some((ip, port)) = handler.parse_server_address(info) {
            server.logger.mdebug(format!("Server ip detected: {ip}:{port}"), Some(DebugOption::Reactor));
            let mut server_information = server.server_information.lock().unwrap();
            server_information.ip = Some(ip);
            server_information.port = Some(port);
        }

        if handler.test_rcon_started(info) {
            server.logger.mdebug("Server rcon started detected", Some(DebugOption::Reactor));
            server.add_flag(MCDReforgedFlag::SERVER_RCON_READY);
            server.connect_rcon();
        }

        // notes that it might happen more than once in the server lifecycle
        if handler.test_server_stopping(info) {
            server.logger.mdebug("Server stopping detected", Some(DebugOption::Reactor));
            server.rcon_manager.disconnect();
        }
        Ok(())
    }
}
