//! Control messages inside a reliable ordered channel.

use std::collections::BTreeSet;

use super::{Hello, Negotiator, OfferedExtension, PeerCapabilities, Reject, Version, Welcome};
use crate::bits::{BitError, BitReader, BitWriter};
use crate::schema::{TypeDescriptor, TypeKind, WireTypeId};

const HELLO: u64 = 1;
const WELCOME: u64 = 2;
const REJECT: u64 = 3;
const READY: u64 = 4;
const MAGIC: u64 = u32::from_le_bytes(*b"CWP\0") as u64;
const MAX_CONTROL_BYTES: usize = 128 * 1024;
const MAX_STRING_BYTES: usize = 512;
const MAX_FEATURES: usize = 64;
const MAX_EXTENSIONS: usize = 256;

#[derive(Clone, Debug, Eq, PartialEq)]
pub struct ClientHello {
    pub name: String,
    pub offer: Hello,
}

#[derive(Clone, Copy, Debug)]
pub struct WelcomeSession {
    pub session: u32,
    pub player: u32,
    pub tick_rate: u16,
}

#[derive(Debug, Eq, PartialEq)]
pub enum ControlError {
    Bit(BitError),
    Magic,
    InvalidText,
    DuplicateFeature,
    Phase,
    TrailingData,
    DescriptorKind,
}

impl From<BitError> for ControlError {
    fn from(error: BitError) -> Self {
        Self::Bit(error)
    }
}

#[derive(Default)]
pub struct ServerHandshake {
    phase: Phase,
    capabilities: Option<PeerCapabilities>,
}

#[derive(Default)]
enum Phase {
    #[default]
    Hello,
    Ready,
    Active,
    Rejected,
}

#[derive(Debug, Eq, PartialEq)]
pub enum ServerReply {
    Welcome {
        packet: Vec<u8>,
        client_name: String,
    },
    Reject(Vec<u8>),
    Ready,
}

impl ServerHandshake {
    pub fn is_active(&self) -> bool {
        matches!(self.phase, Phase::Active)
    }

    pub(crate) fn capabilities(&self) -> Option<&PeerCapabilities> {
        self.capabilities.as_ref().filter(|_| self.is_active())
    }

    /// Accepts only messages delivered by the reliable ordered channel.
    pub fn receive(
        &mut self,
        bytes: &[u8],
        negotiator: &Negotiator<'_>,
        session: WelcomeSession,
    ) -> Result<ServerReply, ControlError> {
        let mut reader = control_reader(bytes)?;
        match (&self.phase, reader.read_varuint()?) {
            (Phase::Hello, HELLO) => {
                let hello = read_hello(&mut reader)?;
                match negotiator.negotiate(&hello.offer) {
                    Ok(welcome) => {
                        let packet = encode_welcome(&welcome, session)?;
                        self.capabilities = Some(welcome.into_peer_capabilities());
                        self.phase = Phase::Ready;
                        Ok(ServerReply::Welcome {
                            packet,
                            client_name: hello.name,
                        })
                    }
                    Err(reason) => {
                        let packet = encode_reject(&reason)?;
                        self.phase = Phase::Rejected;
                        Ok(ServerReply::Reject(packet))
                    }
                }
            }
            (Phase::Ready, READY) => {
                end(&reader)?;
                self.phase = Phase::Active;
                Ok(ServerReply::Ready)
            }
            _ => Err(ControlError::Phase),
        }
    }
}

pub fn encode_hello(hello: &ClientHello) -> Result<Vec<u8>, ControlError> {
    let mut writer = BitWriter::new(MAX_CONTROL_BYTES);
    writer.write_varuint(HELLO)?;
    writer.write_bits(MAGIC, 24)?;
    write_version(&mut writer, hello.offer.version)?;
    write_text(&mut writer, &hello.name)?;
    write_features(&mut writer, &hello.offer.features)?;
    check_count(hello.offer.extensions.len(), MAX_EXTENSIONS)?;
    writer.write_varuint(hello.offer.extensions.len() as u64)?;
    for extension in &hello.offer.extensions {
        write_extension(&mut writer, extension)?;
    }
    Ok(writer.into_bytes())
}

pub fn encode_ready() -> [u8; 1] {
    [READY as u8]
}

fn read_hello(reader: &mut BitReader<'_>) -> Result<ClientHello, ControlError> {
    if reader.read_bits(24)? != MAGIC {
        return Err(ControlError::Magic);
    }
    let version = read_version(reader)?;
    let name = read_text(reader)?;
    let mut features = BTreeSet::new();
    for _ in 0..read_count(reader, MAX_FEATURES)? {
        if !features.insert(read_text(reader)?) {
            return Err(ControlError::DuplicateFeature);
        }
    }
    let extension_count = read_count(reader, MAX_EXTENSIONS)?;
    let mut extensions = Vec::with_capacity(extension_count);
    for _ in 0..extension_count {
        extensions.push(OfferedExtension {
            name: read_text(reader)?,
            version: read_version(reader)?,
            fingerprint: reader.read_bits(64)?,
        });
    }
    end(reader)?;
    Ok(ClientHello {
        name,
        offer: Hello {
            version,
            features,
            extensions,
        },
    })
}

