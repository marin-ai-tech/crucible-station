//! Robust adapter settings: address, authentication mode, connection limits, timeouts, CVars
//! (robust-protocol §12.1, §12.6).

use std::fmt;
use std::net::SocketAddr;
use std::str::FromStr;
use std::time::Duration;

use crucible_robust_net::{NetHostConfig, ROBUST_DEFAULT_PORT};

use crate::messages::{CVar, CVarValue};

/// Authentication mode (Robust `auth.mode`: `Optional = 0`, `Required = 1`, `Disabled = 2`).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum AuthMode {
    Optional,
    Required,
    Disabled,
}

impl FromStr for AuthMode {
    type Err = String;

    fn from_str(s: &str) -> Result<Self, Self::Err> {
        match s.to_ascii_lowercase().as_str() {
            "0" | "optional" => Ok(Self::Optional),
            "1" | "required" => Ok(Self::Required),
            "2" | "disabled" => Ok(Self::Disabled),
            other => Err(format!(
                "unknown authentication mode \"{other}\" (disabled, optional, required)"
            )),
        }
    }
}

/// Configuration error: the server does not start.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum ConfigError {
    /// The mode requires an external SS14 authentication server, which is out of scope.
    AuthenticationUnsupported(AuthMode),
    /// A zero limit or timeout.
    Invalid(&'static str),
}

impl fmt::Display for ConfigError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::AuthenticationUnsupported(mode) => write!(
                f,
                "authentication mode {mode:?} is not supported: sign-in through the SS14 authentication server \
                 is not implemented, only auth.mode = disabled (guest sign-in) is allowed"
            ),
            Self::Invalid(what) => write!(f, "invalid configuration: {what}"),
        }
    }
}

impl std::error::Error for ConfigError {}

/// Adapter settings. Default values match a Robust server built on the fork (§12.1).
#[derive(Clone, Debug)]
pub struct RobustConfig {
    /// UDP address. Default `[::]:1212` with dual stack (IPv4 and IPv6 on one socket).
    pub bind: SocketAddr,
    pub auth_mode: AuthMode,
    /// Limit of Lidgren connections and handshakes and the player limit (`net.max_connections`, 256).
    pub max_connections: usize,
    /// Simultaneous connections from one IP (`net.max_ip_connections`, 8).
    pub max_ip_connections: u32,
    /// Connections from one IP per window (`net.max_rapid_connections`, 3).
    pub max_rapid_connections: u32,
    /// Window for frequent connections (`net.rapid_connection_window`, 60 s).
    pub rapid_connection_window: Duration,
    /// Connection timeout without incoming datagrams (`net.connection_timeout`, 25 s).
    pub connection_timeout: Duration,
    /// How long to wait for sign-in and handshakes to finish after a Lidgren connection (our own value).
    pub handshake_timeout: Duration,
    /// Server name in the lobby header (`game.hostname`).
    pub hostname: String,
}

impl Default for RobustConfig {
    fn default() -> Self {
        Self {
            bind: SocketAddr::from(([0u16; 8], ROBUST_DEFAULT_PORT)),
            auth_mode: AuthMode::Disabled,
            max_connections: 256,
            max_ip_connections: 8,
            max_rapid_connections: 3,
            rapid_connection_window: Duration::from_secs(60),
            connection_timeout: Duration::from_secs(25),
            handshake_timeout: Duration::from_secs(30),
            hostname: "Crucible".to_owned(),
        }
    }
}

impl RobustConfig {
    /// Check before start: modes with authentication are not supported (the "Authentication is out of
    /// scope" requirement), limits and timeouts are positive.
    pub fn validate(&self) -> Result<(), ConfigError> {
        if self.auth_mode != AuthMode::Disabled {
            return Err(ConfigError::AuthenticationUnsupported(self.auth_mode));
        }
        if self.max_connections == 0 || self.max_ip_connections == 0 {
            return Err(ConfigError::Invalid("connection limit is zero"));
        }
        if self.max_rapid_connections == 0 {
            return Err(ConfigError::Invalid("frequent connection limit is zero"));
        }
        if self.connection_timeout.is_zero()
            || self.handshake_timeout.is_zero()
            || self.rapid_connection_window.is_zero()
        {
            return Err(ConfigError::Invalid("zero timeout or window"));
        }
        Ok(())
    }

    /// Network thread settings: the Lidgren parameters of a Robust server with the limits and timeout from here.
    pub fn host_config(&self) -> NetHostConfig {
        let mut host = NetHostConfig::robust_server(self.bind);
        host.dual_stack = self.bind.is_ipv6();
        host.peer.maximum_connections = self.max_connections;
        host.peer.maximum_ip_connections = self.max_ip_connections;
        host.peer.maximum_rapid_connections = self.max_rapid_connections;
        host.peer.rapid_connection_window = self.rapid_connection_window.as_secs_f64();
        host.peer.connection_timeout = self.connection_timeout.as_secs_f64();
        host
    }

