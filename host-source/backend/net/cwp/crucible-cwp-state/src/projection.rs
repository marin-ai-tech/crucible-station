use std::collections::{BTreeMap, BTreeSet};
use std::fmt;

use crucible_cwp::record::Value;
use crucible_cwp::schema::{
    FieldDescriptor, FieldType, Schema, TypeDescriptor, TypeKind, WireTypeId, WireTypeIds,
};
use crucible_cwp::snapshot::{Components, Snapshot};
use crucible_ecs::FieldMask;
use crucible_replication::{
    ComponentState, EntityState, MAP_GRID_FIELDS, NeutralValue, PlayerStateFrame,
};

use crate::history::MapGridEpochs;
use crate::map_grid::{
    MAP_GRID_COMPONENT, MapGridError, MapGridUpdate, TileCatalogue, neutral_grid_epoch,
    project_neutral_grid,
};

#[derive(Debug, Eq, PartialEq)]
pub enum ProjectionError {
    UnknownWireComponent(String),
    UnassignedWireComponent(String),
    DuplicateNeutralMapping(String),
    DuplicateWireMapping(String),
    MissingBaseline(u32),
    MapGridNeedsFull(u32),
    MissingMapGridEpoch(u32),
    InvalidMapGrid {
        entity: u32,
        error: MapGridError,
    },
    InvalidEntityId,
    DuplicateEntity(u32),
    MissingEntity(u32),
    DuplicateComponent {
        entity: u32,
        component: String,
    },
    MissingComponent {
        entity: u32,
        component: u32,
    },
    InvalidComponent {
        entity: u32,
        component: String,
    },
    MissingField {
        entity: u32,
        component: String,
        field: String,
    },
    InvalidField {
        entity: u32,
        component: String,
        field: String,
    },
}

impl fmt::Display for ProjectionError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::UnknownWireComponent(name) => {
                write!(f, "CWP component {name} is missing from the schema")
            }
            Self::UnassignedWireComponent(name) => {
                write!(f, "CWP component {name} has no wire ID")
            }
            Self::DuplicateNeutralMapping(name) => {
                write!(f, "duplicate binding of neutral component {name}")
            }
            Self::DuplicateWireMapping(name) => {
                write!(f, "duplicate binding of CWP component {name}")
            }
            Self::MissingBaseline(tick) => write!(f, "no CWP baseline snapshot for tick {tick}"),
            Self::MapGridNeedsFull(entity) => write!(f, "grid {entity} needs a full snapshot"),
            Self::MissingMapGridEpoch(entity) => {
                write!(
                    f,
                    "no version identifier for the grid component of {entity}"
                )
            }
            Self::InvalidMapGrid { entity, error } => write!(f, "grid {entity}: {error}"),
            Self::InvalidEntityId => f.write_str("network entity ID 0 is reserved"),
            Self::DuplicateEntity(id) => write!(f, "entity {id} is repeated in the frame"),
            Self::MissingEntity(id) => {
                write!(f, "entity {id} is missing from the baseline snapshot")
            }
            Self::DuplicateComponent { entity, component } => {
                write!(f, "component {component} is repeated for entity {entity}")
            }
            Self::MissingComponent { entity, component } => {
                write!(
                    f,
                    "CWP component {component} of entity {entity} has no state"
                )
            }
            Self::InvalidComponent { entity, component } => {
                write!(
                    f,
                    "state of component {component} of entity {entity} must be a struct"
                )
            }
            Self::MissingField {
                entity,
                component,
                field,
            } => {
                write!(
                    f,
                    "entity {entity} is missing the value {component}.{field}"
                )
            }
            Self::InvalidField {
                entity,
                component,
                field,
            } => {
                write!(
                    f,
                    "value {component}.{field} of entity {entity} is incompatible with the schema"
                )
            }
        }
    }
}

impl std::error::Error for ProjectionError {}

struct Binding<'schema> {
    id: u32,
    descriptor: &'schema TypeDescriptor,
}

struct MapGridProjection {
    component: u32,
    catalogue: TileCatalogue,
}

