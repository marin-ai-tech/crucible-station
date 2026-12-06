//! Static CWP descriptors for Rust and C# (Unity, netstandard2.1).

use std::fmt::{self, Write};

use crate::schema::{Schema, TypeKind, WireTypeId, WireTypeIds};

#[derive(Debug, PartialEq, Eq)]
pub struct GeneratedDescriptors {
    pub rust: String,
    pub csharp: String,
    /// C# source with the shared descriptors from the Crucible.Cwp library.
    pub csharp_runtime: String,
}

#[derive(Debug, PartialEq, Eq)]
pub enum CodegenError {
    MissingId(String),
    KindChanged(String),
}

impl fmt::Display for CodegenError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::MissingId(name) => write!(f, "no CWP ID assigned for `{name}`"),
            Self::KindChanged(name) => write!(f, "the CWP type kind changed for `{name}`"),
        }
    }
}

impl std::error::Error for CodegenError {}

/// Embeddable sources with one extension table and constants by wire ID.
/// IDL names stay strings. Constant names consist of the type kind and its ID,
/// so keywords, case and dots in the IDL cannot cause name collisions in the code.
/// Use saved assignments extended through [`WireTypeIds::extend`].
pub fn generate(schema: &Schema, ids: &WireTypeIds) -> Result<GeneratedDescriptors, CodegenError> {
    let mut rust = String::from(RUST_HEADER);
    let mut csharp = String::from(CSHARP_HEADER);
    let mut rust_extensions = String::from("pub const EXTENSIONS: &[ExtensionDescriptor] = &[\n");
    let mut csharp_extensions = String::from(CSHARP_EXTENSIONS);

    for extension in schema.extensions() {
        let name = &extension.name;
        let major = extension.major;
        let minor = extension.minor;
        let required = extension.required;
        let fingerprint = extension.fingerprint();
        writeln!(
            rust_extensions,
            "    ExtensionDescriptor {{\n        name: \"{name}\", major: {major}, minor: {minor}, required: {required},\n        fingerprint: 0x{fingerprint:016x}, types: &["
        )
        .expect("write to a String");
        writeln!(
            csharp_extensions,
            "            new ExtensionDescriptor(\"{name}\", {major}, {minor}, {required}, 0x{fingerprint:016x}UL, new TypeDescriptor[]\n            {{"
        )
        .expect("write to a String");

        for descriptor in &extension.types {
            let full_name = &descriptor.full_name;
            let wire_id = ids
                .get(full_name)
                .ok_or_else(|| CodegenError::MissingId(full_name.clone()))?;
            let (kind, id, channel) = match (wire_id, descriptor.kind) {
                (WireTypeId::Component(id), TypeKind::Component) => ("COMPONENT", id, None),
                (WireTypeId::Message(id), TypeKind::Message(channel)) => {
                    ("MESSAGE", id, Some(channel as u8))
                }
                _ => return Err(CodegenError::KindChanged(full_name.clone())),
            };
            let symbol = format!("TYPE_{kind}_{id}");
            writeln!(rust_extensions, "            {symbol},").expect("write to a String");
            writeln!(csharp_extensions, "                {symbol},").expect("write to a String");

            let rust_channel = match channel {
                Some(channel) => format!("Some({channel})"),
                None => String::from("None"),
            };
            let csharp_channel = match channel {
                Some(channel) => format!("(byte){channel}"),
                None => String::from("null"),
            };
            writeln!(
                rust,
                "\npub const {symbol}: TypeDescriptor = TypeDescriptor {{\n    full_name: \"{full_name}\", id: {id}, channel: {rust_channel}, fields: &["
            )
            .expect("write to a String");
            writeln!(
                csharp,
                "\n        public static readonly TypeDescriptor {symbol} = new TypeDescriptor(\n            \"{full_name}\", {id}u, {csharp_channel}, new FieldDescriptor[]\n            {{"
            )
            .expect("write to a String");

            // The parser allows only ASCII in names and at most 64 fields in a type.
            for (index, field) in descriptor.fields.iter().enumerate() {
                let name = &field.name;
                let (kind, bits, scale) = field.field_type.wire_descriptor();
                writeln!(
                    rust,
                    "        FieldDescriptor {{ name: \"{name}\", index: {index}, kind: {kind}, bits: {bits}, scale: {scale} }},"
                )
                .expect("write to a String");
                writeln!(
                    csharp,
                    "                new FieldDescriptor(\"{name}\", {index}, {kind}, {bits}, {scale}u),"
                )
                .expect("write to a String");
            }
            rust.push_str("    ],\n};\n");
            csharp.push_str("            });\n");
        }
        rust_extensions.push_str("        ],\n    },\n");
        csharp_extensions.push_str("            }),\n");
    }

    rust.push('\n');
    rust.push_str(&rust_extensions);
    rust.push_str("];\n");
    csharp.push_str(&csharp_extensions);
    csharp.push_str("        };\n    }\n}\n");
    let csharp_runtime = csharp.clone();
    csharp.push('\n');
    let descriptors = include_str!("../../dotnet/Crucible.Cwp/SchemaDescriptors.cs");
    csharp.push_str(&descriptors.replace("\r\n", "\n"));
    Ok(GeneratedDescriptors {
        rust,
        csharp,
        csharp_runtime,
    })
}

const RUST_HEADER: &str = r#"// Generated by crucible-cwp. Do not edit.

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct FieldDescriptor {
    pub name: &'static str,
    pub index: u8,
    pub kind: u8,
    pub bits: u8,
    pub scale: u32,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct TypeDescriptor {
    pub full_name: &'static str,
    pub id: u32,
    /// None for components, or the wire channel number for messages.
    pub channel: Option<u8>,
    pub fields: &'static [FieldDescriptor],
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct ExtensionDescriptor {
    pub name: &'static str,
    pub major: u16,
    pub minor: u16,
    pub required: bool,
    pub fingerprint: u64,
    pub types: &'static [TypeDescriptor],
}
"#;

const CSHARP_HEADER: &str = r#"// Generated by crucible-cwp. Do not edit.
using System;

namespace Crucible.Cwp.Generated
{
    public static class Schema
    {
        public static ReadOnlySpan<ExtensionDescriptor> Extensions => extensions;
"#;

const CSHARP_EXTENSIONS: &str = r#"
        private static readonly ExtensionDescriptor[] extensions = new ExtensionDescriptor[]
        {
"#;
