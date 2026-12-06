//! `Guid` in a Lidgren buffer and the guest user identifier (robust-protocol §12.3, §16).

use std::fmt;

use blake2::{Blake2b512, Digest};
use crucible_players::NetUserId;
use crucible_robust_net::{NetBuffer, ReadError};

/// GUID in canonical byte order (as in the text `xxxxxxxx-xxxx-xxxx-xxxx-xxxxxxxxxxxx`).
#[derive(Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub struct Guid(pub [u8; 16]);

impl Guid {
    /// Parse the text form `xxxxxxxx-xxxx-xxxx-xxxx-xxxxxxxxxxxx` (case-insensitive).
    pub fn parse(text: &str) -> Option<Self> {
        let bytes = text.as_bytes();
        if bytes.len() != 36 || [8, 13, 18, 23].iter().any(|&i| bytes[i] != b'-') {
            return None;
        }
        let mut out = [0u8; 16];
        let mut nibbles = bytes.iter().filter(|&&b| b != b'-');
        for byte in &mut out {
            let hi = (*nibbles.next()? as char).to_digit(16)?;
            let lo = (*nibbles.next()? as char).to_digit(16)?;
            *byte = (hi * 16 + lo) as u8;
        }
        Some(Self(out))
    }

    /// .NET layout (`Guid.ToByteArray`): the first three groups are little-endian, the rest as is.
    pub fn to_dotnet_bytes(self) -> [u8; 16] {
        let b = self.0;
        [
            b[3], b[2], b[1], b[0], b[5], b[4], b[7], b[6], b[8], b[9], b[10], b[11], b[12], b[13],
            b[14], b[15],
        ]
    }

    /// Inverse of [`to_dotnet_bytes`](Self::to_dotnet_bytes).
    pub fn from_dotnet_bytes(d: [u8; 16]) -> Self {
        Self([
            d[3], d[2], d[1], d[0], d[5], d[4], d[7], d[6], d[8], d[9], d[10], d[11], d[12], d[13],
            d[14], d[15],
        ])
    }

    /// Write 16 bytes in the .NET layout.
    pub fn write(self, buffer: &mut NetBuffer) {
        buffer.write_bytes(&self.to_dotnet_bytes());
    }

    /// Read 16 bytes in the .NET layout.
    pub fn read(buffer: &mut NetBuffer) -> Result<Self, ReadError> {
        let mut d = [0u8; 16];
        buffer.read_bytes_into(&mut d)?;
        Ok(Self::from_dotnet_bytes(d))
    }

    /// GUID for a core user identifier: a textual GUID as is; otherwise (sessions of other
    /// adapters) one derived from the string, so that the client gets a stable value.
    pub fn for_user(user: &NetUserId) -> Self {
        Self::parse(user.as_str()).unwrap_or_else(|| derived(b"crucible.user:", user.as_str()))
    }
}

impl fmt::Display for Guid {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        for (i, byte) in self.0.iter().enumerate() {
            if matches!(i, 4 | 6 | 8 | 10) {
                f.write_str("-")?;
            }
            write!(f, "{byte:02x}")?;
        }
        Ok(())
    }
}

impl fmt::Debug for Guid {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "Guid({self})")
    }
}

/// Version 8 GUID (RFC 9562, custom hash function): the first 16 bytes of BLAKE2b-512 of `prefix + text`.
fn derived(prefix: &[u8], text: &str) -> Guid {
    let mut hasher = Blake2b512::new();
    hasher.update(prefix);
    hasher.update(text.as_bytes());
    let digest = hasher.finalize();
    let mut bytes = [0u8; 16];
    bytes.copy_from_slice(&digest[..16]);
    bytes[6] = (bytes[6] & 0x0f) | 0x80;
    bytes[8] = (bytes[8] & 0x3f) | 0x80;
    Guid(bytes)
}

/// Guest user identifier pinned to a name (already with the `_2`... suffix).
///
/// In the reference, a guest's UserId is pinned to the name in a database (`LoginType = GuestAssigned`, §12.3). Here it
/// is derived from the name deterministically, so the same guest gets the same UserId after
/// reconnecting and after a server restart; the core profile is stored under this UserId.
pub fn guest_user_id(name: &str) -> Guid {
    derived(b"crucible.robust.guest:", name)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn text_and_dotnet_layout_round_trip() {
        // UserId of the guest `Rec1` from the `cold` capture and its 16 bytes in `MsgLoginSuccess`.
        let guid = Guid::parse("09027c81-413a-46c5-830f-a6878eb69746").unwrap();
        assert_eq!(guid.to_string(), "09027c81-413a-46c5-830f-a6878eb69746");
        let wire = guid.to_dotnet_bytes();
        assert_eq!(
            wire,
            [
                0x81, 0x7c, 0x02, 0x09, 0x3a, 0x41, 0xc5, 0x46, 0x83, 0x0f, 0xa6, 0x87, 0x8e, 0xb6,
                0x97, 0x46
            ]
        );
        assert_eq!(Guid::from_dotnet_bytes(wire), guid);
        assert!(Guid::parse("09027c81-413a-46c5-830f-a6878eb6974").is_none());
        assert!(Guid::parse("09027c81x413a-46c5-830f-a6878eb69746").is_none());
        assert!(Guid::parse("g9027c81-413a-46c5-830f-a6878eb69746").is_none());
    }

    #[test]
    fn guest_id_is_stable_and_depends_on_name() {
        let a = guest_user_id("Tester");
        assert_eq!(a, guest_user_id("Tester"));
        assert_ne!(a, guest_user_id("Tester_2"));
        assert_ne!(a, guest_user_id("tester"));
        assert_eq!(a.0[6] >> 4, 8, "version 8");
        assert_eq!(a.0[8] >> 6, 0b10, "RFC variant");
        assert_eq!(Guid::parse(&a.to_string()), Some(a));
    }
}
