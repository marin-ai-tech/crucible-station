//! Values shaped like the client types: a tree keyed by field **names**, which is converted via the schema dump
//! (`schema.client.json`, `crucible-schema`) into the codec's [`WireValue`], with field order,
//! type IDs in "through object" positions, collection wrappers and null flags
//! (see `ENCODING.md`, §5–§8).
//!
//! This is how the adapter describes a component state or an event in the client's words ("`LocalPosition` =
//! ..."), while the layout comes from the schema: when the client changes, a mismatch shows up as a build error rather
//! than as a corrupted packet.
//!
//! Rules:
//! - a struct field is looked up by the name from the schema or by the property name (`<Name>k__BackingField` → `Name`);
//!   an unknown name is an error;
//! - a field that is not set gets the C# default (`default(T)`): 0, `false`, null;
//! - a struct with a single field (`NetEntity`, `GameTick`, `TimeSpan`, `MapId`, `ProtoId<T>`, `Angle`)
//!   also accepts the field's value itself;
//! - [`ClientValue::Typed`] sets the actual type in a polymorphic position (`IComponentState`, `IPhysShape`).

use crucible_schema::{Schema, WireValue};
use serde_json::Value as Json;

use crate::guid::Guid;

/// Value shaped like the client types.
#[derive(Clone, Debug, PartialEq)]
pub enum ClientValue {
    /// `null` or the default value of the position's type.
    Null,
    Bool(bool),
    Int(i64),
    UInt(u64),
    F32(f32),
    F64(f64),
    Str(String),
    /// `System.Numerics.Vector2`.
    Vec2([f32; 2]),
    /// `System.Guid` (canonical byte order).
    Guid(Guid),
    /// Fields by name.
    Struct(Vec<(&'static str, ClientValue)>),
    /// Array, list, set.
    List(Vec<ClientValue>),
    /// Dictionary: key-value pairs in enumeration order.
    Map(Vec<(ClientValue, ClientValue)>),
    /// Value of the actual type (full name) in a polymorphic position.
    Typed(String, Box<ClientValue>),
    /// Object parsed by the codec using the same schema.
    DecodedObject(WireValue),
    /// Component delta: the `ChangedFields` mask and the changed fields by name.
    Delta(u64, Vec<(&'static str, ClientValue)>),
}

impl ClientValue {
    /// String or null.
    pub fn opt_str(text: Option<&str>) -> Self {
        text.map_or(Self::Null, |t| Self::Str(t.to_owned()))
    }

    /// Value of the actual type `type_name`.
    pub fn typed(type_name: &str, value: ClientValue) -> Self {
        Self::Typed(type_name.to_owned(), Box::new(value))
    }

    /// `Color` from RGBA components (0..1).
    pub fn color(r: f32, g: f32, b: f32, a: f32) -> Self {
        Self::Struct(vec![
            ("R", Self::F32(r)),
            ("G", Self::F32(g)),
            ("B", Self::F32(b)),
            ("A", Self::F32(a)),
        ])
    }
}

/// Build error: the value does not fit the schema type.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct BuildError(pub String);

impl std::fmt::Display for BuildError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(&self.0)
    }
}

impl std::error::Error for BuildError {}

fn fail<T>(message: impl Into<String>) -> Result<T, BuildError> {
    Err(BuildError(message.into()))
}

/// Builder of [`WireValue`] from the client schema.
#[derive(Clone, Copy)]
pub struct ValueBuilder<'s> {
    schema: &'s Schema,
}

impl<'s> ValueBuilder<'s> {
    pub fn new(schema: &'s Schema) -> Self {
        Self { schema }
    }

    pub fn schema(&self) -> &'s Schema {
        self.schema
    }

