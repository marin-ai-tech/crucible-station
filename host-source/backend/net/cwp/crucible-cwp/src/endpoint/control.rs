//! Control UDP datagrams.

const CONNECT: u8 = 1;
const ACCEPT: u8 = 2;
const DISCONNECT: u8 = 5;

pub(super) enum Request {
    Connect { nonce: u32 },
    Disconnect { connection: u32 },
}

impl Request {
    pub(super) fn decode(bytes: &[u8]) -> Option<Self> {
        match *bytes {
            [CONNECT, a, b, c, d, 0] => Some(Self::Connect {
                nonce: u32::from_le_bytes([a, b, c, d]),
            }),
            [DISCONNECT, a, b, c, d] => Some(Self::Disconnect {
                connection: u32::from_le_bytes([a, b, c, d]),
            }),
            _ => None,
        }
    }
}

pub(super) fn accept(nonce: u32, connection: u32) -> [u8; 9] {
    let mut bytes = [ACCEPT; 9];
    bytes[1..5].copy_from_slice(&nonce.to_le_bytes());
    bytes[5..9].copy_from_slice(&connection.to_le_bytes());
    bytes
}

pub(super) fn disconnect(connection: u32) -> [u8; 5] {
    let mut bytes = [DISCONNECT; 5];
    bytes[1..].copy_from_slice(&connection.to_le_bytes());
    bytes
}
