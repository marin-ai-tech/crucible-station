//! Primitives of the CWP wire bit format.
//!
//! Low bits go first. Signed integers use ZigZag, a varuint consists
//! of groups of seven value bits and one continuation bit. For numeric fields
//! of 12 bits or more, flag 1 means an eight-bit ZigZag delta, flag 0 a full value.

use std::fmt;

const SMALL_DELTA_MIN_WIDTH: u8 = 12;
const VARUINT_PAYLOAD: u8 = 0x7f;
const VARUINT_CONTINUATION: u8 = 0x80;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum BitError {
    InvalidWidth(u8),
    ValueOutOfRange,
    EndOfInput,
    LimitExceeded,
    InvalidVarUint,
}

impl fmt::Display for BitError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::InvalidWidth(width) => write!(f, "invalid CWP field width: {width}"),
            Self::ValueOutOfRange => f.write_str("the value is out of the CWP field range"),
            Self::EndOfInput => f.write_str("truncated CWP field"),
            Self::LimitExceeded => f.write_str("the CWP field size limit is exceeded"),
            Self::InvalidVarUint => f.write_str("non-canonical or overflowing CWP varuint"),
        }
    }
}

impl std::error::Error for BitError {}

/// A write stream with a limit on the number of output bytes. Unused high bits are zero.
pub struct BitWriter {
    bytes: Vec<u8>,
    bit_len: usize,
    limit: usize,
}

impl BitWriter {
    pub fn new(max_bytes: usize) -> Self {
        Self {
            bytes: Vec::new(),
            bit_len: 0,
            limit: max_bytes.saturating_mul(8),
        }
    }

    pub fn bit_len(&self) -> usize {
        self.bit_len
    }

    pub fn as_bytes(&self) -> &[u8] {
        &self.bytes
    }

    pub fn into_bytes(self) -> Vec<u8> {
        self.bytes
    }

    pub(crate) fn transaction<T, E>(
        &mut self,
        write: impl FnOnce(&mut Self) -> Result<T, E>,
    ) -> Result<T, E> {
        let bit_len = self.bit_len;
        let byte_len = self.bytes.len();
        let last_byte = self.bytes.last().copied();
        let result = write(self);
        if result.is_err() {
            self.bit_len = bit_len;
            self.bytes.truncate(byte_len);
            if let (Some(previous), Some(last)) = (last_byte, self.bytes.last_mut()) {
                *last = previous;
            }
        }
        result
    }

    pub fn write_bool(&mut self, value: bool) -> Result<(), BitError> {
        self.write_bits(u64::from(value), 1)
    }

    /// Writes 0 to 64 bits. The value must fit the given width.
    pub fn write_bits(&mut self, value: u64, width: u8) -> Result<(), BitError> {
        check_value(value, width)?;
        self.check_space(usize::from(width))?;
        self.push_bits(value, width);
        Ok(())
    }

    pub fn write_signed(&mut self, value: i64, width: u8) -> Result<(), BitError> {
        check_numeric_width(width)?;
        self.write_bits(zigzag(value), width)
    }

    pub fn write_varuint(&mut self, value: u64) -> Result<(), BitError> {
        self.check_space(varuint_bits(value))?;
        self.push_varuint(value);
        Ok(())
    }

    /// Writes the length as a varuint and then the bytes in a row, including a partially filled last byte.
    pub fn write_bytes(&mut self, bytes: &[u8]) -> Result<(), BitError> {
        let length = u64::try_from(bytes.len()).map_err(|_| BitError::LimitExceeded)?;
        let bits = bytes
            .len()
            .checked_mul(8)
            .and_then(|bits| bits.checked_add(varuint_bits(length)))
            .ok_or(BitError::LimitExceeded)?;
        self.check_space(bits)?;
        self.push_varuint(length);
        for &byte in bytes {
            self.push_bits(u64::from(byte), 8);
        }
        Ok(())
    }

