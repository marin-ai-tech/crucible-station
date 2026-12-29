use std::collections::BTreeMap;
use std::num::NonZeroU32;
use std::sync::Arc;

use crucible_damage::{DamageAmount, DamageOutcome, DamageSpecifier, Damageable, apply_damage};
use crucible_ecs::{EntityUid, System, SystemInit, World};
use crucible_ext::RegisterContext;
use crucible_interaction::{
    ContextAction, ContextActionsRequested, ContextRequest, DoAfterFinished, DoAfterId,
    DoAfterOutcome, Hands, InteractionKind, InteractionRequest, LocalizedMessage,
    SELECT_CONTEXT_ACTION, active_hand_item, check_reach, perform_unique_context_action_by_label,
    start_do_after,
};
use crucible_loop::{
    CurrentRoundPhase, ObjectiveOutcome, RoundPhase, RoundRestartCleanup, RoundStarted, SimTime,
    TickPhase,
};
use crucible_map::Transform;
use crucible_players::{NetUserId, Players};
use crucible_replication::{
    ButtonState, ClientEventReceived, InputCommandReceived, NeutralValue, PresentationName,
};
use crucible_roles::{AdmissionContext, Mind, PrivateRole, grant_private_role, is_authoritative};
use crucible_rounds::{RoundObjectiveProvider, register_objective_provider};
use crucible_vitals::{VitalState, Vitals};

use super::station_body_appearance::{Organ, VisualOrgan};
use super::station_device_input::{Origin, device_use_tick_is_current};
use crucible_roles::bound_input_owner as bound_owner;

pub(crate) const PRESET: &str = "StationGrandChangeling";
const ROLE: &str = "station-grand-changeling";
const CREW: usize = 20;
const RANGE: f32 = 1.5;
const MAX_CHEMICALS: u8 = 6;
const MASK_COST: u8 = 2;
const MEND_COST: u8 = 3;
const MEND_PRICE: u8 = 2;
const GOAL: &str = "Absorb a crew member, assume the sampled identity and evolve an ability.";
const BRIEFING: &str = "You are a changeling. Use an empty hand on a deceased crew member to absorb a sample. Your own context menu opens the disguise and ability controls.";

const MASK: &str = "changeling-mask";
const RESTORE: &str = "changeling-restore";
const PURCHASE: &str = "changeling-buy-mend";
const MEND: &str = "changeling-mend";
const MASK_LABEL: &str = "Assume sampled identity (2 chemicals)";
const RESTORE_LABEL: &str = "Restore original identity";
const PURCHASE_LABEL: &str = "Evolve regenerative surge (2 evolution points)";
const MEND_LABEL: &str = "Regenerative surge (3 chemicals)";

type OrganKey = (String, String, String);

#[derive(Clone, PartialEq, Eq)]
struct Appearance {
    name: Option<PresentationName>,
    organs: BTreeMap<OrganKey, VisualOrgan>,
}

#[derive(PartialEq, Eq)]
struct Sample {
    donor_mind: EntityUid,
    appearance: Appearance,
}

struct Absorption {
    action: DoAfterId,
    target: EntityUid,
    origin: Origin,
    donor: Sample,
}

struct Changeling {
    user: NetUserId,
    mind: EntityUid,
    body: EntityUid,
    absorption: Option<Absorption>,
    sample: Option<Sample>,
    restore: Option<Appearance>,
    wore_sample: bool,
    ability_bought: bool,
    evolution: u8,
    chemicals: u8,
    recharge_at: u32,
}

struct Scene {
    round: u32,
    map: EntityUid,
    grid: EntityUid,
    changeling: Option<Changeling>,
}

pub(crate) fn install(
    world: &mut World,
    map: EntityUid,
    grid: EntityUid,
    round: u32,
) -> Result<(), String> {
    register_objective_provider(world, round, ROLE, ResultProvider).map_err(str::to_owned)?;
    world.insert_resource(Scene {
        round,
        map,
        grid,
        changeling: None,
    });
    Ok(())
}

