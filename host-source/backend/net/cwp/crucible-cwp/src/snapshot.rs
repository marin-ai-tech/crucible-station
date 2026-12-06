//! Full CWP snapshots and deltas. The component table comes from the negotiated schema.

use std::collections::{BTreeMap, BTreeSet};

use crate::bits::{BitError, BitReader, BitWriter};
use crate::record::{RecordCodec, RecordError, Value};
use crate::schema::{Schema, TypeDescriptor, TypeKind, WireTypeId, WireTypeIds};

const UPDATE: u64 = 0;
const INSERT: u64 = 1;
const REMOVE: u64 = 2;

pub type Components = BTreeMap<u32, Vec<Value>>;

/// A representation at one tick. The entity set includes only those visible to this player.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct Snapshot {
    pub tick: u32,
    pub last_input: u32,
    pub entities: BTreeMap<u32, Components>,
}

#[derive(Clone, Copy, Debug)]
pub struct SnapshotLimits {
    pub bytes: usize,
    pub entities: usize,
    pub components_per_entity: usize,
    pub field_bytes: usize,
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub enum SnapshotError {
    Bit(BitError),
    Record(RecordError),
    UnassignedComponent(String),
    UnknownComponent(u32),
    MissingBaseline(u32),
    InvalidBaseline,
    InvalidOperation,
    InvalidId,
    DuplicateComponent,
    Limit,
    TrailingData,
}

impl From<BitError> for SnapshotError {
    fn from(error: BitError) -> Self {
        Self::Bit(error)
    }
}

impl From<RecordError> for SnapshotError {
    fn from(error: RecordError) -> Self {
        Self::Record(error)
    }
}

pub struct SnapshotCodec<'a> {
    components: BTreeMap<u32, RecordCodec<'a>>,
    limits: SnapshotLimits,
}

impl<'a> SnapshotCodec<'a> {
    pub fn new(
        schema: &'a Schema,
        assignments: &WireTypeIds,
        limits: SnapshotLimits,
    ) -> Result<Self, SnapshotError> {
        let components = schema
            .types()
            .filter(|descriptor| descriptor.kind == TypeKind::Component)
            .map(|descriptor| component_codec(descriptor, assignments, limits.field_bytes))
            .collect::<Result<_, _>>()?;
        Ok(Self { components, limits })
    }

    pub fn encode(
        &self,
        snapshot: &Snapshot,
        baseline: Option<&Snapshot>,
    ) -> Result<Vec<u8>, SnapshotError> {
        self.check_view(snapshot)?;
        let mut writer = BitWriter::new(self.limits.bytes);
        writer.write_bits(u64::from(snapshot.tick), 32)?;
        writer.write_varuint(match baseline {
            Some(base) => {
                self.check_view(base)?;
                u64::from(baseline_age(snapshot.tick, base.tick)?)
            }
            None => 0,
        })?;
        writer.write_varuint(u64::from(snapshot.last_input))?;

        let empty = BTreeMap::new();
        let baseline = baseline.map_or(&empty, |base| &base.entities);
        let changes = changed_ids(&snapshot.entities, baseline);
        writer.write_varuint(changes.len() as u64)?;
        let mut previous = 0;
        for id in changes {
            writer.write_varuint(u64::from(id - previous))?;
            previous = id;
            match (snapshot.entities.get(&id), baseline.get(&id)) {
                (Some(current), Some(base)) => {
                    writer.write_bits(UPDATE, 2)?;
                    self.write_components(&mut writer, current, Some(base))?;
                }
                (Some(current), None) => {
                    writer.write_bits(INSERT, 2)?;
                    self.write_components(&mut writer, current, None)?;
                }
                (None, Some(_)) => writer.write_bits(REMOVE, 2)?,
                (None, None) => unreachable!("there is no repeated walk over changed entities"),
            }
        }
        Ok(writer.into_bytes())
    }

    /// If the base is missing, returns its tick. The caller may request
    /// a full snapshot, keeping the already applied state.
    pub fn decode(
        &self,
        bytes: &[u8],
        baseline: Option<&Snapshot>,
    ) -> Result<Snapshot, SnapshotError> {
        if bytes.len() > self.limits.bytes {
            return Err(SnapshotError::Limit);
        }
        let mut reader = BitReader::new(bytes);
        let tick = reader.read_bits(32)? as u32;
        let age = read_u32(&mut reader)?;
        let last_input = read_u32(&mut reader)?;
        let count_limit = if age == 0 {
            self.limits.entities
        } else {
            self.limits.entities.saturating_mul(2)
        };
        let count = read_count(&mut reader, count_limit)?;
        let mut entities = if age == 0 {
            BTreeMap::new()
        } else {
            let base_tick = tick.wrapping_sub(age);
            baseline_age(tick, base_tick)?;
            let base = baseline
                .filter(|base| base.tick == base_tick)
                .ok_or(SnapshotError::MissingBaseline(base_tick))?;
            self.check_view(base)?;
            base.entities.clone()
        };

        let mut id = 0u32;
        for _ in 0..count {
            let step = read_u32(&mut reader)?;
            id = id
                .checked_add(step)
                .filter(|_| step != 0)
                .ok_or(SnapshotError::InvalidId)?;
            match reader.read_bits(2)? {
                INSERT if !entities.contains_key(&id) => {
                    let mut components = BTreeMap::new();
                    self.read_components(&mut reader, &mut components, false)?;
                    entities.insert(id, components);
                }
                UPDATE if age != 0 => {
                    let components = entities
                        .get_mut(&id)
                        .ok_or(SnapshotError::InvalidOperation)?;
                    self.read_components(&mut reader, components, true)?;
                }
                REMOVE if age != 0 && entities.remove(&id).is_some() => {}
                _ => return Err(SnapshotError::InvalidOperation),
            }
        }
        let padding = reader.remaining_bits();
        if padding > 7 || reader.read_bits(padding as u8)? != 0 {
            return Err(SnapshotError::TrailingData);
        }
        let snapshot = Snapshot {
            tick,
            last_input,
            entities,
        };
        self.check_view(&snapshot)?;
        Ok(snapshot)
    }

