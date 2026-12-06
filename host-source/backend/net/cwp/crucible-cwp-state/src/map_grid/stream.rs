//! `grid.chunks` 2.0: tile grids streamed as keyed chunk records.
//!
//! The snapshot carries a [`GRID_MANIFEST`] per grid entity; chunks travel in reliable ordered
//! [`CHUNK_BATCH`] messages of at most 16 KiB per field. The server keeps per peer the chunks it
//! has queued ([`GridStreamSender`]); the reliable ordered channel delivers them in order, so the
//! receiver ([`GridStreamReceiver`]) converges on the same state without snapshot ACKs. Every
//! batch is validated completely before any state changes.

use std::collections::{BTreeMap, BTreeSet};

use crucible_cwp::bits::{BitError, BitReader, BitWriter};
use crucible_cwp::record::Value;
use crucible_cwp::snapshot::Snapshot;

use super::{
    GridTile, MAX_FIELD_BYTES, MAX_TILE_NAME_BYTES, MapGridError, MapGridState, TileCatalogue,
    chunk_payload_bytes, encode_tile_catalogue, tiles_per_chunk, validate_chunk,
};

pub const GRID_MANIFEST: &str = "grid.chunks.GridManifest";
pub const GRID_CATALOGUE: &str = "grid.chunks.Catalogue";
pub const CHUNK_BATCH: &str = "grid.chunks.ChunkBatch";
/// Default bound of chunk bytes one peer is sent per tick; a larger grid continues next tick.
pub const DEFAULT_SYNC_BUDGET: usize = 64 * 1024;
/// Bytes of one removal entry: signed 32-bit x and y.
const KEY_BYTES: usize = 8;
/// Room for the entry count varuint inside a 16 KiB field.
const COUNT_BYTES: usize = 3;

pub type ChunkKey = (i32, i32);

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum BatchKind {
    Update = 0,
    Reset = 1,
    Drop = 2,
}

impl BatchKind {
    fn from_wire(value: u64) -> Option<Self> {
        match value {
            0 => Some(Self::Update),
            1 => Some(Self::Reset),
            2 => Some(Self::Drop),
            _ => None,
        }
    }
}

/// One decoded `grid.chunks.ChunkBatch`.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct ChunkBatch {
    pub entity: u32,
    pub kind: BatchKind,
    pub base: u64,
    pub revision: u64,
    pub chunk_size: u8,
    pub replace: BTreeMap<ChunkKey, Vec<GridTile>>,
    pub remove: BTreeSet<ChunkKey>,
}

impl ChunkBatch {
    /// The seven message fields in descriptor order. Fails when a field would exceed 16 KiB or
    /// an entry is invalid against `catalogue`.
    pub fn encode(&self, catalogue: &TileCatalogue) -> Result<[Value; 7], MapGridError> {
        self.check_header()?;
        let count = tiles_per_chunk(self.chunk_size)?;
        let mut replace = BitWriter::new(MAX_FIELD_BYTES);
        replace.write_varuint(self.replace.len() as u64)?;
        for (&key, tiles) in &self.replace {
            validate_chunk(key, self.chunk_size, tiles, count, catalogue)?;
            if self.remove.contains(&key) {
                return Err(MapGridError::DuplicateChunkKey);
            }
            write_key(&mut replace, key)?;
            for tile in tiles {
                replace.write_bits(u64::from(tile.type_id), 32)?;
                replace.write_bits(u64::from(tile.flags), 8)?;
                replace.write_bits(u64::from(tile.variant), 8)?;
                replace.write_bits(u64::from(tile.rotation_mirroring), 8)?;
            }
        }
        let mut remove = BitWriter::new(MAX_FIELD_BYTES);
        remove.write_varuint(self.remove.len() as u64)?;
        for &key in &self.remove {
            check_coordinate(key, self.chunk_size)?;
            write_key(&mut remove, key)?;
        }
        Ok([
            Value::Unsigned(self.entity.into()),
            Value::Unsigned(self.kind as u64),
            Value::Unsigned(self.base),
            Value::Unsigned(self.revision),
            Value::Unsigned(self.chunk_size.into()),
            Value::Bytes(replace.into_bytes()),
            Value::Bytes(remove.into_bytes()),
        ])
    }