/// Explicitly maps core names to the full names of CWP components.
/// Fields are matched by name, then written in CWP schema order.
pub struct SnapshotProjector<'schema> {
    bindings: BTreeMap<String, Binding<'schema>>,
    map_grid: Option<MapGridProjection>,
}

impl<'schema> SnapshotProjector<'schema> {
    pub fn new<'binding>(
        schema: &'schema Schema,
        assignments: &WireTypeIds,
        bindings: impl IntoIterator<Item = (&'binding str, &'binding str)>,
    ) -> Result<Self, ProjectionError> {
        let mut projector = Self {
            bindings: BTreeMap::new(),
            map_grid: None,
        };
        let mut wire_ids = BTreeSet::new();
        for (neutral, wire) in bindings {
            let descriptor = schema
                .get_type(wire)
                .filter(|kind| kind.kind == TypeKind::Component)
                .ok_or_else(|| ProjectionError::UnknownWireComponent(wire.to_owned()))?;
            let Some(WireTypeId::Component(id)) = assignments.get(wire) else {
                return Err(ProjectionError::UnassignedWireComponent(wire.to_owned()));
            };
            if projector.bindings.contains_key(neutral) {
                return Err(ProjectionError::DuplicateNeutralMapping(neutral.to_owned()));
            }
            if !wire_ids.insert(id) {
                return Err(ProjectionError::DuplicateWireMapping(wire.to_owned()));
            }
            projector
                .bindings
                .insert(neutral.to_owned(), Binding { id, descriptor });
        }
        Ok(projector)
    }

    pub(crate) fn enable_map_grid(&mut self, catalogue: TileCatalogue) {
        let component = self.bindings["MapGrid"].id;
        debug_assert_eq!(
            self.bindings["MapGrid"].descriptor.full_name,
            MAP_GRID_COMPONENT
        );
        self.map_grid = Some(MapGridProjection {
            component,
            catalogue,
        });
    }

    pub(crate) fn uses_map_grid(&self) -> bool {
        self.map_grid.is_some()
    }

    /// A full frame replaces the visible state, a delta is applied to the snapshot of its `from_tick`.
    /// The baseline snapshot belongs to the same player and the same set of bindings.
    pub fn project(
        &self,
        frame: &PlayerStateFrame,
        baseline: Option<&Snapshot>,
    ) -> Result<Snapshot, ProjectionError> {
        let empty_epochs = MapGridEpochs::new();
        self.project_retained(frame, baseline.map(|snapshot| (snapshot, &empty_epochs)))
            .map(|(snapshot, _)| snapshot)
    }

    pub(crate) fn project_retained(
        &self,
        frame: &PlayerStateFrame,
        baseline: Option<(&Snapshot, &MapGridEpochs)>,
    ) -> Result<(Snapshot, MapGridEpochs), ProjectionError> {
        let (mut entities, mut grid_epochs) = if frame.is_full() {
            (BTreeMap::new(), MapGridEpochs::new())
        } else {
            let tick = frame.from_tick.0;
            let (snapshot, epochs) = baseline
                .filter(|(snapshot, _)| snapshot.tick == tick)
                .ok_or(ProjectionError::MissingBaseline(tick))?;
            (snapshot.entities.clone(), epochs.clone())
        };
        let removed: BTreeSet<_> = frame
            .deletions
            .iter()
            .chain(&frame.left_view)
            .map(|entity| entity.raw())
            .collect();
        if removed.contains(&0) {
            return Err(ProjectionError::InvalidEntityId);
        }
        for id in &removed {
            entities.remove(id);
            grid_epochs.remove(id);
        }
        let mut updated = BTreeSet::new();
        for state in &frame.entities {
            let id = state.entity.raw();
            if id == 0 {
                return Err(ProjectionError::InvalidEntityId);
            }
            if removed.contains(&id) {
                continue;
            }
            if !updated.insert(id) {
                return Err(ProjectionError::DuplicateEntity(id));
            }
            if state.full {
                entities.insert(id, Components::new());
                grid_epochs.remove(&id);
            }
            let components = entities
                .get_mut(&id)
                .ok_or(ProjectionError::MissingEntity(id))?;
            self.apply_entity(state, components, &mut grid_epochs)?;
        }
        Ok((
            Snapshot {
                tick: frame.to_tick.0,
                last_input: frame.last_processed_input,
                entities,
            },
            grid_epochs,
        ))
    }

    fn apply_entity(
        &self,
        state: &EntityState,
        components: &mut Components,
        grid_epochs: &mut MapGridEpochs,
    ) -> Result<(), ProjectionError> {
        let id = state.entity.raw();
        let present = state.component_set.as_ref().map(|set| {
            set.iter()
                .filter_map(|name| self.bindings.get(name.as_ref()))
                .map(|binding| binding.id)
                .collect::<BTreeSet<_>>()
        });
        if let Some(present) = &present {
            components.retain(|id, _| present.contains(id));
            if let Some(grid) = &self.map_grid
                && !present.contains(&grid.component)
            {
                grid_epochs.remove(&id);
            }
        }
        let mut updated = BTreeSet::new();
        for component in &state.components {
            let Some(binding) = self.bindings.get(component.name.as_ref()) else {
                continue;
            };
            if present
                .as_ref()
                .is_some_and(|present| !present.contains(&binding.id))
            {
                continue;
            }
            let name = &binding.descriptor.full_name;
            if !updated.insert(binding.id) {
                return Err(ProjectionError::DuplicateComponent {
                    entity: id,
                    component: name.clone(),
                });
            }
            if let Some(grid) = &self.map_grid
                && binding.id == grid.component
            {
                grid.apply(state, component, components, grid_epochs)?;
                continue;
            }
            let NeutralValue::Struct(_) = component.value.as_ref() else {
                return Err(ProjectionError::InvalidComponent {
                    entity: id,
                    component: name.clone(),
                });
            };
            // The neutral component mask refers to the core field order. In CWP
            // we replace fields by their names present in the delta value.
            let previous = component.fields.and_then(|_| components.get(&binding.id));
            let values = binding
                .descriptor
                .fields
                .iter()
                .enumerate()
                .map(|(index, field)| {
                    if let Some(value) = project_field(name, field, &component.value) {
                        value.ok_or_else(|| ProjectionError::InvalidField {
                            entity: id,
                            component: name.clone(),
                            field: field.name.clone(),
                        })
                    } else {
                        previous
                            .and_then(|values| values.get(index))
                            .cloned()
                            .ok_or_else(|| ProjectionError::MissingField {
                                entity: id,
                                component: name.clone(),
                                field: field.name.clone(),
                            })
                    }
                })
                .collect::<Result<_, _>>()?;
            components.insert(binding.id, values);
        }
        if let Some(component) =
            present.and_then(|set| set.into_iter().find(|id| !components.contains_key(id)))
        {
            if !state.full
                && self
                    .map_grid
                    .as_ref()
                    .is_some_and(|grid| component == grid.component)
            {
                return Err(ProjectionError::MapGridNeedsFull(id));
            }
            return Err(ProjectionError::MissingComponent {
                entity: id,
                component,
            });
        }
        Ok(())
    }
}

