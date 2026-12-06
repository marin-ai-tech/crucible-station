//! Schema driven NetSerializer codec for the pinned SS14 client build.
//! Implemented from `spikes/e04-netserializer/ENCODING.md` and exported wire data.

use std::{collections::HashMap, io::Read, sync::OnceLock};

use flate2::read::GzDecoder;
use serde_json::Value;
use sha2::{Digest, Sha256};

include!(concat!(env!("OUT_DIR"), "/client_types.rs"));

mod semantic;
pub use semantic::{Color, Decimal, Guid, SemanticValue, Vector2};

const MAX_DEPTH: usize = 256;
const MAX_ALLOCATION: usize = 64 * 1024 * 1024;

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Error(pub String);

impl std::fmt::Display for Error {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        self.0.fmt(formatter)
    }
}

impl std::error::Error for Error {}

fn error(message: impl Into<String>) -> Error {
    Error(message.into())
}

#[derive(Clone, Debug, PartialEq)]
pub enum WireValue {
    Null,
    Number(u64),
    Bytes(Vec<u8>),
    String {
        tag: u32,
        inline: Option<Box<WireValue>>,
    },
    Fields(Vec<WireValue>),
    Sequence(Option<Vec<WireValue>>),
    Tagged(u16, Box<WireValue>),
    Delta {
        mask: u64,
        fields: Vec<WireValue>,
    },
}

pub struct StringTable {
    strings: Vec<String>,
}

impl StringTable {
    /// Parse the uncompressed `MsgMapStrStrings` payload. Transport decompression
    /// is handled by the message layer before the schema codec sees it.
    pub fn from_payload(payload: &[u8]) -> Result<Self, Error> {
        let mut reader = Reader {
            bytes: payload,
            cursor: 0,
            budget: MAX_ALLOCATION,
        };
        let count = reader.varint32()? as usize;
        reader.sequence_length(count)?;
        let mut strings = Vec::with_capacity(count);
        for _ in 0..count {
            let length = reader.varint32()? as usize;
            if length > reader.budget {
                return Err(error("64 MiB allocation budget exceeded"));
            }
            reader.budget -= length;
            let text = std::str::from_utf8(reader.take(length)?)
                .map_err(|_| error("invalid UTF-8 in string table"))?;
            strings.push(text.to_owned());
        }
        if reader.cursor != payload.len() {
            return Err(error("trailing bytes in string table"));
        }
        Ok(Self { strings })
    }

    pub fn len(&self) -> usize {
        self.strings.len()
    }

    pub fn is_empty(&self) -> bool {
        self.strings.is_empty()
    }

    pub fn get(&self, tag: u32) -> Option<&str> {
        tag.checked_sub(2)
            .and_then(|index| self.strings.get(index as usize))
            .map(String::as_str)
    }
}

pub struct Schema {
    document: Value,
    by_id: HashMap<u16, usize>,
    by_name: HashMap<String, u16>,
}

/// Core registration name, client network name, and required client state fields.
pub struct ComponentMapping {
    pub core: &'static str,
    pub client: &'static str,
    pub state: &'static str,
    pub fields: &'static [(&'static str, u16)],
}

/// Client components that the core does not register: their state is synthesized by the adapter
/// (`MetaData` from the prototype and the entity name).
pub const ADAPTER_SYNTHESIZED: &[&str] = &["MetaData"];

impl ComponentMapping {
    /// The state is synthesized by the adapter, not by a translation of a core component.
    pub fn synthesized_by_adapter(&self) -> bool {
        ADAPTER_SYNTHESIZED.contains(&self.core)
    }
}

