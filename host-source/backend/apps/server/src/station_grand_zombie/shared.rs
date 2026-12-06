use std::collections::BTreeMap;
use std::sync::Arc;

use crucible_combat::{
    AppliedDamage, CombatAction, CombatIntent, CombatOutcome, CombatResolved, CombatSource,
    MeleeKind, MeleeWeapon, submit,
};
use crucible_comms::{
    AnnouncementProvider, AnnouncementScope, publish_announcement, register_announcement_provider,
};
use crucible_damage::DamageAmount;
use crucible_ecs::{EntityUid, System, SystemInit, Tick, World};
use crucible_ext::RegisterContext;
use crucible_interaction::{Hands, INTERACTION_FEEDBACK, active_hand_item};
use crucible_items::Item;
use crucible_loop::{CurrentRoundPhase, RoundPhase, RoundRestartCleanup, SimRng};
use crucible_map::{Transform, Vec2, Vector2i, entities_on_tile, get_tile};
use crucible_physics::ecs::Fixtures;
use crucible_players::{NetUserId, Players, SessionStatus};
use crucible_replication::{
    ButtonState, EventTarget, InputCommandReceived, NeutralValue, PresentationName,
    PrototypeOverride, send_network_event,
};
use crucible_roles::{AdmissionContext, Mind, is_authoritative};
use crucible_rounds::{RoundRuleInvoked, active_preset, evacuation_snapshot};
use crucible_vitals::{VitalState, Vitals};

use crucible_roles::bound_input_owner as bound_owner;

pub(crate) const MODE: &str = "StationZombie";
pub(crate) const EVENT_PRESET: &str = "StationGrandZombieOutbreak";
const MODE_RULE: (&str, &str) = ("StationZombieModeRule", "station-grand-zombie-mode");
const EVENT_RULE: (&str, &str) = (
    "StationGrandZombieOutbreakRule",
    "station-grand-zombie-outbreak",
);
const SOURCE: &str = "station-grand-zombie";
const FORCED_OUTBREAK_SEATS: usize = 30;
const INCUBATION_TICKS: u32 = 90;
const BITE: &str = "StationZombieBite";
const ANALYZER: &str = "CrucibleGrandOutbreakAnalyzer";
const ANALYZER_AT: Vec2 = Vec2::new(13.5, 42.5);

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum ZombieCondition {
    Incubating { source: EntityUid, due_at: Tick },
    Turned { source: Option<EntityUid>, at: Tick },
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct ZombieOutbreak {
    pub round: u32,
    pub tick: Tick,
    pub first: EntityUid,
    pub population: usize,
    pub threshold_bypassed: bool,
}

struct Site {
    round: u32,
    hub: EntityUid,
    station: EntityUid,
    outbreak: Option<ZombieOutbreak>,
    affected: BTreeMap<EntityUid, ZombieCondition>,
}

pub(crate) fn supports_preset(preset: &str) -> bool {
    matches!(preset, MODE | EVENT_PRESET)
}

fn install_site(
    world: &mut World,
    hub: EntityUid,
    station: EntityUid,
    round: u32,
    install_shuttle: impl FnOnce(&mut World, EntityUid, EntityUid, u32) -> Result<(), String>,
) -> Result<(), String> {
    let cell = Vector2i::new(13, 42);
    if get_tile(world, station, cell).is_none_or(|tile| tile.is_empty())
        || entities_on_tile(world, station, cell)
            .into_iter()
            .any(|entity| world.has::<Fixtures>(entity) || world.has::<Item>(entity))
    {
        return Err("Grand outbreak medical analyzer needs a clear Medbay tile".into());
    }
    let mut created = Vec::new();
    let result = (|| {
        mount(
            world,
            &mut created,
            station,
            ANALYZER,
            ANALYZER_AT,
            false,
        )?;
        world
            .add_component(created[0], PrototypeOverride(None))
            .map_err(|error| format!("Grand outbreak analyzer presentation failed: {error:?}"))?;
        install_shuttle(world, hub, station, round)
    })();
    if let Err(error) = result {
        for entity in created {
            world.delete(entity);
        }
        return Err(error);
    }
    world.insert_resource(Site {
        round,
        hub,
        station,
        outbreak: None,
        affected: BTreeMap::new(),
    });
    register_announcement_provider(world, SOURCE, Notices);
    Ok(())
}

fn scoped(world: &World) -> Option<&Site> {
    let site = world.resource::<Site>()?;
    let phase = world.resource::<CurrentRoundPhase>()?;
    (phase.round == site.round && active_preset(world).is_some_and(supports_preset)).then_some(site)
}

fn current(world: &World) -> Option<&Site> {
    let site = scoped(world)?;
    let phase = world.resource::<CurrentRoundPhase>()?;
    (phase.phase == RoundPhase::InRound
        && evacuation_snapshot(world).is_none()
        && !world.terminating_or_deleted(site.hub))
    .then_some(site)
}

/// Reads authoritative server state for replay and medical evidence.
pub fn zombie_condition(world: &World, body: EntityUid) -> Option<ZombieCondition> {
    scoped(world)?.affected.get(&body).copied()
}

pub fn zombie_outbreak(world: &World) -> Option<ZombieOutbreak> {
    scoped(world)?.outbreak
}

pub(crate) fn survivor(world: &World, body: EntityUid) -> bool {
    zombie_condition(world, body).is_none()
        && world
            .get::<Vitals>(body)
            .is_some_and(|vitals| vitals.state() == VitalState::Alive)
}

pub(crate) fn may_operate_console(world: &World, body: EntityUid) -> bool {
    scoped(world).is_none() || zombie_condition(world, body).is_none()
}

pub(crate) fn clinical_status(world: &World, body: EntityUid) -> Option<&'static str> {
    scoped(world)?;
    Some(match zombie_condition(world, body) {
        None => "clear",
        Some(ZombieCondition::Incubating { .. }) => "incubating",
        Some(ZombieCondition::Turned { .. }) => "turned",
    })
}

