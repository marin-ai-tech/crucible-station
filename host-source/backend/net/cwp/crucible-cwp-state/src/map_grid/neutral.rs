use std::collections::{BTreeMap, BTreeSet};

use crucible_cwp::bits::BitError;
use crucible_cwp::record::Value;
use crucible_replication::{MAP_GRID_EPOCH_FIELD, NeutralValue};

use crate::history::MapGridEpoch;

use super::{
    GridTile, MAX_FIELD_BYTES, MapGridError, MapGridState, TileCatalogue, chunk_payload_bytes,
    tiles_per_chunk, validate_chunk,
};

/// Whether neutral `grid_state` read all chunks or only changes since a baseline.
pub enum MapGridUpdate<'a> {
    Full,
    /// The complete field from the exact acknowledged snapshot of this grid.
    Delta {
        baseline: &'a [Value],
    },
}

/// Reconstruct the complete CWP field without mutating the acknowledged snapshot.
/// The caller must resolve viewer, entity lifetime and frame baseline before calling.
pub fn project_neutral_grid(
    value: &NeutralValue,
    update: MapGridUpdate<'_>,
    catalogue: &TileCatalogue,
) -> Result<[Value; 3], MapGridError> {
    let NeutralValue::Struct(fields) = value else {
        return Err(MapGridError::InvalidNeutralFields);
    };
    let mut side = None;
    let mut chunks = None;
    let mut seen_epoch = false;
    for (name, field) in fields {
        match (name.as_ref(), field) {
            ("chunk_size", NeutralValue::UInt(value)) if side.is_none() => {
                let value = u8::try_from(*value).map_err(|_| MapGridError::InvalidChunkSize)?;
                tiles_per_chunk(value)?;
                side = Some(value);
            }
            ("chunks", NeutralValue::List(values)) if chunks.is_none() => {
                chunks = Some(values.as_slice());
            }
            (MAP_GRID_EPOCH_FIELD, value) if !seen_epoch && parse_grid_epoch(value).is_some() => {
                seen_epoch = true;
            }
            _ => return Err(MapGridError::InvalidNeutralFields),
        }
    }
    let mut state = match update {
        MapGridUpdate::Full => {
            if chunks.is_none() {
                return Err(MapGridError::InvalidNeutralFields);
            }
            MapGridState {
                chunk_size: side.ok_or(MapGridError::InvalidNeutralFields)?,
                chunks: BTreeMap::new(),
            }
        }
        MapGridUpdate::Delta { baseline } => {
            let state = MapGridState::decode(baseline, catalogue)?;
            if side.is_some_and(|side| side != state.chunk_size) {
                return Err(MapGridError::ChunkSizeChanged);
            }
            state
        }
    };
    let chunks = chunks.unwrap_or_default();
    let tile_count = tiles_per_chunk(state.chunk_size)?;
    // A bounded batch can remove all old chunks and add a disjoint complete set.
    if chunks.len() > 2 * MAX_FIELD_BYTES / chunk_payload_bytes(tile_count) {
        return Err(BitError::LimitExceeded.into());
    }
    let mut seen = BTreeSet::new();
    for chunk in chunks {
        let (key, tiles) = read_neutral_chunk(chunk, tile_count)?;
        if !seen.insert(key) {
            return Err(MapGridError::DuplicateChunkKey);
        }
        match validate_chunk(key, state.chunk_size, &tiles, tile_count, catalogue) {
            Ok(()) => {
                state.chunks.insert(key, tiles);
            }
            Err(MapGridError::EmptyChunk) => {
                // The core keeps allocated chunks when their last tile clears.
                state.chunks.remove(&key);
            }
            Err(error) => return Err(error),
        }
    }
    state.encode(catalogue)
}

pub(crate) fn neutral_grid_epoch(value: &NeutralValue) -> Option<MapGridEpoch> {
    parse_grid_epoch(value.field(MAP_GRID_EPOCH_FIELD)?)
}

fn parse_grid_epoch(value: &NeutralValue) -> Option<MapGridEpoch> {
    let NeutralValue::List(values) = value else {
        return None;
    };
    let [NeutralValue::UInt(world), NeutralValue::UInt(revision)] = values.as_slice() else {
        return None;
    };
    (*world != 0 && *revision != 0).then_some((*world, *revision))
}

type NeutralChunk = ((i32, i32), Vec<GridTile>);

fn read_neutral_chunk(value: &NeutralValue, count: usize) -> Result<NeutralChunk, MapGridError> {
    let NeutralValue::Struct(fields) = value else {
        return Err(MapGridError::InvalidNeutralFields);
    };
    if fields.len() != 6 {
        return Err(MapGridError::InvalidNeutralFields);
    }
    let (
        Some(NeutralValue::Int(x)),
        Some(NeutralValue::Int(y)),
        Some(NeutralValue::List(ids)),
        Some(NeutralValue::Bytes(flags)),
        Some(NeutralValue::Bytes(variants)),
        Some(NeutralValue::Bytes(rotations)),
    ) = (
        value.field("x"),
        value.field("y"),
        value.field("type_ids"),
        value.field("flags"),
        value.field("variants"),
        value.field("rotation_mirroring"),
    )
    else {
        return Err(MapGridError::InvalidNeutralFields);
    };
    let key = (
        i32::try_from(*x).map_err(|_| MapGridError::InvalidChunkCoordinate)?,
        i32::try_from(*y).map_err(|_| MapGridError::InvalidChunkCoordinate)?,
    );
    if [ids.len(), flags.len(), variants.len(), rotations.len()] != [count; 4] {
        return Err(MapGridError::InvalidChunkLength);
    }
    let mut tiles = Vec::with_capacity(count);
    for (index, id) in ids.iter().enumerate() {
        let NeutralValue::Int(id) = id else {
            return Err(MapGridError::InvalidNeutralFields);
        };
        tiles.push(GridTile {
            type_id: u32::try_from(*id).map_err(|_| MapGridError::InvalidNeutralFields)?,
            flags: flags[index],
            variant: variants[index],
            rotation_mirroring: rotations[index],
        });
    }
    Ok((key, tiles))
}