    /// Validates a received batch completely. Unknown tiles, empty or malformed chunks, keys out
    /// of order, repeated keys and oversized fields fail closed.
    pub fn decode(values: &[Value], catalogue: &TileCatalogue) -> Result<Self, MapGridError> {
        let [
            Value::Unsigned(entity),
            Value::Unsigned(kind),
            Value::Unsigned(base),
            Value::Unsigned(revision),
            Value::Unsigned(side),
            Value::Bytes(replace),
            Value::Bytes(remove),
        ] = values
        else {
            return Err(MapGridError::InvalidFields);
        };
        if replace.len() > MAX_FIELD_BYTES || remove.len() > MAX_FIELD_BYTES {
            return Err(BitError::LimitExceeded.into());
        }
        let batch_header = || -> Option<(u32, BatchKind, u8)> {
            Some((
                u32::try_from(*entity).ok()?,
                BatchKind::from_wire(*kind)?,
                u8::try_from(*side).ok()?,
            ))
        };
        let (entity, kind, chunk_size) = batch_header().ok_or(MapGridError::InvalidBatch)?;
        let count = tiles_per_chunk(chunk_size)?;

        let mut reader = BitReader::new(replace);
        let entries = reader.read_varuint()?;
        let expected = usize::try_from(entries)
            .ok()
            .and_then(|entries| entries.checked_mul(chunk_payload_bytes(count) * 8));
        if expected != Some(reader.remaining_bits()) {
            return Err(MapGridError::InvalidChunkLength);
        }
        let mut chunks = BTreeMap::new();
        for _ in 0..entries {
            let key = read_key(&mut reader)?;
            check_order(chunks.last_key_value().map(|(&last, _)| last), key)?;
            let mut tiles = Vec::with_capacity(count);
            for _ in 0..count {
                tiles.push(GridTile {
                    type_id: reader.read_bits(32)? as u32,
                    flags: reader.read_bits(8)? as u8,
                    variant: reader.read_bits(8)? as u8,
                    rotation_mirroring: reader.read_bits(8)? as u8,
                });
            }
            validate_chunk(key, chunk_size, &tiles, count, catalogue)?;
            chunks.insert(key, tiles);
        }

        let mut reader = BitReader::new(remove);
        let entries = reader.read_varuint()?;
        let expected = usize::try_from(entries)
            .ok()
            .and_then(|entries| entries.checked_mul(KEY_BYTES * 8));
        if expected != Some(reader.remaining_bits()) {
            return Err(MapGridError::InvalidChunkLength);
        }
        let mut removed = BTreeSet::new();
        for _ in 0..entries {
            let key = read_key(&mut reader)?;
            check_order(removed.last().copied(), key)?;
            check_coordinate(key, chunk_size)?;
            if chunks.contains_key(&key) {
                return Err(MapGridError::DuplicateChunkKey);
            }
            removed.insert(key);
        }
        let batch = Self {
            entity,
            kind,
            base: *base,
            revision: *revision,
            chunk_size,
            replace: chunks,
            remove: removed,
        };
        batch.check_header()?;
        Ok(batch)
    }

    fn check_header(&self) -> Result<(), MapGridError> {
        tiles_per_chunk(self.chunk_size)?;
        let shape = match self.kind {
            BatchKind::Update => self.base != 0,
            BatchKind::Reset => self.base == 0,
            BatchKind::Drop => self.base != 0 && self.replace.is_empty() && self.remove.is_empty(),
        };
        if self.entity == 0 || self.revision == 0 || self.revision <= self.base || !shape {
            return Err(MapGridError::InvalidBatch);
        }
        Ok(())
    }
}