fn is_crew(world: &World, site: &Site, body: EntityUid) -> bool {
    if world.terminating_or_deleted(body)
        || world.get::<Transform>(body).and_then(Transform::map_uid) != Some(site.hub)
        || !world
            .get::<Vitals>(body)
            .is_some_and(|vitals| vitals.state() == VitalState::Alive)
        || world.entity_meta(body).and_then(|meta| meta.prototype()) != Some("MobHuman")
    {
        return false;
    }
    let Some(players) = world.resource::<Players>() else {
        return false;
    };
    players.user_of(body).is_some_and(|user| {
        let Some(session) = players.session(user) else {
            return false;
        };
        AdmissionContext::capture(world, user, session.connection()).is_ok_and(|context| {
            context.round == site.round && is_authoritative(world, &context, body)
        })
    })
}

fn turn(world: &mut World, body: EntityUid, source: Option<EntityUid>) -> Option<()> {
    if world.has::<MeleeWeapon>(body) {
        return None;
    }
    let original_name = world
        .get::<PresentationName>(body)
        .map(|name| format!("{} (turned)", name.0))
        .unwrap_or_else(|| "Turned crew".to_owned());
    world
        .add_component(body, MeleeWeapon::new(Some(BITE.into()), None))
        .ok()?;
    if let Some(name) = world.get_mut::<PresentationName>(body) {
        name.0 = original_name.into();
        world.dirty::<PresentationName>(body);
    } else if world
        .add_component(body, PresentationName(original_name.into()))
        .is_err()
    {
        world.remove_component::<MeleeWeapon>(body);
        return None;
    }
    let at = world.current_tick();
    let site = world.resource_mut::<Site>()?;
    site.affected
        .insert(body, ZombieCondition::Turned { source, at });
    tracing::info!(
        round = site.round,
        tick = at.0,
        ?body,
        ?source,
        "Grand crew member turned"
    );
    combat::install_actor(world, body);
    if let Some(user) = world
        .resource::<Players>()
        .and_then(|players| players.user_of(body))
        .cloned()
    {
        tell(
            world,
            user,
            "You have turned. Enter combat mode and use an empty hand to bite.",
        );
    }
    Some(())
}