    fn entry(&self, type_name: &str) -> Result<&'s Json, BuildError> {
        self.schema.type_entry(type_name).ok_or_else(|| {
            BuildError(format!(
                "type {type_name} is missing from the client schema"
            ))
        })
    }

    fn id(&self, type_name: &str) -> Result<u16, BuildError> {
        self.schema.type_id(type_name).ok_or_else(|| {
            BuildError(format!(
                "type {type_name} is missing from the client schema"
            ))
        })
    }

    /// Value in a "through object" position: `null` → `0`, otherwise the ID of the actual type and the body.
    pub fn object(&self, declared: &str, value: &ClientValue) -> Result<WireValue, BuildError> {
        match value {
            ClientValue::Null => Ok(WireValue::Null),
            ClientValue::DecodedObject(object) => {
                let declared_id = self.id(declared)?;
                if !matches!(object, WireValue::Tagged(id, _) if *id == declared_id) {
                    return fail(format!(
                        "{declared}: the type of the parsed object does not match"
                    ));
                }
                Ok(object.clone())
            }
            ClientValue::Typed(actual, inner) => Ok(WireValue::Tagged(
                self.id(actual)?,
                Box::new(self.body(actual, inner)?),
            )),
            other => Ok(WireValue::Tagged(
                self.id(declared)?,
                Box::new(self.body(declared, other)?),
            )),
        }
    }

    fn position(
        &self,
        type_name: &str,
        direct: bool,
        value: &ClientValue,
    ) -> Result<WireValue, BuildError> {
        if direct {
            self.body(type_name, value)
        } else {
            self.object(type_name, value)
        }
    }

    /// Body of a value of type `type_name` (direct write).
    pub fn body(&self, type_name: &str, value: &ClientValue) -> Result<WireValue, BuildError> {
        let entry = self.entry(type_name)?;
        let kind = entry["kind"].as_str().unwrap_or("");
        let context = |e: BuildError| BuildError(format!("{type_name}: {}", e.0));
        match kind {
            "primitive" | "enum" => {
                scalar(entry["wire"].as_str().unwrap_or(""), value).map_err(context)
            }
            "plainString" | "formattedString" => plain_string(value).map_err(context),
            "mappedString" => match value {
                ClientValue::Null => Ok(WireValue::String {
                    tag: 0,
                    inline: None,
                }),
                ClientValue::Str(text) => Ok(WireValue::String {
                    tag: 1,
                    inline: Some(Box::new(plain_text(text))),
                }),
                other => fail(format!("{type_name}: expected a string, not {other:?}")),
            },
            "netMath" => {
                let count = entry["floatCount"].as_u64().unwrap_or(0) as usize;
                match (value, count) {
                    (ClientValue::Null, _) => Ok(WireValue::Bytes(vec![0; count * 4])),
                    (ClientValue::Vec2([x, y]), 2) => Ok(WireValue::Bytes(
                        [x.to_le_bytes(), y.to_le_bytes()].concat(),
                    )),
                    (other, _) => fail(format!("{type_name}: unsuitable value {other:?}")),
                }
            }
            "object" => Ok(WireValue::Fields(Vec::new())),
            "generic" => self.generic(type_name, entry, value),
            "componentDeltaState" => self.delta(type_name, entry, value),
            "array" | "list" | "netListAsArray" => match value {
                ClientValue::Null => Ok(WireValue::Sequence(None)),
                ClientValue::List(items) => {
                    let element = entry["element"].as_str().unwrap_or("");
                    let direct = entry["elementEncoding"] == "direct";
                    items
                        .iter()
                        .map(|item| self.position(element, direct, item))
                        .collect::<Result<Vec<_>, _>>()
                        .map(|items| WireValue::Sequence(Some(items)))
                }
                other => fail(format!("{type_name}: expected a list, not {other:?}")),
            },
            "hashSet" | "immutableArray" | "linkedList" => match value {
                ClientValue::Null => Ok(WireValue::Null),
                ClientValue::List(_) => {
                    let inner = entry["innerArray"].as_str().unwrap_or("");
                    self.object(inner, value)
                }
                other => fail(format!("{type_name}: expected a list, not {other:?}")),
            },
            "dictionary" => match value {
                ClientValue::Null => Ok(WireValue::Null),
                ClientValue::Map(pairs) => {
                    let inner = entry["innerArray"].as_str().unwrap_or("");
                    let items = pairs
                        .iter()
                        .map(|(key, value)| {
                            ClientValue::Struct(vec![
                                ("key", key.clone()),
                                ("value", value.clone()),
                            ])
                        })
                        .collect();
                    self.object(inner, &ClientValue::List(items))
                }
                other => fail(format!("{type_name}: expected a dictionary, not {other:?}")),
            },
            "nullable" => match value {
                ClientValue::Null => Ok(WireValue::Null),
                inner => {
                    let value_type = entry["valueType"].as_str().unwrap_or("");
                    Ok(WireValue::Fields(vec![self.body(value_type, inner)?]))
                }
            },
            other => fail(format!(
                "{type_name}: type kind {other} is not supported by the builder"
            )),
        }
    }

    fn generic(
        &self,
        type_name: &str,
        entry: &Json,
        value: &ClientValue,
    ) -> Result<WireValue, BuildError> {
        let fields = entry["fields"].as_array().map(Vec::as_slice).unwrap_or(&[]);
        if type_name == "System.Guid"
            && let ClientValue::Guid(guid) = value
        {
            return Ok(guid_body(*guid));
        }
        let given: Vec<(&str, &ClientValue)> = match value {
            ClientValue::Null => Vec::new(),
            ClientValue::Struct(items) => items.iter().map(|(n, v)| (*n, v)).collect(),
            // A single-field wrapper accepts the value itself.
            single if fields.len() == 1 => vec![(field_name(&fields[0]), single)],
            other => return fail(format!("{type_name}: expected a struct, not {other:?}")),
        };
        for (name, _) in &given {
            if !fields.iter().any(|f| matches_field(f, name)) {
                return fail(format!("{type_name}: no field {name}"));
            }
        }
        let mut out = Vec::with_capacity(fields.len());
        for field in fields {
            let field_type = field["type"].as_str().unwrap_or("");
            let direct = field["encoding"] == "direct";
            let value = given
                .iter()
                .find(|(name, _)| matches_field(field, name))
                .map_or(&ClientValue::Null, |(_, v)| *v);
            out.push(
                self.position(field_type, direct, value).map_err(|e| {
                    BuildError(format!("{type_name}.{}: {}", field_name(field), e.0))
                })?,
            );
        }
        Ok(WireValue::Fields(out))
    }

    fn delta(
        &self,
        type_name: &str,
        entry: &Json,
        value: &ClientValue,
    ) -> Result<WireValue, BuildError> {
        let ClientValue::Delta(mask, given) = value else {
            return fail(format!("{type_name}: expected a delta"));
        };
        let fields = entry["deltaFields"]
            .as_array()
            .map(Vec::as_slice)
            .unwrap_or(&[]);
        let mut out = Vec::new();
        for field in fields {
            let index = field["index"].as_u64().unwrap_or(64);
            if index >= 64 || mask & (1 << index) == 0 {
                continue;
            }
            let field_type = field["type"].as_str().unwrap_or("");
            let value = given
                .iter()
                .find(|(name, _)| matches_field(field, name))
                .map(|(_, v)| v)
                .ok_or_else(|| {
                    BuildError(format!(
                        "{type_name}: the delta has no field for bit {index}"
                    ))
                })?;
            // Delta: `sealed` types, structs, enums and arrays are written directly (ENCODING §8.4).
            let target = self.entry(field_type)?;
            let direct = target["sealed"] == true
                || matches!(
                    target["category"].as_str(),
                    Some("struct" | "enum" | "array")
                );
            out.push(self.position(field_type, direct, value)?);
        }
        Ok(WireValue::Delta {
            mask: *mask,
            fields: out,
        })
    }
}