fn scene(world: &World) -> Option<&Scene> {
    let phase = world.resource::<CurrentRoundPhase>()?;
    let scene = world.resource::<Scene>()?;
    (phase.round == scene.round && active_mode(world) == Some(PRESET)).then_some(scene)
}

fn lifelike(world: &World, grid: EntityUid, body: EntityUid, vital: VitalState) -> bool {
    !world.terminating_or_deleted(body)
        && world.get::<Transform>(body).and_then(Transform::grid_uid) == Some(grid)
        && world
            .get::<Vitals>(body)
            .is_some_and(|vitals| vitals.state() == vital)
}

fn assign(world: &mut World, event: &RoundStarted) -> Option<()> {
    let scene = scene(world)?;
    if scene.round != event.round || scene.changeling.is_some() {
        return None;
    }
    let players = world.resource::<Players>()?;
    let mut crew: Vec<_> = world
        .query::<Mind>()
        .into_snapshot()
        .into_iter()
        .filter_map(|id| {
            let mind = world.get::<Mind>(id)?;
            if world.terminating_or_deleted(id)
                || mind.round() != scene.round
                || mind.hub() != scene.map
                || mind.public_role().is_none()
                || !lifelike(world, scene.grid, mind.body(), VitalState::Alive)
            {
                return None;
            }
            let session = players.session(mind.user())?;
            let context =
                AdmissionContext::capture(world, mind.user(), session.connection()).ok()?;
            is_authoritative(world, &context, mind.body()).then_some((context, id, mind.body()))
        })
        .collect();
    if crew.len() < least_crew(world, CREW) {
        return None;
    }
    crew.sort_by(|first, second| first.0.user.cmp(&second.0.user));
    let (context, mind, body) = crew.into_iter().find(|(context, _, _)| {
        consented_connection(world, &context.user, scene.round)
            == Some(context.connection)
            && hidden_role_permitted(world, &context.user)
    })?;
    grant_private_role(
        world,
        &context,
        PrivateRole {
            id: ROLE.into(),
            briefing: BRIEFING.into(),
            objectives: vec![GOAL.into()],
        },
    )
    .ok()?;
    world.resource_mut::<Scene>()?.changeling = Some(Changeling {
        user: context.user,
        mind,
        body,
        absorption: None,
        sample: None,
        restore: None,
        wore_sample: false,
        ability_bought: false,
        evolution: 0,
        chemicals: MAX_CHEMICALS,
        recharge_at: 0,
    });
    feedback(world, body, BRIEFING);
    Some(())
}

fn current_owner(world: &World, actor: EntityUid) -> Option<&Changeling> {
    let scene = scene(world)?;
    let owner = scene.changeling.as_ref()?;
    let mind = world.get::<Mind>(owner.mind)?;
    let session = world.resource::<Players>()?.session(&owner.user)?;
    let context = AdmissionContext::capture(world, &owner.user, session.connection()).ok()?;
    (world.resource::<CurrentRoundPhase>()?.phase == RoundPhase::InRound
        && context.round == scene.round
        && owner.body == actor
        && mind.round() == scene.round
        && mind.hub() == scene.map
        && mind.body() == actor
        && mind.user() == &owner.user
        && mind.private_role(ROLE).is_some()
        && lifelike(world, scene.grid, actor, VitalState::Alive)
        && is_authoritative(world, &context, actor))
    .then_some(owner)
}

fn visual_organs(world: &World, body: EntityUid) -> Option<BTreeMap<OrganKey, EntityUid>> {
    let mut organs = BTreeMap::new();
    for uid in world.query::<(Organ, VisualOrgan)>().into_snapshot() {
        let organ = world.get::<Organ>(uid)?;
        if organ.body != Some(body) {
            continue;
        }
        let visual = world.get::<VisualOrgan>(uid)?;
        let Some(layer) = visual.layer.as_ref() else {
            continue;
        };
        if world.terminating_or_deleted(uid)
            || world.get::<Transform>(uid).and_then(Transform::parent) != Some(body)
        {
            return None;
        }
        let key = (
            organ.category.as_ref()?.clone(),
            layer.clone(),
            world.entity_meta(uid)?.prototype()?.to_owned(),
        );
        if organs.insert(key, uid).is_some() {
            return None;
        }
    }
    (!organs.is_empty()).then_some(organs)
}

