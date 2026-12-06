# crucible-schema

This crate implements the Robust NetSerializer wire rules described in the
project's encoding notes (`ENCODING.md`) using the exported client schema. It does
not contain code from RobustToolbox, SS14, NetSerializer, or the spike codec used to explore the format.

## Client artifact

`schema/schema.client.json.gz` is an unchanged copy of the schema export from the pinned
RobustToolbox v294.0.3 / SS14 `52cf1558` client build. Its type, component,
message, and key-function sections are identical to the newer root `schema/*.json`
export, including type hash `40412A46…D246`; only the root tile wrapper differs.
The compressed copy remains embedded because the remote build can compile the
crate from `backend/` alone. `build.rs` checks its
3,420 ordered type IDs and SHA-256 map hash, then generates the complete ID
table and named Rust fields for the hot state types. Scalar fields use Rust
values; uncommon composite fields retain `WireValue` so their wire tags survive
round trips. `Schema::client()` repeats the hash
check once per process, verifies core to client component mappings, and emits
the type hash through `tracing` at startup. A new client build requires a newly exported artifact and reviewed
component mappings.

## API

| API | Use |
|---|---|
| `Schema::client()` | Load and verify the pinned client schema and mappings. |
| `Codec::decode_direct` / `encode_direct` | Read and write a known type body, such as `GameState` or `ChatMessage`. |
| `Codec::decode_root` / `encode_root` | Read and write a polymorphic body with a type ID. |
| `StringTable::from_payload` | Read the uncompressed `MsgMapStrStrings` table. |
| `Codec::with_string_table` | Reject unknown mapped-string tags while decoding. |
| `Schema::verify_component_mappings` | Detect removed client state fields at startup. |

`WireValue` preserves numeric bits and the original mapped-string tag. This
lets decoded traffic encode byte for byte, including NaN payloads. The caller
supplies the message framing, zstd decompression, and any new semantic values.
`Codec::decode_semantic_direct` and `encode_semantic_direct` convert supported
primitive, math, `Color`, `Guid`, `Decimal`, and `NetEntity` bodies to Rust values.

The export lacks the implementation graph for `IComponentState`, `IPhysShape`,
`IBiomeLayer`, `IAtmosDeviceData`, and generic `IReadOnlyList<T>`. Type checking
for these positions still uses marked compatibility fallbacks. The client export
must add interface implementations (including inherited interfaces) and the
component-to-state link before those fallbacks can be removed. Component to
state links come from `schema/component-states.json`: `Fixtures` (netId 441)
sends `FixtureSystem+FixtureManagerComponentState` (type 83), a dictionary of
fixtures by ID; chunk fixture IDs in `ChunkDatum.Fixtures` refer to its keys.
`MetaData` is not registered by the core: the adapter synthesizes its state
(`ADAPTER_SYNTHESIZED`, `ComponentMapping::synthesized_by_adapter`).

## Test data

`tests/data/{cold,warm,lossy,walk}.jsonl.gz` are unchanged copies of only the
`messages.jsonl.gz` files of the traffic captures. The
remote check copies `backend/` but excludes the capture directory, so relative references
would leave the fixtures unavailable there. The four files total about 8.5 MB
compressed. `tests/data/{plain,synthetic,robust}.json` are the encoding vector
files, with Greek sample text for the non-ASCII string cases. The cold fixture itself carries
the `MsgMapStrStrings` table used by the traffic test.