fn launch(world: &mut World, round: u32, bypass: bool) -> Option<ZombieOutbreak> {
    let site = current(world)?;
    if round != site.round || site.outbreak.is_some() {
        return None;
    }
    let minimum = if active_preset(world) == Some(MODE) {
        if bypass {
            return None;
        }
        20
    } else if bypass {
        FORCED_OUTBREAK_SEATS
    } else {
        40
    };
    let mut initial = Vec::new();
    let population = world
        .query::<Mind>()
        .into_snapshot()
        .into_iter()
        .filter_map(|uid| {
            let mind = world.get::<Mind>(uid)?;
            let job = mind.public_role()?;
            let body = mind.body();
            let session = world.resource::<Players>()?.session(mind.user())?;
            if mind.round() != round
                || mind.hub() != site.hub
                || world.terminating_or_deleted(uid)
                || world.terminating_or_deleted(body)
                || session.status() != SessionStatus::InGame
                || session.entity() != Some(body)
            {
                return None;
            }
            if job != "Captain"
                && is_crew(world, site, body)
                && world.get::<Transform>(body).and_then(Transform::grid_uid) == Some(site.station)
            {
                initial.push(body);
            }
            Some(())
        })
        .count();
    if population < minimum || (bypass && population != FORCED_OUTBREAK_SEATS) || initial.is_empty()
    {
        return None;
    }
    initial.sort_unstable();
    let seed = world.resource::<SimRng>()?.seed();
    let index = ((seed ^ u64::from(round))
        .wrapping_mul(0x9e37_79b9_7f4a_7c15)
        .rotate_left(21)
        % initial.len() as u64) as usize;
    let first = initial[index];
    turn(world, first, None)?;
    let tick = world.current_tick();
    let outbreak = ZombieOutbreak {
        round,
        tick,
        first,
        population,
        threshold_bypassed: bypass,
    };
    world.resource_mut::<Site>()?.outbreak = Some(outbreak);
    tracing::info!(
        round,
        tick = tick.0,
        ?first,
        population,
        threshold_bypassed = bypass,
        "Grand zombie outbreak began"
    );
    if let Err(error) = publish_announcement(
        world,
        round,
        SOURCE,
        AnnouncementScope::Round,
        "An outbreak has been confirmed. Avoid contact and evacuate with uninfected crew.",
    ) {
        tracing::warn!(
            round,
            ?error,
            "Could not publish the Grand outbreak announcement"
        );
    }
    Some(outbreak)
}

/// Trusted server-only entry point for the documented 30-seat event witness.
/// It follows the same seeded mechanic and records the 40-seat threshold bypass.
pub fn force_grand_zombie_outbreak(world: &mut World, round: u32) -> Option<ZombieOutbreak> {
    if active_preset(world) != Some(EVENT_PRESET) {
        return None;
    }
    launch(world, round, true)
}

fn invoke(world: &mut World, event: &RoundRuleInvoked) {
    let (prototype, name) = match active_preset(world) {
        Some(MODE) => MODE_RULE,
        Some(EVENT_PRESET) => EVENT_RULE,
        _ => return,
    };
    if event.ordinal == 0
        && event.tick == world.current_tick()
        && event.event == name
        && world
            .entity_meta(event.entity)
            .and_then(|meta| meta.prototype())
            == Some(prototype)
    {
        launch(world, event.round, false);
    }
}

fn tell(world: &mut World, user: NetUserId, message: &str) {
    send_network_event(
        world,
        EventTarget::Player(user),
        INTERACTION_FEEDBACK,
        NeutralValue::str(message),
    );
}

fn bite(world: &mut World, actor: EntityUid, input: &InputCommandReceived) -> Option<()> {
    if input.function.as_ref() != "Use"
        || input.state != ButtonState::Down
        || !device_use_tick_is_current(world.current_tick(), input.client_tick)
        || !combat::is_combat_enabled(world, actor)
        || !matches!(
            zombie_condition(world, actor),
            Some(ZombieCondition::Turned { .. })
        )
        || !matches!(active_hand_item(world, actor), Ok(None))
    {
        return None;
    }
    let site = current(world)?;
    let origin = input.origin?;
    let user = bound_owner(world, actor, origin)?.clone();
    let target = world.entity_by_net(input.target?)?;
    if !is_crew(world, site, actor)
        || !is_crew(world, site, target)
        || actor == target
        || matches!(
            site.affected.get(&target),
            Some(ZombieCondition::Turned { .. })
        )
    {
        return None;
    }
    let aim = world.get::<Transform>(target)?.world_position();
    combat::face_aim(world, actor, aim);
    if bound_owner(world, actor, origin) != Some(&user) {
        return None;
    }
    submit(
        world,
        CombatIntent {
            id: u64::from(input.sequence),
            source: CombatSource::Player {
                user,
                connection: origin.0,
            },
            actor,
            weapon: actor,
            action: CombatAction::Melee {
                kind: MeleeKind::Light,
                target: Some(target),
            },
        },
    );
    Some(())
}