pub const COMPONENT_MAPPINGS: &[ComponentMapping] = &[
    ComponentMapping {
        core: "MetaData",
        client: "MetaData",
        state: "Robust.Shared.GameObjects.MetaDataComponentState",
        fields: &[
            ("<Description>k__BackingField", 21),
            ("<Name>k__BackingField", 21),
            ("<PrototypeId>k__BackingField", 21),
            ("PauseTime", 201),
        ],
    },
    ComponentMapping {
        core: "Transform",
        client: "Transform",
        state: "Robust.Shared.GameObjects.TransformComponentState",
        fields: &[
            ("Anchored", 8),
            ("LocalPosition", 2),
            ("NoLocalRotation", 8),
            ("ParentID", 28),
            ("Rotation", 184),
        ],
    },
    ComponentMapping {
        core: "Physics",
        client: "Physics",
        state: "Robust.Shared.Physics.Components.PhysicsComponentState",
        fields: &[
            ("AngularDamping", 58),
            ("AngularVelocity", 58),
            ("BodyType", 101),
            ("CanCollide", 8),
            ("FixedRotation", 8),
            ("Force", 2),
            ("Friction", 58),
            ("LinearDamping", 58),
            ("LinearVelocity", 2),
            ("SleepingAllowed", 8),
            ("Status", 100),
            ("Torque", 58),
        ],
    },
    ComponentMapping {
        core: "InputMover",
        client: "InputMover",
        state: "Content.Shared.Movement.Components.InputMoverComponentState",
        fields: &[("HeldMoveButtons", 1720)],
    },
    ComponentMapping {
        core: "Map",
        client: "Map",
        state: "Robust.Shared.Map.Components.MapComponentState",
        fields: &[
            ("Initialized", 8),
            ("LightingEnabled", 8),
            ("MapId", 124),
            ("MapPaused", 8),
        ],
    },
    ComponentMapping {
        core: "MapGrid",
        client: "MapGrid",
        state: "Robust.Shared.Map.Components.MapGridComponentState",
        fields: &[
            ("ChunkSize", 140),
            ("FullGridData", 130),
            ("LastTileModifiedTick", 70),
        ],
    },
    ComponentMapping {
        core: "Fixtures",
        client: "Fixtures",
        // The "component → state" link is `schema/component-states.json` (netId 441, type 83).
        state: "Robust.Shared.Physics.Systems.FixtureSystem+FixtureManagerComponentState",
        fields: &[("Fixtures", 84)],
    },
    ComponentMapping {
        core: "MovementSpeedModifier",
        client: "MovementSpeedModifier",
        state: "Content.Shared.Movement.Components.MovementSpeedModifierComponent+MovementSpeedModifierComponent_AutoState",
        fields: &[
            ("BaseSprintSpeed", 58),
            ("BaseWalkSpeed", 58),
            ("SprintSpeedModifier", 58),
            ("WalkSpeedModifier", 58),
        ],
    },
];

const CLIENT_SCHEMA: &[u8] = include_bytes!("../schema/schema.client.json.gz");

impl Schema {
    /// SHA-256 of the client schema artifact embedded in this host.
    pub fn client_artifact_sha256() -> String {
        format!("{:x}", Sha256::digest(CLIENT_SCHEMA))
    }

