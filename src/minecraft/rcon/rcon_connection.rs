//! Simple rcon client implement. Port of `mcdreforged/minecraft/rcon/rcon_connection.py`.
//! Reference: <https://minecraft.wiki/w/RCON>
//!
//! Upstream's `AsyncRconConnection` is the same client for asyncio, which belongs to the python side

use std::fmt;
use std::io::{self, Read, Write};
use std::net::{Shutdown, TcpStream, ToSocketAddrs};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Mutex;
use std::time::Duration;

use crate::logging::MCDReforgedLogger;

#[derive(Debug)]
pub enum RconError {
    /// Port of `RconAuthenticationFail`
    AuthenticationFail,
    /// Port of `RconIncompleteReadError`
    IncompleteRead(String),
    /// The connection is not established
    NotConnected,
    /// What the server sends is not a valid packet
    BadPacket(String),
    Io(io::Error),
}

impl fmt::Display for RconError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::AuthenticationFail => f.write_str("RCON authentication failed"),
            Self::IncompleteRead(message) | Self::BadPacket(message) => f.write_str(message),
            Self::NotConnected => f.write_str("rcon is not connected"),
            Self::Io(error) => error.fmt(f),
        }
    }
}

impl std::error::Error for RconError {}

impl From<io::Error> for RconError {
    fn from(error: io::Error) -> Self {
        Self::Io(error)
    }
}

mod request_id {
    pub const LOGIN: i32 = 0;
    pub const COMMAND: i32 = 1;
    pub const ENDING_PROBE: i32 = 2;
    pub const LOGIN_FAIL: i32 = -1;
}

mod packet_type {
    #[allow(dead_code)] // what the server replies with, MCDR never sends it
    pub const COMMAND_RESPONSE: i32 = 0;
    pub const COMMAND_REQUEST: i32 = 2;
    pub const LOGIN_REQUEST: i32 = 3;
    /// an invalid id
    pub const ENDING_PACKET: i32 = 100;
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Packet {
    pub request_id: i32,
    pub packet_type: i32,
    pub payload: String,
}

impl Packet {
    pub fn new(request_id: i32, packet_type: i32, payload: impl Into<String>) -> Self {
        Self { request_id, packet_type, payload: payload.into() }
    }

    pub fn dump(&self) -> Vec<u8> {
        let mut data = Vec::with_capacity(10 + self.payload.len());
        data.extend_from_slice(&self.request_id.to_le_bytes());
        data.extend_from_slice(&self.packet_type.to_le_bytes());
        data.extend_from_slice(self.payload.as_bytes());
        data.extend_from_slice(&[0, 0]);
        data
    }

    pub fn dump_with_length_header(&self) -> Vec<u8> {
        let data = self.dump();
        let mut result = (data.len() as i32).to_le_bytes().to_vec();
        result.extend_from_slice(&data);
        result
    }

