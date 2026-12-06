// @provenance
// source: https://github.com/space-wizards/lidgren-network-gen3
// ref: 4a111ba2e392bc0adcf2b724999c40cbbaae4662
// path: Lidgren.Network/NetPeerConfiguration.cs
// modified: yes
// @end-provenance
//
// Ported to Rust from Lidgren.Network (lidgren-network-gen3, Space Wizards fork); modified.
// Notices of the source (file headers and LICENSE of the repository), verbatim:
//
// Copyright (c) 2010 Michael Lidgren
//
// The MIT License (MIT)
//
// Copyright (c) 2015 lidgren
// Copyright (c) 2026 Space Station 14 Contributors
//
// Permission is hereby granted, free of charge, to any person obtaining a copy
// of this software and associated documentation files (the "Software"), to deal
// in the Software without restriction, including without limitation the rights
// to use, copy, modify, merge, publish, distribute, sublicense, and/or sell
// copies of the Software, and to permit persons to whom the Software is
// furnished to do so, subject to the following conditions:
//
// The above copyright notice and this permission notice shall be included in all
// copies or substantial portions of the Software.
//
// THE SOFTWARE IS PROVIDED "AS IS", WITHOUT WARRANTY OF ANY KIND, EXPRESS OR
// IMPLIED, INCLUDING BUT NOT LIMITED TO THE WARRANTIES OF MERCHANTABILITY,
// FITNESS FOR A PARTICULAR PURPOSE AND NONINFRINGEMENT. IN NO EVENT SHALL THE
// AUTHORS OR COPYRIGHT HOLDERS BE LIABLE FOR ANY CLAIM, DAMAGES OR OTHER
// LIABILITY, WHETHER IN AN ACTION OF CONTRACT, TORT OR OTHERWISE, ARISING FROM,
// OUT OF OR IN CONNECTION WITH THE SOFTWARE OR THE USE OR OTHER DEALINGS IN THE
// SOFTWARE.

//! Peer settings (`NetPeerConfiguration`, the subset used by Robust).

use std::net::SocketAddr;

use crate::fragment::ReassemblyLimits;

/// Lidgren application identifier used by Robust (robust-protocol §1).
pub const ROBUST_APP_IDENTIFIER: &str = "RobustToolbox";
/// Default Robust UDP port.
pub const ROBUST_DEFAULT_PORT: u16 = 1212;

/// Lidgren peer settings.
#[derive(Debug, Clone, PartialEq)]
pub struct NetPeerConfiguration {
    /// Application identifier; must match on both sides.
    pub app_identifier: String,
    /// Accept incoming `Connect` (server).
    pub accept_incoming_connections: bool,
    /// Maximum number of connections, including handshakes; beyond it the connection is refused with "Server full".
    pub maximum_connections: usize,
    /// Maximum number of connections from one IP; beyond it the connection is refused.
    pub maximum_ip_connections: u32,
    /// How many connections from one IP are allowed within the `rapid_connection_window`.
    pub maximum_rapid_connections: u32,
    /// Window for counting frequent connections, in seconds.
    pub rapid_connection_window: f64,
    /// How many connections are "forgotten" per window.
    pub rapid_connection_decay: u32,
    /// Report the refusal reason (`Disconnect` with text).
    pub send_connection_rejection_reasons: bool,
    /// Ping interval, in seconds.
    pub ping_interval: f64,
    /// Connection timeout with no incoming datagrams, in seconds.
    pub connection_timeout: f64,
    /// Handshake retry interval, in seconds.
    pub resend_handshake_interval: f64,
    /// Maximum number of handshake attempts.
    pub maximum_handshake_attempts: u32,
    /// MTU for IPv4, in bytes (without IP and UDP headers).
    pub mtu: usize,
    /// MTU for IPv6, in bytes.
    pub mtu_v6: usize,
    /// Fragment reassembly limits per connection.
    pub reassembly: ReassemblyLimits,
}

impl Default for NetPeerConfiguration {
    /// Default Lidgren values.
    fn default() -> Self {
        Self {
            app_identifier: String::new(),
            accept_incoming_connections: false,
            maximum_connections: 32,
            maximum_ip_connections: 8,
            maximum_rapid_connections: 3,
            rapid_connection_window: 30.0,
            rapid_connection_decay: 1,
            send_connection_rejection_reasons: true,
            ping_interval: 4.0,
            connection_timeout: 25.0,
            resend_handshake_interval: 3.0,
            maximum_handshake_attempts: 5,
            mtu: 508,
            mtu_v6: 1232,
            reassembly: ReassemblyLimits::default(),
        }
    }
}

impl NetPeerConfiguration {
    /// Robust server: identifier `RobustToolbox`, MTU 700 (IPv6: 1232) without auto-expansion, ping once per
    /// second, timeout 25 s, 5 handshake attempts; connection limits are `net.max_connections` 256,
    /// `net.max_ip_connections` 8, `net.max_rapid_connections` 3 per 60 s window
    /// (robust-protocol §1, §12.1).
    #[must_use]
    pub fn robust_server() -> Self {
        Self {
            app_identifier: ROBUST_APP_IDENTIFIER.to_owned(),
            accept_incoming_connections: true,
            maximum_connections: 256,
            maximum_ip_connections: 8,
            maximum_rapid_connections: 3,
            rapid_connection_window: 60.0,
            rapid_connection_decay: 1,
            ping_interval: 1.0,
            mtu: 700,
            mtu_v6: 1232,
            ..Self::default()
        }
    }

    /// Robust client (for tests and tools): the same parameters, without accepting connections.
    #[must_use]
    pub fn robust_client() -> Self {
        Self {
            accept_incoming_connections: false,
            ..Self::robust_server()
        }
    }

    /// MTU for an address (`MTUForAddress`); IPv4 mapped into IPv6 counts as IPv4.
    #[must_use]
    pub fn mtu_for(&self, addr: SocketAddr) -> usize {
        if addr.ip().to_canonical().is_ipv4() {
            self.mtu
        } else {
            self.mtu_v6
        }
    }
}
