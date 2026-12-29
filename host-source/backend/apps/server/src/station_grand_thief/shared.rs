use std::collections::BTreeMap;

use crucible_combat::ACTION_ATTACK;
use crucible_ecs::{Cancellable, EntityUid, System, SystemInit, World};
use crucible_ext::{RegisterContext, SpawnExt};
use crucible_interaction::{
    ActionEligibility, Hands, InteractionKind, InteractionRequest, active_hand_item,
    check_hand_interaction, check_reach,
};
use crucible_items::{EquipmentLocation, equipment_location, item_location, move_to_slot};
use crucible_loop::{
    CurrentRoundPhase, ObjectiveOutcome, RoundPhase, RoundRestartCleanup, RoundStarted, TickPhase,
};
use crucible_map::{MapGrid, Transform, Vec2, Vector2i, anchor, get_tile, place, set_parent_with};
use crucible_players::{NetUserId, Players};
use crucible_replication::{ButtonState, InputCommandReceived};
use crucible_roles::{
    AdmissionContext, Mind, PrivateRole, bound_input_owner, grant_private_role, is_authoritative,
};
use crucible_rounds::{
    RoundObjectiveProvider, evacuation_snapshot, record_objective,
    register_objective_provider,
};
use crucible_vitals::{VitalState, Vitals};

use super::station_device_input::Origin;

pub(crate) const PRESET: &str = "StationGrandThief";
const ROLE: &str = "station-grand-collection-thief";
const CREW: usize = 20;
const RANGE: f32 = 1.5;
const EXHIBIT: Vector2i = Vector2i::new(18, 28);
const EXTRACT: Vector2i = Vector2i::new(14, 28);
const SLOT: &str = "collection";
const MEDAL: &str = "CrucibleStationHistoryMedal";
const BEACON: &str = "CrucibleThiefExtractionBeacon";
const GOAL: &str = "Recover the station's original founding medal through your extraction beacon.";

#[derive(Clone, Copy, PartialEq, Eq)]
struct Exhibit {
    /// The display and the place for the beacon.
    cells: [Vector2i; 2],
    round: u32,
    map: EntityUid,
    grid: EntityUid,
    case: EntityUid,
    medal: EntityUid,
}

