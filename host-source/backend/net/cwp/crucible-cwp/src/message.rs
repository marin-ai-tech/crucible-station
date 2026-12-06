//! CWP wire messages after negotiation: a dynamic ID and schema fields.

use std::collections::BTreeMap;

use crate::bits::{BitError, BitReader, BitWriter};
use crate::record::{RecordCodec, RecordError, Value};
use crate::schema::{
    Channel, FIRST_DYNAMIC_MESSAGE_ID, Schema, TypeDescriptor, TypeKind, WireTypeId, WireTypeIds,
};

#[derive(Clone, Debug, Eq, PartialEq)]
pub enum MessageError {
    Bit(BitError),
    Record(RecordError),
    UnassignedMessage(String),
    UnknownMessageName(String),
    UnknownMessageId(u32),
    ReservedMessageId(u32),
    InvalidMessageId,
    WrongChannel { expected: Channel, actual: Channel },
    TrailingData,
}

impl From<BitError> for MessageError {
    fn from(error: BitError) -> Self {
        Self::Bit(error)
    }
}

impl From<RecordError> for MessageError {
    fn from(error: RecordError) -> Self {
        Self::Record(error)
    }
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub struct EncodedMessage {
    pub channel: Channel,
    pub payload: Vec<u8>,
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub struct DecodedMessage<'a> {
    pub descriptor: &'a TypeDescriptor,
    pub values: Vec<Value>,
}

/// The negotiated table of a specific session or server.
pub struct MessageCodec<'a> {
    ids: BTreeMap<&'a str, u32>,
    layouts: BTreeMap<u32, Layout<'a>>,
    max_bytes: usize,
}

struct Layout<'a> {
    descriptor: &'a TypeDescriptor,
    channel: Channel,
    record: RecordCodec<'a>,
}

impl<'a> MessageCodec<'a> {
    pub fn new(
        schema: &'a Schema,
        assignments: &WireTypeIds,
        max_bytes: usize,
        max_field_bytes: usize,
    ) -> Result<Self, MessageError> {
        let mut ids = BTreeMap::new();
        let mut layouts = BTreeMap::new();
        for descriptor in schema.types() {
            let TypeKind::Message(channel) = descriptor.kind else {
                continue;
            };
            let Some(WireTypeId::Message(id)) = assignments.get(&descriptor.full_name) else {
                return Err(MessageError::UnassignedMessage(
                    descriptor.full_name.clone(),
                ));
            };
            ids.insert(descriptor.full_name.as_str(), id);
            layouts.insert(
                id,
                Layout {
                    descriptor,
                    channel,
                    record: RecordCodec::new(descriptor, max_field_bytes)?,
                },
            );
        }
        Ok(Self {
            ids,
            layouts,
            max_bytes,
        })
    }

    pub fn encode(&self, name: &str, values: &[Value]) -> Result<EncodedMessage, MessageError> {
        let id = self
            .ids
            .get(name)
            .copied()
            .ok_or_else(|| MessageError::UnknownMessageName(name.to_owned()))?;
        let layout = self.layout(id)?;
        let mut writer = BitWriter::new(self.max_bytes);
        writer.write_varuint(u64::from(id))?;
        layout.record.write_full(&mut writer, values)?;
        Ok(EncodedMessage {
            channel: layout.channel,
            payload: writer.into_bytes(),
        })
    }

    pub fn decode(
        &self,
        channel: Channel,
        bytes: &[u8],
    ) -> Result<DecodedMessage<'a>, MessageError> {
        if bytes.len() > self.max_bytes {
            return Err(BitError::LimitExceeded.into());
        }
        let mut reader = BitReader::new(bytes);
        let id =
            u32::try_from(reader.read_varuint()?).map_err(|_| MessageError::InvalidMessageId)?;
        if id < FIRST_DYNAMIC_MESSAGE_ID {
            return Err(MessageError::ReservedMessageId(id));
        }
        let layout = self.layout(id)?;
        if layout.channel != channel {
            return Err(MessageError::WrongChannel {
                expected: layout.channel,
                actual: channel,
            });
        }
        let values = layout.record.read_full(&mut reader)?;
        let remaining = reader.remaining_bits();
        if remaining > 7 || reader.read_bits(remaining as u8)? != 0 {
            return Err(MessageError::TrailingData);
        }
        Ok(DecodedMessage {
            descriptor: layout.descriptor,
            values,
        })
    }

    fn layout(&self, id: u32) -> Result<&Layout<'a>, MessageError> {
        self.layouts
            .get(&id)
            .ok_or(MessageError::UnknownMessageId(id))
    }
}