fn contact(world: &mut World, event: &CombatResolved) -> Option<()> {
    let site = current(world)?;
    let actor = event.request.actor;
    let CombatAction::Melee {
        kind: MeleeKind::Light,
        target: Some(target),
    } = event.request.action
    else {
        return None;
    };
    if actor != event.request.weapon
        || !matches!(event.request.source, CombatSource::Player { .. })
        || !matches!(
            site.affected.get(&actor),
            Some(ZombieCondition::Turned { .. })
        )
        || !is_crew(world, site, actor)
        || site.affected.contains_key(&target)
        || !is_crew(world, site, target)
    {
        return None;
    }
    let CombatOutcome::Melee { contacts, .. } = &event.outcome else {
        return None;
    };
    if !contacts.iter().any(|impact| {
        impact.target == target
            && matches!(&impact.damage, AppliedDamage::Changed(damage)
            if damage.iter().any(|(id, amount)| id == "Piercing" && amount > DamageAmount::ZERO))
    }) {
        return None;
    }
    let tick = world.current_tick();
    let due_at = Tick(tick.0.checked_add(INCUBATION_TICKS)?);
    let site = world.resource_mut::<Site>()?;
    site.affected.insert(
        target,
        ZombieCondition::Incubating {
            source: actor,
            due_at,
        },
    );
    tracing::info!(
        round = site.round,
        tick = tick.0,
        due_at = due_at.0,
        ?actor,
        ?target,
        "Grand zombie bite began incubation"
    );
    Some(())
}

struct Notices;

impl AnnouncementProvider for Notices {
    fn authorize(&self, world: &World, source: &str, scope: AnnouncementScope) -> Option<Arc<str>> {
        (source == SOURCE && scope == AnnouncementScope::Round && zombie_outbreak(world).is_some())
            .then(|| Arc::from("Station medical alert"))
    }

    fn contains_hub(&self, _: &World, _: EntityUid, _: EntityUid) -> bool {
        false
    }
}

struct InfectionLifecycle;

impl System for InfectionLifecycle {
    fn initialize(&mut self, init: &mut SystemInit<'_>) {
        init.subscribe_broadcast::<RoundRuleInvoked, _>(|world, event| invoke(world, event));
        init.subscribe::<Hands, InputCommandReceived, _>(|world, actor, input| {
            let _ = bite(world, actor, input);
        });
        init.subscribe_broadcast::<CombatResolved, _>(|world, event| {
            let _ = contact(world, event);
        });
        init.subscribe_broadcast::<RoundRestartCleanup, _>(|world, event| {
            if world
                .resource::<Site>()
                .is_some_and(|site| site.round == event.round)
            {
                world.remove_resource::<Site>();
            }
        });
    }

    fn update(&mut self, world: &mut World, _: f32) {
        let Some(site) = current(world) else {
            return;
        };
        let tick = world.current_tick();
        let due: Vec<_> = site
            .affected
            .iter()
            .filter_map(|(&body, condition)| match condition {
                ZombieCondition::Incubating { source, due_at } if tick >= *due_at => {
                    Some((body, *source))
                }
                _ => None,
            })
            .collect();
        for (body, source) in due {
            if world.terminating_or_deleted(body) {
                if let Some(site) = world.resource_mut::<Site>() {
                    site.affected.remove(&body);
                }
            } else if world
                .get::<Vitals>(body)
                .is_some_and(|vitals| vitals.state() == VitalState::Alive)
            {
                let _ = turn(world, body, Some(source));
            }
        }
    }
}

pub(crate) fn register(ctx: &mut RegisterContext<'_>) {
    ctx.system(InfectionLifecycle);
}
