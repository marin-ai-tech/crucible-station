//! Encoding of fields in IDL declaration order. Fixed-point values
//! are passed as integers already multiplied by the caller by the descriptor scale.

use crate::bits::{BitError, BitReader, BitWriter, check_numeric_width, check_value, zigzag};
use crate::schema::{FieldType, MAX_FIELDS_PER_TYPE, TypeDescriptor};

#[derive(Clone, Debug, Eq, PartialEq)]
pub enum Value {
    Bool(bool),
    Unsigned(u64),
    Signed(i64),
    Text(String),
    Bytes(Vec<u8>),
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum RecordError {
    Bit(BitError),
    FieldCount,
    FieldType,
    InvalidText,
}

impl From<BitError> for RecordError {
    fn from(error: BitError) -> Self {
        Self::Bit(error)
    }
}

/// The maximum size of each variable-length field is limited separately from the frame size.
pub struct RecordCodec<'a> {
    descriptor: &'a TypeDescriptor,
    max_field_bytes: usize,
}

impl<'a> RecordCodec<'a> {
    pub fn new(
        descriptor: &'a TypeDescriptor,
        max_field_bytes: usize,
    ) -> Result<Self, RecordError> {
        if descriptor.fields.len() > MAX_FIELDS_PER_TYPE {
            return Err(RecordError::FieldCount);
        }
        for field in &descriptor.fields {
            if let FieldType::UInt(width)
            | FieldType::SInt(width)
            | FieldType::Fixed { bits: width, .. } = field.field_type
            {
                check_numeric_width(width)?;
            }
        }
        Ok(Self {
            descriptor,
            max_field_bytes,
        })
    }

    pub fn write_full(&self, writer: &mut BitWriter, values: &[Value]) -> Result<(), RecordError> {
        self.check_values(values)?;
        writer.transaction(|writer| {
            for (field, value) in self.descriptor.fields.iter().zip(values) {
                self.write_value(writer, field.field_type, value, None)?;
            }
            Ok(())
        })
    }

    pub fn read_full(&self, reader: &mut BitReader<'_>) -> Result<Vec<Value>, RecordError> {
        let mut cursor = *reader;
        let values = self
            .descriptor
            .fields
            .iter()
            .map(|field| self.read_value(&mut cursor, field.field_type, None))
            .collect::<Result<_, _>>()?;
        *reader = cursor;
        Ok(values)
    }

    /// Writes the mask in server schema order and the values of the changed fields.
    pub fn write_delta(
        &self,
        writer: &mut BitWriter,
        base: &[Value],
        values: &[Value],
    ) -> Result<(), RecordError> {
        self.check_values(base)?;
        self.check_values(values)?;
        let mask = base
            .iter()
            .zip(values)
            .enumerate()
            .fold(0, |mask, (index, (previous, value))| {
                mask | (u64::from(previous != value) << index)
            });
        writer.transaction(|writer| {
            writer.write_bits(mask, values.len() as u8)?;
            for (index, ((field, previous), value)) in self
                .descriptor
                .fields
                .iter()
                .zip(base)
                .zip(values)
                .enumerate()
            {
                if mask & (1 << index) != 0 {
                    self.write_value(writer, field.field_type, value, Some(previous))?;
                }
            }
            Ok(())
        })
    }

    /// Reads in the server layout, including additional fields. The base stays available
    /// for a retry after an error and for other clients with the same schema.
    pub fn read_delta(
        &self,
        reader: &mut BitReader<'_>,
        base: &[Value],
    ) -> Result<Vec<Value>, RecordError> {
        self.check_values(base)?;
        let mut cursor = *reader;
        let mask = cursor.read_bits(base.len() as u8)?;
        let mut values = Vec::with_capacity(base.len());
        for (index, (field, previous)) in self.descriptor.fields.iter().zip(base).enumerate() {
            let value = if mask & (1 << index) != 0 {
                self.read_value(&mut cursor, field.field_type, Some(previous))?
            } else {
                previous.clone()
            };
            values.push(value);
        }
        *reader = cursor;
        Ok(values)
    }

