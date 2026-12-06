use std::{collections::BTreeMap, num::NonZeroU32};

use crucible_damage::{DamageAmount, DamageSpecifier, apply_damage};
use crucible_ecs::{EntityUid, System, SystemInit, Tick, World};
use crucible_ext::RegisterContext;
use crucible_interaction::{
    ACTION_INTERACT, ActionStage, Hands, InteractionKind, InteractionRequest, active_hand_item,
    check_actor_action, check_hand_interaction, check_reach,
};
use crucible_loop::{
    CurrentRoundPhase, ObjectiveOutcome, RoundPhase, RoundRestartCleanup, RoundStarted, TickPhase,
};
use crucible_map::Transform;
use crucible_players::Players;
use crucible_replication::{ButtonState, InputCommandReceived};
use crucible_roles::{
    AdmissionContext, Mind, PrivateRole, grant_private_role, is_authoritative, revoke_private_role,
};
use crucible_rounds::{
    RoundObjectiveProvider, active_preset, register_completion, register_objective_provider,
};
use crucible_transport::{
    ArrivalDecision, Flight, FlightOutcome, TransportCommand, advance_flight, begin_flight,
    cancel_flight, resolve_flight,
};
use crucible_vitals::{VitalState, Vitals};

use layout::{LAIR_SPAWN, Scene};
use shop::Spell;

pub(crate) const PRESET: &str = "StationGrandWizard";
const ROLE: &str = "station-grand-wizard";
const GOAL: &str = "Reach Grand and survive the shift.";
const REACH: f32 = 1.5;
const CAST_RANGE: f32 = 4.0;
const FLIGHT_TIME: NonZeroU32 = NonZeroU32::new(110).unwrap();

#[derive(Clone, Copy)]
enum Voyage {
    AtLair,
    InFlight(Flight),
    AtStation,
    Blocked,
}

struct WizardRun {
    round: u32,
    scene: Scene,
    wizard: Option<EntityUid>,
    voyage: Voyage,
    sequence: u64,
    next_cast: Tick,
    forms: forms::Forms,
}

pub(crate) fn install(
    world: &mut World,
    map: EntityUid,
    station: EntityUid,
    round: u32,
) -> Result<(), String> {
    let scene = layout::stage(world, map, station, round)?;
    if let Err(error) = register_completion(world, round, crew_victory)
        .and_then(|_| register_objective_provider(world, round, ROLE, Results))
    {
        scene.clean_up(world);
        return Err(error.into());
    }
    let forms = forms::Forms::new(world);
    world.insert_resource(WizardRun {
        round,
        scene,
        wizard: None,
        voyage: Voyage::AtLair,
        sequence: 0,
        next_cast: Tick(0),
        forms,
    });
    Ok(())
}

fn current(world: &World, phase: RoundPhase) -> Option<&WizardRun> {
    let run = world.resource::<WizardRun>()?;
    let info = world.resource::<CurrentRoundPhase>()?;
    (info.phase == phase && info.round == run.round && active_preset(world) == Some(PRESET))
        .then_some(run)
}

fn alive(world: &World, actor: EntityUid) -> bool {
    !world.terminating_or_deleted(actor)
        && world
            .get::<Vitals>(actor)
            .is_some_and(|vitals| vitals.state() == VitalState::Alive)
}

fn assigned(world: &World, actor: EntityUid) -> Option<&Mind> {
    let run = current(world, RoundPhase::InRound)?;
    let mind = world.get::<Mind>(run.wizard?)?;
    (mind.body() == actor && mind.private_role(ROLE).is_some() && alive(world, actor))
        .then_some(mind)
}

