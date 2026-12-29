use crucible_ai::AiFactions;
use crucible_ecs::{Component, EntityUid, System, SystemInit, Tick, World};
use crucible_ext::{RegisterContext, SpawnExt};
use crucible_interaction::{
    ACTION_INTERACT, ActionStage, Hands, InteractionKind, InteractionRequest, active_hand_item,
    check_actor_action, check_hand_interaction, check_reach,
};
use crucible_items::Item;
use crucible_loop::{
    CurrentRoundPhase, ObjectiveOutcome, RoundPhase, RoundRestartCleanup, TickPhase,
};
use crucible_map::{MapGrid, Transform, Vec2, anchor, entities_on_tile, get_tile, place};
use crucible_physics::ecs::Fixtures;
use crucible_replication::{
    ButtonState, InputCommandReceived, PresentationName, PrototypeOverride,
};
use crucible_roles::{
    AdmissionContext, Mind, ObserverActions, ParticipantAdmitted, PrivateRole,
    claim_observer_guest_body,
};
use crucible_rounds::{RoundObjectiveProvider, register_objective_provider};
use crucible_vitals::{VitalState, Vitals};

pub(crate) const PRESET: &str = "StationGrandDragon";
const ROLE: &str = "station-grand-dragon";
const CREW: &str = "station-grand-dragon.crew";
const DRAGON: &str = "CrucibleGrandSpaceDragon";
const CARP: &str = "CrucibleGrandRiftCarp";
const RIFT: &str = "CrucibleGrandDragonRift";
const OFFER: &str = "CrucibleGrandDragonOffer";
const PIKE: &str = "CrucibleGrandRiftPike";
const RANGE: f32 = 1.5;
const CADENCE: u32 = 30;
const LIMIT: u8 = 2;
const OFFER_AT: Vec2 = Vec2::new(105.5, 14.5);
const DRAGON_AT: Vec2 = Vec2::new(104.5, 14.5);
const PIKE_AT: Vec2 = Vec2::new(107.5, 14.5);
const RIFT_SITES: [(Vec2, Vec2); 2] = [
    (Vec2::new(103.5, 14.5), Vec2::new(102.5, 14.5)),
    (Vec2::new(108.5, 14.5), Vec2::new(109.5, 14.5)),
];

struct DragonBody;
impl Component for DragonBody {}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
enum RiftState {
    Dormant,
    Open { due: Tick, spawned: u8 },
    Sealed,
}

#[derive(Clone, Copy)]
struct Rift {
    anchor: EntityUid,
    at: Vec2,
    pad: Vec2,
    state: RiftState,
}

struct Encounter {
    round: u32,
    grid: EntityUid,
    dragon: EntityUid,
    offer: EntityUid,
    pike: EntityUid,
    rifts: [Rift; 2],
    owned: Vec<EntityUid>,
    mind: Option<EntityUid>,
    claiming: bool,
}

fn floor(world: &World, grid: EntityUid, point: Vec2) -> bool {
    get_tile(world, grid, MapGrid::tile_indices(point)).is_some_and(|tile| !tile.is_empty())
}

fn vacant(world: &World, grid: EntityUid, point: Vec2) -> bool {
    floor(world, grid, point)
        && !entities_on_tile(world, grid, MapGrid::tile_indices(point))
            .into_iter()
            .any(|uid| world.has::<Fixtures>(uid) || world.has::<Item>(uid))
}

fn place_prototype(
    world: &mut World,
    owned: &mut Vec<EntityUid>,
    id: &str,
    grid: EntityUid,
    point: Vec2,
    mounted: bool,
) -> Result<EntityUid, String> {
    let uid = world
        .spawn_prototype(id)
        .map_err(|error| error.to_string())?;
    owned.push(uid);
    place(world, uid, Some(grid), point, 0.0).map_err(|error| error.to_string())?;
    if mounted {
        anchor(world, uid).map_err(|error| error.to_string())?;
    }
    Ok(uid)
}

