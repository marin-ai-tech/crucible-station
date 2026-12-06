//! Presentation and passive evidence for the explicitly opted-in stock-client brig witness.

use crucible_access::{AccessDoor, check_worn_access};
use crucible_combat::{AppliedDamage, CombatOutcome, CombatResolved, MeleeKind};
use crucible_ecs::{EntityUid, World};
use crucible_interaction::active_hand_item;
use crucible_items::equipped_item;
use crucible_map::{Transform, Vec2, Vector2i, entities_on_tile};
use crucible_players::{Players, SessionStatus};
use crucible_power_grid::is_load_powered;
use crucible_replication::{
    ButtonState, InputCommandReceived, PresentationName, PrototypeOverride,
};
use crucible_roles::{AdmissionContext, character_info};
use crucible_status::{ActiveStatus, ActiveStatuses};

use super::{BrigTimer, Deadline, Site, TIMER_PROTOTYPE, allows_baton_stun, live_site};
use super::{bound_owner, current_round};

const PRESENTATION: &str = "SignalSwitch";
const CUFF_POSITION: Vec2 = Vec2::new(42.5, 16.5);

pub(super) struct Enabled;

#[derive(Clone, Copy)]
pub(super) struct Witness {
    baton: EntityUid,
    cuffs: EntityUid,
}

pub(super) fn present(
    world: &mut World,
    site: Site,
    baton: EntityUid,
) -> Result<Option<Witness>, String> {
    if world.resource::<Enabled>().is_none() {
        return Ok(None);
    }
    let mut matches = entities_on_tile(world, site.grid, Vector2i::new(42, 16))
        .into_iter()
        .filter(|&uid| {
            world.entity_meta(uid).and_then(|meta| meta.prototype()) == Some("Handcuffs")
                && world.get::<Transform>(uid).is_some_and(|pose| {
                    pose.parent() == Some(site.grid)
                        && pose.local_position() == CUFF_POSITION
                        && !pose.anchored()
                })
        });
    let cuffs = matches
        .next()
        .filter(|_| matches.next().is_none())
        .ok_or("Grand brig native witness requires the one original west supply Handcuffs")?;
    world
        .add_component(site.timer, PrototypeOverride(Some(PRESENTATION.into())))
        .map_err(|error| error.to_string())?;
    world
        .add_component(site.timer, PresentationName("West brig timer".into()))
        .map_err(|error| error.to_string())?;
    Ok(Some(Witness { baton, cuffs }))
}

fn net(world: &World, uid: Option<EntityUid>) -> String {
    uid.and_then(|entity| world.net_entity(entity))
        .map_or_else(|| "-".into(), |entity| entity.to_string())
}

pub(super) fn installed(world: &World, site: Site, witness: Witness) {
    tracing::info!(
        target: "ext_station", round=site.round, tick=world.current_tick().0,
        map=%net(world, Some(site.map)), grid=%net(world, Some(site.grid)),
        door=%net(world, Some(site.door)), timer=%net(world, Some(site.timer)),
        baton=%net(world, Some(witness.baton)), cuffs=%net(world, Some(witness.cuffs)),
        timer_prototype=TIMER_PROTOTYPE, timer_presentation=PRESENTATION,
        "H46_SITE"
    );
}

pub(super) fn input(world: &World, actor: EntityUid, input: &InputCommandReceived) {
    if world.resource::<Enabled>().is_none()
        || input.state != ButtonState::Down
        || !matches!(
            input.function.as_ref(),
            "Use" | "Drop" | "ActivateItemInHand"
        )
    {
        return;
    }
    let Some(user) = input
        .origin
        .and_then(|origin| bound_owner(world, actor, origin))
    else {
        return;
    };
    let Some(round) = current_round(world) else {
        return;
    };
    tracing::info!(
        target: "ext_station", round, tick=world.current_tick().0, %user,
        actor=%net(world, Some(actor)), function=%input.function,
        target_entity=%input.target.map_or_else(|| "-".into(), |target| target.to_string()),
        held=%net(world, active_hand_item(world, actor).ok().flatten()),
        id=%net(world, equipped_item(world, actor, "id")),
        "H46_BOUND_INPUT"
    );
}