fn field_name(field: &Json) -> &str {
    field["name"].as_str().unwrap_or("")
}

fn matches_field(field: &Json, name: &str) -> bool {
    let raw = field_name(field);
    if raw == name || field["property"].as_str() == Some(name) {
        return true;
    }
    raw.strip_prefix('<')
        .and_then(|rest| rest.split_once('>'))
        .is_some_and(|(property, _)| property == name)
}

fn zigzag32(value: i64) -> Result<WireValue, BuildError> {
    let value = i32::try_from(value).map_err(|_| BuildError(format!("{value} is outside i32")))?;
    Ok(WireValue::Number(u64::from(
        (value as u32).wrapping_shl(1) ^ ((value >> 31) as u32),
    )))
}

fn zigzag64(value: i64) -> WireValue {
    WireValue::Number((value as u64).wrapping_shl(1) ^ ((value >> 63) as u64))
}

fn scalar(wire: &str, value: &ClientValue) -> Result<WireValue, BuildError> {
    use ClientValue as V;
    let int = |value: &ClientValue| -> Result<i64, BuildError> {
        match value {
            V::Null => Ok(0),
            V::Int(v) => Ok(*v),
            V::UInt(v) => i64::try_from(*v).map_err(|_| BuildError(format!("{v} is outside i64"))),
            V::Bool(b) => Ok(i64::from(*b)),
            other => fail(format!("expected an integer, not {other:?}")),
        }
    };
    match wire {
        "bool" => match value {
            V::Null => Ok(WireValue::Bytes(vec![0])),
            V::Bool(b) => Ok(WireValue::Bytes(vec![u8::from(*b)])),
            other => fail(format!("expected a bool, not {other:?}")),
        },
        "u8" | "i8" => Ok(WireValue::Bytes(vec![int(value)? as u8])),
        "f32le" => match value {
            V::Null => Ok(WireValue::Bytes(0f32.to_le_bytes().to_vec())),
            V::F32(v) => Ok(WireValue::Bytes(v.to_le_bytes().to_vec())),
            V::F64(v) => Ok(WireValue::Bytes((*v as f32).to_le_bytes().to_vec())),
            other => fail(format!("expected an f32, not {other:?}")),
        },
        "f64le" => match value {
            V::Null => Ok(WireValue::Bytes(0f64.to_le_bytes().to_vec())),
            V::F64(v) => Ok(WireValue::Bytes(v.to_le_bytes().to_vec())),
            V::F32(v) => Ok(WireValue::Bytes(f64::from(*v).to_le_bytes().to_vec())),
            other => fail(format!("expected an f64, not {other:?}")),
        },
        "varuint32" | "varuint64" => {
            let v = int(value)?;
            if v < 0 {
                return fail(format!("{v} is negative for an unsigned type"));
            }
            Ok(WireValue::Number(v as u64))
        }
        "zigzag32" => zigzag32(int(value)?),
        "zigzag64" => Ok(zigzag64(int(value)?)),
        other => fail(format!(
            "write mode {other} is not supported by the builder"
        )),
    }
}