    pub fn client() -> Result<&'static Self, Error> {
        static CLIENT: OnceLock<Result<Schema, Error>> = OnceLock::new();
        let schema = CLIENT
            .get_or_init(Self::load_client)
            .as_ref()
            .map_err(Clone::clone)?;
        schema.log_type_hash();
        Ok(schema)
    }

    fn load_client() -> Result<Self, Error> {
        let mut json = String::new();
        GzDecoder::new(CLIENT_SCHEMA)
            .read_to_string(&mut json)
            .map_err(|failure| error(format!("client schema decompress: {failure}")))?;
        let schema = Self::from_json(&json)?;
        schema.verify_component_mappings()?;
        Ok(schema)
    }

    pub fn from_json(json: &str) -> Result<Self, Error> {
        let document: Value = serde_json::from_str(json)
            .map_err(|failure| error(format!("client schema JSON: {failure}")))?;
        let map = &document["netSerializer"];
        let entries = map["types"]
            .as_array()
            .ok_or_else(|| error("missing netSerializer.types"))?;
        let mut by_id = HashMap::with_capacity(entries.len());
        let mut by_name = HashMap::with_capacity(entries.len());
        let mut ordered = Vec::with_capacity(entries.len());
        for (position, entry) in entries.iter().enumerate() {
            let id = entry["id"]
                .as_u64()
                .and_then(|id| u16::try_from(id).ok())
                .ok_or_else(|| error("invalid type ID"))?;
            let name = entry["name"]
                .as_str()
                .ok_or_else(|| error("missing type name"))?;
            if by_id.insert(id, position).is_some() || by_name.insert(name.to_owned(), id).is_some()
            {
                return Err(error("duplicate type ID or name"));
            }
            ordered.push((id, name));
        }
        ordered.sort_unstable_by_key(|(id, _)| *id);
        let mut hash = Sha256::new();
        for (position, (id, name)) in ordered.iter().enumerate() {
            if usize::from(*id) != position + 1 {
                return Err(error("client type IDs are not contiguous"));
            }
            hash.update(format!("{id}{name}").as_bytes());
        }
        let actual = format!("{:X}", hash.finalize());
        let recorded = map["hash"]
            .as_str()
            .ok_or_else(|| error("missing type hash"))?;
        if actual != recorded {
            return Err(error(format!(
                "client type map SHA-256 mismatch: recorded {recorded}, computed {actual}"
            )));
        }
        Ok(Self {
            document,
            by_id,
            by_name,
        })
    }

    pub fn type_hash(&self) -> &str {
        self.document["netSerializer"]["hash"]
            .as_str()
            .unwrap_or("")
    }

    pub fn log_type_hash(&self) {
        tracing::info!(type_hash = %self.type_hash(), "client serializer type map loaded");
    }

    pub fn type_id(&self, name: &str) -> Option<u16> {
        self.by_name.get(name).copied()
    }

    fn entry(&self, id: u16) -> Result<&Value, Error> {
        let position = self
            .by_id
            .get(&id)
            .ok_or_else(|| error(format!("unknown type ID {id}")))?;
        Ok(&self.document["netSerializer"]["types"][*position])
    }

    pub fn verify_component_mapping(&self, mapping: &ComponentMapping) -> Result<u16, Error> {
        let components = self.document["components"]["networked"]
            .as_array()
            .ok_or_else(|| error("missing networked components"))?;
        let component = components
            .iter()
            .find(|entry| entry["name"] == mapping.client)
            .ok_or_else(|| error(format!("client component {} is absent", mapping.client)))?;
        if mapping.state.is_empty() {
            return component["netId"]
                .as_u64()
                .and_then(|id| u16::try_from(id).ok())
                .ok_or_else(|| error("invalid component NetID"));
        }
        let state = mapping.state;
        let state_id = self
            .type_id(state)
            .ok_or_else(|| error(format!("state {state} is absent")))?;
        let exported = self.entry(state_id)?["fields"]
            .as_array()
            .ok_or_else(|| error(format!("state {state} has no fields")))?;
        for &(field, expected_id) in mapping.fields {
            let Some(found) = exported.iter().find(|entry| entry["name"] == field) else {
                return Err(error(format!(
                    "component {}: field {field} was removed from client state {state}",
                    mapping.client
                )));
            };
            let actual_id = found["typeId"]
                .as_u64()
                .and_then(|id| u16::try_from(id).ok());
            let actual_name = found["type"].as_str().unwrap_or("");
            if actual_id != Some(expected_id) || self.type_id(actual_name) != Some(expected_id) {
                return Err(error(format!(
                    "component {}: field {field} type mismatch (expected ID {expected_id}, got {actual_name} / {actual_id:?})",
                    mapping.client
                )));
            }
        }
        component["netId"]
            .as_u64()
            .and_then(|id| u16::try_from(id).ok())
            .ok_or_else(|| error("invalid component NetID"))
    }

    /// Dump entry for a type by full name (kind, fields in wire order, collection element...),
    /// read-only: the adapter uses it to build the values of its states and events.
    pub fn type_entry(&self, name: &str) -> Option<&Value> {
        self.type_id(name).and_then(|id| self.entry(id).ok())
    }

    /// Network ID of a client component by its name (`components.networked`).
    pub fn component_net_id(&self, name: &str) -> Option<u16> {
        self.document["components"]["networked"]
            .as_array()?
            .iter()
            .find(|entry| entry["name"] == name)
            .and_then(|entry| entry["netId"].as_u64())
            .and_then(|id| u16::try_from(id).ok())
    }

    /// ID of a client tile by the identifier of the tile prototype (`tiles.definitions`).
    pub fn tile_id(&self, prototype: &str) -> Option<u16> {
        self.document["tiles"]["definitions"]
            .as_array()?
            .iter()
            .find(|entry| entry["name"] == prototype)
            .and_then(|entry| entry["id"].as_u64())
            .and_then(|id| u16::try_from(id).ok())
    }

    pub fn verify_component_mappings(&self) -> Result<Vec<(&'static str, u16)>, Error> {
        COMPONENT_MAPPINGS
            .iter()
            .map(|mapping| {
                self.verify_component_mapping(mapping)
                    .map(|id| (mapping.core, id))
            })
            .collect()
    }
}

pub struct Codec<'a> {
    schema: &'a Schema,
    string_table: Option<&'a StringTable>,
}

impl<'a> Codec<'a> {
    pub fn new(schema: &'a Schema) -> Self {
        Self {
            schema,
            string_table: None,
        }
    }

    pub fn with_string_table(schema: &'a Schema, string_table: &'a StringTable) -> Self {
        Self {
            schema,
            string_table: Some(string_table),
        }
    }

    pub fn decode_direct(&self, type_name: &str, bytes: &[u8]) -> Result<WireValue, Error> {
        let id = self
            .schema
            .type_id(type_name)
            .ok_or_else(|| error(format!("unknown type {type_name}")))?;
        self.decode(bytes, Some(id))
    }

    pub fn decode_root(&self, bytes: &[u8]) -> Result<WireValue, Error> {
        self.decode(bytes, None)
    }