impl MapGridProjection {
    fn apply(
        &self,
        entity: &EntityState,
        component: &ComponentState,
        components: &mut Components,
        epochs: &mut MapGridEpochs,
    ) -> Result<(), ProjectionError> {
        let id = entity.entity.raw();
        let value = component.value.as_ref();
        let epoch = neutral_grid_epoch(value);
        let (epoch, update) = if entity.full {
            let epoch = epoch.ok_or(ProjectionError::MissingMapGridEpoch(id))?;
            (epoch, MapGridUpdate::Full)
        } else {
            let epoch = epoch
                .filter(|epoch| epochs.get(&id) == Some(epoch))
                .ok_or(ProjectionError::MapGridNeedsFull(id))?;
            let baseline = components
                .get(&self.component)
                .ok_or(ProjectionError::MapGridNeedsFull(id))?;
            (epoch, MapGridUpdate::Delta { baseline })
        };
        let fields = component
            .fields
            .unwrap_or_else(|| FieldMask::first(MAP_GRID_FIELDS.len()));
        if fields.indices().any(|index| {
            MAP_GRID_FIELDS
                .get(usize::from(index))
                .is_none_or(|name| value.field(name).is_none())
        }) {
            return Err(ProjectionError::InvalidMapGrid {
                entity: id,
                error: MapGridError::InvalidNeutralFields,
            });
        }
        let fields =
            project_neutral_grid(value, update, &self.catalogue).map_err(|error| match error {
                MapGridError::ChunkSizeChanged | MapGridError::CatalogueMismatch => {
                    ProjectionError::MapGridNeedsFull(id)
                }
                _ => ProjectionError::InvalidMapGrid { entity: id, error },
            })?;
        components.insert(self.component, fields.into());
        epochs.insert(id, epoch);
        Ok(())
    }
}

