use std::collections::{BTreeMap, BTreeSet};

use crucible_ecs::{EntityUid, System, SystemInit, World};
use crucible_ext::RegisterContext;
use crucible_interaction::{
    Hands, InteractionKind, InteractionRequest, active_hand_item, check_hand_interaction,
    check_reach,
};
use crucible_items::Item;
use crucible_loop::{
    CurrentRoundPhase, ObjectiveOutcome, RoundPhase, RoundRestartCleanup, TickPhase,
};
use crucible_map::{TileDefinitions, Vec2, Vector2i, entities_on_tile, get_tile};
use crucible_physics::ecs::Fixtures;
use crucible_replication::{
    ButtonState, InputCommandReceived, PresentationName, PrototypeOverride,
};
use crucible_roles::{ParticipantAdmitted, RoleError, revoke_private_role};
use crucible_rounds::{RoundObjectiveProvider, register_objective_provider};
use crucible_vitals::{VitalState, VitalStateChanged, Vitals};

use crucible_combat::restraints_of;
use crucible_roles::bound_input_owner as bound_owner;

pub(crate) const PRESET: &str = "StationGrandRevolution";
const REVOLUTION_WINS: &str = "Revolution victory";
const CREW_WINS: &str = "Crew victory";
// The native Flash advertises limited charges; the recruitment tool has no charge state.
const FLASH_PRESENTATION: &str = "ProximitySensor";
const FLASH_NAME: &str = "Recruitment flash";
const FLASH_CELL: Vector2i = Vector2i::new(13, 26);
const CUFFS: &str = "Handcuffs";
const CUFFS_CELL: Vector2i = Vector2i::new(13, 29);
const BATON: &str = "Stunbaton";
const BATON_CELL: Vector2i = Vector2i::new(15, 27);

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
enum Winner {
    Revolution,
    Crew,
}

struct Revolution {
    number: u32,
    grid: EntityUid,
    flash: EntityUid,
    #[allow(dead_code)] // read by the server build of this file, not by ext-station
    baton: EntityUid,
    crew: BTreeMap<EntityUid, EntityUid>,
    command: BTreeSet<EntityUid>,
    leaders: BTreeSet<EntityUid>,
    members: BTreeMap<EntityUid, EntityUid>,
    dead: BTreeSet<EntityUid>,
    winner: Option<Winner>,
}

pub(crate) fn install(world: &mut World, grid: EntityUid, number: u32) -> Result<(), String> {
    let steel = world
        .resource::<TileDefinitions>()
        .and_then(|tiles| tiles.id("FloorSteel"))
        .ok_or("Grand Revolution needs FloorSteel")?;
    let cells = revolution_cells(world).unwrap_or([FLASH_CELL, CUFFS_CELL, BATON_CELL]);
    for cell in cells {
        if get_tile(world, grid, cell).is_none_or(|tile| tile.type_id != steel)
            || entities_on_tile(world, grid, cell)
                .into_iter()
                .any(|entity| world.has::<Fixtures>(entity) || world.has::<Item>(entity))
        {
            return Err(format!(
                "Grand Revolution needs a clear deck tile at {cell:?}"
            ));
        }
    }
    let mut mounted = Vec::new();
    let result = (|| {
        for (prototype, cell) in [FLASH, CUFFS, BATON].into_iter().zip(cells) {
            let center = Vec2::new(cell.x as f32 + 0.5, cell.y as f32 + 0.5);
            mount(world, &mut mounted, grid, prototype, center, false)?;
        }
        world
            .add_component(
                mounted[0],
                PrototypeOverride(Some(FLASH_PRESENTATION.into())),
            )
            .map_err(|error| format!("Grand Revolution flash presentation failed: {error:?}"))?;
        world
            .add_component(mounted[0], PresentationName(FLASH_NAME.into()))
            .map_err(|error| format!("Grand Revolution flash name failed: {error:?}"))?;
        end_round_by(world, number, completion)?;
        register_objective_provider(world, number, "station.revolution", Results)?;
        Ok(())
    })();
    if let Err(error) = result {
        for entity in mounted {
            world.delete(entity);
        }
        return Err(error);
    }
    world.insert_resource(Revolution {
        number,
        grid,
        flash: mounted[0],
        baton: mounted[2],
        crew: BTreeMap::new(),
        command: BTreeSet::new(),
        leaders: BTreeSet::new(),
        members: BTreeMap::new(),
        dead: BTreeSet::new(),
        winner: None,
    });
    Ok(())
}

fn current(world: &World, phase: RoundPhase) -> Option<&Revolution> {
    let revolution = world.resource::<Revolution>()?;
    let info = world.resource::<CurrentRoundPhase>()?;
    (info.phase == phase && info.round == revolution.number && active_mode(world) == Some(PRESET))
        .then_some(revolution)
}

fn is_command(role: &str) -> bool {
    matches!(
        role,
        "Captain"
            | "HeadOfPersonnel"
            | "HeadOfSecurity"
            | "ChiefEngineer"
            | "ChiefMedicalOfficer"
            | "ResearchDirector"
            | "Quartermaster"
    )
}

fn admit(world: &mut World, event: &ParticipantAdmitted) -> Option<()> {
    let route = world.resource::<Revolution>()?;
    let actor = event.admission.body;
    let job = event.admission.public_role.as_deref()?;
    if route.number != event.context.round
        || route.winner.is_some()
        || active_mode(world) != Some(PRESET)
    {
        return None;
    }
    let leader = leads_revolution(world, &event.context, job, route.leaders.len())
        && assign(world, actor, &event.context, Revolutionary::Recruiter).is_some();
    let route = world.resource_mut::<Revolution>()?;
    route.crew.insert(actor, event.admission.mind);
    if leader {
        route.leaders.insert(actor);
    }
    if is_command(job) {
        route.command.insert(actor);
    }
    Some(())
}

