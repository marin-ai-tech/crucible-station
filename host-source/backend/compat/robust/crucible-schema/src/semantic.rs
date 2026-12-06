//! Values used by the server after decoding primitive protocol bodies.

use crate::{Codec, Error, WireValue, error};

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Vector2 {
    pub x: f32,
    pub y: f32,
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Color {
    pub r: f32,
    pub g: f32,
    pub b: f32,
    pub a: f32,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Guid {
    pub a: i32,
    pub b: i16,
    pub c: i16,
    pub tail: [u8; 8],
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Decimal {
    pub low: u64,
    pub high: u32,
    pub scale: u8,
    pub negative: bool,
}

#[derive(Clone, Debug, PartialEq)]
pub enum SemanticValue {
    Null,
    Bool(bool),
    Signed(i64),
    Unsigned(u64),
    Float(f32),
    Double(f64),
    Text(String),
    Bytes(Vec<u8>),
    Color(Color),
    Guid(Guid),
    Decimal(Decimal),
    NetEntity(i32),
    Vector2(Vector2),
    Angle(f64),
}

fn number(value: &WireValue) -> Result<u64, Error> {
    match value {
        WireValue::Number(number) => Ok(*number),
        _ => Err(error("expected numeric wire value")),
    }
}

fn signed32(value: &WireValue) -> Result<i32, Error> {
    let raw = u32::try_from(number(value)?).map_err(|_| error("signed32 overflow"))?;
    Ok(((raw >> 1) as i32) ^ -((raw & 1) as i32))
}

fn signed64(value: &WireValue) -> Result<i64, Error> {
    let raw = number(value)?;
    Ok(((raw >> 1) as i64) ^ -((raw & 1) as i64))
}

fn zigzag32(value: i32) -> WireValue {
    WireValue::Number(u64::from(
        (value as u32).wrapping_shl(1) ^ ((value >> 31) as u32),
    ))
}

fn zigzag64(value: i64) -> WireValue {
    WireValue::Number((value as u64).wrapping_shl(1) ^ ((value >> 63) as u64))
}

fn fixed<const N: usize>(value: &WireValue) -> Result<[u8; N], Error> {
    let WireValue::Bytes(bytes) = value else {
        return Err(error("expected fixed bytes"));
    };
    bytes
        .as_slice()
        .try_into()
        .map_err(|_| error("wrong fixed byte count"))
}

fn fields(value: &WireValue, count: usize) -> Result<&[WireValue], Error> {
    let WireValue::Fields(fields) = value else {
        return Err(error("expected fields"));
    };
    if fields.len() != count {
        return Err(error("wrong field count"));
    }
    Ok(fields)
}

impl Codec<'_> {
    /// Interpret a known primitive or math body. The wire interpreter remains
    /// available for composite and unusual client types.
    pub fn decode_semantic_direct(&self, name: &str, bytes: &[u8]) -> Result<SemanticValue, Error> {
        let wire = self.decode_direct(name, bytes)?;
        self.semantic_value(name, &wire)
    }

    pub fn encode_semantic_direct(
        &self,
        name: &str,
        value: &SemanticValue,
    ) -> Result<Vec<u8>, Error> {
        let wire = self.wire_value(name, value)?;
        self.encode_direct(name, &wire)
    }

    pub(crate) fn semantic_value(
        &self,
        name: &str,
        wire: &WireValue,
    ) -> Result<SemanticValue, Error> {
        let value = match name {
            "System.Boolean" => SemanticValue::Bool(fixed::<1>(wire)?[0] != 0),
            "System.Byte" => SemanticValue::Unsigned(u64::from(fixed::<1>(wire)?[0])),
            "System.SByte" => SemanticValue::Signed(i64::from(fixed::<1>(wire)?[0] as i8)),
            "System.Int16" | "System.Int32" => SemanticValue::Signed(i64::from(signed32(wire)?)),
            "System.Int64" | "System.DateTime" => SemanticValue::Signed(signed64(wire)?),
            "System.UInt16" | "System.UInt32" | "System.UInt64" | "System.Char" => {
                SemanticValue::Unsigned(number(wire)?)
            }
            "System.Single" => SemanticValue::Float(f32::from_le_bytes(fixed(wire)?)),
            "System.Double" => SemanticValue::Double(f64::from_le_bytes(fixed(wire)?)),
            "System.Byte[]" => match wire {
                WireValue::Null => SemanticValue::Null,
                WireValue::Bytes(bytes) => SemanticValue::Bytes(bytes.clone()),
                _ => return Err(error("expected byte array")),
            },
            "System.String" => match wire {
                WireValue::String { tag: 0, .. } => SemanticValue::Null,
                WireValue::String {
                    tag: 1,
                    inline: Some(value),
                } => {
                    let WireValue::String {
                        inline: Some(bytes),
                        ..
                    } = value.as_ref()
                    else {
                        return Err(error("invalid inline string"));
                    };
                    SemanticValue::Text(
                        String::from_utf8(fixed_text(bytes)?)
                            .map_err(|_| error("invalid UTF-8"))?,
                    )
                }
                WireValue::String {
                    tag: 1,
                    inline: None,
                } => SemanticValue::Text(String::new()),
                WireValue::String { tag, .. } => SemanticValue::Text(
                    self.string_table
                        .and_then(|table| table.get(*tag))
                        .ok_or_else(|| error("mapped string unavailable"))?
                        .to_owned(),
                ),
                _ => return Err(error("expected string")),
            },
            "System.Numerics.Vector2" => {
                let bytes = fixed::<8>(wire)?;
                SemanticValue::Vector2(Vector2 {
                    x: f32::from_le_bytes(bytes[..4].try_into().unwrap()),
                    y: f32::from_le_bytes(bytes[4..].try_into().unwrap()),
                })
            }
            "Robust.Shared.Maths.Angle" => {
                SemanticValue::Angle(f64::from_le_bytes(fixed(&fields(wire, 1)?[0])?))
            }
            "Robust.Shared.GameObjects.NetEntity" => {
                SemanticValue::NetEntity(signed32(&fields(wire, 1)?[0])?)
            }
            "Robust.Shared.Timing.GameTick" => {
                SemanticValue::Unsigned(number(&fields(wire, 1)?[0])?)
            }
            "System.TimeSpan" => SemanticValue::Signed(signed64(&fields(wire, 1)?[0])?),
            "Robust.Shared.Maths.Color" => {
                let parts = fields(wire, 4)?;
                let values = parts
                    .iter()
                    .map(|part| fixed(part).map(f32::from_le_bytes))
                    .collect::<Result<Vec<_>, _>>()?;
                SemanticValue::Color(Color {
                    a: values[0],
                    b: values[1],
                    g: values[2],
                    r: values[3],
                })
            }
            "System.Guid" => {
                let parts = fields(wire, 11)?;
                let mut tail = [0; 8];
                for (byte, part) in tail.iter_mut().zip(&parts[3..]) {
                    *byte = fixed::<1>(part)?[0];
                }
                SemanticValue::Guid(Guid {
                    a: signed32(&parts[0])?,
                    b: i16::try_from(signed32(&parts[1])?).map_err(|_| error("Guid b overflow"))?,
                    c: i16::try_from(signed32(&parts[2])?).map_err(|_| error("Guid c overflow"))?,
                    tail,
                })
            }
            "System.Decimal" => {
                let parts = fields(wire, 3)?;
                let flags = number(&parts[2])?;
                if flags > 57 {
                    return Err(error("decimal flags invalid"));
                }
                SemanticValue::Decimal(Decimal {
                    low: number(&parts[0])?,
                    high: u32::try_from(number(&parts[1])?)
                        .map_err(|_| error("decimal high overflow"))?,
                    scale: (flags >> 1) as u8,
                    negative: flags & 1 != 0,
                })
            }
            _ => {
                let id = self
                    .schema
                    .type_id(name)
                    .ok_or_else(|| error("unknown semantic type"))?;
                let entry = self.schema.entry(id)?;
                if entry["kind"] == "enum" && entry["wire"] == "u8" {
                    SemanticValue::Unsigned(u64::from(fixed::<1>(wire)?[0]))
                } else {
                    return Err(error(format!("unsupported semantic type {name}")));
                }
            }
        };
        Ok(value)
    }

    pub(crate) fn wire_value(&self, name: &str, value: &SemanticValue) -> Result<WireValue, Error> {
        let wire = match (name, value) {
            ("System.Boolean", SemanticValue::Bool(value)) => {
                WireValue::Bytes(vec![u8::from(*value)])
            }
            ("System.Byte", SemanticValue::Unsigned(value)) => WireValue::Bytes(vec![
                u8::try_from(*value).map_err(|_| error("byte overflow"))?,
            ]),
            ("System.SByte", SemanticValue::Signed(value)) => WireValue::Bytes(vec![
                i8::try_from(*value).map_err(|_| error("sbyte overflow"))? as u8,
            ]),
            ("System.Int16", SemanticValue::Signed(value)) => WireValue::Number(u64::from(
                ((i16::try_from(*value).map_err(|_| error("short overflow"))? as i32 as u32) << 1)
                    ^ ((*value >> 15) as u32),
            )),
            ("System.Int32", SemanticValue::Signed(value)) => {
                zigzag32(i32::try_from(*value).map_err(|_| error("int overflow"))?)
            }
            ("System.Int64" | "System.DateTime", SemanticValue::Signed(value)) => zigzag64(*value),
            (
                "System.UInt16" | "System.UInt32" | "System.UInt64" | "System.Char",
                SemanticValue::Unsigned(value),
            ) => WireValue::Number(*value),
            ("System.Single", SemanticValue::Float(value)) => {
                WireValue::Bytes(value.to_le_bytes().to_vec())
            }
            ("System.Double", SemanticValue::Double(value)) => {
                WireValue::Bytes(value.to_le_bytes().to_vec())
            }
            ("System.Byte[]", SemanticValue::Null) => WireValue::Null,
            ("System.Byte[]", SemanticValue::Bytes(value)) => WireValue::Bytes(value.clone()),
            ("System.String", SemanticValue::Null) => WireValue::String {
                tag: 0,
                inline: None,
            },
            ("System.String", SemanticValue::Text(value)) => {
                if value.is_empty() {
                    WireValue::String {
                        tag: 1,
                        inline: Some(Box::new(WireValue::String {
                            tag: 1,
                            inline: None,
                        })),
                    }
                } else {
                    WireValue::String {
                        tag: 1,
                        inline: Some(Box::new(WireValue::String {
                            tag: value.encode_utf16().count() as u32,
                            inline: Some(Box::new(WireValue::Bytes(value.as_bytes().to_vec()))),
                        })),
                    }
                }
            }
            ("System.Numerics.Vector2", SemanticValue::Vector2(value)) => {
                WireValue::Bytes([value.x.to_le_bytes(), value.y.to_le_bytes()].concat())
            }
            ("Robust.Shared.Maths.Angle", SemanticValue::Angle(value)) => {
                WireValue::Fields(vec![WireValue::Bytes(value.to_le_bytes().to_vec())])
            }
            ("Robust.Shared.GameObjects.NetEntity", SemanticValue::NetEntity(value)) => {
                WireValue::Fields(vec![zigzag32(*value)])
            }
            ("Robust.Shared.Timing.GameTick", SemanticValue::Unsigned(value)) => {
                WireValue::Fields(vec![WireValue::Number(*value)])
            }
            ("System.TimeSpan", SemanticValue::Signed(value)) => {
                WireValue::Fields(vec![zigzag64(*value)])
            }
            ("Robust.Shared.Maths.Color", SemanticValue::Color(value)) => WireValue::Fields(
                [value.a, value.b, value.g, value.r]
                    .map(|part| WireValue::Bytes(part.to_le_bytes().to_vec()))
                    .to_vec(),
            ),
            ("System.Guid", SemanticValue::Guid(value)) => {
                let mut parts = vec![
                    zigzag32(value.a),
                    zigzag32(i32::from(value.b)),
                    zigzag32(i32::from(value.c)),
                ];
                parts.extend(value.tail.iter().map(|byte| WireValue::Bytes(vec![*byte])));
                WireValue::Fields(parts)
            }
            ("System.Decimal", SemanticValue::Decimal(value)) if value.scale <= 28 => {
                WireValue::Fields(vec![
                    WireValue::Number(value.low),
                    WireValue::Number(u64::from(value.high)),
                    WireValue::Number(u64::from(value.scale) * 2 + u64::from(value.negative)),
                ])
            }
            (_, SemanticValue::Unsigned(value))
                if self.schema.type_id(name).is_some_and(|id| {
                    self.schema
                        .entry(id)
                        .is_ok_and(|entry| entry["kind"] == "enum" && entry["wire"] == "u8")
                }) =>
            {
                WireValue::Bytes(vec![
                    u8::try_from(*value).map_err(|_| error("enum byte overflow"))?,
                ])
            }
            _ => return Err(error(format!("semantic value does not match {name}"))),
        };
        Ok(wire)
    }
}

fn fixed_text(value: &WireValue) -> Result<Vec<u8>, Error> {
    match value {
        WireValue::Bytes(bytes) => Ok(bytes.clone()),
        _ => Err(error("expected UTF-8 bytes")),
    }
}
