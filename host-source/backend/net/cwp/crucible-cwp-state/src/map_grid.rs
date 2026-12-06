//! Versioned complete MapGrid record codec. The ordinary product schema is core-only.
//!
//! Reconstruct keyed changes against a peer's acknowledged state before encoding a complete
//! record. A partial neutral chunk list cannot be used as a CWP field replacement.

use std::collections::{BTreeMap, BTreeSet};
use std::fmt;

use crucible_cwp::bits::{BitError, BitReader, BitWriter};
use crucible_cwp::record::Value;
use crucible_cwp::schema::{Schema, WireTypeIds};
use sha2::{Digest, Sha256};

use crate::core_schema::{CORE_SCHEMA, CORE_WIRE_IDS, ProductSchemaError, locked_schema};

mod neutral;
pub mod stream;

pub(crate) use neutral::neutral_grid_epoch;
pub use neutral::{MapGridUpdate, project_neutral_grid};

pub const MAP_GRID_COMPONENT: &str = "grid.chunks.MapGrid";
pub const MAX_FIELD_BYTES: usize = 16 * 1024;
const MAX_CHUNK_SIDE: u8 = 32;
const MAX_TILE_NAME_BYTES: usize = 255;
pub(crate) const MAP_GRID_SCHEMA: &str = include_str!("../schema/map-grid.cwps");
pub(crate) const MAP_GRID_WIRE_IDS: &str = include_str!("../schema/map-grid-wire-ids.txt");
pub(crate) const MAP_GRID_V2_SCHEMA: &str = include_str!("../schema/map-grid-v2.cwps");
pub(crate) const MAP_GRID_V2_WIRE_IDS: &str = include_str!("../schema/map-grid-v2-wire-ids.txt");

/// Loads the optional layout alongside the original core schema for explicit negotiation or tests.
pub fn schema_with_map_grid() -> Result<(Schema, WireTypeIds), ProductSchemaError> {
    let lock = format!("{CORE_WIRE_IDS}\n{MAP_GRID_WIRE_IDS}");
    locked_schema(
        [
            ("core.cwps", CORE_SCHEMA),
            ("map-grid.cwps", MAP_GRID_SCHEMA),
        ],
        &lock,
    )
}

/// Core with the streamed `grid.chunks` 2.0 only, as a 2.0 client offers it.
pub fn schema_with_map_grid_v2() -> Result<(Schema, WireTypeIds), ProductSchemaError> {
    let lock = format!("{CORE_WIRE_IDS}\n{MAP_GRID_V2_WIRE_IDS}");
    locked_schema(
        [
            ("core.cwps", CORE_SCHEMA),
            ("map-grid-v2.cwps", MAP_GRID_V2_SCHEMA),
        ],
        &lock,
    )
}

/// Wire tile types to exact authored prototype names. Zero is implicitly void.
pub type TileCatalogue = BTreeMap<u32, String>;

/// Opt-in Hello/Welcome feature for the canonical tile mapping used by this listener.
/// Records still compare the complete catalogue bytes at decode time.
pub fn catalogue_feature(catalogue: &TileCatalogue) -> Result<String, MapGridError> {
    let digest = Sha256::digest(encode_tile_catalogue(catalogue)?);
    Ok(format!("grid.chunks.catalogue.sha256.{digest:x}"))
}

#[derive(Clone, Copy, Debug, Default, Eq, PartialEq)]
pub struct GridTile {
    pub type_id: u32,
    pub flags: u8,
    pub variant: u8,
    pub rotation_mirroring: u8,
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub struct MapGridState {
    pub chunk_size: u8,
    pub chunks: BTreeMap<(i32, i32), Vec<GridTile>>,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum MapGridError {
    Bit(BitError),
    InvalidFields,
    InvalidNeutralFields,
    InvalidChunkSize,
    ChunkSizeChanged,
    InvalidCatalogue,
    CatalogueMismatch,
    InvalidChunkLength,
    InvalidChunkCoordinate,
    NonCanonicalChunkKeys,
    DuplicateChunkKey,
    EmptyChunk,
    UnknownTile(u32),
    /// 2.0: a ChunkBatch header (entity, kind, base, revision) is invalid.
    InvalidBatch,
    /// 2.0: the revision is not newer than the last applied batch of the stream.
    StaleRevision,
    /// 2.0: an update or drop names a revision or chunk size the receiver does not hold.
    BaseMismatch,
    /// 2.0: a removal names a chunk the receiver does not hold.
    RemovedAbsentChunk,
    /// 2.0: a ChunkBatch arrived before the session catalogue.
    MissingCatalogue,
}

impl fmt::Display for MapGridError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "invalid grid.chunks record: {self:?}")
    }
}

impl std::error::Error for MapGridError {}

impl From<BitError> for MapGridError {
    fn from(error: BitError) -> Self {
        Self::Bit(error)
    }
}

