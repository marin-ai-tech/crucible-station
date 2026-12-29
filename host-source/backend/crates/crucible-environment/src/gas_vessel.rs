use crucible_ecs::{Component, EntityUid, World};

use crate::{
    Cell, CellSeed, EnvironmentError, GasMixture, GasSample, catalog, read_cell, sample_cell,
};

/// Closed, finite game mixture stored on the vessel entity, independent of its pose.
#[derive(Clone, Debug)]
pub struct GasVessel {
    pub(super) inventory: Cell,
    pub(super) pressure_limit_milli_kpa: u32,
}

impl Component for GasVessel {}

impl GasVessel {
    pub fn empty(
        world: &World,
        volume_liters: f64,
        pressure_limit_milli_kpa: u32,
    ) -> Result<Self, EnvironmentError> {
        if pressure_limit_milli_kpa == 0 {
            return Err(EnvironmentError::Overflow);
        }
        Ok(Self {
            inventory: read_cell(
                catalog(world)?,
                CellSeed::new(volume_liters, 1.0, GasMixture::default()),
            )?,
            pressure_limit_milli_kpa,
        })
    }

    /// The pressure a fill stops at, in milli-kPa.
    pub fn pressure_limit_milli_kpa(&self) -> u32 {
        self.pressure_limit_milli_kpa
    }
}

pub fn sample_gas_vessel(world: &World, entity: EntityUid) -> Option<GasSample> {
    let vessel = world.get::<GasVessel>(entity)?;
    Some(sample_cell(None, &vessel.inventory, catalog(world).ok()?))
}