    pub fn write_unsigned_delta(
        &mut self,
        value: u64,
        base: u64,
        width: u8,
    ) -> Result<(), BitError> {
        check_numeric_width(width)?;
        check_value(base, width)?;
        check_value(value, width)?;
        self.write_delta_bits(value, i128::from(value) - i128::from(base), width)
    }

    /// A signed value or the integer representation of a fixed-point value.
    pub fn write_signed_delta(&mut self, value: i64, base: i64, width: u8) -> Result<(), BitError> {
        check_numeric_width(width)?;
        check_value(zigzag(base), width)?;
        check_value(zigzag(value), width)?;
        self.write_delta_bits(zigzag(value), i128::from(value) - i128::from(base), width)
    }

    fn write_delta_bits(&mut self, full: u64, difference: i128, width: u8) -> Result<(), BitError> {
        if width < SMALL_DELTA_MIN_WIDTH {
            return self.write_bits(full, width);
        }
        if let Ok(small) = i8::try_from(difference) {
            return self.write_bits((zigzag(i64::from(small)) << 1) | 1, 9);
        }
        self.check_space(usize::from(width) + 1)?;
        self.push_bits(0, 1);
        self.push_bits(full, width);
        Ok(())
    }

    fn check_space(&self, bits: usize) -> Result<(), BitError> {
        if bits > self.limit - self.bit_len {
            return Err(BitError::LimitExceeded);
        }
        Ok(())
    }

    fn push_bits(&mut self, mut value: u64, mut width: u8) {
        while width != 0 {
            let offset = (self.bit_len % 8) as u8;
            let index = self.bit_len / 8;
            if offset == 0 {
                self.bytes.push(0);
            }
            let count = width.min(8 - offset);
            let group = ((value & mask(count)) << offset) as u8;
            self.bytes[index] |= group;
            self.bit_len += usize::from(count);
            value >>= count;
            width -= count;
        }
    }

    fn push_varuint(&mut self, mut value: u64) {
        while value > u64::from(VARUINT_PAYLOAD) {
            let group = (value as u8 & VARUINT_PAYLOAD) | VARUINT_CONTINUATION;
            self.push_bits(u64::from(group), 8);
            value >>= 7;
        }
        self.push_bits(value, 8);
    }
}

/// A read stream. An error leaves the position at the start of the field.
#[derive(Clone, Copy)]
pub struct BitReader<'a> {
    bytes: &'a [u8],
    position: usize,
    limit: usize,
}

impl<'a> BitReader<'a> {
    pub fn new(bytes: &'a [u8]) -> Self {
        Self {
            bytes,
            position: 0,
            limit: bytes.len().saturating_mul(8),
        }
    }

    /// Limits reading to the given number of significant bits.
    pub fn with_bit_len(bytes: &'a [u8], bit_len: usize) -> Result<Self, BitError> {
        let mut reader = Self::new(bytes);
        reader.check_remaining(bit_len)?;
        reader.limit = bit_len;
        Ok(reader)
    }

    pub fn position(&self) -> usize {
        self.position
    }

    pub fn remaining_bits(&self) -> usize {
        self.limit - self.position
    }

    pub fn read_bool(&mut self) -> Result<bool, BitError> {
        Ok(self.read_bits(1)? != 0)
    }

    pub fn read_bits(&mut self, width: u8) -> Result<u64, BitError> {
        if width > 64 {
            return Err(BitError::InvalidWidth(width));
        }
        self.check_remaining(usize::from(width))?;
        Ok(self.take_bits(width))
    }

    pub fn read_signed(&mut self, width: u8) -> Result<i64, BitError> {
        check_numeric_width(width)?;
        Ok(unzigzag(self.read_bits(width)?))
    }

    pub fn read_varuint(&mut self) -> Result<u64, BitError> {
        let mut cursor = *self;
        let mut value = 0;
        for index in 0..10 {
            let group = cursor.read_bits(8)? as u8;
            if (index == 9 && group > 1) || (index != 0 && group == 0) {
                return Err(BitError::InvalidVarUint);
            }
            value |= u64::from(group & VARUINT_PAYLOAD) << (7 * index);
            if group & VARUINT_CONTINUATION == 0 {
                *self = cursor;
                return Ok(value);
            }
        }
        Err(BitError::InvalidVarUint)
    }

