//! Port of `mcdreforged/info_reactor/server_information.py`.

/// Information of the current server, inferred from the output of the server
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct ServerInformation {
    /// Server version name, e.g. `"1.15.2"`, `"1.17 Release Candidate 1"`
    pub version: Option<String>,
    /// Server IP address, e.g. `"127.0.0.1"`.
    /// Notes that this is the address that the server is listening on, not the physical server's ip address
    pub ip: Option<String>,
    /// Server port, e.g. `25565`
    pub port: Option<u32>,
}

impl ServerInformation {
    pub fn clear(&mut self) {
        *self = Self::default();
    }
}