    fn decode(&self, bytes: &[u8], direct: Option<u16>) -> Result<WireValue, Error> {
        let mut reader = Reader {
            bytes,
            cursor: 0,
            budget: MAX_ALLOCATION,
        };
        let value = match direct {
            Some(id) => self.read_body(&mut reader, id, 0)?,
            None => self.read_object(&mut reader, None, 0)?,
        };
        if reader.cursor != bytes.len() {
            return Err(error(format!(
                "trailing bytes: {}",
                bytes.len() - reader.cursor
            )));
        }
        Ok(value)
    }

    pub fn encode_direct(&self, type_name: &str, value: &WireValue) -> Result<Vec<u8>, Error> {
        let id = self
            .schema
            .type_id(type_name)
            .ok_or_else(|| error(format!("unknown type {type_name}")))?;
        let mut output = Vec::new();
        self.write_body(&mut output, id, value, 0)?;
        Ok(output)
    }

    pub fn encode_root(&self, value: &WireValue) -> Result<Vec<u8>, Error> {
        let mut output = Vec::new();
        self.write_object(&mut output, value, 0)?;
        Ok(output)
    }

    fn read_object(
        &self,
        reader: &mut Reader<'_>,
        expected: Option<&str>,
        depth: usize,
    ) -> Result<WireValue, Error> {
        check_depth(depth)?;
        let id = reader.varint32()?;
        if id == 0 {
            return Ok(WireValue::Null);
        }
        let id = u16::try_from(id).map_err(|_| error("unknown type ID"))?;
        let entry = self.schema.entry(id)?;
        if let Some(expected) = expected {
            let actual = entry["name"].as_str().unwrap_or("");
            // No interface implementation graph in the client schema: the exported
            // component table lists component classes, but not their state types.
            let component_state = expected == "Robust.Shared.GameObjects.IComponentState"
                && (actual.ends_with("State") || entry["kind"] == "componentDeltaState");
            // No interface implementation graph in the client schema: IPhysShape.
            let physics_shape = expected == "Robust.Shared.Physics.Collision.Shapes.IPhysShape"
                && [
                    "PolygonShape",
                    "PhysShapeCircle",
                    "PhysShapeAabb",
                    "EdgeShape",
                    "ChainShape",
                ]
                .iter()
                .any(|suffix| actual == format!("Robust.Shared.Physics.Collision.Shapes.{suffix}"));
            // No interface implementation graph in the client schema: IBiomeLayer.
            let biome_layer = expected == "Content.Shared.Parallax.Biomes.Layers.IBiomeLayer"
                && [
                    "BiomeTileLayer",
                    "BiomeMetaLayer",
                    "BiomeEntityLayer",
                    "BiomeDummyLayer",
                    "BiomeDecalLayer",
                ]
                .iter()
                .any(|suffix| actual == format!("Content.Shared.Parallax.Biomes.Layers.{suffix}"));
            let boxed_enum = expected == "System.Enum" && entry["kind"] == "enum";
            // No interface implementation graph in the client schema: IAtmosDeviceData.
            let atmos_device = expected == "Content.Shared.Atmos.Monitor.IAtmosDeviceData"
                && [
                    "GasVentScrubberData",
                    "GasVentPumpData",
                    "AtmosMonitorData",
                    "AtmosDeviceNavMapData",
                    "AtmosAlertsFocusDeviceData",
                    "AtmosAlertsDeviceNavMapData",
                ]
                .iter()
                .any(|suffix| actual.ends_with(suffix));
            // No generic interface implementation graph in the client schema:
            // IReadOnlyList<T> implementations are not exported.
            let read_only_list = expected
                .starts_with("System.Collections.Generic.IReadOnlyList`1[")
                && entry["kind"] == "list"
                && expected
                    .split_once('[')
                    .map(|(_, args)| actual.ends_with(args))
                    .unwrap_or(false);
            if actual != expected
                && expected != "System.Object"
                && !component_state
                && !physics_shape
                && !biome_layer
                && !boxed_enum
                && !atmos_device
                && !read_only_list
                && !entry["baseTypes"]
                    .as_array()
                    .is_some_and(|bases| bases.iter().any(|base| base == expected))
            {
                return Err(error(format!(
                    "type mismatch: expected {expected}, got {actual}"
                )));
            }
        }
        let body = self.read_body(reader, id, depth)?;
        Ok(WireValue::Tagged(id, Box::new(body)))
    }

    fn is_direct(&self, field: &Value, delta: bool) -> Result<bool, Error> {
        if !delta {
            return Ok(field["encoding"] == "direct");
        }
        let name = field["type"]
            .as_str()
            .ok_or_else(|| error("field type absent"))?;
        if let Some(id) = self.schema.type_id(name) {
            let entry = self.schema.entry(id)?;
            Ok(entry["sealed"] == true
                || entry["category"] == "struct"
                || entry["category"] == "enum"
                || entry["category"] == "array")
        } else {
            Ok(false)
        }
    }

