//! Serializer string package for the `MsgMapStrServerHandshake` → `MsgMapStrStrings` handshake
//! (robust-protocol §4; ENCODING.md "Mapped string table").
//!
//! The package is zstd of a stream: a varint string count, then for each string a varint byte length and UTF-8.
//! The hash in the handshake is BLAKE2b-256 of the **uncompressed** stream: the client checks it and on a mismatch hangs
//! without disconnecting, so the hash is checked by tests. The server sends an empty package (all strings use tag 1).

use blake2::Blake2b;
use blake2::Digest;
use blake2::digest::consts::U32;

/// BLAKE2b with a 32-byte output.
type Blake2b256 = Blake2b<U32>;

/// zstd level (as the reference `net.pvs_compress_level`; the level does not matter to the client).
const ZSTD_LEVEL: i32 = 3;

/// Ready string package: compressed bytes for `MsgMapStrStrings` and the hash for `MsgMapStrServerHandshake`.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct StringPackage {
    pub compressed: Vec<u8>,
    pub hash: [u8; 32],
}

impl StringPackage {
    /// Package from strings in the given order.
    pub fn new<'a>(strings: impl IntoIterator<Item = &'a str>) -> Self {
        let uncompressed = encode_strings(strings);
        let compressed = zstd::bulk::compress(&uncompressed, ZSTD_LEVEL)
            .expect("zstd compresses an in-memory buffer");
        Self {
            compressed,
            hash: package_hash(&uncompressed),
        }
    }

    /// Empty package (varint 0): a client without a cache accepts it and writes all strings with tag 1.
    pub fn empty() -> Self {
        Self::new([])
    }
}

/// Uncompressed package stream: a varint string count, then the varint length and UTF-8 of each string.
pub fn encode_strings<'a>(strings: impl IntoIterator<Item = &'a str>) -> Vec<u8> {
    let strings: Vec<&str> = strings.into_iter().collect();
    let mut out = Vec::new();
    write_varint(&mut out, strings.len() as u64);
    for s in strings {
        write_varint(&mut out, s.len() as u64);
        out.extend_from_slice(s.as_bytes());
    }
    out
}

/// BLAKE2b-256 of the uncompressed package stream.
pub fn package_hash(uncompressed: &[u8]) -> [u8; 32] {
    Blake2b256::digest(uncompressed).into()
}

/// Name of the client's string cache file: `strings-<base64url(hash) without '='>` (next to the client
/// executable; informational, for logs and diagnostics).
pub fn cache_file_name(hash: &[u8; 32]) -> String {
    const ALPHABET: &[u8; 64] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789-_";
    let mut out = String::from("strings-");
    for chunk in hash.chunks(3) {
        let b = [
            chunk[0],
            *chunk.get(1).unwrap_or(&0),
            *chunk.get(2).unwrap_or(&0),
        ];
        let n = (u32::from(b[0]) << 16) | (u32::from(b[1]) << 8) | u32::from(b[2]);
        let chars = chunk.len() + 1;
        for i in 0..chars {
            out.push(ALPHABET[((n >> (18 - 6 * i)) & 63) as usize] as char);
        }
    }
    out
}

fn write_varint(out: &mut Vec<u8>, mut value: u64) {
    while value >= 0x80 {
        out.push((value as u8) | 0x80);
        value >>= 7;
    }
    out.push(value as u8);
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn empty_package_is_one_zero_byte() {
        assert_eq!(encode_strings([]), vec![0]);
        let package = StringPackage::empty();
        assert_eq!(
            zstd::decode_all(package.compressed.as_slice()).unwrap(),
            vec![0]
        );
        assert_eq!(package.hash, package_hash(&[0]));
        // The cache name that the client wrote for an empty package.
        assert_eq!(
            cache_file_name(&package.hash),
            "strings-AxcKLnWXt7fj2EwFOR0TmmKxV-eHhtjAgvKdz0wRExQ"
        );
    }

    #[test]
    fn strings_are_length_prefixed() {
        let raw = encode_strings(["ab", "", "ω"]);
        assert_eq!(raw, vec![3, 2, b'a', b'b', 0, 2, 0xcf, 0x89]);
    }
}
