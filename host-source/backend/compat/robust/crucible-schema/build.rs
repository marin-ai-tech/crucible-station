use std::{env, fs, io::Read, path::PathBuf};

use flate2::read::GzDecoder;
use serde_json::Value;
use sha2::{Digest, Sha256};

fn main() {
    println!("cargo:rerun-if-changed=schema/schema.client.json.gz");
    let bytes = fs::read("schema/schema.client.json.gz").expect("read client schema");
    let mut text = String::new();
    GzDecoder::new(bytes.as_slice())
        .read_to_string(&mut text)
        .expect("decompress client schema");
    let schema: Value = serde_json::from_str(&text).expect("parse client schema JSON");
    let map = &schema["netSerializer"];
    let types = map["types"].as_array().expect("netSerializer.types array");
    let mut ordered = types.iter().collect::<Vec<_>>();
    ordered.sort_by_key(|item| item["id"].as_u64().expect("type ID"));
    assert_eq!(
        ordered.len(),
        3420,
        "client type map must have 3420 entries"
    );
    let mut hash = Sha256::new();
    let mut output = String::from("// Generated from the E2 client schema. Do not edit.\n");
    output.push_str("pub const TYPE_MAP: &[(u16, &str)] = &[\n");
    for (index, item) in ordered.iter().enumerate() {
        let id = item["id"].as_u64().expect("type ID");
        assert_eq!(id as usize, index + 1, "type IDs must be contiguous");
        let name = item["name"].as_str().expect("type name");
        hash.update(format!("{id}{name}").as_bytes());
        output.push_str(&format!("    ({id}, {name:?}),\n"));
    }
    output.push_str("];\n");
    let actual = format!("{:X}", hash.finalize());
    let expected = map["hash"].as_str().expect("recorded type hash");
    assert_eq!(
        actual, expected,
        "client type map SHA-256 mismatch; regenerate the schema from the client build"
    );
    output.push_str(&format!("pub const TYPE_HASH: &str = {actual:?};\n"));

    output.push_str("pub const MESSAGE_NAMES: &[(&str, &str)] = &[\n");
    for message in schema["netMessages"]["messages"]
        .as_array()
        .expect("client messages")
    {
        let name = message["name"].as_str().expect("message name");
        let class = message["type"].as_str().expect("message class");
        output.push_str(&format!("    ({name:?}, {class:?}),\n"));
    }
    output.push_str("];\n");

    // These names are the hot paths needed by the first compatibility milestone.
    output.push_str("pub mod generated {\n    use crate::{error, write_varint, Codec, Error, Reader, SemanticValue, Vector2, WireValue, MAX_ALLOCATION};\n");
    for (rust_name, suffix) in [
        ("GameState", ".GameState"),
        ("MetaDataComponentState", ".MetaDataComponentState"),
        ("TransformComponentState", ".TransformComponentState"),
        (
            "TransformComponentDeltaState",
            ".TransformComponentDeltaState",
        ),
        ("PhysicsComponentState", ".PhysicsComponentState"),
        ("PhysicsComponentDeltaState", ".PhysicsComponentDeltaState"),
        ("InputMoverComponentState", ".InputMoverComponentState"),
        ("SessionState", ".SessionState"),
        ("ChatMessage", ".ChatMessage"),
        ("TickerLobbyStatusEvent", ".TickerLobbyStatusEvent"),
        ("TickerLobbyInfoEvent", ".TickerLobbyInfoEvent"),
        ("TickerJoinLobbyEvent", ".TickerJoinLobbyEvent"),
        ("TickerJoinGameEvent", ".TickerJoinGameEvent"),
    ] {
        if let Some(item) = ordered.iter().find(|item| {
            item["name"]
                .as_str()
                .is_some_and(|name| name.ends_with(suffix))
        }) {
            let id = item["id"].as_u64().expect("type ID");
            let type_name = item["name"].as_str().expect("type name");
            if [
                "GameState",
                "MetaDataComponentState",
                "TransformComponentState",
                "TransformComponentDeltaState",
                "PhysicsComponentState",
                "PhysicsComponentDeltaState",
                "InputMoverComponentState",
            ]
            .contains(&rust_name)
            {
                generate_hot_type(&mut output, rust_name, type_name, id, item, &ordered);
                continue;
            }
            output.push_str(&format!(
                "    #[derive(Clone, Debug, PartialEq)]\n    pub struct {rust_name}(pub WireValue);\n    impl {rust_name} {{\n        pub const TYPE_ID: u16 = {id};\n        pub const TYPE_NAME: &'static str = {type_name:?};\n"
            ));
            if let Some(fields) = item["fields"]
                .as_array()
                .filter(|fields| !fields.is_empty())
            {
                output.push_str("        pub fn decode(codec: &Codec<'_>, bytes: &[u8]) -> Result<Self, Error> {\n            let entry = codec.schema.entry(Self::TYPE_ID)?;\n            let fields = entry[\"fields\"].as_array().ok_or_else(|| error(\"generated fields absent\"))?;\n            let mut reader = Reader { bytes, cursor: 0, budget: MAX_ALLOCATION };\n            let values = vec![\n");
                for index in 0..fields.len() {
                    output.push_str(&format!("                codec.read_position(&mut reader, &fields[{index}], 1, false)?,\n"));
                }
                output.push_str("            ];\n            if reader.cursor != bytes.len() { return Err(error(\"trailing bytes\")); }\n            Ok(Self(WireValue::Fields(values)))\n        }\n");
                output.push_str(&format!("        pub fn encode(&self, codec: &Codec<'_>) -> Result<Vec<u8>, Error> {{\n            let entry = codec.schema.entry(Self::TYPE_ID)?;\n            let fields = entry[\"fields\"].as_array().ok_or_else(|| error(\"generated fields absent\"))?;\n            let WireValue::Fields(values) = &self.0 else {{ return Err(error(\"expected generated fields\")); }};\n            if values.len() != {} {{ return Err(error(\"generated field count mismatch\")); }}\n            let mut output = Vec::new();\n", fields.len()));
                for index in 0..fields.len() {
                    output.push_str(&format!("            codec.write_position(&mut output, &fields[{index}], &values[{index}], 1, false)?;\n"));
                }
                output.push_str("            Ok(output)\n        }\n");
            } else {
                output.push_str("        pub fn decode(codec: &Codec<'_>, bytes: &[u8]) -> Result<Self, Error> { codec.decode_direct(Self::TYPE_NAME, bytes).map(Self) }\n        pub fn encode(&self, codec: &Codec<'_>) -> Result<Vec<u8>, Error> { codec.encode_direct(Self::TYPE_NAME, &self.0) }\n");
            }
            output.push_str("    }\n");
        }
    }
    output.push_str("}\n");
    let path = PathBuf::from(env::var("OUT_DIR").expect("OUT_DIR")).join("client_types.rs");
    fs::write(path, output).expect("write generated types");
}