fn start(world: &mut World, event: &RoundStarted) -> Option<()> {
    let run = current(world, RoundPhase::InRound)?;
    if run.round != event.round || run.wizard.is_some() {
        return None;
    }
    let (station, lair) = (run.scene.station, run.scene.lair);
    let players = world.resource::<Players>()?;
    let crew: BTreeMap<_, _> = world
        .query::<Mind>()
        .into_snapshot()
        .into_iter()
        .filter_map(|uid| {
            let mind = world.get::<Mind>(uid)?;
            let actor = mind.body();
            if mind.round() != event.round
                || mind.public_role().is_none()
                || !alive(world, actor)
                || world.get::<Transform>(actor)?.grid_uid() != Some(station)
            {
                return None;
            }
            let connection = players.session(mind.user())?.connection();
            let context = AdmissionContext::capture(world, mind.user(), connection).ok()?;
            is_authoritative(world, &context, actor)
                .then(|| (mind.user().clone(), (uid, actor, context)))
        })
        .collect();
    if crew.len() < 2 {
        return None;
    }
    let (_, (mind, actor, context)) = crew.into_iter().find(|(user, (_, actor, context))| {
        consented_connection(world, user, event.round)
            == Some(context.connection)
            && hidden_role_permitted(world, user)
            && grand_dock::landing_is_free(world, *actor, lair, LAIR_SPAWN)
    })?;
    shop::issue(world, actor)?;
    let briefing = PrivateRole {
        id: ROLE.into(),
        briefing:
            "You have five WizCoin. Learn both spells in the lair, then fly the shuttle to Grand."
                .into(),
        objectives: vec![GOAL.into()],
    };
    if grant_private_role(world, &context, briefing).is_err()
        || !grand_dock::cross(world, actor, lair, LAIR_SPAWN)
    {
        let _ = revoke_private_role(world, event.round, mind, ROLE);
        shop::revoke(world, actor);
        return None;
    }
    world.resource_mut::<WizardRun>()?.wizard = Some(mind);
    Some(())
}

fn command(world: &mut World) -> Option<TransportCommand> {
    let expires_at = Tick(world.current_tick().0.checked_add(1)?);
    let run = world.resource_mut::<WizardRun>()?;
    run.sequence = run.sequence.checked_add(1)?;
    Some(TransportCommand {
        transport: run.scene.transport,
        sequence: run.sequence,
        expires_at,
    })
}

fn progress(world: &mut World, _: f32) {
    forms::restore_due(world);
    let Some(run) = current(world, RoundPhase::InRound) else {
        return;
    };
    let Voyage::InFlight(flight) = run.voyage else {
        return;
    };
    if world.current_tick() >= flight.due_at {
        let status = if resolve_flight(world, flight.id, ArrivalDecision::Accepted)
            .is_ok_and(|result| result.outcome == FlightOutcome::Arrived)
        {
            Voyage::AtStation
        } else {
            Voyage::Blocked
        };
        world.resource_mut::<WizardRun>().unwrap().voyage = status;
    } else if let Some(command) = command(world)
        && advance_flight(world, command, flight.id, 0.5, |_, _, _, _| true).is_err()
    {
        if let Some(command) = self::command(world) {
            let _ = cancel_flight(world, command, flight.id);
        }
        world.resource_mut::<WizardRun>().unwrap().voyage = Voyage::Blocked;
    }
}