/// Decodes canonical catalogue bytes; anything but the canonical encoding fails closed.
pub fn decode_tile_catalogue(bytes: &[u8]) -> Result<TileCatalogue, MapGridError> {
    if bytes.len() > MAX_FIELD_BYTES {
        return Err(BitError::LimitExceeded.into());
    }
    let mut reader = BitReader::new(bytes);
    let count = reader.read_varuint()?;
    // Each entry has a 32-bit type, a length byte and at least one name byte.
    if count > (reader.remaining_bits() / 48) as u64 {
        return Err(MapGridError::InvalidCatalogue);
    }
    let mut catalogue = TileCatalogue::new();
    for _ in 0..count {
        let id = reader.read_bits(32)? as u32;
        let name = String::from_utf8(reader.read_bytes(MAX_TILE_NAME_BYTES)?)
            .map_err(|_| MapGridError::InvalidCatalogue)?;
        if catalogue
            .last_key_value()
            .is_some_and(|(&last, _)| last >= id)
        {
            return Err(MapGridError::InvalidCatalogue);
        }
        catalogue.insert(id, name);
    }
    // Re-encoding checks names, ranges and that no trailing bits follow.
    if encode_tile_catalogue(&catalogue)? != bytes {
        return Err(MapGridError::InvalidCatalogue);
    }
    Ok(catalogue)
}

/// The grid of one entity as the receiver holds it.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct ReceivedGrid {
    pub revision: u64,
    pub state: MapGridState,
}

/// Receiver side of one session: the catalogue and every streamed grid.
#[derive(Debug, Default)]
pub struct GridStreamReceiver {
    catalogue: Option<TileCatalogue>,
    grids: BTreeMap<u32, ReceivedGrid>,
    last_revision: u64,
}

impl GridStreamReceiver {
    pub fn catalogue(&self) -> Option<&TileCatalogue> {
        self.catalogue.as_ref()
    }

    /// Accepts the session catalogue once; a different second catalogue is refused.
    pub fn apply_catalogue(&mut self, values: &[Value]) -> Result<(), MapGridError> {
        let [Value::Bytes(bytes)] = values else {
            return Err(MapGridError::InvalidFields);
        };
        let catalogue = decode_tile_catalogue(bytes)?;
        match &self.catalogue {
            Some(held) if *held != catalogue => Err(MapGridError::CatalogueMismatch),
            _ => {
                self.catalogue = Some(catalogue);
                Ok(())
            }
        }
    }

    /// Applies one batch atomically and returns its entity. On error nothing changes.
    pub fn apply_batch(&mut self, values: &[Value]) -> Result<u32, MapGridError> {
        let catalogue = self
            .catalogue
            .as_ref()
            .ok_or(MapGridError::MissingCatalogue)?;
        let batch = ChunkBatch::decode(values, catalogue)?;
        if batch.revision <= self.last_revision {
            return Err(MapGridError::StaleRevision);
        }
        let held = self.grids.get(&batch.entity);
        if batch.kind != BatchKind::Reset
            && !held.is_some_and(|held| {
                held.revision == batch.base && held.state.chunk_size == batch.chunk_size
            })
        {
            return Err(MapGridError::BaseMismatch);
        }
        let mut state = match (batch.kind, held) {
            (BatchKind::Update, Some(held)) => {
                if !batch
                    .remove
                    .iter()
                    .all(|key| held.state.chunks.contains_key(key))
                {
                    return Err(MapGridError::RemovedAbsentChunk);
                }
                held.state.clone()
            }
            (BatchKind::Reset, _) if batch.remove.is_empty() => MapGridState {
                chunk_size: batch.chunk_size,
                chunks: BTreeMap::new(),
            },
            (BatchKind::Reset, _) => return Err(MapGridError::RemovedAbsentChunk),
            (BatchKind::Update, None) => return Err(MapGridError::BaseMismatch),
            (BatchKind::Drop, _) => {
                self.grids.remove(&batch.entity);
                self.last_revision = batch.revision;
                return Ok(batch.entity);
            }
        };
        for key in &batch.remove {
            state.chunks.remove(key);
        }
        state.chunks.extend(batch.replace);
        self.grids.insert(
            batch.entity,
            ReceivedGrid {
                revision: batch.revision,
                state,
            },
        );
        self.last_revision = batch.revision;
        Ok(batch.entity)
    }