    fn check_values(&self, values: &[Value]) -> Result<(), RecordError> {
        if values.len() != self.descriptor.fields.len() {
            return Err(RecordError::FieldCount);
        }
        for (field, value) in self.descriptor.fields.iter().zip(values) {
            match (field.field_type, value) {
                (FieldType::Bool, Value::Bool(_)) | (FieldType::VarUInt, Value::Unsigned(_)) => {}
                (FieldType::UInt(width), Value::Unsigned(value)) => check_value(*value, width)?,
                (
                    FieldType::SInt(width) | FieldType::Fixed { bits: width, .. },
                    Value::Signed(value),
                ) => {
                    check_value(zigzag(*value), width)?;
                }
                (FieldType::String, Value::Text(value)) if value.len() <= self.max_field_bytes => {}
                (FieldType::Bytes, Value::Bytes(value)) if value.len() <= self.max_field_bytes => {}
                (FieldType::String, Value::Text(_)) | (FieldType::Bytes, Value::Bytes(_)) => {
                    return Err(BitError::LimitExceeded.into());
                }
                _ => return Err(RecordError::FieldType),
            }
        }
        Ok(())
    }

    fn write_value(
        &self,
        writer: &mut BitWriter,
        kind: FieldType,
        value: &Value,
        base: Option<&Value>,
    ) -> Result<(), RecordError> {
        match (kind, value, base) {
            (FieldType::Bool, Value::Bool(value), _) => writer.write_bool(*value)?,
            (FieldType::UInt(width), Value::Unsigned(value), None) => {
                writer.write_bits(*value, width)?
            }
            (FieldType::UInt(width), Value::Unsigned(value), Some(Value::Unsigned(base))) => {
                writer.write_unsigned_delta(*value, *base, width)?;
            }
            (
                FieldType::SInt(width) | FieldType::Fixed { bits: width, .. },
                Value::Signed(value),
                None,
            ) => {
                writer.write_signed(*value, width)?;
            }
            (
                FieldType::SInt(width) | FieldType::Fixed { bits: width, .. },
                Value::Signed(value),
                Some(Value::Signed(base)),
            ) => {
                writer.write_signed_delta(*value, *base, width)?;
            }
            (FieldType::VarUInt, Value::Unsigned(value), _) => writer.write_varuint(*value)?,
            (FieldType::String, Value::Text(value), _) => writer.write_bytes(value.as_bytes())?,
            (FieldType::Bytes, Value::Bytes(value), _) => writer.write_bytes(value)?,
            _ => return Err(RecordError::FieldType),
        }
        Ok(())
    }

    fn read_value(
        &self,
        reader: &mut BitReader<'_>,
        kind: FieldType,
        base: Option<&Value>,
    ) -> Result<Value, RecordError> {
        Ok(match (kind, base) {
            (FieldType::Bool, _) => Value::Bool(reader.read_bool()?),
            (FieldType::UInt(width), None) => Value::Unsigned(reader.read_bits(width)?),
            (FieldType::UInt(width), Some(Value::Unsigned(base))) => {
                Value::Unsigned(reader.read_unsigned_delta(*base, width)?)
            }
            (FieldType::SInt(width) | FieldType::Fixed { bits: width, .. }, None) => {
                Value::Signed(reader.read_signed(width)?)
            }
            (
                FieldType::SInt(width) | FieldType::Fixed { bits: width, .. },
                Some(Value::Signed(base)),
            ) => Value::Signed(reader.read_signed_delta(*base, width)?),
            (FieldType::VarUInt, _) => Value::Unsigned(reader.read_varuint()?),
            (FieldType::String, _) => {
                let bytes = reader.read_bytes(self.max_field_bytes)?;
                Value::Text(String::from_utf8(bytes).map_err(|_| RecordError::InvalidText)?)
            }
            (FieldType::Bytes, _) => Value::Bytes(reader.read_bytes(self.max_field_bytes)?),
            _ => return Err(RecordError::FieldType),
        })
    }
}
