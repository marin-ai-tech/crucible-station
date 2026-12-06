//! Opt-in Grand exposure probes and matched metered game medicines.

use crucible_damage::{DamageAmount, DamageOutcome, DamageSpecifier, apply_damage};
use crucible_ecs::{EntityUid, System, SystemInit, Tick, World};
use crucible_ext::RegisterContext;
use crucible_loop::RoundRestartCleanup;
use crucible_map::{Transform, Vec2, Vector2i, get_tile};
use crucible_players::{Players, SessionStatus};
use crucible_vitals::{VitalState, Vitals};

use super::grand_chemistry::{Medicine, current_round, mount};

const EXPOSURE_RANGE: f32 = 0.20;
const DAMAGE: i32 = 200;
const SITES: [ExposureSite; 2] = [
    ExposureSite {
        source: "GrandPoisonExposureProbe",
        source_position: Vec2::new(26.5, 41.5),
        syringe: "GrandDyloveneSyringe",
        syringe_position: Vec2::new(27.5, 41.31),
        medicine: Medicine {
            substance: "Dylovene",
            damage: "Poison",
        },
    },
    ExposureSite {
        source: "GrandRadiationExposureProbe",
        source_position: Vec2::new(28.5, 41.5),
        syringe: "GrandHyronalinSyringe",
        syringe_position: Vec2::new(27.5, 41.69),
        medicine: Medicine {
            substance: "Hyronalin",
            damage: "Radiation",
        },
    },
];

struct ExposureSite {
    source: &'static str,
    source_position: Vec2,
    syringe: &'static str,
    syringe_position: Vec2,
    medicine: Medicine,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct GrandExposureClinic {
    pub sources: [EntityUid; 2],
    pub syringes: [EntityUid; 2],
    grid: EntityUid,
    round: u32,
}

/// One authoritative injury committed by an installed probe.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct GrandExposureReceipt {
    pub source: EntityUid,
    pub patient: EntityUid,
    pub damage_type: &'static str,
    pub amount: DamageAmount,
    pub tick: Tick,
}

struct Clinic {
    scope: GrandExposureClinic,
    receipts: [Option<GrandExposureReceipt>; 2],
}

/// Place the two original game probes and finite treatment supplies on the Grand medbay deck.
pub fn install_grand_exposure_clinic(
    world: &mut World,
    grid: EntityUid,
) -> Result<GrandExposureClinic, String> {
    let round =
        current_round(world).ok_or("Grand exposure clinic needs an active StationGrand round")?;
    if world.resource::<Clinic>().is_some() {
        return Err("Grand exposure clinic already installed".into());
    }
    for x in [26, 27, 28] {
        let cell = Vector2i::new(x, 41);
        if get_tile(world, grid, cell).is_none_or(|tile| tile.is_empty())
            || crucible_map::entities_on_tile(world, grid, cell)
                .into_iter()
                .any(|entity| world.has::<crucible_interaction::InteractionBlocker>(entity))
        {
            return Err(format!(
                "Grand exposure clinic site is unavailable at {cell:?}"
            ));
        }
    }
    let mut created = Vec::new();
    let installed = (|| {
        for site in &SITES {
            mount(
                world,
                &mut created,
                grid,
                site.source,
                site.source_position,
                true,
            )?;
            mount(
                world,
                &mut created,
                grid,
                site.syringe,
                site.syringe_position,
                false,
            )?;
        }
        Ok(GrandExposureClinic {
            sources: [created[0], created[2]],
            syringes: [created[1], created[3]],
            grid,
            round,
        })
    })();
    match installed {
        Ok(scope) => {
            world.insert_resource(Clinic {
                scope,
                receipts: [None; 2],
            });
            Ok(scope)
        }
        Err(error) => {
            for entity in created {
                world.delete(entity);
            }
            Err(error)
        }
    }
}

pub fn grand_exposure_receipts(world: &World) -> [Option<GrandExposureReceipt>; 2] {
    world
        .resource::<Clinic>()
        .map_or([None; 2], |clinic| clinic.receipts)
}