    /// data is without the length header
    pub fn load(data: &[u8]) -> Result<Self, RconError> {
        if data.len() < 10 {
            return Err(RconError::BadPacket(format!("The packet is too short: {} bytes", data.len())));
        }
        let int = |range: std::ops::Range<usize>| i32::from_le_bytes(data[range].try_into().expect("4 bytes"));
        let payload = std::str::from_utf8(&data[8..data.len() - 2]).map_err(|e| RconError::BadPacket(e.to_string()))?;
        Ok(Self { request_id: int(0..4), packet_type: int(4..8), payload: payload.to_string() })
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RconConnectionConfig {
    pub address: String,
    pub port: u16,
    pub password: String,
}

/// A simply rcon client for connect to any Minecraft servers that supports rcon protocol
pub struct RconConnection {
    pub config: RconConnectionConfig,
    /// It's used to output some warning information like failing to receive a packet
    logger: Option<MCDReforgedLogger>,
    /// It is locked for the whole time of sending a command, so it is the command lock as well
    socket: Mutex<Option<TcpStream>>,
    connected: AtomicBool,
}

impl RconConnection {
    pub const CONNECT_TIMEOUT_SEC: u64 = 10;
    pub const READ_WRITE_TIMEOUT_SEC: u64 = 60;
    /// What the size of a packet is limited to. The response packets of a minecraft server are not longer than 4KiB
    const MAX_PACKET_SIZE: usize = 16 * 1024 * 1024;

    /// Create a rcon client instance
    pub fn new(address: impl Into<String>, port: u16, password: impl Into<String>, logger: Option<MCDReforgedLogger>) -> Self {
        Self {
            config: RconConnectionConfig { address: address.into(), port, password: password.into() },
            logger,
            socket: Mutex::new(None),
            connected: AtomicBool::new(false),
        }
    }

    /// If there is a connection to the rcon server
    pub fn is_connected(&self) -> bool {
        self.connected.load(Ordering::Acquire)
    }

    fn send(socket: &mut TcpStream, packet: &Packet) -> Result<(), RconError> {
        socket.write_all(&packet.dump_with_length_header())?;
        Ok(())
    }

    fn receive(socket: &mut TcpStream, length: usize) -> Result<Vec<u8>, RconError> {
        let mut data = vec![0; length];
        let mut read_len = 0;
        while read_len < length {
            match socket.read(&mut data[read_len..]) {
                Ok(0) => {
                    return Err(RconError::IncompleteRead(format!(
                        "Connection closed by peer while reading data, expect {length}, read {read_len}"
                    )))
                }
                Ok(n) => read_len += n,
                Err(e) if e.kind() == io::ErrorKind::Interrupted => {}
                Err(e) => return Err(e.into()),
            }
        }
        Ok(data)
    }

    fn receive_packet(socket: &mut TcpStream) -> Result<Packet, RconError> {
        let header: [u8; 4] = Self::receive(socket, 4)?.try_into().expect("4 bytes");
        let length = i32::from_le_bytes(header);
        if !(0..=Self::MAX_PACKET_SIZE as i32).contains(&length) {
            return Err(RconError::BadPacket(format!("Bad packet length {length}")));
        }
        Packet::load(&Self::receive(socket, length as usize)?)
    }

    fn do_disconnect(&self, socket: &mut Option<TcpStream>) {
        if let Some(socket) = socket.take() {
            let _ = socket.shutdown(Shutdown::Both);
        }
        self.connected.store(false, Ordering::Release);
    }

    fn do_connect(&self, slot: &mut Option<TcpStream>) -> Result<bool, RconError> {
        self.do_disconnect(slot);

        // ipv4 goes first, since it is the only one that upstream tries
        let mut addresses: Vec<_> = (self.config.address.as_str(), self.config.port).to_socket_addrs()?.collect();
        addresses.sort_by_key(|address| !address.is_ipv4());
        let mut last_error = io::Error::new(io::ErrorKind::NotFound, format!("Cannot resolve address {}", self.config.address));
        let mut connection = None;
        for address in addresses {
            match TcpStream::connect_timeout(&address, Duration::from_secs(Self::CONNECT_TIMEOUT_SEC)) {
                Ok(socket) => {
                    connection = Some(socket);
                    break;
                }
                Err(e) => last_error = e,
            }
        }
        let mut socket = connection.ok_or(last_error)?;
        socket.set_nodelay(true)?;
        socket.set_read_timeout(Some(Duration::from_secs(Self::READ_WRITE_TIMEOUT_SEC)))?;
        socket.set_write_timeout(Some(Duration::from_secs(Self::READ_WRITE_TIMEOUT_SEC)))?;

        Self::send(&mut socket, &Packet::new(request_id::LOGIN, packet_type::LOGIN_REQUEST, self.config.password.as_str()))?;
        let success = Self::receive_packet(&mut socket)?.request_id != request_id::LOGIN_FAIL;
        if success {
            *slot = Some(socket);
            self.connected.store(true, Ordering::Release);
        }
        Ok(success)
    }

    /// Start a connection to the rcon server and try to log in. Returns if connect and login success
    pub fn connect(&self) -> Result<bool, RconError> {
        self.do_connect(&mut self.socket.lock().unwrap())
    }

    /// Like [`Self::connect`], and a failed login is an error. It is what entering the context manager does in upstream
    pub fn connect_strict(&self) -> Result<(), RconError> {
        match self.connect()? {
            true => Ok(()),
            false => Err(RconError::AuthenticationFail),
        }
    }

    /// Disconnect from the server
    pub fn disconnect(&self) {
        self.do_disconnect(&mut self.socket.lock().unwrap());
    }

    /// Workaround for Minecraft's buggy implementation of RCON
    ///
    /// 1. Purpose of ENDING_PROBE:
    ///    Minecraft splits long RCON responses into multiple packets,
    ///    but does not provide a clear termination signal (e.g., an empty packet) when the response ends.
    ///    We send an extra `ENDING_PROBE` packet to serve as a delimiter to detect the end of the response stream
    ///
    /// 2. Why send ENDING_PROBE later:
    ///    The MC server requires each TCP read to obtain EXACTLY one complete RCON packet,
    ///    reading partial or multiple packets causes a disconnect or data loss.
    ///    Therefore, we cannot send the COMMAND and ENDING_PROBE in one go.
    ///    We must ensure the server has finished reading the COMMAND packet before sending the ENDING_PROBE.
    ///    We achieve this by waiting for the first response packet before sending the probe
    ///
    /// See also:
    /// - <https://github.com/MCDReforged/MCDReforged/pull/411#issuecomment-3735273034>
    /// - <https://bugs.mojang.com/browse/MC/issues/MC-87863>
    fn send_once(&self, socket: &mut Option<TcpStream>, command: &str) -> Result<String, RconError> {
        let socket = socket.as_mut().ok_or(RconError::NotConnected)?;
        Self::send(socket, &Packet::new(request_id::COMMAND, packet_type::COMMAND_REQUEST, command))?;
        let mut result = String::new();

        // Even for empty response, Minecraft itself will send a response with empty payload
        // So it's guaranteed that at least one response packet will be received for our COMMAND packet
        let mut ending_probe_sent = false;
        loop {
            let packet = Self::receive_packet(socket)?;
            if packet.request_id != request_id::COMMAND {
                break;
            }
            if let Some(logger) = &self.logger {
                logger.debug(format!("Rcon received command response with utf8 len {}", packet.payload.chars().count()));
            }
            result.push_str(&packet.payload);
            if !ending_probe_sent {
                // Minecraft has finished processing the COMMAND packet, we're safe to send our ending probe packet
                Self::send(socket, &Packet::new(request_id::ENDING_PROBE, packet_type::ENDING_PACKET, "lol"))?;
                ending_probe_sent = true;
            }
        }
        Ok(result)
    }

    /// Send a command to the rcon server, with at most 3 tries.
    /// Returns the command execution result from the server, or `None` if all tries failed
    pub fn send_command(&self, command: &str) -> Option<String> {
        self.send_command_with(command, 3)
    }

    /// Like [`Self::send_command`], with the given maximum retry time of the operation
    pub fn send_command_with(&self, command: &str, max_retry_time: usize) -> Option<String> {
        let mut socket = self.socket.lock().unwrap();
        for i in 0..max_retry_time {
            match self.send_once(&mut socket, command) {
                Ok(result) => return Some(result),
                Err(e) => {
                    if let Some(logger) = &self.logger {
                        logger.warning(format!("Rcon fail to receive packet ({} / {max_retry_time}): {e}", i + 1));
                    }
                }
            }

            match self.do_connect(&mut socket) {
                Ok(true) => continue, // next try
                Ok(false) => {}
                Err(e) => {
                    if let Some(logger) = &self.logger {
                        logger.error(format!("Rcon reconnect failed, no more retry: {e}"));
                    }
                }
            }
            break;
        }
        None
    }
}

impl Drop for RconConnection {
    fn drop(&mut self) {
        self.disconnect();
    }
}

#[cfg(test)]
pub(crate) mod tests {
    use std::net::TcpListener;
    use std::thread;

    use super::*;

    /// A rcon server like the one of minecraft, on a free port of localhost. It serves until MCDR tests end
    pub(crate) fn start_fake_server(password: &'static str) -> u16 {
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let port = listener.local_addr().unwrap().port();
        thread::spawn(move || {
            for socket in listener.incoming() {
                let Ok(mut socket) = socket else { break };
                thread::spawn(move || {
                    let mut logged_in = false;
                    while let Ok(packet) = RconConnection::receive_packet(&mut socket) {
                        let mut reply = |request_id: i32, payload: &str| {
                            RconConnection::send(&mut socket, &Packet::new(request_id, packet_type::COMMAND_RESPONSE, payload))
                                .is_ok()
                        };
                        let ok = match packet.packet_type {
                            packet_type::LOGIN_REQUEST => {
                                logged_in = packet.payload == password;
                                reply(if logged_in { packet.request_id } else { request_id::LOGIN_FAIL }, "")
                            }
                            packet_type::COMMAND_REQUEST if logged_in && packet.payload == "drop" => false,
                            packet_type::COMMAND_REQUEST if logged_in => {
                                // a long response is split into multiple packets
                                reply(packet.request_id, &format!("got {}", packet.payload)) && reply(packet.request_id, ", 你好")
                            }
                            _ => reply(packet.request_id, "Unknown request"),
                        };
                        if !ok {
                            break;
                        }
                    }
                });
            }
        });
        port
    }

    #[test]
    fn packet() {
        let packet = Packet::new(1, 2, "list");
        let data = packet.dump_with_length_header();
        assert_eq!(data, [14, 0, 0, 0, 1, 0, 0, 0, 2, 0, 0, 0, b'l', b'i', b's', b't', 0, 0]);
        assert_eq!(Packet::load(&data[4..]).unwrap(), packet);
        assert!(Packet::load(&data[4..8]).is_err());
    }

    #[test]
    fn connection() {
        let port = start_fake_server("secret");
        let rcon = RconConnection::new("localhost", port, "secret", None);
        assert!(!rcon.is_connected() && rcon.send_command_with("list", 1).is_none());
        assert!(rcon.connect().unwrap() && rcon.is_connected());
        assert_eq!(rcon.send_command("list").as_deref(), Some("got list, 你好"));
        assert_eq!(rcon.send_command("say hi").as_deref(), Some("got say hi, 你好"));
        // the server closes the connection: reconnect and retry, 3 times
        assert_eq!(rcon.send_command("drop"), None);
        assert_eq!(rcon.send_command("list").as_deref(), Some("got list, 你好"));
        rcon.disconnect();
        assert!(!rcon.is_connected());

        let wrong = RconConnection::new("127.0.0.1", port, "wrong", None);
        assert!(!wrong.connect().unwrap() && !wrong.is_connected());
        assert!(matches!(wrong.connect_strict(), Err(RconError::AuthenticationFail)));
    }
}