pub(crate) fn install(world: &mut World, grid: EntityUid, round: u32) -> Result<(), String> {
    if world.resource::<Encounter>().is_some()
        || [OFFER_AT, DRAGON_AT, PIKE_AT]
            .into_iter()
            .chain(
                RIFT_SITES
                    .into_iter()
                    .flat_map(|(anchor, pad)| [anchor, pad]),
            )
            .any(|point| !vacant(world, grid, point))
    {
        return Err("Grand Dragon requires its original clear Arrivals deck".into());
    }
    let mut owned = Vec::new();
    let result = (|| {
        let dragon = place_prototype(world, &mut owned, DRAGON, grid, DRAGON_AT, false)?;
        world
            .add_component(dragon, DragonBody)
            .map_err(|error| error.to_string())?;
        let pike = place_prototype(world, &mut owned, PIKE, grid, PIKE_AT, false)?;
        let offer = place_prototype(world, &mut owned, OFFER, grid, OFFER_AT, true)?;
        world
            .add_component(offer, PrototypeOverride(Some("SignalButton".into())))
            .map_err(|error| error.to_string())?;
        let mut rifts = Vec::new();
        for (at, pad) in RIFT_SITES {
            let anchor = place_prototype(world, &mut owned, RIFT, grid, at, true)?;
            world
                .add_component(anchor, PrototypeOverride(Some("SignalButton".into())))
                .map_err(|error| error.to_string())?;
            world
                .add_component(anchor, PresentationName("dormant carp rift anchor".into()))
                .map_err(|error| error.to_string())?;
            rifts.push(Rift {
                anchor,
                at,
                pad,
                state: RiftState::Dormant,
            });
        }
        let rifts = rifts
            .try_into()
            .map_err(|_| "Grand Dragon requires exactly two rifts")?;
        end_round_by(world, round, crew_victory)?;
        register_objective_provider(world, round, CREW, Results)?;
        Ok((dragon, pike, offer, rifts))
    })();
    match result {
        Ok((dragon, pike, offer, rifts)) => {
            world.insert_resource(Encounter {
                round,
                grid,
                dragon,
                offer,
                pike,
                rifts,
                owned,
                mind: None,
                claiming: false,
            });
            Ok(())
        }
        Err(error) => {
            for uid in owned.into_iter().rev() {
                world.delete(uid);
            }
            Err(error)
        }
    }
}

fn current(world: &World, phase: RoundPhase) -> Option<&Encounter> {
    let encounter = world.resource::<Encounter>()?;
    let active = world.resource::<CurrentRoundPhase>()?;
    (active_mode(world) == Some(PRESET)
        && active.phase == phase
        && active.round == encounter.round)
        .then_some(encounter)
}

fn alive(world: &World, body: EntityUid) -> bool {
    !world.terminating_or_deleted(body)
        && world
            .get::<Vitals>(body)
            .is_some_and(|status| status.state() == VitalState::Alive)
}

fn mounted(world: &World, grid: EntityUid, uid: EntityUid, at: Vec2) -> bool {
    !world.terminating_or_deleted(uid)
        && floor(world, grid, at)
        && world.get::<Transform>(uid).is_some_and(|pose| {
            pose.parent() == Some(grid) && pose.anchored() && pose.local_position() == at
        })
}

fn bound_use(world: &World, input: &InputCommandReceived) -> Option<(Origin, EntityUid)> {
    if input.function.as_ref() != "Use"
        || input.state != ButtonState::Down
        || !device_use_tick_is_current(world.current_tick(), input.client_tick)
    {
        return None;
    }
    Some((input.origin?, world.entity_by_net(input.target?)?))
}