fn use_control(world: &mut World, actor: EntityUid, input: &InputCommandReceived) -> Option<()> {
    if input.function.as_ref() != "Use"
        || input.state != ButtonState::Down
        || !device_use_tick_is_current(world.current_tick(), input.client_tick)
    {
        return None;
    }
    let origin = input.origin?;
    let user = bound_owner(world, actor, origin)?.clone();
    if assigned(world, actor)?.user() != &user {
        return None;
    }
    check_actor_action(world, actor, ACTION_INTERACT, ActionStage::Start).ok()?;
    if bound_owner(world, actor, origin) != Some(&user) || assigned(world, actor).is_none() {
        return None;
    }
    let target = world.entity_by_net(input.target?)?;
    let run = current(world, RoundPhase::InRound)?;
    let request = InteractionRequest {
        actor,
        target,
        kind: InteractionKind::Hand,
        range: REACH,
    };
    let near = |world: &World| {
        bound_owner(world, actor, origin) == Some(&user)
            && assigned(world, actor).is_some()
            && check_reach(world, request).is_ok()
    };
    if let Some(index) = run.scene.offer_at(world, target) {
        shop::purchase(world, actor, Spell::ALL[index], |world| {
            near(world)
                && current(world, RoundPhase::InRound)
                    .is_some_and(|run| run.scene.offer_at(world, target) == Some(index))
        })?;
        return Some(());
    }
    if target == run.scene.pilot
        && run.scene.pilot_available(world)
        && matches!(run.voyage, Voyage::AtLair)
        && near(world)
        && world.get::<Transform>(actor)?.grid_uid() == Some(run.scene.transport.grid())
    {
        let destination = run.scene.arrival;
        let command = command(world)?;
        let flight = begin_flight(world, command, destination, FLIGHT_TIME).ok()?;
        world.resource_mut::<WizardRun>()?.voyage = Voyage::InFlight(flight);
        return Some(());
    }
    let endpoints = match run.voyage {
        Voyage::AtLair => Some(run.scene.endpoints[0]),
        Voyage::AtStation => Some(run.scene.endpoints[1]),
        Voyage::InFlight(_) | Voyage::Blocked => None,
    };
    if let Some([first, second]) = endpoints
        && (target == first.control || target == second.control)
    {
        let (from, to) = if target == first.control {
            (first, second)
        } else {
            (second, first)
        };
        if near(world)
            && from.live(world)
            && to.live(world)
            && world.get::<Transform>(actor)?.grid_uid() == Some(from.grid)
            && grand_dock::landing_is_free(world, actor, to.grid, to.landing)
        {
            grand_dock::cross(world, actor, to.grid, to.landing);
            return Some(());
        }
        return None;
    }
    if !matches!(run.voyage, Voyage::AtStation)
        || world.current_tick() < run.next_cast
        || target == actor
        || !alive(world, target)
        || world.get::<Transform>(actor)?.grid_uid() != Some(run.scene.station)
        || world.get::<Transform>(target)?.grid_uid() != Some(run.scene.station)
    {
        return None;
    }
    let focus = active_hand_item(world, actor).ok()??;
    check_hand_interaction(
        world,
        InteractionRequest {
            actor,
            target,
            kind: InteractionKind::Using { used: focus },
            range: CAST_RANGE,
        },
    )
    .ok()?;
    if bound_owner(world, actor, origin) != Some(&user) || assigned(world, actor).is_none() {
        return None;
    }
    let next_tick = Tick(world.current_tick().0.checked_add(20)?);
    check_reach(
        world,
        InteractionRequest {
            actor,
            target,
            kind: InteractionKind::Using { used: focus },
            range: CAST_RANGE,
        },
    )
    .ok()?;
    if active_hand_item(world, actor) != Ok(Some(focus)) {
        return None;
    }
    match shop::active_spell(world, actor)? {
        Spell::ArcStrike => {
            let mut attack = DamageSpecifier::default();
            attack.set("Blunt", DamageAmount::from_raw(1200));
            apply_damage(world, target, attack).ok()?;
        }
        Spell::MothForm => {
            forms::change(world, target)?;
        }
    }
    world.resource_mut::<WizardRun>()?.next_cast = next_tick;
    Some(())
}

fn crew_victory(world: &World) -> Option<&'static str> {
    let run = current(world, RoundPhase::InRound)?;
    let wizard = world.get::<Mind>(run.wizard?)?;
    (world.get::<Vitals>(wizard.body())?.state() == VitalState::Dead)
        .then_some("The crew defeated the Wizard.")
}

struct Results;
impl RoundObjectiveProvider for Results {
    fn objectives(&self, world: &World) -> Vec<ObjectiveOutcome> {
        let Some(run) = current(world, RoundPhase::PostRound) else {
            return Vec::new();
        };
        let Some(wizard) = run.wizard.and_then(|id| world.get::<Mind>(id)) else {
            return Vec::new();
        };
        vec![ObjectiveOutcome {
            player: Some(wizard.user().clone()),
            objective: ROLE.into(),
            completed: alive(world, wizard.body()),
            private_role_name: Some("Wizard".into()),
            description: Some(GOAL.into()),
        }]
    }
}

struct WizardSystem;
impl System for WizardSystem {
    fn initialize(&mut self, init: &mut SystemInit<'_>) {
        init.subscribe_broadcast::<RoundStarted, _>(|world, event| {
            start(world, event);
        });
        init.subscribe::<Hands, InputCommandReceived, _>(|world, actor, input| {
            use_control(world, actor, input);
        });
        init.subscribe_broadcast::<RoundRestartCleanup, _>(|world, event| {
            if world
                .resource::<WizardRun>()
                .is_some_and(|run| run.round == event.round)
                && let Some(run) = world.remove_resource::<WizardRun>()
            {
                run.forms.clean_up(world);
                run.scene.clean_up(world);
            }
        });
    }
}

pub(crate) fn register(ctx: &mut RegisterContext<'_>) {
    ctx.system(WizardSystem).tick_phase(
        TickPhase::PostPhysics,
        "station.grand_wizard_flight",
        progress,
    );
}