pub(super) fn observe_hit(world: &World, event: &CombatResolved) {
    if world.resource::<Enabled>().is_none()
        || !allows_baton_stun(world, event.request.actor, event.request.weapon)
    {
        return;
    }
    let CombatOutcome::Melee {
        kind: MeleeKind::Light,
        contacts,
        ..
    } = &event.outcome
    else {
        return;
    };
    let Some(round) = current_round(world) else {
        return;
    };
    for impact in contacts.iter().filter(|impact| {
        matches!(
            impact.damage,
            AppliedDamage::Changed(_) | AppliedDamage::Unchanged
        ) && impact.block.as_ref().is_none_or(|block| !block.raised)
    }) {
        tracing::info!(
            target: "ext_station", round, tick=world.current_tick().0,
            actor=%net(world, Some(event.request.actor)), weapon=%net(world, Some(event.request.weapon)),
            target_entity=%net(world, Some(impact.target)), "H46_COMMITTED_LIGHT_HIT"
        );
    }
}

pub(super) fn timer(
    world: &World,
    site: Site,
    deadline: Deadline,
    phase: &str,
    actor: Option<EntityUid>,
) {
    tracing::info!(
        target: "ext_station", round=site.round, tick=world.current_tick().0, phase,
        actor=%net(world, actor), door=%net(world, Some(site.door)), timer=%net(world, Some(site.timer)),
        earliest=deadline.earliest.0, latest=deadline.latest.0,
        enqueued=deadline.enqueued.map_or(0, |tick| tick.0),
        open=world.get::<AccessDoor>(site.door).is_some_and(|door| door.is_open()),
        powered=is_load_powered(world, site.door),
        "H46_TIMER"
    );
}

pub(super) fn observe(world: &mut World, _: f32) {
    if world.resource::<Enabled>().is_none() {
        return;
    }
    let now = world.current_tick();
    for uid in world.query::<BrigTimer>().into_snapshot() {
        let Some(state) = world.get::<BrigTimer>(uid) else {
            continue;
        };
        if state.native.is_none() || !live_site(world, state.site) {
            continue;
        }
        let site = state.site;
        if let Some(deadline) = state.deadline
            && now.0.checked_add(1) == Some(deadline.earliest.0)
        {
            timer(world, site, deadline, "before_deadline", None);
        }
        if now.0.is_multiple_of(6) {
            observe_crew(world, site);
        }
    }
}

fn observe_crew(world: &World, site: Site) {
    let Some(players) = world.resource::<Players>() else {
        return;
    };
    for session in players.sessions() {
        if session.status() != SessionStatus::InGame {
            continue;
        }
        let Some(actor) = session.entity() else {
            continue;
        };
        let Some(pose) = world
            .get::<Transform>(actor)
            .filter(|pose| pose.grid_uid() == Some(site.grid) && pose.map_uid() == Some(site.map))
        else {
            continue;
        };
        let context = AdmissionContext {
            user: session.user().clone(),
            connection: session.connection(),
            round: site.round,
        };
        let Ok(info) = character_info(world, &context, actor) else {
            continue;
        };
        let Some(role @ ("SecurityOfficer" | "Passenger")) = info.job.as_deref() else {
            continue;
        };
        let stun = world.get::<ActiveStatuses>(actor).and_then(|statuses| {
            statuses
                .iter()
                .filter_map(|status| world.get::<ActiveStatus>(status))
                .find(|status| status.definition_id() == "StationBatonStun")
        });
        let position = pose.local_position();
        tracing::info!(
            target: "ext_station", round=site.round, tick=world.current_tick().0,
            user=%session.user(), name=session.name(), connection=session.connection().0, role,
            actor=%net(world, Some(actor)), grid=%net(world, Some(site.grid)),
            x=position.x, y=position.y, teleports=pose.teleport_count(),
            held=%net(world, active_hand_item(world, actor).ok().flatten()),
            id=%net(world, equipped_item(world, actor, "id")),
            brig=check_worn_access(world, actor, site.door),
            cuffs=%net(world, crucible_combat::restraints_of(world, actor)),
            stun_start=stun.map_or(0, |status| status.started_at().0),
            stun_end=stun.map_or(0, |status| status.ends_at().0),
            door_open=world.get::<AccessDoor>(site.door).is_some_and(|door| door.is_open()),
            "H46_CREW"
        );
    }
}