    pub fn grid(&self, entity: u32) -> Option<&ReceivedGrid> {
        self.grids.get(&entity)
    }

    pub fn grids(&self) -> impl Iterator<Item = (u32, &ReceivedGrid)> {
        self.grids.iter().map(|(&entity, grid)| (entity, grid))
    }

    /// True when the held grid is at least as new as the snapshot's manifest, and at that very
    /// revision has the manifest's chunk size and count.
    pub fn matches_manifest(&self, entity: u32, manifest: &[Value]) -> bool {
        let (Some(grid), Some((side, revision, count))) =
            (self.grids.get(&entity), read_manifest(manifest))
        else {
            return false;
        };
        grid.state.chunk_size == side
            && (grid.revision > revision
                || (grid.revision == revision && grid.state.chunks.len() as u64 == count))
    }
}

/// Wire IDs of a peer that accepted `grid.chunks` 2.0; built by
/// [`crate::SessionCodec::with_grid_stream`] after the layouts were checked.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct GridStreamCodec {
    pub(crate) manifest: u32,
}

impl GridStreamCodec {
    pub fn manifest_component(&self) -> u32 {
        self.manifest
    }

    /// Sets the manifest of every snapshot entity whose grid `sender` holds and removes it from
    /// the others, so the snapshot always reflects the stream as queued before this snapshot.
    pub fn overlay(&self, snapshot: &mut Snapshot, sender: &GridStreamSender) {
        for (&entity, components) in &mut snapshot.entities {
            match sender.manifest(entity) {
                Some(values) => {
                    components.insert(self.manifest, values.into());
                }
                None => {
                    components.remove(&self.manifest);
                }
            }
        }
    }
}

/// Chunk size, revision and chunk count of a `GridManifest` record.
pub fn read_manifest(values: &[Value]) -> Option<(u8, u64, u64)> {
    let [
        Value::Unsigned(side),
        Value::Unsigned(revision),
        Value::Unsigned(count),
    ] = values
    else {
        return None;
    };
    Some((u8::try_from(*side).ok()?, *revision, *count))
}

/// Current nonempty chunks of one visible grid, gathered by the server.
///
/// `changed` holds at least every nonempty chunk modified since [`GridStreamSender::since`]
/// returned for this grid, or every nonempty chunk when it returned `None`.
#[derive(Clone, Debug, Default)]
pub struct GridSource {
    pub entity: u32,
    /// Changes when the entity's grid is recreated (for example a reused network ID).
    pub lifetime: u64,
    pub chunk_size: u8,
    pub keys: BTreeSet<ChunkKey>,
    pub changed: BTreeMap<ChunkKey, Vec<GridTile>>,
}

#[derive(Clone, Copy, Debug, Default, Eq, PartialEq)]
pub struct SyncReport {
    pub batches: usize,
    /// Field bytes of the queued catalogue and batches.
    pub bytes: usize,
    /// Every visible grid is fully queued.
    pub complete: bool,
}

#[derive(Debug)]
struct SentGrid {
    lifetime: u64,
    chunk_size: u8,
    revision: u64,
    synced_tick: Option<u32>,
    chunks: BTreeMap<ChunkKey, Vec<GridTile>>,
}

/// Sender side of one peer: what its reliable stream already carries.
#[derive(Debug)]
pub struct GridStreamSender {
    next_revision: u64,
    catalogue_sent: bool,
    budget: usize,
    grids: BTreeMap<u32, SentGrid>,
}

impl Default for GridStreamSender {
    fn default() -> Self {
        Self::new(DEFAULT_SYNC_BUDGET)
    }
}

impl GridStreamSender {
    /// `budget` bounds the batch bytes of one [`Self::sync`]; at least one batch always goes.
    pub fn new(budget: usize) -> Self {
        Self {
            next_revision: 1,
            catalogue_sent: false,
            budget,
            grids: BTreeMap::new(),
        }
    }

