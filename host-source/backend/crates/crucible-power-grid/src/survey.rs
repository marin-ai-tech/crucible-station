//! Read-only survey of the installed grid devices for presentation (client windows and monitors).
//!
//! It lists the same installed sources, loads, relays and storage mounts, at the same terminals,
//! as the allocation of the tick reads them. It writes nothing and decides nothing.

use crucible_ecs::{EntityUid, World};

use crate::{
    CablePosition, EnergyCell, FixedPowerSource, MeteredPowerSource, PowerCellMount, PowerLoad,
    PowerRelay, SolarPanel, VoltageStep,
};

/// What kind of supply a surveyed source is.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum SourceKind {
    Fixed,
    Metered,
    Solar,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct SurveyedSource {
    pub device: EntityUid,
    pub kind: SourceKind,
    pub terminal: CablePosition,
    /// Energy the source offers this tick; `None` for solar, whose offer depends on the light.
    pub offered: Option<u64>,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct SurveyedLoad {
    pub device: EntityUid,
    pub terminal: CablePosition,
    pub requested: u64,
    pub minimum: u64,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct SurveyedRelay {
    pub device: EntityUid,
    pub step: VoltageStep,
    pub input: CablePosition,
    pub output: CablePosition,
    pub capacity: u64,
    pub closed: bool,
    pub intact: bool,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct SurveyedStorage {
    pub device: EntityUid,
    /// The live cell of the mount, `None` when it holds none.
    pub cell: Option<EntityUid>,
    pub input: CablePosition,
    pub output: CablePosition,
    pub capacity: u64,
    pub stored: u64,
    /// The mount is enabled and its own breaker, if any, is closed and intact.
    pub enabled: bool,
}

/// The installed devices of every grid, in entity order per kind.
#[derive(Clone, Debug, Default, Eq, PartialEq)]
pub struct GridSurvey {
    pub sources: Vec<SurveyedSource>,
    pub loads: Vec<SurveyedLoad>,
    pub relays: Vec<SurveyedRelay>,
    pub storage: Vec<SurveyedStorage>,
}

/// Lists the installed devices as the allocation reads them.
pub fn survey(world: &World) -> GridSurvey {
    use crate::runtime::{installed, metered_terminal, offset_terminal, position};

    let mut sources: Vec<SurveyedSource> = installed(world, |device, source: &FixedPowerSource| {
        Some(SurveyedSource {
            device,
            kind: SourceKind::Fixed,
            terminal: position(world, device, source.layer)?,
            offered: Some(source.available),
        })
    })
    .collect();
    sources.extend(installed(world, |device, source: &MeteredPowerSource| {
        Some(SurveyedSource {
            device,
            kind: SourceKind::Metered,
            terminal: metered_terminal(world, device, source)?,
            offered: Some(if source.enabled() {
                source.reserve().min(source.limit_per_tick())
            } else {
                0
            }),
        })
    }));
    sources.extend(installed(world, |device, panel: &SolarPanel| {
        Some(SurveyedSource {
            device,
            kind: SourceKind::Solar,
            terminal: position(world, device, panel.layer())?,
            offered: None,
        })
    }));
    let loads = installed(world, |device, load: &PowerLoad| {
        Some(SurveyedLoad {
            device,
            terminal: position(world, device, load.layer)?,
            requested: load.requested,
            minimum: load.minimum,
        })
    })
    .collect();
    let relays = installed(world, |device, relay: &PowerRelay| {
        let (input, output) = match relay.step {
            VoltageStep::HighToMedium => (crate::VoltageLayer::High, crate::VoltageLayer::Medium),
            VoltageStep::MediumToLow => (crate::VoltageLayer::Medium, crate::VoltageLayer::Low),
        };
        let input = position(world, device, input)?;
        Some(SurveyedRelay {
            device,
            step: relay.step,
            input,
            output: CablePosition {
                layer: output,
                ..input
            },
            capacity: relay.capacity,
            closed: relay.closed,
            intact: relay.intact,
        })
    })
    .collect();
    let storage = installed(world, |device, mount: &PowerCellMount| {
        let cell = mounted_cell(world, device);
        let energy = cell.and_then(|cell| world.get::<EnergyCell>(cell));
        Some(SurveyedStorage {
            device,
            cell,
            input: offset_terminal(world, device, mount.input)?,
            output: offset_terminal(world, device, mount.output)?,
            capacity: energy.map_or(0, EnergyCell::capacity),
            stored: energy.map_or(0, EnergyCell::stored),
            enabled: mount.enabled
                && world
                    .get::<PowerRelay>(device)
                    .is_none_or(|relay| relay.closed && relay.intact),
        })
    })
    .collect();
    GridSurvey {
        sources,
        loads,
        relays,
        storage,
    }
}

/// The live energy cell of a storage mount, chosen as the allocation chooses it: the occupant of
/// its cell slot, or the mount's own cell when it has no slot.
pub fn mounted_cell(world: &World, device: EntityUid) -> Option<EntityUid> {
    let mount = world.get::<PowerCellMount>(device)?;
    let cell = if let Some(policy) = world.get::<crate::PowerCellSlot>(device) {
        crate::cell_slot::occupant(world, device, policy)?
    } else if world.has::<crate::cell_slot::SlottedMount>(device) {
        return None;
    } else {
        mount.cell?
    };
    (!world.terminating_or_deleted(cell) && world.has::<EnergyCell>(cell)).then_some(cell)
}
