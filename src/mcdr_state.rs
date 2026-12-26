//! Port of `mcdreforged/mcdr_state.py`.

use std::fmt;
use std::ops::{BitOr, Not};

/// The flags of a running MCDR
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct MCDReforgedFlag(u8);

impl MCDReforgedFlag {
    /// placeholder
    pub const NONE: Self = Self(1);
    /// ctrl-c flag
    pub const INTERRUPT: Self = Self(2);
    /// set after server startup
    pub const SERVER_STARTUP: Self = Self(4);
    /// set after server started its rcon. used to start the rcon server
    pub const SERVER_RCON_READY: Self = Self(8);
    /// if MCDR exit after server stop. can be modified by plugins
    pub const EXIT_AFTER_STOP: Self = Self(16);

    const NAMES: [(Self, &'static str); 5] = [
        (Self::NONE, "NONE"),
        (Self::INTERRUPT, "INTERRUPT"),
        (Self::SERVER_STARTUP, "SERVER_STARTUP"),
        (Self::SERVER_RCON_READY, "SERVER_RCON_READY"),
        (Self::EXIT_AFTER_STOP, "EXIT_AFTER_STOP"),
    ];

    pub const fn contains(self, flag: Self) -> bool {
        self.0 & flag.0 == flag.0
    }

    pub fn insert(&mut self, flag: Self) {
        self.0 |= flag.0;
    }

    pub fn remove(&mut self, flag: Self) {
        self.0 &= !flag.0;
    }
}

impl Default for MCDReforgedFlag {
    fn default() -> Self {
        Self::NONE
    }
}

impl BitOr for MCDReforgedFlag {
    type Output = Self;

    fn bitor(self, rhs: Self) -> Self {
        Self(self.0 | rhs.0)
    }
}

impl Not for MCDReforgedFlag {
    type Output = Self;

    fn not(self) -> Self {
        Self(!self.0 & 0b11111)
    }
}

impl fmt::Display for MCDReforgedFlag {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        let names: Vec<&str> = Self::NAMES.iter().filter(|(flag, _)| self.contains(*flag)).map(|(_, name)| *name).collect();
        write!(f, "MCDReforgedFlag.{}", if names.is_empty() { "0".to_string() } else { names.join("|") })
    }
}

macro_rules! state_enum {
    ($(#[$meta:meta])* $name:ident { $($(#[$variant_meta:meta])* $variant:ident = ($upper:literal, $value:literal)),* $(,)? }) => {
        $(#[$meta])*
        #[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
        pub enum $name {
            $($(#[$variant_meta])* $variant),*
        }

        impl $name {
            /// The translation key of the state
            pub fn value(self) -> &'static str {
                match self {
                    $(Self::$variant => $value),*
                }
            }

            pub fn in_state(self, states: &[Self]) -> bool {
                states.contains(&self)
            }
        }

        impl fmt::Display for $name {
            fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
                match self {
                    $(Self::$variant => write!(f, "{}.{}", stringify!($name), $upper)),*
                }
            }
        }
    };
}

state_enum!(MCDReforgedState {
    /// Just entered construction method
    Initializing = ("INITIALIZING", "mcdr_state.initializing"),
    /// Construction finished
    Initialized = ("INITIALIZED", "mcdr_state.initialized"),
    /// MCDR started and is running
    Running = ("RUNNING", "mcdr_state.running"),
    /// MCDR is stopping and making some cleaning things
    PreStopped = ("PRE_STOPPED", "mcdr_state.pre_stopped"),
    /// MCDR is stopped
    Stopped = ("STOPPED", "mcdr_state.stopped"),
});

state_enum!(ServerState {
    /// Server is stopped
    Stopped = ("STOPPED", "server_state.stopped"),
    /// Server is being stopped by MCDR
    Stopping = ("STOPPING", "server_state.stopping"),
    /// Server is running
    Running = ("RUNNING", "server_state.running"),
});

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn in_state() {
        assert!(ServerState::Stopped.in_state(&[ServerState::Stopped]));
        assert!(MCDReforgedState::Initializing.in_state(&[MCDReforgedState::Initializing, MCDReforgedState::Running]));
        assert!(!MCDReforgedState::Stopped.in_state(&[MCDReforgedState::Initializing, MCDReforgedState::Running]));
        assert_eq!(MCDReforgedState::PreStopped.to_string(), "MCDReforgedState.PRE_STOPPED");
    }

    #[test]
    fn flags() {
        let mut flags = MCDReforgedFlag::default();
        flags.insert(MCDReforgedFlag::SERVER_STARTUP);
        flags.insert(MCDReforgedFlag::SERVER_RCON_READY);
        assert!(flags.contains(MCDReforgedFlag::SERVER_STARTUP) && !flags.contains(MCDReforgedFlag::INTERRUPT));
        assert_eq!(
            (MCDReforgedFlag::SERVER_STARTUP | MCDReforgedFlag::SERVER_RCON_READY).to_string(),
            "MCDReforgedFlag.SERVER_STARTUP|SERVER_RCON_READY"
        );
        flags.remove(MCDReforgedFlag::SERVER_STARTUP | MCDReforgedFlag::SERVER_RCON_READY);
        assert_eq!(flags, MCDReforgedFlag::NONE);
    }
}