fn field_name(field: &Value) -> String {
    let original = field["property"]
        .as_str()
        .or_else(|| field["name"].as_str())
        .expect("field name");
    let original = original
        .strip_prefix('<')
        .and_then(|name| name.split_once('>').map(|(head, _)| head))
        .unwrap_or(original);
    let mut result = String::new();
    for (index, character) in original.chars().enumerate() {
        if character.is_ascii_uppercase() && index > 0 {
            result.push('_');
        }
        result.push(character.to_ascii_lowercase());
    }
    result
}

fn field_type(field: &Value, ordered: &[&Value]) -> (&'static str, Option<&'static str>) {
    let name = field["type"].as_str().expect("field type");
    match name {
        "System.Boolean" => ("bool", Some("Bool")),
        "System.Single" => ("f32", Some("Float")),
        "System.Double" | "Robust.Shared.Maths.Angle" => ("f64", Some("Double")),
        "System.UInt32" | "Robust.Shared.Timing.GameTick" => ("u32", Some("Unsigned")),
        "Robust.Shared.GameObjects.NetEntity" => ("i32", Some("NetEntity")),
        "System.Numerics.Vector2" => ("Vector2", Some("Vector2")),
        "System.TimeSpan" => ("i64", Some("Signed")),
        _ if ordered
            .iter()
            .any(|item| item["name"] == name && item["kind"] == "enum" && item["wire"] == "u8") =>
        {
            ("u8", Some("Unsigned"))
        }
        _ => ("WireValue", None),
    }
}