struct Thief {
    user: NetUserId,
    mind: EntityUid,
    beacon: EntityUid,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Recovery {
    Displayed,
    Stolen,
    Extracted,
}

struct Scene {
    exhibit: Exhibit,
    tried_assignment: bool,
    thief: Option<Thief>,
    transferring: bool,
    recovery: Recovery,
}

fn center(cell: Vector2i) -> Vec2 {
    Vec2::new(cell.x as f32 + 0.5, cell.y as f32 + 0.5)
}

fn briefing(cells: [Vector2i; 2]) -> String {
    let [display, extract] = cells;
    format!(
        "You are a thief. Drop your beacon on the corridor floor at {}, {}. Take the original founding medal from the display at {}, {} and use your beacon with the medal in hand.",
        extract.x, extract.y, display.x, display.y
    )
}

pub(crate) fn install(
    world: &mut World,
    map: EntityUid,
    grid: EntityUid,
    round: u32,
) -> Result<(), String> {
    let cells = thief_cells(world).unwrap_or([EXHIBIT, EXTRACT]);
    if cells
        .iter()
        .any(|&cell| get_tile(world, grid, cell).is_none_or(|tile| tile.is_empty()))
    {
        return Err("Grand collection and beacon require existing supported floor".into());
    }
    let case = world
        .spawn_prototype("CrucibleThiefExhibit")
        .map_err(|error| error.to_string())?;
    let mut created = vec![case];
    let result = (|| {
        place(world, case, Some(grid), center(cells[0]), 0.0)
            .map_err(|error| error.to_string())?;
        anchor(world, case).map_err(|error| error.to_string())?;
        let medal = world
            .spawn_prototype(MEDAL)
            .map_err(|error| error.to_string())?;
        created.push(medal);
        place(world, medal, Some(case), Vec2::ZERO, 0.0).map_err(|error| error.to_string())?;
        move_to_slot(world, medal, None, case, SLOT).map_err(|error| error.to_string())?;
        register_objective_provider(world, round, ROLE, ThiefOutcome).map_err(str::to_owned)?;
        Ok(Exhibit {
            cells,
            round,
            map,
            grid,
            case,
            medal,
        })
    })();
    match result {
        Ok(exhibit) => {
            world.insert_resource(Scene {
                exhibit,
                tried_assignment: false,
                thief: None,
                transferring: false,
                recovery: Recovery::Displayed,
            });
            Ok(())
        }
        Err(error) => {
            for entity in created.into_iter().rev() {
                world.delete(entity);
            }
            Err(error)
        }
    }
}

fn scene(world: &World) -> Option<&Scene> {
    let phase = world.resource::<CurrentRoundPhase>()?;
    let state = world.resource::<Scene>()?;
    (phase.round == state.exhibit.round && active_mode(world) == Some(PRESET)).then_some(state)
}

fn living_on_grid(world: &World, body: EntityUid, grid: EntityUid) -> bool {
    !world.terminating_or_deleted(body)
        && world.get::<Transform>(body).and_then(Transform::grid_uid) == Some(grid)
        && world
            .get::<Vitals>(body)
            .is_some_and(|vitals| vitals.state() == VitalState::Alive)
}

fn choose(world: &World, scene: Exhibit) -> Option<(EntityUid, EntityUid, AdmissionContext)> {
    let players = world.resource::<Players>()?;
    let eligible: BTreeMap<_, _> = world
        .query::<Mind>()
        .into_snapshot()
        .into_iter()
        .filter_map(|uid| {
            let mind = world.get::<Mind>(uid)?;
            if mind.round() != scene.round
                || mind.hub() != scene.map
                || mind.public_role().is_none()
                || !living_on_grid(world, mind.body(), scene.grid)
                || world.terminating_or_deleted(uid)
            {
                return None;
            }
            let connection = players.session(mind.user())?.connection();
            let context = AdmissionContext::capture(world, mind.user(), connection).ok()?;
            is_authoritative(world, &context, mind.body())
                .then(|| (mind.user().clone(), (uid, mind.body(), context)))
        })
        .collect();
    if eligible.len() < least_crew(world, CREW) {
        return None;
    }
    eligible
        .into_iter()
        .find_map(|(user, (mind, body, context))| {
            (consented_connection(world, &user, scene.round)
                == Some(context.connection)
                && hidden_role_permitted(world, &user)
                && active_hand_item(world, body) == Ok(None))
            .then_some((mind, body, context))
        })
}

fn assign(world: &mut World, start: &RoundStarted) -> Option<()> {
    let scene = scene(world)
        .filter(|scene| !scene.tried_assignment && scene.exhibit.round == start.round)?
        .exhibit;
    world.resource_mut::<Scene>()?.tried_assignment = true;
    let (mind, actor, context) = choose(world, scene)?;
    let hand = world.get::<Hands>(actor)?.active_slot().to_owned();
    let beacon = world.spawn_prototype(BEACON).ok()?;
    let briefing = briefing(scene.cells);
    let assignment = PrivateRole {
        id: ROLE.into(),
        briefing: briefing.clone(),
        objectives: vec![GOAL.into()],
    };
    if place(world, beacon, Some(actor), Vec2::ZERO, 0.0).is_err()
        || move_to_slot(world, beacon, None, actor, &hand).is_err()
        || grant_private_role(world, &context, assignment).is_err()
    {
        world.delete(beacon);
        return None;
    }
    world.dirty::<Hands>(actor);
    world.resource_mut::<Scene>()?.thief = Some(Thief {
        user: context.user,
        mind,
        beacon,
    });
    feedback(world, actor, briefing);
    Some(())
}

fn assigned_body(world: &World, actor: EntityUid) -> Option<&Thief> {
    let stage = scene(world)?;
    let thief = stage.thief.as_ref()?;
    let mind = world.get::<Mind>(thief.mind)?;
    (mind.body() == actor
        && mind.round() == stage.exhibit.round
        && mind.user() == &thief.user
        && mind.private_role(ROLE).is_some())
    .then_some(thief)
}

#[derive(Clone, PartialEq, Eq)]
struct Transfer {
    exhibit: Exhibit,
    from: EquipmentLocation,
    to: EquipmentLocation,
    recovery: Recovery,
}

fn authorize(
    world: &World,
    actor: EntityUid,
    target: EntityUid,
    origin: Origin,
) -> Option<Transfer> {
    let stage = scene(world)?;
    let thief = assigned_body(world, actor)?;
    let exhibit = stage.exhibit;
    if stage.transferring
        || bound_input_owner(world, actor, origin) != Some(&thief.user)
        || !living_on_grid(world, actor, exhibit.grid)
        || world.terminating_or_deleted(target)
        || world.terminating_or_deleted(exhibit.medal)
    {
        return None;
    }
    let hand = EquipmentLocation {
        owner: actor,
        slot: world.get::<Hands>(actor)?.active_slot().to_owned(),
    };
    let stored = |owner| EquipmentLocation {
        owner,
        slot: SLOT.to_owned(),
    };
    let held = active_hand_item(world, actor).ok()?;
    let pose = world.get::<Transform>(target)?;
    if pose.parent() != Some(exhibit.grid) {
        return None;
    }
    let (from, to, recovery) = match stage.recovery {
        Recovery::Displayed
            if target == exhibit.case
                && held.is_none()
                && pose.anchored()
                && pose.local_position() == center(exhibit.cells[0]) =>
        {
            (stored(exhibit.case), hand, Recovery::Stolen)
        }
        Recovery::Stolen
            if target == thief.beacon
                && held == Some(exhibit.medal)
                && item_location(world, target).is_none()
                && !pose.anchored()
                && MapGrid::tile_indices(pose.local_position()) == exhibit.cells[1]
                && get_tile(world, exhibit.grid, exhibit.cells[1])
                    .is_some_and(|tile| !tile.is_empty()) =>
        {
            (hand, stored(thief.beacon), Recovery::Extracted)
        }
        _ => return None,
    };
    if equipment_location(world, exhibit.medal) != Some(&from)
        || world.get::<Transform>(exhibit.medal)?.parent() != Some(from.owner)
    {
        return None;
    }
    Some(Transfer {
        exhibit,
        from,
        to,
        recovery,
    })
}

fn use_target(world: &mut World, actor: EntityUid, input: &InputCommandReceived) -> Option<()> {
    if input.function.as_ref() != "Use" || input.state != ButtonState::Down {
        return None;
    }
    let origin = input.origin?;
    let target = world.entity_by_net(input.target?)?;
    let transfer = authorize(world, actor, target, origin)?;
    let kind = match transfer.recovery {
        Recovery::Stolen => InteractionKind::Hand,
        Recovery::Extracted => InteractionKind::Using {
            used: transfer.exhibit.medal,
        },
        Recovery::Displayed => return None,
    };
    let request = InteractionRequest {
        actor,
        target,
        kind,
        range: RANGE,
    };
    check_hand_interaction(world, request).ok()?;
    if authorize(world, actor, target, origin).as_ref() != Some(&transfer)
        || check_reach(world, request).is_err()
    {
        return None;
    }
    world.resource_mut::<Scene>()?.transferring = true;
    let item = transfer.exhibit.medal;
    let moved = move_to_slot(
        world,
        item,
        Some(&transfer.from),
        transfer.to.owner,
        &transfer.to.slot,
    )
    .is_ok();
    let placed = moved && set_parent_with(world, item, transfer.to.owner, Vec2::ZERO, 0.0).is_ok();
    // The ordinary pickup subscriber also receives Use. Once filled, the beacon stays deployed.
    let committed =
        placed && (transfer.recovery != Recovery::Extracted || anchor(world, target).is_ok());
    if placed
        && !committed
        && let Err(error) = set_parent_with(world, item, transfer.from.owner, Vec2::ZERO, 0.0)
    {
        tracing::error!(%error, ?item, "collection transform rollback failed");
    }
    if moved
        && !committed
        && let Err(error) = move_to_slot(
            world,
            item,
            Some(&transfer.to),
            transfer.from.owner,
            &transfer.from.slot,
        )
    {
        tracing::error!(%error, ?item, "collection transfer rollback failed");
    }
    let state = world.resource_mut::<Scene>()?;
    state.transferring = false;
    if !committed {
        return None;
    }
    state.recovery = transfer.recovery;
    world.dirty::<Hands>(actor);
    let message = if transfer.recovery == Recovery::Stolen {
        "You quietly take the original founding medal."
    } else {
        "The beacon has secured the original founding medal."
    };
    feedback(world, actor, message);
    Some(())
}

fn outcome(world: &World) -> Option<ObjectiveOutcome> {
    let scene = scene(world)?;
    let thief = scene.thief.as_ref()?;
    Some(ObjectiveOutcome {
        player: Some(thief.user.clone()),
        objective: ROLE.into(),
        completed: scene.recovery == Recovery::Extracted,
        private_role_name: Some("thief".into()),
        description: Some(GOAL.into()),
    })
}

struct ThiefOutcome;
impl RoundObjectiveProvider for ThiefOutcome {
    fn objectives(&self, world: &World) -> Vec<ObjectiveOutcome> {
        outcome(world).into_iter().collect()
    }
}

fn snapshot_outcome(world: &mut World, _: f32) {
    if let Some(snapshot) = evacuation_snapshot(world)
        && snapshot.tick == world.current_tick()
        && let Some(outcome) = outcome(world)
    {
        let round = snapshot.round;
        if let Err(error) = record_objective(world, round, ROLE, outcome) {
            tracing::warn!(round, %error, "could not record thief objective");
        }
    }
}

struct GrandThief;
impl System for GrandThief {
    fn initialize(&mut self, init: &mut SystemInit<'_>) {
        init.subscribe_broadcast::<RoundStarted, _>(|world, event| {
            assign(world, event);
        });
        init.subscribe::<Hands, InputCommandReceived, _>(|world, actor, input| {
            use_target(world, actor, input);
        });
        init.subscribe::<Hands, ActionEligibility, _>(|world, actor, attempt| {
            if attempt.action() == ACTION_ATTACK
                && assigned_body(world, actor).is_some()
                && world
                    .resource::<CurrentRoundPhase>()
                    .is_some_and(|state| state.phase == RoundPhase::InRound)
            {
                attempt.cancel();
            }
        });
        init.subscribe_broadcast::<RoundRestartCleanup, _>(|world, event| {
            if world
                .resource::<Scene>()
                .is_some_and(|state| state.exhibit.round == event.round)
            {
                world.remove_resource::<Scene>();
            }
        });
    }
}

pub(crate) fn register(ctx: &mut RegisterContext<'_>) {
    ctx.system(GrandThief).tick_phase(
        TickPhase::PostPhysics,
        "station.grand_thief_objective",
        snapshot_outcome,
    );
}
