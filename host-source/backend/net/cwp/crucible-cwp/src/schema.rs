//! CWP schemas from the IDL and the binding of full names to wire identifiers.

mod parser;

use std::collections::{BTreeMap, BTreeSet};
use std::fmt::{self, Write};

pub use parser::SchemaError;

/// The number of fields available in the 64-bit change mask of one state.
pub const MAX_FIELDS_PER_TYPE: usize = 64;
/// Message identifiers 1-15 are reserved for the protocol.
pub const FIRST_DYNAMIC_MESSAGE_ID: u32 = 16;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
#[repr(u8)]
pub enum Channel {
    UnreliableSequenced = 0,
    ReliableOrdered = 1,
    ReliableUnordered = 2,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum FieldType {
    Bool,
    UInt(u8),
    SInt(u8),
    VarUInt,
    Fixed { bits: u8, scale: u32 },
    String,
    Bytes,
}

impl FieldType {
    /// The kind, width and scale of the descriptor passed in the negotiation table.
    pub fn wire_descriptor(self) -> (u8, u8, u32) {
        match self {
            Self::Bool => (0, 1, 0),
            Self::UInt(bits) => (1, bits, 0),
            Self::SInt(bits) => (2, bits, 0),
            Self::VarUInt => (3, 0, 0),
            Self::Fixed { bits, scale } => (4, bits, scale),
            Self::String => (5, 0, 0),
            Self::Bytes => (6, 0, 0),
        }
    }
}

impl fmt::Display for FieldType {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Bool => f.write_str("bool"),
            Self::UInt(bits) => write!(f, "uint({bits})"),
            Self::SInt(bits) => write!(f, "sint({bits})"),
            Self::VarUInt => f.write_str("varuint"),
            Self::Fixed { bits, scale } => write!(f, "fixed({bits},{scale})"),
            Self::String => f.write_str("string"),
            Self::Bytes => f.write_str("bytes"),
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct FieldDescriptor {
    pub name: String,
    pub field_type: FieldType,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum TypeKind {
    Component,
    Message(Channel),
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct TypeDescriptor {
    pub name: String,
    pub full_name: String,
    pub kind: TypeKind,
    /// The declaration order determines the field indices in the change mask.
    pub fields: Vec<FieldDescriptor>,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ExtensionDescriptor {
    pub name: String,
    pub major: u16,
    pub minor: u16,
    pub required: bool,
    pub types: Vec<TypeDescriptor>,
}

impl ExtensionDescriptor {
    /// Canonicalization of the descriptor table. The required flag is passed separately.
    pub fn canonical_text(&self) -> String {
        let mut text = String::new();
        writeln!(
            text,
            "extension {} {}.{}",
            self.name, self.major, self.minor
        )
        .expect("write to a String");
        for descriptor in &self.types {
            match descriptor.kind {
                TypeKind::Component => writeln!(text, "component {} 0", descriptor.name),
                TypeKind::Message(channel) => {
                    writeln!(text, "message {} {}", descriptor.name, channel as u8)
                }
            }
            .expect("write to a String");
            for field in &descriptor.fields {
                writeln!(text, "  {}:{}", field.name, field.field_type).expect("write to a String");
            }
        }
        text
    }

    /// FNV-1a 64 over the canonical text of the extension.
    pub fn fingerprint(&self) -> u64 {
        self.canonical_text()
            .bytes()
            .fold(0xcbf29ce484222325, |hash, byte| {
                (hash ^ u64::from(byte)).wrapping_mul(0x100000001b3)
            })
    }
}

/// Namespaces are ordered independently of the order of the input files.
///
/// An optional extension may be declared in several major versions, for example `grid.chunks`
/// 1.0 and 2.0. Each version keeps its own fingerprint; type full names stay unique across the
/// whole schema because wire IDs are assigned by full name. A negotiation selects one version
/// per name ([`crate::negotiation::Negotiator`]). Required extensions have a single version.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Schema {
    extensions: BTreeMap<(String, u16), ExtensionDescriptor>,
}

impl Schema {
    pub fn parse<'a>(
        sources: impl IntoIterator<Item = (&'a str, &'a str)>,
    ) -> Result<Self, SchemaError> {
        let mut extensions: BTreeMap<(String, u16), ExtensionDescriptor> = BTreeMap::new();
        let mut full_names = BTreeSet::new();
        for (source, text) in sources {
            let (extension, position) = parser::parse_extension(source, text)?;
            let name = extension.name.clone();
            let repeated = extensions
                .range((name.clone(), 0)..=(name.clone(), u16::MAX))
                .any(|(_, other)| {
                    other.major == extension.major || other.required || extension.required
                });
            if repeated {
                return Err(SchemaError::at(
                    source,
                    position,
                    format!("extension `{name}` is declared twice"),
                ));
            }
            if let Some(duplicate) = extension
                .types
                .iter()
                .find(|descriptor| !full_names.insert(descriptor.full_name.clone()))
            {
                return Err(SchemaError::at(
                    source,
                    position,
                    format!(
                        "type `{}` is declared by two versions of the extension",
                        duplicate.full_name
                    ),
                ));
            }
            extensions.insert((name, extension.major), extension);
        }
        Ok(Self { extensions })
    }

    /// Every declared extension version, ordered by name and then by major version.
    pub fn extensions(&self) -> impl Iterator<Item = &ExtensionDescriptor> {
        self.extensions.values()
    }

    pub fn types(&self) -> impl Iterator<Item = &TypeDescriptor> {
        self.extensions().flat_map(|extension| &extension.types)
    }

    pub fn get_type(&self, full_name: &str) -> Option<&TypeDescriptor> {
        let (namespace, name) = full_name.rsplit_once('.')?;
        self.extensions
            .range((namespace.to_owned(), 0)..=(namespace.to_owned(), u16::MAX))
            .flat_map(|(_, extension)| &extension.types)
            .find(|descriptor| descriptor.name == name)
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub enum WireTypeId {
    Component(u32),
    Message(u32),
}

impl WireTypeId {
    fn matches(self, kind: TypeKind) -> bool {
        matches!(
            (self, kind),
            (Self::Component(_), TypeKind::Component) | (Self::Message(_), TypeKind::Message(_))
        )
    }
}

/// Assignments to preserve between versions. Unused names reserve their former IDs.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct WireTypeIds {
    assignments: BTreeMap<String, WireTypeId>,
}

impl WireTypeIds {
    /// Reads the pinned assignments from lines `component|message ID FULL_NAME`.
    pub fn from_lock(source: &str) -> Result<Self, IdAssignmentError> {
        let mut entries = Vec::new();
        for (index, line) in source.lines().enumerate() {
            let line = line.split('#').next().unwrap_or_default().trim();
            if line.is_empty() {
                continue;
            }
            let invalid = || IdAssignmentError::InvalidLine(index + 1);
            let mut fields = line.split_ascii_whitespace();
            let (Some(kind), Some(number), Some(name), None) =
                (fields.next(), fields.next(), fields.next(), fields.next())
            else {
                return Err(invalid());
            };
            let number = number.parse().map_err(|_| invalid())?;
            let id = match kind {
                "component" => WireTypeId::Component(number),
                "message" => WireTypeId::Message(number),
                _ => return Err(invalid()),
            };
            entries.push((name.to_owned(), id));
        }
        Self::from_assignments(entries)
    }

    /// Reads a saved table without ambiguous names, reserved IDs and repeated IDs.
    pub fn from_assignments(
        entries: impl IntoIterator<Item = (String, WireTypeId)>,
    ) -> Result<Self, IdAssignmentError> {
        let mut assignments = BTreeMap::new();
        let mut used = BTreeSet::new();
        for (name, id) in entries {
            if !name
                .rsplit_once('.')
                .is_some_and(|(namespace, name)| valid_namespace(namespace) && valid_symbol(name))
            {
                return Err(IdAssignmentError::InvalidName(name));
            }
            if matches!(id, WireTypeId::Component(0))
                || matches!(id, WireTypeId::Message(value) if value < FIRST_DYNAMIC_MESSAGE_ID)
            {
                return Err(IdAssignmentError::ReservedId(id));
            }
            if assignments.contains_key(&name) {
                return Err(IdAssignmentError::DuplicateName(name));
            }
            if !used.insert(id) {
                return Err(IdAssignmentError::DuplicateId(id));
            }
            assignments.insert(name, id);
        }
        Ok(Self { assignments })
    }

    /// Adds missing names in lexicographic order. Previously issued IDs are preserved.
    pub fn extend(&self, schema: &Schema) -> Result<Self, IdAssignmentError> {
        let mut result = self.clone();
        let mut last_component = 0;
        let mut last_message = FIRST_DYNAMIC_MESSAGE_ID - 1;
        for &id in self.assignments.values() {
            match id {
                WireTypeId::Component(id) => last_component = last_component.max(id),
                WireTypeId::Message(id) => last_message = last_message.max(id),
            }
        }

        let mut types: Vec<_> = schema.types().collect();
        types.sort_unstable_by(|a, b| a.full_name.cmp(&b.full_name));
        for descriptor in types {
            if let Some(&id) = self.assignments.get(&descriptor.full_name) {
                if !id.matches(descriptor.kind) {
                    return Err(IdAssignmentError::KindChanged(descriptor.full_name.clone()));
                }
                continue;
            }
            let id = match descriptor.kind {
                TypeKind::Component => WireTypeId::Component(next_id(&mut last_component)?),
                TypeKind::Message(_) => WireTypeId::Message(next_id(&mut last_message)?),
            };
            result.assignments.insert(descriptor.full_name.clone(), id);
        }
        Ok(result)
    }

    pub fn get(&self, name: &str) -> Option<WireTypeId> {
        self.assignments.get(name).copied()
    }

    /// All assignments to write to disk. Active types are taken from the current schema.
    pub fn iter(&self) -> impl Iterator<Item = (&str, WireTypeId)> {
        self.assignments
            .iter()
            .map(|(name, &id)| (name.as_str(), id))
    }
}

fn next_id(last: &mut u32) -> Result<u32, IdAssignmentError> {
    *last = last.checked_add(1).ok_or(IdAssignmentError::Exhausted)?;
    Ok(*last)
}

fn valid_namespace(name: &str) -> bool {
    name.split('.').all(|part| {
        let mut bytes = part.bytes();
        bytes.next().is_some_and(|first| first.is_ascii_lowercase())
            && bytes.all(|byte| byte.is_ascii_lowercase() || byte.is_ascii_digit() || byte == b'_')
    })
}

fn valid_symbol(name: &str) -> bool {
    let mut bytes = name.bytes();
    bytes
        .next()
        .is_some_and(|first| first.is_ascii_alphabetic() || first == b'_')
        && bytes.all(|byte| byte.is_ascii_alphanumeric() || byte == b'_')
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum IdAssignmentError {
    InvalidLine(usize),
    InvalidName(String),
    DuplicateName(String),
    ReservedId(WireTypeId),
    DuplicateId(WireTypeId),
    KindChanged(String),
    Exhausted,
}

impl fmt::Display for IdAssignmentError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::InvalidLine(line) => write!(
                f,
                "line {line} of the CWP table requires `component|message ID FULL_NAME`"
            ),
            Self::InvalidName(name) => write!(f, "invalid full CWP name `{name}`"),
            Self::DuplicateName(name) => write!(f, "repeated assignment for `{name}`"),
            Self::ReservedId(id) => write!(f, "reserved CWP ID {id:?}"),
            Self::DuplicateId(id) => write!(f, "repeated CWP ID {id:?}"),
            Self::KindChanged(name) => write!(f, "the CWP type kind changed for `{name}`"),
            Self::Exhausted => f.write_str("the dynamic CWP IDs are exhausted"),
        }
    }
}

impl std::error::Error for IdAssignmentError {}