    fn read_position(
        &self,
        reader: &mut Reader<'_>,
        field: &Value,
        depth: usize,
        delta: bool,
    ) -> Result<WireValue, Error> {
        check_depth(depth)?;
        let name = field["type"]
            .as_str()
            .ok_or_else(|| error("field type absent"))?;
        if self.is_direct(field, delta)? {
            let id = self
                .schema
                .type_id(name)
                .ok_or_else(|| error(format!("unknown direct type {name}")))?;
            self.read_body(reader, id, depth)
        } else {
            self.read_object(reader, Some(name), depth)
        }
    }

    fn read_body(
        &self,
        reader: &mut Reader<'_>,
        id: u16,
        depth: usize,
    ) -> Result<WireValue, Error> {
        check_depth(depth)?;
        let entry = self.schema.entry(id)?;
        let kind = entry["kind"]
            .as_str()
            .ok_or_else(|| error("type kind absent"))?;
        let depth = if matches!(
            kind,
            "generic"
                | "componentDeltaState"
                | "array"
                | "list"
                | "netListAsArray"
                | "dictionary"
                | "hashSet"
                | "immutableArray"
                | "linkedList"
                | "nullable"
                | "bitArray"
        ) {
            depth + 1
        } else {
            depth
        };
        check_depth(depth)?;
        match kind {
            "object" => Ok(WireValue::Fields(Vec::new())),
            "primitive" | "enum" => read_scalar(
                reader,
                entry["wire"]
                    .as_str()
                    .ok_or_else(|| error("wire kind absent"))?,
            ),
            "plainString" | "formattedString" => read_plain_string(reader),
            "decimal" => Ok(WireValue::Fields(vec![
                WireValue::Number(reader.varint64()?),
                WireValue::Number(u64::from(reader.varint32()?)),
                WireValue::Number(u64::from(reader.varint32()?)),
            ])),
            "netMath" => Ok(WireValue::Bytes(
                reader
                    .take(entry["floatCount"].as_u64().unwrap_or(0) as usize * 4)?
                    .to_vec(),
            )),
            "mappedString" => {
                let tag = reader.varint32()?;
                if tag >= 2
                    && self
                        .string_table
                        .is_some_and(|table| table.get(tag).is_none())
                {
                    return Err(error(format!("unknown mapped string tag {tag}")));
                }
                let inline = if tag == 1 {
                    Some(Box::new(read_plain_string(reader)?))
                } else {
                    None
                };
                Ok(WireValue::String { tag, inline })
            }
            "generic" => {
                let fields = entry["fields"]
                    .as_array()
                    .ok_or_else(|| error("generic fields absent"))?;
                reader.reserve(fields.len())?;
                let values = fields
                    .iter()
                    .map(|field| self.read_position(reader, field, depth, false))
                    .collect::<Result<Vec<_>, _>>()?;
                Ok(WireValue::Fields(values))
            }
            "componentDeltaState" => {
                let mask = reader.varint64()?;
                let fields = entry["deltaFields"]
                    .as_array()
                    .ok_or_else(|| error("delta fields absent"))?;
                let mut values = Vec::new();
                for field in fields {
                    let index = field["index"]
                        .as_u64()
                        .ok_or_else(|| error("delta index absent"))?;
                    if index < 64 && mask & (1 << index) != 0 {
                        reader.reserve(1)?;
                        values.push(self.read_position(reader, field, depth, true)?);
                    }
                }
                Ok(WireValue::Delta {
                    mask,
                    fields: values,
                })
            }
            "array" | "list" | "netListAsArray" => {
                let count = reader.varint32()?;
                if count == 0 {
                    return Ok(WireValue::Sequence(None));
                }
                let count = (count - 1) as usize;
                reader.sequence_length(count)?;
                let element = serde_json::json!({"type": entry["element"], "encoding": entry["elementEncoding"]});
                let mut values = Vec::with_capacity(count);
                for _ in 0..count {
                    values.push(self.read_position(reader, &element, depth, false)?);
                }
                Ok(WireValue::Sequence(Some(values)))
            }
            "dictionary" | "hashSet" | "immutableArray" | "linkedList" => {
                self.read_object(reader, entry["innerArray"].as_str(), depth)
            }
            "nullable" => {
                let present = reader.take(1)?[0];
                if present == 0 {
                    Ok(WireValue::Null)
                } else {
                    let name = entry["valueType"]
                        .as_str()
                        .ok_or_else(|| error("nullable value type absent"))?;
                    let value_id = self
                        .schema
                        .type_id(name)
                        .ok_or_else(|| error(format!("unknown nullable value type {name}")))?;
                    Ok(WireValue::Fields(vec![
                        self.read_body(reader, value_id, depth)?,
                    ]))
                }
            }
            "bitArray" => {
                let version = read_scalar(reader, "zigzag32")?;
                let count = reader.varint32()?;
                let words = if count == 0 {
                    WireValue::Sequence(None)
                } else {
                    let count = (count - 1) as usize;
                    reader.sequence_length(count)?;
                    let mut words = Vec::with_capacity(count);
                    for _ in 0..count {
                        words.push(read_scalar(reader, "zigzag32")?);
                    }
                    WireValue::Sequence(Some(words))
                };
                let length = read_scalar(reader, "zigzag32")?;
                Ok(WireValue::Fields(vec![version, words, length]))
            }
            other => Err(error(format!("unsupported type kind {other}"))),
        }
    }
}