fn plain_text(text: &str) -> WireValue {
    if text.is_empty() {
        WireValue::String {
            tag: 1,
            inline: None,
        }
    } else {
        WireValue::String {
            tag: text.encode_utf16().count() as u32,
            inline: Some(Box::new(WireValue::Bytes(text.as_bytes().to_vec()))),
        }
    }
}

fn plain_string(value: &ClientValue) -> Result<WireValue, BuildError> {
    match value {
        ClientValue::Null => Ok(WireValue::Null),
        ClientValue::Str(text) => Ok(plain_text(text)),
        other => fail(format!("expected a string, not {other:?}")),
    }
}

/// `System.Guid`: fields `_a: int`, `_b: short`, `_c: short`, `_d … _k: byte` (ENCODING §7.6).
fn guid_body(guid: Guid) -> WireValue {
    let d = guid.to_dotnet_bytes();
    let a = i32::from_le_bytes([d[0], d[1], d[2], d[3]]);
    let b = i16::from_le_bytes([d[4], d[5]]);
    let c = i16::from_le_bytes([d[6], d[7]]);
    let mut fields = vec![
        zigzag32(i64::from(a)).expect("i32"),
        zigzag32(i64::from(b)).expect("i16"),
        zigzag32(i64::from(c)).expect("i16"),
    ];
    fields.extend(d[8..].iter().map(|byte| WireValue::Bytes(vec![*byte])));
    WireValue::Fields(fields)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crucible_schema::Codec;

    fn schema() -> &'static Schema {
        Schema::client().expect("client schema")
    }

    #[test]
    fn string_field_carries_string_type_id() {
        // ENCODING §8.1: the field `"MobHuman"` with an empty table = 15 01 09 08 "MobHuman".
        let b = ValueBuilder::new(schema());
        let wire = b
            .body(
                "Robust.Shared.GameObjects.MetaDataComponentState",
                &ClientValue::Struct(vec![("PrototypeId", ClientValue::Str("MobHuman".into()))]),
            )
            .unwrap();
        let bytes = Codec::new(schema())
            .encode_direct("Robust.Shared.GameObjects.MetaDataComponentState", &wire)
            .unwrap();
        // Description = null, Name = null, PrototypeId, PauseTime = null.
        let mut expected = vec![0x00, 0x00, 0x15, 0x01, 0x09, 0x08];
        expected.extend(b"MobHuman");
        expected.push(0x00);
        assert_eq!(bytes, expected);
    }

    #[test]
    fn unknown_field_is_rejected() {
        let b = ValueBuilder::new(schema());
        let error = b
            .body(
                "Robust.Shared.GameObjects.NetEntity",
                &ClientValue::Struct(vec![("Bogus", ClientValue::Int(1))]),
            )
            .unwrap_err();
        assert!(error.0.contains("Bogus"), "{error}");
    }

    #[test]
    fn guid_matches_encoding_example() {
        // ENCODING §7.6: 01234567-89ab-cdef-0123-456789abcdef → ce 95 9a 12 | a9 d9 03 | a1 c8 01 | 01 23 …
        let b = ValueBuilder::new(schema());
        let guid = Guid::parse("01234567-89ab-cdef-0123-456789abcdef").unwrap();
        let wire = b.body("System.Guid", &ClientValue::Guid(guid)).unwrap();
        let bytes = Codec::new(schema())
            .encode_direct("System.Guid", &wire)
            .unwrap();
        assert_eq!(
            bytes,
            [
                0xce, 0x95, 0x9a, 0x12, 0xa9, 0xd9, 0x03, 0xa1, 0xc8, 0x01, 0x01, 0x23, 0x45, 0x67,
                0x89, 0xab, 0xcd, 0xef
            ]
        );
    }
}