fn claim(world: &mut World, observer: EntityUid, input: &InputCommandReceived) -> Option<()> {
    let (origin, target) = bound_use(world, input)?;
    let user = bound_owner(world, observer, origin)?.clone();
    let encounter = current(world, RoundPhase::InRound)?;
    let (dragon, offer, grid) = (encounter.dragon, encounter.offer, encounter.grid);
    if encounter.mind.is_some()
        || encounter.claiming
        || target != offer
        || !alive(world, dragon)
        || !hidden_role_permitted(world, &user)
        || world.get::<Transform>(observer)?.grid_uid() != Some(grid)
        || !mounted(world, grid, offer, OFFER_AT)
        || world.get::<Transform>(dragon)?.parent() != Some(grid)
    {
        return None;
    }
    let context = AdmissionContext::capture(world, &user, origin.0).ok()?;
    check_reach(
        world,
        InteractionRequest {
            actor: observer,
            target: offer,
            kind: InteractionKind::Hand,
            range: RANGE,
        },
    )
    .ok()?;
    world.resource_mut::<Encounter>()?.claiming = true;
    let assignment = PrivateRole {
        id: ROLE.into(),
        briefing: "Open the two carp rifts in Arrivals.".into(),
        objectives: vec!["Keep a carp rift open or survive the crew's response.".into()],
    };
    let result = claim_observer_guest_body(world, &context, observer, dragon, assignment);
    let state = world.resource_mut::<Encounter>()?;
    state.claiming = false;
    state.mind = Some(result.ok()?.mind);
    world.delete(offer);
    Some(())
}

fn crew_owner(world: &World, actor: EntityUid, origin: Origin, round: u32) -> bool {
    let Some(user) = bound_owner(world, actor, origin) else {
        return false;
    };
    world
        .query::<Mind>()
        .into_snapshot()
        .into_iter()
        .any(|uid| {
            world.get::<Mind>(uid).is_some_and(|mind| {
                mind.round() == round
                    && mind.user() == user
                    && mind.body() == actor
                    && mind.public_role().is_some()
            })
        })
}

fn set_rift(world: &mut World, index: usize, state: RiftState, label: &str) -> Option<()> {
    let rift = &mut world.resource_mut::<Encounter>()?.rifts[index];
    rift.state = state;
    let target = rift.anchor;
    if let Some(name) = world.get_mut::<PresentationName>(target) {
        name.0 = label.into();
        world.dirty::<PresentationName>(target);
    }
    Some(())
}

fn interact(world: &mut World, actor: EntityUid, input: &InputCommandReceived) -> Option<()> {
    let (origin, target) = bound_use(world, input)?;
    let user = bound_owner(world, actor, origin)?.clone();
    let run = current(world, RoundPhase::InRound)?;
    let index = run.rifts.iter().position(|rift| rift.anchor == target)?;
    let (grid, previous, pike, round) = (run.grid, run.rifts[index], run.pike, run.round);
    if !alive(world, actor)
        || !mounted(world, grid, target, previous.at)
        || world.get::<Transform>(actor)?.grid_uid() != Some(grid)
    {
        return None;
    }
    let is_dragon = actor == run.dragon
        && run
            .mind
            .and_then(|uid| world.get::<Mind>(uid))
            .is_some_and(|mind| {
                mind.body() == actor && mind.user() == &user && mind.private_role(ROLE).is_some()
            });
    let (next, label, request) = if is_dragon && previous.state == RiftState::Dormant {
        let due = Tick(world.current_tick().0.checked_add(CADENCE)?);
        (
            RiftState::Open { due, spawned: 0 },
            "open carp rift",
            InteractionRequest {
                actor,
                target,
                kind: InteractionKind::Hand,
                range: RANGE,
            },
        )
    } else if matches!(previous.state, RiftState::Open { .. })
        && active_hand_item(world, actor) == Ok(Some(pike))
        && crew_owner(world, actor, origin, round)
    {
        (
            RiftState::Sealed,
            "sealed carp rift",
            InteractionRequest {
                actor,
                target,
                kind: InteractionKind::Using { used: pike },
                range: RANGE,
            },
        )
    } else {
        return None;
    };
    if is_dragon {
        check_actor_action(world, actor, ACTION_INTERACT, ActionStage::Start).ok()?;
    } else {
        check_hand_interaction(world, request).ok()?;
    }
    if bound_owner(world, actor, origin) != Some(&user)
        || !alive(world, actor)
        || current(world, RoundPhase::InRound)?.rifts[index].state != previous.state
        || !mounted(world, grid, target, previous.at)
        || check_reach(world, request).is_err()
        || (!is_dragon && active_hand_item(world, actor) != Ok(Some(pike)))
    {
        return None;
    }
    set_rift(world, index, next, label)
}