impl Codec<'_> {
    fn write_object(
        &self,
        output: &mut Vec<u8>,
        value: &WireValue,
        depth: usize,
    ) -> Result<(), Error> {
        check_depth(depth)?;
        match value {
            WireValue::Null => write_varint(output, 0),
            WireValue::Tagged(id, body) => {
                self.schema.entry(*id)?;
                write_varint(output, u64::from(*id));
                self.write_body(output, *id, body, depth)?;
            }
            _ => return Err(error("object position needs tagged value")),
        }
        Ok(())
    }

    fn write_position(
        &self,
        output: &mut Vec<u8>,
        field: &Value,
        value: &WireValue,
        depth: usize,
        delta: bool,
    ) -> Result<(), Error> {
        let name = field["type"]
            .as_str()
            .ok_or_else(|| error("field type absent"))?;
        if self.is_direct(field, delta)? {
            let id = self
                .schema
                .type_id(name)
                .ok_or_else(|| error(format!("unknown direct type {name}")))?;
            self.write_body(output, id, value, depth)
        } else {
            self.write_object(output, value, depth)
        }
    }

    fn write_body(
        &self,
        output: &mut Vec<u8>,
        id: u16,
        value: &WireValue,
        depth: usize,
    ) -> Result<(), Error> {
        check_depth(depth)?;
        let entry = self.schema.entry(id)?;
        let kind = entry["kind"]
            .as_str()
            .ok_or_else(|| error("type kind absent"))?;
        let depth = if matches!(
            kind,
            "generic"
                | "componentDeltaState"
                | "array"
                | "list"
                | "netListAsArray"
                | "dictionary"
                | "hashSet"
                | "immutableArray"
                | "linkedList"
                | "nullable"
                | "bitArray"
        ) {
            depth + 1
        } else {
            depth
        };
        check_depth(depth)?;
        match kind {
            "object" => require_fields(value, 0).map(|_| ()),
            "primitive" | "enum" => write_scalar(
                output,
                entry["wire"]
                    .as_str()
                    .ok_or_else(|| error("wire kind absent"))?,
                value,
            ),
            "plainString" | "formattedString" => write_plain_string(output, value),
            "decimal" => {
                let numbers = require_fields(value, 3)?;
                for (index, number) in numbers.iter().enumerate() {
                    write_scalar(
                        output,
                        if index == 0 { "varuint64" } else { "varuint32" },
                        number,
                    )?;
                }
                Ok(())
            }
            "netMath" => write_fixed(
                output,
                value,
                entry["floatCount"].as_u64().unwrap_or(0) as usize * 4,
            ),
            "mappedString" => match value {
                WireValue::String { tag, inline } => {
                    write_varint(output, u64::from(*tag));
                    if *tag == 1 {
                        write_plain_string(
                            output,
                            inline
                                .as_deref()
                                .ok_or_else(|| error("inline string absent"))?,
                        )?;
                    }
                    Ok(())
                }
                _ => Err(error("expected mapped string")),
            },
            "generic" => {
                let fields = entry["fields"]
                    .as_array()
                    .ok_or_else(|| error("generic fields absent"))?;
                let values = require_fields(value, fields.len())?;
                for (field, value) in fields.iter().zip(values) {
                    self.write_position(output, field, value, depth, false)?;
                }
                Ok(())
            }
            "componentDeltaState" => {
                let WireValue::Delta {
                    mask,
                    fields: values,
                } = value
                else {
                    return Err(error("expected delta"));
                };
                write_varint(output, *mask);
                let mut values = values.iter();
                for field in entry["deltaFields"]
                    .as_array()
                    .ok_or_else(|| error("delta fields absent"))?
                {
                    let index = field["index"]
                        .as_u64()
                        .ok_or_else(|| error("delta index absent"))?;
                    if index < 64 && mask & (1 << index) != 0 {
                        self.write_position(
                            output,
                            field,
                            values.next().ok_or_else(|| error("delta field absent"))?,
                            depth,
                            true,
                        )?;
                    }
                }
                if values.next().is_some() {
                    return Err(error("extra delta field"));
                }
                Ok(())
            }
            "array" | "list" | "netListAsArray" => {
                let WireValue::Sequence(sequence) = value else {
                    return Err(error("expected sequence"));
                };
                if let Some(values) = sequence {
                    write_varint(output, values.len() as u64 + 1);
                    let element = serde_json::json!({"type": entry["element"], "encoding": entry["elementEncoding"]});
                    for value in values {
                        self.write_position(output, &element, value, depth, false)?;
                    }
                } else {
                    write_varint(output, 0);
                }
                Ok(())
            }
            "dictionary" | "hashSet" | "immutableArray" | "linkedList" => {
                self.write_object(output, value, depth)
            }
            "nullable" => {
                if matches!(value, WireValue::Null) {
                    output.push(0);
                    return Ok(());
                }
                output.push(1);
                let inner = require_fields(value, 1)?;
                let name = entry["valueType"]
                    .as_str()
                    .ok_or_else(|| error("nullable value type absent"))?;
                let value_id = self
                    .schema
                    .type_id(name)
                    .ok_or_else(|| error(format!("unknown nullable type {name}")))?;
                self.write_body(output, value_id, &inner[0], depth)
            }
            "bitArray" => {
                let fields = require_fields(value, 3)?;
                write_scalar(output, "zigzag32", &fields[0])?;
                if let WireValue::Sequence(sequence) = &fields[1] {
                    if let Some(words) = sequence {
                        write_varint(output, words.len() as u64 + 1);
                        for word in words {
                            write_scalar(output, "zigzag32", word)?;
                        }
                    } else {
                        write_varint(output, 0);
                    }
                } else {
                    return Err(error("expected BitArray words"));
                }
                write_scalar(output, "zigzag32", &fields[2])
            }
            other => Err(error(format!("unsupported type kind {other}"))),
        }
    }
}