fn generate_hot_type(
    output: &mut String,
    rust_name: &str,
    type_name: &str,
    id: u64,
    item: &Value,
    ordered: &[&Value],
) {
    let delta = item["kind"] == "componentDeltaState";
    let key = if delta { "deltaFields" } else { "fields" };
    let fields = item[key].as_array().expect("hot fields");
    output.push_str(&format!(
        "    #[derive(Clone, Debug, PartialEq)]\n    pub struct {rust_name} {{\n"
    ));
    if delta {
        output.push_str("        pub mask: u64,\n");
    }
    for field in fields {
        let name = field_name(field);
        let (ty, _) = field_type(field, ordered);
        let ty = if delta {
            format!("Option<{ty}>")
        } else {
            ty.to_owned()
        };
        output.push_str(&format!("        pub {name}: {ty},\n"));
    }
    output.push_str(&format!("    }}\n    impl {rust_name} {{\n        pub const TYPE_ID: u16 = {id};\n        pub const TYPE_NAME: &'static str = {type_name:?};\n"));
    output.push_str("        pub fn decode(codec: &Codec<'_>, bytes: &[u8]) -> Result<Self, Error> {\n            let entry = codec.schema.entry(Self::TYPE_ID)?;\n");
    output.push_str(&format!("            let fields = entry[{key:?}].as_array().ok_or_else(|| error(\"generated fields absent\"))?;\n            let mut reader = Reader {{ bytes, cursor: 0, budget: MAX_ALLOCATION }};\n"));
    if delta {
        output.push_str("            let mask = reader.varint64()?;\n");
    }
    for (index, field) in fields.iter().enumerate() {
        let name = field_name(field);
        let (ty, variant) = field_type(field, ordered);
        let field_type_name = field["type"].as_str().expect("field type");
        if delta {
            let bit = field["index"].as_u64().expect("delta field index");
            output.push_str(&format!(
                "            let {name} = if mask & (1u64 << {bit}) != 0 {{\n"
            ));
        }
        output.push_str(&format!("            let {name}_wire = codec.read_position(&mut reader, &fields[{index}], 1, {delta})?;\n"));
        if let Some(variant) = variant {
            let conversion = if ty == "u32" {
                "u32::try_from(value).map_err(|_| error(\"u32 overflow\"))?"
            } else if ty == "u8" {
                "u8::try_from(value).map_err(|_| error(\"u8 overflow\"))?"
            } else {
                "value"
            };
            let variant = if field_type_name == "Robust.Shared.Maths.Angle" {
                "Angle"
            } else {
                variant
            };
            output.push_str(&format!("            let {name} = match codec.semantic_value({field_type_name:?}, &{name}_wire)? {{ SemanticValue::{variant}(value) => {conversion}, _ => return Err(error(\"generated field type mismatch\")) }};\n"));
        } else {
            output.push_str(&format!("            let {name} = {name}_wire;\n"));
        }
        if delta {
            output.push_str(&format!(
                "            Some({name})\n            }} else {{ None }};\n"
            ));
        }
    }
    output.push_str("            if reader.cursor != bytes.len() { return Err(error(\"trailing bytes\")); }\n            Ok(Self {\n");
    if delta {
        output.push_str("                mask,\n");
    }
    for field in fields {
        output.push_str(&format!("                {},\n", field_name(field)));
    }
    output.push_str("            })\n        }\n        pub fn encode(&self, codec: &Codec<'_>) -> Result<Vec<u8>, Error> {\n            let entry = codec.schema.entry(Self::TYPE_ID)?;\n");
    output.push_str(&format!("            let fields = entry[{key:?}].as_array().ok_or_else(|| error(\"generated fields absent\"))?;\n            let mut output = Vec::new();\n"));
    if delta {
        output.push_str("            write_varint(&mut output, self.mask);\n");
    }
    for (index, field) in fields.iter().enumerate() {
        let name = field_name(field);
        let (ty, variant) = field_type(field, ordered);
        let field_type_name = field["type"].as_str().expect("field type");
        if delta {
            let bit = field["index"].as_u64().expect("delta field index");
            output.push_str(&format!("            if self.mask & (1u64 << {bit}) != 0 {{\n                let value = self.{name}.as_ref().ok_or_else(|| error(\"delta field absent\"))?;\n"));
        }
        if let Some(variant) = variant {
            let variant = if field_type_name == "Robust.Shared.Maths.Angle" {
                "Angle"
            } else {
                variant
            };
            let expression = if delta {
                "*value".to_owned()
            } else {
                format!("self.{name}")
            };
            let expression = if ty == "u32" || ty == "u8" {
                format!("u64::from({expression})")
            } else {
                expression
            };
            output.push_str(&format!("            let wire = codec.wire_value({field_type_name:?}, &SemanticValue::{variant}({expression}))?;\n            codec.write_position(&mut output, &fields[{index}], &wire, 1, {delta})?;\n"));
        } else if delta {
            output.push_str(&format!("            codec.write_position(&mut output, &fields[{index}], value, 1, true)?;\n"));
        } else {
            output.push_str(&format!("            codec.write_position(&mut output, &fields[{index}], &self.{name}, 1, false)?;\n"));
        }
        if delta {
            output.push_str("            }\n");
        }
    }
    output.push_str("            Ok(output)\n        }\n    }\n");
}