fn use_flash(world: &mut World, actor: EntityUid, input: &InputCommandReceived) -> Option<()> {
    if input.function.as_ref() != "Use" || input.state != ButtonState::Down {
        return None;
    }
    let origin = input.origin?;
    let user = bound_owner(world, actor, origin)?.clone();
    let route = current(world, RoundPhase::InRound)?;
    let (number, grid, flash) = (route.number, route.grid, route.flash);
    let target = world.entity_by_net(input.target?)?;
    let mind = *route.crew.get(&target)?;
    if route.winner.is_some()
        || !route.leaders.contains(&actor)
        || active_hand_item(world, actor).ok()? != Some(flash)
        || target == actor
    {
        return None;
    }
    let request = InteractionRequest {
        actor,
        target,
        kind: InteractionKind::Using { used: flash },
        range: 2.0,
    };
    check_hand_interaction(world, request).ok()?;
    let route = current(world, RoundPhase::InRound)?;
    if route.number != number
        || route.flash != flash
        || route.winner.is_some()
        || route.crew.get(&target) != Some(&mind)
        || !route.leaders.contains(&actor)
        || bound_owner(world, actor, origin) != Some(&user)
        || active_hand_item(world, actor).ok()? != Some(flash)
        || check_reach(world, request).is_err()
    {
        return None;
    }
    round_crew(world, grid, number, actor)?;
    let target_context = round_crew(world, grid, number, target)?;
    if matches!(
        recruit(world, target, user, &target_context)?,
        Recruitment::Joined
    ) {
        world
            .resource_mut::<Revolution>()?
            .members
            .insert(target, mind);
    }
    Some(())
}

fn defeat(world: &mut World, body: EntityUid, event: &mut VitalStateChanged) {
    if current(world, RoundPhase::InRound).is_none() {
        return;
    }
    let Some(route) = world.resource_mut::<Revolution>() else {
        return;
    };
    if route.crew.contains_key(&body) && route.winner.is_none() {
        if event.current == VitalState::Dead {
            route.dead.insert(body);
        } else {
            route.dead.remove(&body);
        }
    }
}

fn choose_winner(world: &World, route: &Revolution) -> Option<Winner> {
    if route.command.is_empty() || route.leaders.is_empty() {
        return None;
    }
    if route.leaders.is_subset(&route.dead) {
        return Some(Winner::Crew);
    }
    if !route.members.is_empty()
        && route.command.iter().all(|&head| {
            route.dead.contains(&head)
                || restraints_of(world, head)
                    .is_some_and(|cuffs| !world.terminating_or_deleted(cuffs))
        })
    {
        return Some(Winner::Revolution);
    }
    None
}

fn update(world: &mut World) {
    let Some(route) = current(world, RoundPhase::InRound).filter(|route| route.winner.is_none())
    else {
        return;
    };
    let Some(winner) = choose_winner(world, route) else {
        return;
    };
    if winner == Winner::Crew {
        let round = route.number;
        let members: Vec<_> = route
            .members
            .iter()
            .map(|(&actor, &mind)| (actor, mind))
            .collect();
        for (body, mind) in members {
            match revoke_private_role(world, round, mind, MEMBER_ID) {
                Ok(_) | Err(RoleError::MissingAssignment) => {
                    world.remove_component::<Revolutionary>(body);
                }
                Err(error) => {
                    tracing::warn!(%error, ?mind, "Grand Revolution could not revoke a stale assignment");
                    return;
                }
            }
        }
    }
    let route = world
        .resource_mut::<Revolution>()
        .expect("current Revolution state");
    if winner == Winner::Crew {
        route.members.clear();
    }
    route.winner = Some(winner);
}

fn completion(world: &World) -> Option<&'static str> {
    match current(world, RoundPhase::InRound)?.winner? {
        Winner::Revolution => Some(REVOLUTION_WINS),
        Winner::Crew => Some(CREW_WINS),
    }
}

struct Results;

impl RoundObjectiveProvider for Results {
    fn objectives(&self, world: &World) -> Vec<ObjectiveOutcome> {
        current(world, RoundPhase::PostRound).map_or_else(Vec::new, outcomes)
    }
}

fn outcomes(route: &Revolution) -> Vec<ObjectiveOutcome> {
        [
            (
                Winner::Revolution,
                "station.revolution.command",
                "Neutralize the station command.",
            ),
            (
                Winner::Crew,
                "station.revolution.crew",
                "Defeat every revolutionary leader.",
            ),
        ]
        .into_iter()
        .map(|(side, objective, description)| ObjectiveOutcome {
            player: None,
            objective: objective.into(),
            completed: route.winner == Some(side),
            private_role_name: None,
            description: Some(description.into()),
        })
        .collect()
}

struct RevolutionSystem;

impl System for RevolutionSystem {
    fn initialize(&mut self, init: &mut SystemInit<'_>) {
        init.subscribe_broadcast::<ParticipantAdmitted, _>(|world, event| {
            let _ = admit(world, event);
        });
        init.subscribe::<Hands, InputCommandReceived, _>(|world, actor, input| {
            let _ = use_flash(world, actor, input);
        });
        init.subscribe::<Vitals, VitalStateChanged, _>(defeat);
        init.subscribe_broadcast::<RoundRestartCleanup, _>(|world, event| {
            if world
                .resource::<Revolution>()
                .is_some_and(|route| route.number == event.round)
            {
                world.remove_resource::<Revolution>();
            }
        });
    }
}

pub(crate) fn register(ctx: &mut RegisterContext<'_>) {
    ctx.system(RevolutionSystem).tick_phase(
        TickPhase::PostPhysics,
        "station.revolution",
        |world, _| update(world),
    );
}