fn encode_welcome(welcome: &Welcome<'_>, session: WelcomeSession) -> Result<Vec<u8>, ControlError> {
    let mut writer = BitWriter::new(MAX_CONTROL_BYTES);
    writer.write_varuint(WELCOME)?;
    write_version(&mut writer, welcome.version)?;
    writer.write_bits(u64::from(session.session), 32)?;
    writer.write_bits(u64::from(session.player), 32)?;
    writer.write_bits(u64::from(session.tick_rate), 16)?;
    write_features(&mut writer, &welcome.features)?;
    check_count(welcome.extensions.len(), MAX_EXTENSIONS)?;
    writer.write_varuint(welcome.extensions.len() as u64)?;
    for extension in &welcome.extensions {
        write_extension(&mut writer, &extension.descriptor)?;
        let flags = u64::from(extension.required) | (u64::from(extension.supported_by_client) << 1);
        writer.write_bits(flags, 8)?;
    }

    let messages = welcome
        .descriptors
        .iter()
        .filter(|(id, _)| matches!(id, WireTypeId::Message(_)));
    writer.write_varuint(messages.clone().count() as u64)?;
    for &(id, descriptor) in messages {
        let (WireTypeId::Message(id), TypeKind::Message(channel)) = (id, descriptor.kind) else {
            return Err(ControlError::DescriptorKind);
        };
        writer.write_varuint(u64::from(id))?;
        write_text(&mut writer, &descriptor.full_name)?;
        writer.write_bits(u64::from(channel as u8), 8)?;
        write_fields(&mut writer, descriptor)?;
    }
    let components = welcome
        .descriptors
        .iter()
        .filter(|(id, _)| matches!(id, WireTypeId::Component(_)));
    writer.write_varuint(components.clone().count() as u64)?;
    for &(id, descriptor) in components {
        let (WireTypeId::Component(id), TypeKind::Component) = (id, descriptor.kind) else {
            return Err(ControlError::DescriptorKind);
        };
        writer.write_varuint(u64::from(id))?;
        write_text(&mut writer, &descriptor.full_name)?;
        write_fields(&mut writer, descriptor)?;
    }
    Ok(writer.into_bytes())
}

fn encode_reject(reason: &Reject) -> Result<Vec<u8>, ControlError> {
    let code = match reason {
        Reject::ProtocolMajor { .. } => 2,
        Reject::RequiredExtension(_) => 3,
        Reject::ExtensionMajor { .. } => 4,
        Reject::RequiredFeature(_) => 5,
        Reject::DuplicateExtension(_) | Reject::MissingWireId(_) => 1,
    };
    let mut writer = BitWriter::new(MAX_CONTROL_BYTES);
    writer.write_varuint(REJECT)?;
    writer.write_bits(code, 8)?;
    let reason = reason.to_string();
    let prefix_end = reason.floor_char_boundary(MAX_STRING_BYTES);
    write_text(&mut writer, &reason[..prefix_end])?;
    Ok(writer.into_bytes())
}

fn control_reader(bytes: &[u8]) -> Result<BitReader<'_>, ControlError> {
    check_count(bytes.len(), MAX_CONTROL_BYTES)?;
    Ok(BitReader::new(bytes))
}

fn check_count(count: usize, limit: usize) -> Result<(), BitError> {
    if count > limit {
        return Err(BitError::LimitExceeded);
    }
    Ok(())
}

fn read_count(reader: &mut BitReader<'_>, limit: usize) -> Result<usize, BitError> {
    let count = usize::try_from(reader.read_varuint()?).map_err(|_| BitError::LimitExceeded)?;
    check_count(count, limit)?;
    Ok(count)
}

fn end(reader: &BitReader<'_>) -> Result<(), ControlError> {
    if reader.remaining_bits() != 0 {
        return Err(ControlError::TrailingData);
    }
    Ok(())
}

fn read_text(reader: &mut BitReader<'_>) -> Result<String, ControlError> {
    String::from_utf8(reader.read_bytes(MAX_STRING_BYTES)?).map_err(|_| ControlError::InvalidText)
}

fn write_text(writer: &mut BitWriter, value: &str) -> Result<(), BitError> {
    check_count(value.len(), MAX_STRING_BYTES)?;
    writer.write_bytes(value.as_bytes())
}

fn read_version(reader: &mut BitReader<'_>) -> Result<Version, BitError> {
    Ok(Version {
        major: reader.read_bits(16)? as u16,
        minor: reader.read_bits(16)? as u16,
    })
}

fn write_version(writer: &mut BitWriter, version: Version) -> Result<(), BitError> {
    writer.write_bits(u64::from(version.major), 16)?;
    writer.write_bits(u64::from(version.minor), 16)
}

fn write_features(writer: &mut BitWriter, features: &BTreeSet<String>) -> Result<(), BitError> {
    check_count(features.len(), MAX_FEATURES)?;
    writer.write_varuint(features.len() as u64)?;
    for feature in features {
        write_text(writer, feature)?;
    }
    Ok(())
}

fn write_extension(writer: &mut BitWriter, extension: &OfferedExtension) -> Result<(), BitError> {
    write_text(writer, &extension.name)?;
    write_version(writer, extension.version)?;
    writer.write_bits(extension.fingerprint, 64)
}

fn write_fields(writer: &mut BitWriter, descriptor: &TypeDescriptor) -> Result<(), BitError> {
    writer.write_varuint(descriptor.fields.len() as u64)?;
    for field in &descriptor.fields {
        write_text(writer, &field.name)?;
        let (kind, width, scale) = field.field_type.wire_descriptor();
        writer.write_bits(u64::from(kind), 8)?;
        writer.write_bits(u64::from(width), 8)?;
        writer.write_bits(u64::from(scale), 32)?;
    }
    Ok(())
}