fn capture_appearance(world: &World, body: EntityUid) -> Option<Appearance> {
    let organs = visual_organs(world, body)?
        .into_iter()
        .map(|(key, uid)| Some((key, world.get::<VisualOrgan>(uid)?.clone())))
        .collect::<Option<_>>()?;
    Some(Appearance {
        name: world.get::<PresentationName>(body).cloned(),
        organs,
    })
}

fn donor(world: &World, actor: EntityUid, target: EntityUid) -> Option<Sample> {
    let scene = scene(world)?;
    if actor == target
        || !lifelike(world, scene.grid, target, VitalState::Dead)
        || active_hand_item(world, actor) != Ok(None)
    {
        return None;
    }
    let donor_mind = world
        .query::<Mind>()
        .into_snapshot()
        .into_iter()
        .find(|&uid| {
            !world.terminating_or_deleted(uid)
                && world.get::<Mind>(uid).is_some_and(|mind| {
                    mind.body() == target
                        && mind.round() == scene.round
                        && mind.hub() == scene.map
                        && mind.public_role().is_some()
                })
        })?;
    let user = world.get::<Mind>(donor_mind)?.user();
    let name = world
        .get::<PresentationName>(target)
        .map(|name| name.0.clone())
        .or_else(|| {
            world
                .resource::<Players>()?
                .session(user)
                .map(|session| Arc::from(session.name()))
        })?;
    if name.trim().is_empty() {
        return None;
    }
    let mut appearance = capture_appearance(world, target)?;
    if !visual_organs(world, actor)?
        .keys()
        .eq(appearance.organs.keys())
    {
        return None;
    }
    appearance.name = Some(PresentationName(name));
    Some(Sample {
        donor_mind,
        appearance,
    })
}

fn begin(world: &mut World, actor: EntityUid, input: &InputCommandReceived) -> Option<()> {
    if input.function.as_ref() != "Use"
        || input.state != ButtonState::Down
        || !device_use_tick_is_current(world.current_tick(), input.client_tick)
    {
        return None;
    }
    let origin = input.origin?;
    let owner = current_owner(world, actor)?;
    if bound_owner(world, actor, origin) != Some(&owner.user)
        || owner.absorption.is_some()
        || owner.sample.is_some()
    {
        return None;
    }
    let target = world.entity_by_net(input.target?)?;
    let donor = donor(world, actor, target)?;
    let request = InteractionRequest {
        actor,
        target,
        kind: InteractionKind::Hand,
        range: RANGE,
    };
    let tick_rate = world.resource::<SimTime>().map_or(30, SimTime::tick_rate);
    let duration = NonZeroU32::new(tick_rate.saturating_mul(2).max(1))?;
    let action = start_do_after(world, request, duration, 0.20).ok()?;
    world
        .resource_mut::<Scene>()?
        .changeling
        .as_mut()?
        .absorption = Some(Absorption {
        action,
        target,
        origin,
        donor,
    });
    Some(())
}

fn finish(world: &mut World, event: &DoAfterFinished) -> Option<()> {
    if world
        .resource::<Scene>()?
        .changeling
        .as_ref()?
        .absorption
        .as_ref()?
        .action
        != event.id
    {
        return None;
    }
    let pending = world
        .resource_mut::<Scene>()?
        .changeling
        .as_mut()?
        .absorption
        .take()?;
    let actor = event.request.actor;
    let owner = current_owner(world, actor)?;
    if event.outcome != DoAfterOutcome::Completed
        || event.request.target != pending.target
        || owner.sample.is_some()
        || bound_owner(world, actor, pending.origin) != Some(&owner.user)
        || check_reach(world, event.request).is_err()
        || donor(world, actor, pending.target)? != pending.donor
    {
        return None;
    }
    let owner = world.resource_mut::<Scene>()?.changeling.as_mut()?;
    owner.sample = Some(pending.donor);
    owner.evolution = MEND_PRICE;
    feedback(
        world,
        actor,
        "Sample absorbed. You can now disguise yourself and evolve an ability.",
    );
    Some(())
}