fn spawn_carp(world: &mut World, index: usize) -> Option<()> {
    let run = current(world, RoundPhase::InRound)?;
    let (grid, rift) = (run.grid, run.rifts[index]);
    let RiftState::Open { due, spawned } = rift.state else {
        return None;
    };
    if world.current_tick() < due
        || spawned >= LIMIT
        || !mounted(world, grid, rift.anchor, rift.at)
        || !vacant(world, grid, rift.pad)
    {
        return None;
    }
    let due = Tick(world.current_tick().0.checked_add(CADENCE)?);
    let carp = world.spawn_prototype(CARP).ok()?;
    if place(world, carp, Some(grid), rift.pad, 0.0).is_err()
        || current(world, RoundPhase::InRound)
            .is_none_or(|run| run.rifts[index].state != rift.state)
    {
        world.delete(carp);
        return None;
    }
    let run = world.resource_mut::<Encounter>()?;
    run.owned.push(carp);
    run.rifts[index].state = RiftState::Open {
        due,
        spawned: spawned + 1,
    };
    tracing::info!(?carp, anchor = ?rift.anchor, tick = world.current_tick().0, "Rift carp arrived");
    Some(())
}

fn crew_won(world: &World, run: &Encounter) -> bool {
    run.mind.is_some()
        && world
            .get::<Vitals>(run.dragon)
            .is_some_and(|status| status.state() == VitalState::Dead)
        && run
            .rifts
            .iter()
            .all(|rift| !matches!(rift.state, RiftState::Open { .. }))
}

fn crew_victory(world: &World) -> Option<&'static str> {
    let run = current(world, RoundPhase::InRound)?;
    if !crew_won(world, run) {
        return None;
    }
    if run.rifts.iter().any(|rift| rift.state == RiftState::Sealed) {
        Some("The crew defeated the space dragon and sealed every opened rift.")
    } else {
        Some("The crew defeated the space dragon before it opened a rift.")
    }
}

struct Results;
impl RoundObjectiveProvider for Results {
    fn objectives(&self, world: &World) -> Vec<ObjectiveOutcome> {
        current(world, RoundPhase::PostRound)
            .map(|run| outcome(world, run))
            .into_iter()
            .collect()
    }
}

fn outcome(world: &World, run: &Encounter) -> ObjectiveOutcome {
        ObjectiveOutcome {
            player: None,
            objective: CREW.into(),
            completed: crew_won(world, run),
            private_role_name: None,
            description: Some("Defeat the dragon and seal any rift it opens.".into()),
        }
}

struct GrandDragon;
impl System for GrandDragon {
    fn initialize(&mut self, init: &mut SystemInit<'_>) {
        init.subscribe::<ObserverActions, InputCommandReceived, _>(|world, actor, input| {
            claim(world, actor, input);
        });
        init.subscribe::<DragonBody, InputCommandReceived, _>(|world, actor, input| {
            interact(world, actor, input);
        });
        init.subscribe::<Hands, InputCommandReceived, _>(|world, actor, input| {
            interact(world, actor, input);
        });
        init.subscribe_broadcast::<ParticipantAdmitted, _>(|world, event| {
            let crew = event.admission.body;
            if active_mode(world) == Some(PRESET)
                && event.admission.public_role.is_some()
                && !world.has::<AiFactions>(crew)
                && let Ok(faction) =
                    AiFactions::new([CREW_FACTION.into()])
            {
                let _ = world.add_component(crew, faction);
            }
        });
        init.subscribe_broadcast::<RoundRestartCleanup, _>(|world, event| {
            if world
                .resource::<Encounter>()
                .is_some_and(|run| run.round == event.round)
                && let Some(run) = world.remove_resource::<Encounter>()
            {
                for uid in run.owned.into_iter().rev() {
                    world.delete(uid);
                }
            }
        });
    }
}

pub(crate) fn register(ctx: &mut RegisterContext<'_>) {
    ctx.system(GrandDragon).tick_phase(
        TickPhase::PostPhysics,
        "station.grand_dragon_rifts",
        |world, _| {
            for index in 0..RIFT_SITES.len() {
                spawn_carp(world, index);
            }
        },
    );
}