pub(crate) fn medication(
    world: &World,
    syringe: EntityUid,
    grid: EntityUid,
    round: u32,
) -> Option<Medicine> {
    let clinic = world.resource::<Clinic>()?;
    if clinic.scope.grid != grid || clinic.scope.round != round {
        return None;
    }
    let index = clinic
        .scope
        .syringes
        .iter()
        .position(|&issued| issued == syringe)?;
    let site = &SITES[index];
    (world.entity_meta(syringe)?.prototype() == Some(site.syringe)).then_some(site.medicine)
}

fn admits_exposure(
    world: &World,
    clinic: GrandExposureClinic,
    index: usize,
    body: EntityUid,
) -> bool {
    let site = &SITES[index];
    let source = clinic.sources[index];
    if world.terminating_or_deleted(source)
        || world.terminating_or_deleted(body)
        || world
            .get::<Vitals>(body)
            .is_none_or(|vitals| vitals.state() == VitalState::Dead)
    {
        return false;
    }
    let current_player = world
        .resource::<Players>()
        .and_then(|players| players.user_of(body).and_then(|user| players.session(user)))
        .is_some_and(|session| {
            session.status() == SessionStatus::InGame && session.entity() == Some(body)
        });
    let source_is_mounted = world.get::<Transform>(source).is_some_and(|pose| {
        pose.anchored()
            && pose.parent() == Some(clinic.grid)
            && pose.local_position() == site.source_position
    });
    current_player
        && source_is_mounted
        && world.entity_meta(source).and_then(|meta| meta.prototype()) == Some(site.source)
        && world.get::<Transform>(body).is_some_and(|pose| {
            pose.parent() == Some(clinic.grid)
                && (pose.local_position() - site.source_position).length_squared()
                    <= EXPOSURE_RANGE.powi(2)
        })
}

fn expose(
    world: &mut World,
    scope: GrandExposureClinic,
    index: usize,
    body: EntityUid,
) -> Option<()> {
    let damage_type = SITES[index].medicine.damage;
    let mut delta = DamageSpecifier::default();
    delta.set(damage_type, DamageAmount::from_raw(DAMAGE));
    let DamageOutcome::Changed(result) = apply_damage(world, body, delta).ok()? else {
        return None;
    };
    let amount = result.applied().amount(damage_type);
    if amount <= DamageAmount::ZERO {
        return None;
    }
    let receipt = GrandExposureReceipt {
        source: scope.sources[index],
        patient: body,
        damage_type,
        amount,
        tick: world.current_tick(),
    };
    let clinic = world.resource_mut::<Clinic>()?;
    if clinic.scope == scope {
        clinic.receipts[index] = Some(receipt);
    }
    Some(())
}

struct GrandExposureSystem;

impl System for GrandExposureSystem {
    fn update(&mut self, world: &mut World, _: f32) {
        let Some(clinic) = world.resource::<Clinic>() else {
            return;
        };
        if current_round(world) != Some(clinic.scope.round)
            || clinic.receipts.iter().all(Option::is_some)
        {
            return;
        }
        let scope = clinic.scope;
        let pending = clinic.receipts;
        let Some(players) = world.resource::<Players>() else {
            return;
        };
        let mut bodies: Vec<_> = players
            .sessions()
            .filter_map(|session| session.entity())
            .collect();
        bodies.sort_unstable();
        for (index, receipt) in pending.into_iter().enumerate() {
            if receipt.is_none()
                && let Some(&body) = bodies
                    .iter()
                    .find(|&&body| admits_exposure(world, scope, index, body))
            {
                let _ = expose(world, scope, index, body);
            }
        }
    }

    fn initialize(&mut self, init: &mut SystemInit<'_>) {
        init.subscribe_broadcast::<RoundRestartCleanup, _>(|world, _| {
            world.remove_resource::<Clinic>();
        });
    }
}

pub(crate) fn register(ctx: &mut RegisterContext<'_>) {
    ctx.system(GrandExposureSystem);
}