/// Preserves the difference between a missing field of a partial delta and a field of the wrong kind.
fn project_field(
    component: &str,
    field: &FieldDescriptor,
    value: &NeutralValue,
) -> Option<Option<Value>> {
    let vector_axis = match (component, field.name.as_str()) {
        ("core.LocalTransform", "local_x") => Some(("local_position", 0)),
        ("core.LocalTransform", "local_y") => Some(("local_position", 1)),
        ("core.Motion", "velocity_x") => Some(("linear_velocity", 0)),
        ("core.Motion", "velocity_y") => Some(("linear_velocity", 1)),
        _ => None,
    };
    if let Some((name, axis)) = vector_axis {
        let NeutralValue::Vec2(vector) = value.field(name)? else {
            return Some(None);
        };
        return Some(project_value(
            field.field_type,
            &NeutralValue::F32(vector[axis]),
        ));
    }
    if component == "core.LocalTransform"
        && field.name == "parent"
        && matches!(value.field("parent"), Some(NeutralValue::Null))
    {
        return Some(project_value(field.field_type, &NeutralValue::UInt(0)));
    }
    value
        .field(&field.name)
        .map(|value| project_value(field.field_type, value))
}

fn project_value(kind: FieldType, value: &NeutralValue) -> Option<Value> {
    match (kind, value) {
        (FieldType::Bool, NeutralValue::Bool(value)) => Some(Value::Bool(*value)),
        (FieldType::UInt(bits), NeutralValue::UInt(value))
            if value.checked_shr(u32::from(bits)).unwrap_or(0) == 0 =>
        {
            Some(Value::Unsigned(*value))
        }
        (FieldType::VarUInt, NeutralValue::UInt(value)) => Some(Value::Unsigned(*value)),
        (FieldType::VarUInt, NeutralValue::Entity(entity)) => {
            Some(Value::Unsigned(entity.raw().into()))
        }
        (FieldType::SInt(bits), NeutralValue::Int(value)) if signed_fits(*value, bits) => {
            Some(Value::Signed(*value))
        }
        (FieldType::Fixed { bits, scale }, NeutralValue::F32(value)) => {
            fixed(f64::from(*value), bits, scale)
        }
        (FieldType::Fixed { bits, scale }, NeutralValue::F64(value)) => fixed(*value, bits, scale),
        (FieldType::String, NeutralValue::Str(value)) => Some(Value::Text(value.to_string())),
        (FieldType::Bytes, NeutralValue::Bytes(value)) => Some(Value::Bytes(value.to_vec())),
        _ => None,
    }
}

fn signed_fits(value: i64, bits: u8) -> bool {
    if bits == 64 {
        return true;
    }
    let limit = 1i64 << (bits - 1);
    (-limit..limit).contains(&value)
}

fn fixed(value: f64, bits: u8, scale: u32) -> Option<Value> {
    // Rounding of the product table, with a range check before conversion to an integer.
    let raw = (value * f64::from(scale)).round();
    let limit = 2f64.powi(i32::from(bits) - 1);
    if (-limit..limit).contains(&raw) {
        Some(Value::Signed(raw as i64))
    } else {
        None
    }
}