    /// The tick since which chunk changes are needed for this grid, or `None` for every chunk.
    pub fn since(&self, entity: u32, lifetime: u64, chunk_size: u8) -> Option<u32> {
        self.grids
            .get(&entity)
            .filter(|held| held.lifetime == lifetime && held.chunk_size == chunk_size)
            .and_then(|held| held.synced_tick)
    }

    /// Manifest fields of a grid this stream holds: chunk size, revision, chunk count.
    pub fn manifest(&self, entity: u32) -> Option<[Value; 3]> {
        self.grids.get(&entity).map(|held| {
            [
                Value::Unsigned(held.chunk_size.into()),
                Value::Unsigned(held.revision),
                Value::Unsigned(held.chunks.len() as u64),
            ]
        })
    }

    /// Forgets every held grid; the next sync resets each visible grid. Used on a full-state
    /// request. Revisions keep increasing, so the receiver accepts the resets.
    pub fn reset(&mut self) {
        self.grids.clear();
    }

    /// Queues the catalogue (once), drops for grids that left `sources`, and the chunk changes of
    /// every visible grid. `send` queues one message and returns false when the transport refused
    /// it; then this sync stops and the next one continues from what was queued.
    pub fn sync(
        &mut self,
        tick: u32,
        sources: &[GridSource],
        catalogue: &TileCatalogue,
        mut send: impl FnMut(&'static str, &[Value]) -> bool,
    ) -> Result<SyncReport, MapGridError> {
        let mut report = SyncReport::default();
        if !self.catalogue_sent {
            let bytes = encode_tile_catalogue(catalogue)?;
            let size = bytes.len();
            if !send(GRID_CATALOGUE, &[Value::Bytes(bytes)]) {
                return Ok(report);
            }
            self.catalogue_sent = true;
            report.bytes += size;
        }
        let visible: BTreeSet<u32> = sources.iter().map(|source| source.entity).collect();
        let gone: Vec<u32> = self
            .grids
            .keys()
            .filter(|entity| !visible.contains(entity))
            .copied()
            .collect();
        for entity in gone {
            let held = &self.grids[&entity];
            let batch = ChunkBatch {
                entity,
                kind: BatchKind::Drop,
                base: held.revision,
                revision: self.next_revision,
                chunk_size: held.chunk_size,
                replace: BTreeMap::new(),
                remove: BTreeSet::new(),
            };
            if !self.queue(&batch, catalogue, &mut send, &mut report)? {
                return Ok(report);
            }
            self.grids.remove(&entity);
        }
        for source in sources {
            if !self.sync_grid(tick, source, catalogue, &mut send, &mut report)? {
                return Ok(report);
            }
        }
        report.complete = true;
        Ok(report)
    }

    fn sync_grid(
        &mut self,
        tick: u32,
        source: &GridSource,
        catalogue: &TileCatalogue,
        send: &mut impl FnMut(&'static str, &[Value]) -> bool,
        report: &mut SyncReport,
    ) -> Result<bool, MapGridError> {
        let count = tiles_per_chunk(source.chunk_size)?;
        let (mut reset, replace, mut pending_remove, missing) = {
            let held = self.grids.get(&source.entity).filter(|held| {
                held.lifetime == source.lifetime && held.chunk_size == source.chunk_size
            });
            let empty = BTreeMap::new();
            let held_chunks = held.map_or(&empty, |held| &held.chunks);
            let replace: Vec<ChunkKey> = source
                .changed
                .iter()
                .filter(|(key, tiles)| {
                    source.keys.contains(key) && held_chunks.get(key) != Some(tiles)
                })
                .map(|(&key, _)| key)
                .collect();
            let remove: Vec<ChunkKey> = held_chunks
                .keys()
                .filter(|key| !source.keys.contains(key))
                .copied()
                .collect();
            let missing = source
                .keys
                .iter()
                .any(|key| !held_chunks.contains_key(key) && !source.changed.contains_key(key));
            (held.is_none(), replace, remove, missing)
        };
        if missing {
            // The caller filtered by an older synced tick than this stream holds; ask for every
            // chunk next time instead of guessing.
            if let Some(held) = self.grids.get_mut(&source.entity) {
                held.synced_tick = None;
            }
            return Ok(true);
        }
        if !reset && replace.is_empty() && pending_remove.is_empty() {
            if let Some(held) = self.grids.get_mut(&source.entity) {
                held.synced_tick = Some(tick);
            }
            return Ok(true);
        }

        let chunk_bytes = chunk_payload_bytes(count);
        let field = MAX_FIELD_BYTES - COUNT_BYTES;
        let mut replace = replace.into_iter().peekable();
        loop {
            let mut batch = ChunkBatch {
                entity: source.entity,
                kind: if reset {
                    BatchKind::Reset
                } else {
                    BatchKind::Update
                },
                base: if reset {
                    0
                } else {
                    self.grids[&source.entity].revision
                },
                revision: self.next_revision,
                chunk_size: source.chunk_size,
                replace: BTreeMap::new(),
                remove: BTreeSet::new(),
            };
            if !reset {
                let take = pending_remove.len().min(field / KEY_BYTES);
                batch.remove.extend(pending_remove.drain(..take));
            }
            let mut used = 0;
            while let Some(&key) = replace.peek() {
                if used + chunk_bytes > field {
                    break;
                }
                batch.replace.insert(key, source.changed[&key].clone());
                used += chunk_bytes;
                replace.next();
            }
            let size = used + batch.remove.len() * KEY_BYTES;
            if report.bytes > 0 && report.bytes + size > self.budget {
                return Ok(false);
            }
            if !self.queue(&batch, catalogue, send, report)? {
                return Ok(false);
            }
            if reset {
                self.grids.insert(
                    source.entity,
                    SentGrid {
                        lifetime: source.lifetime,
                        chunk_size: source.chunk_size,
                        revision: 0,
                        synced_tick: None,
                        chunks: BTreeMap::new(),
                    },
                );
            }
            let held = self
                .grids
                .get_mut(&source.entity)
                .expect("a queued update follows a held grid or a reset");
            held.revision = batch.revision;
            for key in &batch.remove {
                held.chunks.remove(key);
            }
            held.chunks.extend(batch.replace);
            reset = false;
            if replace.peek().is_none() && pending_remove.is_empty() {
                held.synced_tick = Some(tick);
                return Ok(true);
            }
        }
    }

    fn queue(
        &mut self,
        batch: &ChunkBatch,
        catalogue: &TileCatalogue,
        send: &mut impl FnMut(&'static str, &[Value]) -> bool,
        report: &mut SyncReport,
    ) -> Result<bool, MapGridError> {
        let values = batch.encode(catalogue)?;
        let size = values
            .iter()
            .map(|value| match value {
                Value::Bytes(bytes) => bytes.len(),
                _ => 0,
            })
            .sum::<usize>();
        if !send(CHUNK_BATCH, &values) {
            return Ok(false);
        }
        self.next_revision += 1;
        report.batches += 1;
        report.bytes += size;
        Ok(true)
    }
}

fn write_key(writer: &mut BitWriter, (x, y): ChunkKey) -> Result<(), BitError> {
    writer.write_signed(i64::from(x), 32)?;
    writer.write_signed(i64::from(y), 32)
}

fn read_key(reader: &mut BitReader<'_>) -> Result<ChunkKey, MapGridError> {
    Ok((
        reader.read_signed(32)? as i32,
        reader.read_signed(32)? as i32,
    ))
}

fn check_order(previous: Option<ChunkKey>, key: ChunkKey) -> Result<(), MapGridError> {
    match previous {
        Some(previous) if key == previous => Err(MapGridError::DuplicateChunkKey),
        Some(previous) if key < previous => Err(MapGridError::NonCanonicalChunkKeys),
        _ => Ok(()),
    }
}

fn check_coordinate((x, y): ChunkKey, side: u8) -> Result<(), MapGridError> {
    let side = i32::from(side);
    if [x, y].into_iter().any(|coordinate| {
        coordinate
            .checked_mul(side)
            .and_then(|first| first.checked_add(side - 1))
            .is_none()
    }) {
        return Err(MapGridError::InvalidChunkCoordinate);
    }
    Ok(())
}