/// Canonical catalogue bytes used in the record. Receivers compare these against their names.
pub fn encode_tile_catalogue(catalogue: &TileCatalogue) -> Result<Vec<u8>, MapGridError> {
    let mut names = BTreeSet::new();
    let mut writer = BitWriter::new(MAX_FIELD_BYTES);
    writer.write_varuint(catalogue.len() as u64)?;
    for (&id, name) in catalogue {
        if i32::try_from(id).is_err()
            || name.is_empty()
            || name.len() > MAX_TILE_NAME_BYTES
            || name.chars().any(char::is_control)
            || !names.insert(name)
        {
            return Err(MapGridError::InvalidCatalogue);
        }
        writer.write_bits(u64::from(id), 32)?;
        writer.write_bytes(name.as_bytes())?;
    }
    Ok(writer.into_bytes())
}

impl MapGridState {
    /// Produce the three MapGrid fields in the immutable 1.0 descriptor order.
    pub fn encode(&self, catalogue: &TileCatalogue) -> Result<[Value; 3], MapGridError> {
        let count = tiles_per_chunk(self.chunk_size)?;
        let catalogue_bytes = encode_tile_catalogue(catalogue)?;
        let mut writer = BitWriter::new(MAX_FIELD_BYTES);
        writer.write_varuint(self.chunks.len() as u64)?;
        for (&key, tiles) in &self.chunks {
            validate_chunk(key, self.chunk_size, tiles, count, catalogue)?;
            writer.write_signed(i64::from(key.0), 32)?;
            writer.write_signed(i64::from(key.1), 32)?;
            for tile in tiles {
                writer.write_bits(u64::from(tile.type_id), 32)?;
                writer.write_bits(u64::from(tile.flags), 8)?;
                writer.write_bits(u64::from(tile.variant), 8)?;
                writer.write_bits(u64::from(tile.rotation_mirroring), 8)?;
            }
        }
        Ok([
            Value::Unsigned(self.chunk_size.into()),
            Value::Bytes(catalogue_bytes),
            Value::Bytes(writer.into_bytes()),
        ])
    }

    /// Validate the complete record before returning state. Unknown tile semantics fail closed.
    pub fn decode(fields: &[Value], catalogue: &TileCatalogue) -> Result<Self, MapGridError> {
        let [
            Value::Unsigned(side),
            Value::Bytes(names),
            Value::Bytes(bytes),
        ] = fields
        else {
            return Err(MapGridError::InvalidFields);
        };
        let side = u8::try_from(*side).map_err(|_| MapGridError::InvalidChunkSize)?;
        let count = tiles_per_chunk(side)?;
        if names.len() > MAX_FIELD_BYTES || bytes.len() > MAX_FIELD_BYTES {
            return Err(BitError::LimitExceeded.into());
        }
        if *names != encode_tile_catalogue(catalogue)? {
            return Err(MapGridError::CatalogueMismatch);
        }
        let mut reader = BitReader::new(bytes);
        let chunks_count = reader.read_varuint()?;
        let bits_per_chunk = chunk_payload_bytes(count) * 8;
        let expected_bits = usize::try_from(chunks_count)
            .ok()
            .and_then(|chunks| chunks.checked_mul(bits_per_chunk));
        if expected_bits != Some(reader.remaining_bits()) {
            return Err(MapGridError::InvalidChunkLength);
        }
        let mut chunks = BTreeMap::new();
        for _ in 0..chunks_count {
            let key = (
                reader.read_signed(32)? as i32,
                reader.read_signed(32)? as i32,
            );
            if chunks
                .last_key_value()
                .is_some_and(|(&last, _)| key <= last)
            {
                return Err(MapGridError::NonCanonicalChunkKeys);
            }
            let mut tiles = Vec::with_capacity(count);
            for _ in 0..count {
                tiles.push(GridTile {
                    type_id: reader.read_bits(32)? as u32,
                    flags: reader.read_bits(8)? as u8,
                    variant: reader.read_bits(8)? as u8,
                    rotation_mirroring: reader.read_bits(8)? as u8,
                });
            }
            validate_chunk(key, side, &tiles, count, catalogue)?;
            chunks.insert(key, tiles);
        }
        Ok(Self {
            chunk_size: side,
            chunks,
        })
    }
}

fn chunk_payload_bytes(tile_count: usize) -> usize {
    8 + tile_count * 7
}

fn tiles_per_chunk(side: u8) -> Result<usize, MapGridError> {
    if !(1..=MAX_CHUNK_SIDE).contains(&side) {
        return Err(MapGridError::InvalidChunkSize);
    }
    Ok(usize::from(side).pow(2))
}

fn validate_chunk(
    (x, y): (i32, i32),
    side: u8,
    tiles: &[GridTile],
    count: usize,
    catalogue: &TileCatalogue,
) -> Result<(), MapGridError> {
    let side = i32::from(side);
    if [x, y].into_iter().any(|coordinate| {
        coordinate
            .checked_mul(side)
            .and_then(|first| first.checked_add(side - 1))
            .is_none()
    }) {
        return Err(MapGridError::InvalidChunkCoordinate);
    }
    if tiles.len() != count {
        return Err(MapGridError::InvalidChunkLength);
    }
    if tiles.iter().all(|tile| tile.type_id == 0) {
        return Err(MapGridError::EmptyChunk);
    }
    if let Some(tile) = tiles
        .iter()
        .find(|tile| tile.type_id != 0 && !catalogue.contains_key(&tile.type_id))
    {
        return Err(MapGridError::UnknownTile(tile.type_id));
    }
    Ok(())
}