    /// Replicated server CVars for the first `MsgConVars` (§12.6): tick rate, time scale,
    /// server name, player limit, visibility, shared simulation (`physics.*`, `movement.*`: the values
    /// of the fork-based reference, the `cold` capture; they must match the server simulation) and chat.
    ///
    /// `game.role_timers` = false: the server does not track played time and does not require it from roles.
    /// Without `MsgPlayTime` the client treats the time as zero and, with `true` (the client default), locks in the late-join
    /// window the roles with time requirements (§15.1; StationExpanded acceptance, wave 1).
    pub fn replicated_cvars(&self, tick_rate: u32) -> Vec<CVar> {
        use CVarValue::{Bool, Float, Int, String as Text};
        let max = i32::try_from(self.max_connections).unwrap_or(i32::MAX);
        vec![
            CVar::new("net.max_connections", Int(max)),
            CVar::new("net.pvs", Bool(true)),
            CVar::new("net.pvs_range", Float(25.0)),
            CVar::new("net.pvs_priority_range", Float(32.5)),
            CVar::new("net.tickrate", Int(i32::try_from(tick_rate).unwrap_or(30))),
            CVar::new("game.hostname", Text(self.hostname.clone())),
            CVar::new("game.time_scale", Float(1.0)),
            CVar::new("physics.target_minimum_tickrate", Int(60)),
            CVar::new("physics.grid_fixtures", Bool(true)),
            CVar::new("physics.grid_splitting", Bool(true)),
            CVar::new("physics.grid_fixture_enlargement", Float(-0.01)),
            CVar::new("physics.maxlinvelocity", Float(400.0)),
            CVar::new("physics.relative_movement", Bool(true)),
            CVar::new("physics.min_friction", Float(0.0)),
            CVar::new("physics.air_friction", Float(0.2)),
            CVar::new("physics.offgrid_friction", Float(0.05)),
            CVar::new("physics.tile_friction", Float(8.0)),
            CVar::new("physics.stop_speed", Float(0.1)),
            CVar::new("movement.mob_pushing", Bool(false)),
            CVar::new("movement.pushing_static", Bool(true)),
            CVar::new("movement.pushing_velocity_product", Float(-9999.0)),
            CVar::new("movement.pushing_cap", Float(25.0)),
            CVar::new("movement.minimum_push", Float(0.0)),
            CVar::new("movement.penetration_cap", Float(0.5)),
            CVar::new("movement.push_mass_cap", Float(1.75)),
            CVar::new("movement.crawling", Bool(true)),
            CVar::new("ooc.enabled", Bool(true)),
            CVar::new("ooc.enable_during_round", Bool(true)),
            CVar::new("chat.max_message_length", Int(1000)),
            CVar::new("game.role_timers", Bool(false)),
        ]
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn defaults_follow_robust_server() {
        let config = RobustConfig::default();
        assert_eq!(config.validate(), Ok(()));
        assert_eq!(config.bind.port(), 1212);
        let host = config.host_config();
        assert!(host.dual_stack);
        assert_eq!(host.peer.app_identifier, "RobustToolbox");
        assert_eq!(host.peer.maximum_connections, 256);
        assert_eq!(host.peer.maximum_ip_connections, 8);
        assert_eq!(host.peer.maximum_rapid_connections, 3);
        assert_eq!(host.peer.rapid_connection_window, 60.0);
        assert_eq!(host.peer.connection_timeout, 25.0);
        assert_eq!(host.peer.mtu, 700);
        assert_eq!(host.peer.ping_interval, 1.0);
    }

    #[test]
    fn auth_modes() {
        assert_eq!("disabled".parse(), Ok(AuthMode::Disabled));
        assert_eq!("1".parse(), Ok(AuthMode::Required));
        assert!("bogus".parse::<AuthMode>().is_err());
        for mode in [AuthMode::Required, AuthMode::Optional] {
            let config = RobustConfig {
                auth_mode: mode,
                ..RobustConfig::default()
            };
            let error = config.validate().unwrap_err();
            assert_eq!(error, ConfigError::AuthenticationUnsupported(mode));
            assert!(error.to_string().contains("is not supported"));
        }
    }

    #[test]
    fn replicated_cvars_carry_tick_rate_and_limits() {
        let vars = RobustConfig::default().replicated_cvars(30);
        let get = |name: &str| vars.iter().find(|v| v.name == name).map(|v| &v.value);
        assert_eq!(get("net.tickrate"), Some(&CVarValue::Int(30)));
        assert_eq!(get("net.max_connections"), Some(&CVarValue::Int(256)));
        assert_eq!(
            get("game.hostname"),
            Some(&CVarValue::String("Crucible".into()))
        );
        assert_eq!(get("game.role_timers"), Some(&CVarValue::Bool(false)));
    }
}