fn available(world: &World, request: ContextRequest, id: &str) -> bool {
    let Some(owner) =
        current_owner(world, request.actor).filter(|_| request.actor == request.target)
    else {
        return false;
    };
    match id {
        MASK => owner.sample.is_some() && owner.restore.is_none() && owner.chemicals >= MASK_COST,
        RESTORE => owner.restore.is_some(),
        PURCHASE => !owner.ability_bought && owner.evolution >= MEND_PRICE,
        MEND => {
            owner.ability_bought
                && owner.chemicals >= MEND_COST
                && world
                    .get::<Damageable>(request.actor)
                    .is_some_and(|damage| damage.damage().amount("Blunt").raw() > 0)
        }
        _ => false,
    }
}

fn offer(
    query: &mut ContextActionsRequested,
    id: &str,
    label: &str,
    available: fn(&World, ContextRequest) -> bool,
    perform: fn(&mut World, ContextRequest),
) {
    query.offer(
        ContextAction {
            id: id.into(),
            label: LocalizedMessage::new(label),
        },
        available,
        perform,
    );
}

fn present_name(world: &mut World, actor: EntityUid, name: Option<PresentationName>) -> bool {
    match name {
        Some(name) => {
            if let Some(current) = world.get_mut::<PresentationName>(actor) {
                *current = name;
                world.dirty::<PresentationName>(actor);
                true
            } else {
                world.add_component(actor, name).is_ok()
            }
        }
        None => {
            world.remove_component::<PresentationName>(actor);
            true
        }
    }
}

fn present_appearance(world: &mut World, body: EntityUid, appearance: &Appearance) -> Option<()> {
    let organs = visual_organs(world, body)?;
    if !organs.keys().eq(appearance.organs.keys())
        || !present_name(world, body, appearance.name.clone())
    {
        return None;
    }
    // Only the existing public appearance components change. The organ references,
    // the controlled body, its equipment and its Mind are never exchanged.
    for ((_, uid), visual) in organs.into_iter().zip(appearance.organs.values()) {
        *world.get_mut::<VisualOrgan>(uid)? = visual.clone();
        world.dirty::<VisualOrgan>(uid);
    }
    Some(())
}

fn apply(world: &mut World, request: ContextRequest, id: &str) -> Option<()> {
    if !available(world, request, id) {
        return None;
    }
    let actor = request.actor;
    let owner = current_owner(world, actor)?;
    let mut restore = None;
    let success = match id {
        MASK => {
            let appearance = owner.sample.as_ref()?.appearance.clone();
            restore = Some(capture_appearance(world, actor)?);
            present_appearance(world, actor, &appearance).is_some()
        }
        RESTORE => {
            let appearance = owner.restore.clone()?;
            present_appearance(world, actor, &appearance).is_some()
        }
        MEND => {
            let mut delta = DamageSpecifier::default();
            delta.set("Blunt", DamageAmount::from_decimal("-12")?);
            matches!(
                apply_damage(world, actor, delta),
                Ok(DamageOutcome::Changed(_))
            )
        }
        PURCHASE => true,
        _ => return None,
    };
    if !success {
        return None;
    }
    let owner = world.resource_mut::<Scene>()?.changeling.as_mut()?;
    match id {
        MASK => {
            owner.chemicals -= MASK_COST;
            owner.restore = restore;
            owner.wore_sample = true;
        }
        RESTORE => owner.restore = None,
        PURCHASE => {
            owner.evolution -= MEND_PRICE;
            owner.ability_bought = true;
        }
        MEND => owner.chemicals -= MEND_COST,
        _ => unreachable!(),
    }
    Some(())
}