    fn write_components(
        &self,
        writer: &mut BitWriter,
        current: &Components,
        baseline: Option<&Components>,
    ) -> Result<(), SnapshotError> {
        match baseline {
            None => {
                writer.write_varuint(current.len() as u64)?;
                for (&id, values) in current {
                    writer.write_varuint(u64::from(id))?;
                    self.record(id)?.write_full(writer, values)?;
                }
            }
            Some(baseline) => {
                let changes = changed_ids(current, baseline);
                writer.write_varuint(changes.len() as u64)?;
                for id in changes {
                    let record = self.record(id)?;
                    writer.write_varuint(u64::from(id))?;
                    match (current.get(&id), baseline.get(&id)) {
                        (Some(values), Some(base)) => {
                            writer.write_bits(UPDATE, 2)?;
                            record.write_delta(writer, base, values)?;
                        }
                        (Some(values), None) => {
                            writer.write_bits(INSERT, 2)?;
                            record.write_full(writer, values)?;
                        }
                        (None, Some(_)) => writer.write_bits(REMOVE, 2)?,
                        (None, None) => unreachable!("ID from the change list"),
                    }
                }
            }
        }
        Ok(())
    }

    fn read_components(
        &self,
        reader: &mut BitReader<'_>,
        components: &mut Components,
        delta: bool,
    ) -> Result<(), SnapshotError> {
        let limit = self.limits.components_per_entity;
        let count = read_count(
            reader,
            if delta {
                limit.saturating_mul(2)
            } else {
                limit
            },
        )?;
        let mut seen = BTreeSet::new();
        for _ in 0..count {
            let id = read_u32(reader)?;
            if !seen.insert(id) {
                return Err(SnapshotError::DuplicateComponent);
            }
            let record = self.record(id)?;
            let op = if delta { reader.read_bits(2)? } else { INSERT };
            match op {
                INSERT if !components.contains_key(&id) => {
                    components.insert(id, record.read_full(reader)?);
                }
                UPDATE => {
                    let base = components
                        .get_mut(&id)
                        .ok_or(SnapshotError::InvalidOperation)?;
                    *base = record.read_delta(reader, base)?;
                }
                REMOVE if components.remove(&id).is_some() => {}
                _ => return Err(SnapshotError::InvalidOperation),
            }
        }
        if components.len() > limit {
            return Err(SnapshotError::Limit);
        }
        Ok(())
    }

    fn check_view(&self, snapshot: &Snapshot) -> Result<(), SnapshotError> {
        if snapshot.entities.len() > self.limits.entities {
            return Err(SnapshotError::Limit);
        }
        for (&id, components) in &snapshot.entities {
            if id == 0 {
                return Err(SnapshotError::InvalidId);
            }
            if components.len() > self.limits.components_per_entity {
                return Err(SnapshotError::Limit);
            }
            for &id in components.keys() {
                self.record(id)?;
            }
        }
        Ok(())
    }

    fn record(&self, id: u32) -> Result<&RecordCodec<'a>, SnapshotError> {
        self.components
            .get(&id)
            .ok_or(SnapshotError::UnknownComponent(id))
    }
}

fn component_codec<'a>(
    descriptor: &'a TypeDescriptor,
    assignments: &WireTypeIds,
    field_bytes: usize,
) -> Result<(u32, RecordCodec<'a>), SnapshotError> {
    let Some(WireTypeId::Component(id)) = assignments.get(&descriptor.full_name) else {
        return Err(SnapshotError::UnassignedComponent(
            descriptor.full_name.clone(),
        ));
    };
    Ok((id, RecordCodec::new(descriptor, field_bytes)?))
}

fn changed_ids<T: Eq>(current: &BTreeMap<u32, T>, baseline: &BTreeMap<u32, T>) -> BTreeSet<u32> {
    current
        .iter()
        .filter_map(|(&id, value)| (baseline.get(&id) != Some(value)).then_some(id))
        .chain(
            baseline
                .keys()
                .filter(|id| !current.contains_key(*id))
                .copied(),
        )
        .collect()
}

fn baseline_age(tick: u32, base_tick: u32) -> Result<u32, SnapshotError> {
    let age = tick.wrapping_sub(base_tick);
    if age == 0 || age >= 1 << 31 {
        return Err(SnapshotError::InvalidBaseline);
    }
    Ok(age)
}

fn read_u32(reader: &mut BitReader<'_>) -> Result<u32, SnapshotError> {
    u32::try_from(reader.read_varuint()?).map_err(|_| SnapshotError::Limit)
}

fn read_count(reader: &mut BitReader<'_>, limit: usize) -> Result<usize, SnapshotError> {
    let value = usize::try_from(reader.read_varuint()?).map_err(|_| SnapshotError::Limit)?;
    if value > limit {
        return Err(SnapshotError::Limit);
    }
    Ok(value)
}