fn require_fields(value: &WireValue, count: usize) -> Result<&[WireValue], Error> {
    match value {
        WireValue::Fields(fields) if fields.len() == count => Ok(fields),
        _ => Err(error(format!("expected {count} fields"))),
    }
}

fn check_depth(depth: usize) -> Result<(), Error> {
    if depth > MAX_DEPTH {
        Err(error("message nesting exceeds 256"))
    } else {
        Ok(())
    }
}

struct Reader<'a> {
    bytes: &'a [u8],
    cursor: usize,
    budget: usize,
}

impl Reader<'_> {
    fn take(&mut self, length: usize) -> Result<&[u8], Error> {
        let end = self
            .cursor
            .checked_add(length)
            .ok_or_else(|| error("length overflow"))?;
        if end > self.bytes.len() {
            return Err(error("length exceeds remaining input"));
        }
        let start = self.cursor;
        self.cursor = end;
        Ok(&self.bytes[start..end])
    }

    fn reserve(&mut self, items: usize) -> Result<(), Error> {
        let bytes = items
            .checked_mul(std::mem::size_of::<WireValue>())
            .ok_or_else(|| error("allocation length overflow"))?;
        self.budget = self
            .budget
            .checked_sub(bytes)
            .ok_or_else(|| error("64 MiB allocation budget exceeded"))?;
        Ok(())
    }

    fn sequence_length(&mut self, count: usize) -> Result<(), Error> {
        if count > self.bytes.len() - self.cursor {
            return Err(error("sequence length exceeds remaining input"));
        }
        self.reserve(count)
    }

    fn varint32(&mut self) -> Result<u32, Error> {
        let mut value = 0u32;
        for shift in (0..35).step_by(7) {
            let byte = self.take(1)?[0];
            if shift == 28 && (byte & 0xf0) != 0 {
                return Err(error("varint32 has excess high bits"));
            }
            value |= u32::from(byte & 0x7f) << shift;
            if byte & 0x80 == 0 {
                return Ok(value);
            }
        }
        Err(error("varint32 exceeds five bytes"))
    }

    fn varint64(&mut self) -> Result<u64, Error> {
        let mut value = 0u64;
        for shift in (0..70).step_by(7) {
            let byte = self.take(1)?[0];
            if shift == 63 && (byte & 0xfe) != 0 {
                return Err(error("varint64 has excess high bits"));
            }
            value |= u64::from(byte & 0x7f) << shift;
            if byte & 0x80 == 0 {
                return Ok(value);
            }
        }
        Err(error("varint64 exceeds ten bytes"))
    }
}