fn select(world: &mut World, actor: EntityUid, input: &mut ClientEventReceived) -> Option<()> {
    if input.context_handled || input.event.name.as_ref() != SELECT_CONTEXT_ACTION {
        return None;
    }
    let origin = input.origin?;
    if bound_owner(world, actor, origin) != Some(&current_owner(world, actor)?.user) {
        return None;
    }
    let value = &input.event.value;
    let (Some(NeutralValue::Entity(target)), Some(NeutralValue::Str(text))) =
        (value.field("target"), value.field("text"))
    else {
        return None;
    };
    if world.entity_by_net(*target) != Some(actor) {
        return None;
    }
    let id = match text.as_ref() {
        MASK_LABEL => MASK,
        RESTORE_LABEL => RESTORE,
        PURCHASE_LABEL => PURCHASE,
        MEND_LABEL => MEND,
        _ => return None,
    };
    input.context_handled = true;
    perform_unique_context_action_by_label(
        world,
        ContextRequest {
            actor,
            target: actor,
            range: RANGE,
        },
        id,
        text,
        |_, label| label.key.clone(),
    )
    .ok()
}

fn recharge(world: &mut World, _: f32) {
    let Some(owner) = scene(world).and_then(|scene| scene.changeling.as_ref()) else {
        return;
    };
    let Some(body) = world.get::<Mind>(owner.mind).map(Mind::body) else {
        return;
    };
    let now = world.current_tick().0;
    if now < owner.recharge_at || current_owner(world, body).is_none() {
        return;
    }
    let rate = world.resource::<SimTime>().map_or(30, SimTime::tick_rate);
    if let Some(owner) = world
        .resource_mut::<Scene>()
        .and_then(|scene| scene.changeling.as_mut())
    {
        owner.chemicals = owner.chemicals.saturating_add(1).min(MAX_CHEMICALS);
        owner.recharge_at = now.saturating_add(rate.saturating_mul(8));
    }
}

struct ResultProvider;
impl RoundObjectiveProvider for ResultProvider {
    fn objectives(&self, world: &World) -> Vec<ObjectiveOutcome> {
        let Some(owner) = scene(world).and_then(|scene| scene.changeling.as_ref()) else {
            return vec![];
        };
        vec![ObjectiveOutcome {
            player: Some(owner.user.clone()),
            objective: ROLE.into(),
            completed: owner.sample.is_some() && owner.wore_sample && owner.ability_bought,
            private_role_name: Some("changeling".into()),
            description: Some(GOAL.into()),
        }]
    }
}

struct GrandChangeling;
impl System for GrandChangeling {
    fn initialize(&mut self, init: &mut SystemInit<'_>) {
        init.subscribe_broadcast::<RoundStarted, _>(|world, event| {
            assign(world, event);
        });
        init.subscribe::<Hands, InputCommandReceived, _>(|world, actor, event| {
            begin(world, actor, event);
        });
        init.subscribe_broadcast::<DoAfterFinished, _>(|world, event| {
            finish(world, event);
        });
        init.subscribe::<Hands, ContextActionsRequested, _>(|_, _, query| {
            offer(
                query,
                MASK,
                MASK_LABEL,
                |world, request| available(world, request, MASK),
                |world, request| {
                    apply(world, request, MASK);
                },
            );
            offer(
                query,
                RESTORE,
                RESTORE_LABEL,
                |world, request| available(world, request, RESTORE),
                |world, request| {
                    apply(world, request, RESTORE);
                },
            );
            offer(
                query,
                PURCHASE,
                PURCHASE_LABEL,
                |world, request| available(world, request, PURCHASE),
                |world, request| {
                    apply(world, request, PURCHASE);
                },
            );
            offer(
                query,
                MEND,
                MEND_LABEL,
                |world, request| available(world, request, MEND),
                |world, request| {
                    apply(world, request, MEND);
                },
            );
        });
        init.subscribe::<Hands, ClientEventReceived, _>(|world, actor, event| {
            select(world, actor, event);
        });
        init.subscribe_broadcast::<RoundRestartCleanup, _>(|world, event| {
            if world
                .resource::<Scene>()
                .is_some_and(|scene| scene.round == event.round)
            {
                world.remove_resource::<Scene>();
            }
        });
    }
}

pub(crate) fn register_changeling(ctx: &mut RegisterContext<'_>) {
    ctx.system(GrandChangeling).tick_phase(
        TickPhase::PostPhysics,
        "station.grand_changeling_glands",
        recharge,
    );
}