    /// Checks the length against the field limit and the rest of the stream before allocating a buffer.
    pub fn read_bytes(&mut self, max_bytes: usize) -> Result<Vec<u8>, BitError> {
        let mut cursor = *self;
        let length =
            usize::try_from(cursor.read_varuint()?).map_err(|_| BitError::LimitExceeded)?;
        if length > max_bytes {
            return Err(BitError::LimitExceeded);
        }
        let bits = length.checked_mul(8).ok_or(BitError::LimitExceeded)?;
        cursor.check_remaining(bits)?;
        let mut bytes = Vec::with_capacity(length);
        for _ in 0..length {
            bytes.push(cursor.take_bits(8) as u8);
        }
        *self = cursor;
        Ok(bytes)
    }

    pub fn read_unsigned_delta(&mut self, base: u64, width: u8) -> Result<u64, BitError> {
        check_numeric_width(width)?;
        check_value(base, width)?;
        let mut cursor = *self;
        let value = match cursor.read_delta(width)? {
            DeltaBits::Full(value) => value,
            DeltaBits::Small(difference) => base
                .checked_add_signed(difference)
                .ok_or(BitError::ValueOutOfRange)?,
        };
        check_value(value, width)?;
        *self = cursor;
        Ok(value)
    }

    pub fn read_signed_delta(&mut self, base: i64, width: u8) -> Result<i64, BitError> {
        check_numeric_width(width)?;
        check_value(zigzag(base), width)?;
        let mut cursor = *self;
        let value = match cursor.read_delta(width)? {
            DeltaBits::Full(value) => unzigzag(value),
            DeltaBits::Small(difference) => base
                .checked_add(difference)
                .ok_or(BitError::ValueOutOfRange)?,
        };
        check_value(zigzag(value), width)?;
        *self = cursor;
        Ok(value)
    }

    fn read_delta(&mut self, width: u8) -> Result<DeltaBits, BitError> {
        if width >= SMALL_DELTA_MIN_WIDTH && self.read_bool()? {
            return Ok(DeltaBits::Small(self.read_signed(8)?));
        }
        Ok(DeltaBits::Full(self.read_bits(width)?))
    }

    fn check_remaining(&self, bits: usize) -> Result<(), BitError> {
        if bits > self.remaining_bits() {
            return Err(BitError::EndOfInput);
        }
        Ok(())
    }

    fn take_bits(&mut self, width: u8) -> u64 {
        let mut result = 0;
        let mut filled = 0;
        while filled < width {
            let byte = u64::from(self.bytes[self.position / 8]);
            let offset = (self.position % 8) as u8;
            let count = (width - filled).min(8 - offset);
            result |= ((byte >> offset) & mask(count)) << filled;
            self.position += usize::from(count);
            filled += count;
        }
        result
    }
}

enum DeltaBits {
    Full(u64),
    Small(i64),
}

fn mask(width: u8) -> u64 {
    if width == 64 {
        u64::MAX
    } else {
        (1 << width) - 1
    }
}

pub(crate) fn check_numeric_width(width: u8) -> Result<(), BitError> {
    if !(1..=64).contains(&width) {
        return Err(BitError::InvalidWidth(width));
    }
    Ok(())
}

pub(crate) fn check_value(value: u64, width: u8) -> Result<(), BitError> {
    if width > 64 {
        return Err(BitError::InvalidWidth(width));
    }
    if value > mask(width) {
        return Err(BitError::ValueOutOfRange);
    }
    Ok(())
}

fn varuint_bits(value: u64) -> usize {
    ((64 - value.leading_zeros()).max(1).div_ceil(7) * 8) as usize
}

pub(crate) fn zigzag(value: i64) -> u64 {
    ((value as u64) << 1) ^ ((value >> 63) as u64)
}

fn unzigzag(value: u64) -> i64 {
    ((value >> 1) as i64) ^ -((value & 1) as i64)
}