fn read_scalar(reader: &mut Reader<'_>, wire: &str) -> Result<WireValue, Error> {
    match wire {
        "bool" | "u8" | "i8" => Ok(WireValue::Bytes(reader.take(1)?.to_vec())),
        "f16le" => Ok(WireValue::Bytes(reader.take(2)?.to_vec())),
        "f32le" => Ok(WireValue::Bytes(reader.take(4)?.to_vec())),
        "f64le" => Ok(WireValue::Bytes(reader.take(8)?.to_vec())),
        "varuint32" | "zigzag32" => Ok(WireValue::Number(u64::from(reader.varint32()?))),
        "varuint64" | "zigzag64" | "datetime" => Ok(WireValue::Number(reader.varint64()?)),
        "bytes" => {
            let length = reader.varint32()?;
            if length == 0 {
                return Ok(WireValue::Null);
            }
            let length = (length - 1) as usize;
            if length > reader.budget {
                return Err(error("64 MiB allocation budget exceeded"));
            }
            reader.budget -= length;
            Ok(WireValue::Bytes(reader.take(length)?.to_vec()))
        }
        other => Err(error(format!("unsupported wire kind {other}"))),
    }
}

fn write_scalar(output: &mut Vec<u8>, wire: &str, value: &WireValue) -> Result<(), Error> {
    match wire {
        "bool" | "u8" | "i8" => write_fixed(output, value, 1),
        "f16le" => write_fixed(output, value, 2),
        "f32le" => write_fixed(output, value, 4),
        "f64le" => write_fixed(output, value, 8),
        "varuint32" | "zigzag32" => match value {
            WireValue::Number(number) if *number <= u64::from(u32::MAX) => {
                write_varint(output, *number);
                Ok(())
            }
            _ => Err(error("expected varint32")),
        },
        "varuint64" | "zigzag64" | "datetime" => match value {
            WireValue::Number(number) => {
                write_varint(output, *number);
                Ok(())
            }
            _ => Err(error("expected varint64")),
        },
        "bytes" => match value {
            WireValue::Null => {
                write_varint(output, 0);
                Ok(())
            }
            WireValue::Bytes(bytes) => {
                write_varint(output, bytes.len() as u64 + 1);
                output.extend(bytes);
                Ok(())
            }
            _ => Err(error("expected byte array")),
        },
        other => Err(error(format!("unsupported wire kind {other}"))),
    }
}

fn write_fixed(output: &mut Vec<u8>, value: &WireValue, count: usize) -> Result<(), Error> {
    match value {
        WireValue::Bytes(bytes) if bytes.len() == count => {
            output.extend(bytes);
            Ok(())
        }
        _ => Err(error(format!("expected {count} fixed bytes"))),
    }
}

fn read_plain_string(reader: &mut Reader<'_>) -> Result<WireValue, Error> {
    let length = reader.varint32()?;
    if length == 0 {
        return Ok(WireValue::Null);
    }
    if length == 1 {
        return Ok(WireValue::String {
            tag: 1,
            inline: None,
        });
    }
    let units = reader.varint32()?;
    let length = (length - 1) as usize;
    if length > reader.budget {
        return Err(error("64 MiB allocation budget exceeded"));
    }
    reader.budget -= length;
    let bytes = reader.take(length)?;
    let text = std::str::from_utf8(bytes).map_err(|_| error("invalid UTF-8 string"))?;
    if units == 0 || units as usize != text.encode_utf16().count() {
        return Err(error("UTF-16 length mismatch"));
    }
    Ok(WireValue::String {
        tag: units,
        inline: Some(Box::new(WireValue::Bytes(bytes.to_vec()))),
    })
}

fn write_plain_string(output: &mut Vec<u8>, value: &WireValue) -> Result<(), Error> {
    match value {
        WireValue::Null => write_varint(output, 0),
        WireValue::String {
            tag: 1,
            inline: None,
        } => write_varint(output, 1),
        WireValue::String {
            tag: units,
            inline: Some(bytes),
        } => {
            let WireValue::Bytes(bytes) = bytes.as_ref() else {
                return Err(error("expected UTF-8 bytes"));
            };
            write_varint(output, bytes.len() as u64 + 1);
            write_varint(output, u64::from(*units));
            output.extend(bytes);
        }
        _ => return Err(error("expected plain string")),
    }
    Ok(())
}

fn write_varint(output: &mut Vec<u8>, mut number: u64) {
    while number >= 128 {
        output.push((number as u8) | 0x80);
        number >>= 7;
    }
    output.push(number as u8);
}
