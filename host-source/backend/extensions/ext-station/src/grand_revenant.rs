use std::collections::BTreeSet;

use crucible_damage::{
    DamageAmount, DamageModify, DamageOutcome, DamageSpecifier, Damageable, apply_damage_committing,
};
use crucible_ecs::{Component, EntityUid, System, SystemInit, Tick, World};
use crucible_ext::RegisterContext;
use crucible_interaction::{
    ACTION_INTERACT, ActionStage, INTERACTION_FEEDBACK, InteractionKind, InteractionRequest,
    check_actor_action, check_reach,
};
use crucible_items::Item;
use crucible_loop::{CurrentRoundPhase, ObjectiveOutcome, RoundPhase, RoundRestartCleanup};
use crucible_map::{MapGrid, Transform, Vec2, entities_on_tile, get_tile};
use crucible_physics::ecs::Fixtures;
use crucible_players::{NetUserId, Players};
use crucible_replication::{
    ButtonState, EventTarget, InputCommandReceived, NeutralValue, PresentationName,
    PrototypeOverride, send_network_event,
};
use crucible_roles::{
    AdmissionContext, Mind, ObserverActions, PrivateRole, claim_observer_guest_body,
    is_authoritative,
};
use crucible_rounds::{RoundObjectiveProvider, register_objective_provider};
use crucible_vitals::{VitalState, Vitals};

pub(crate) const PRESET: &str = "StationGrandRevenant";
const ROLE: &str = "station-grand-revenant";
const OBJECTIVE: &str = "station-grand-revenant.crew";
const BODY: &str = "CrucibleGrandRevenant";
const STAFF: &str = "CrucibleGrandConsecratedStaff";
const OFFER_AT: Vec2 = Vec2::new(105.5, 14.5);
const BODY_AT: Vec2 = Vec2::new(104.5, 14.5);
const STAFF_AT: Vec2 = Vec2::new(107.5, 14.5);
const SHOP_AT: [(Rite, Vec2); 2] = [
    (Rite::Wound, Vec2::new(103.5, 14.5)),
    (Rite::Chill, Vec2::new(108.5, 14.5)),
];
const REACH: f32 = 1.5;
const SIPHON_GAIN: u8 = 6;
const ESSENCE_CAP: u8 = 18;
const PURCHASE: u8 = 4;
const CAST: u8 = 2;
const RECOVERY_TICKS: u32 = 12;
const HOLY: &str = "Holy";

struct RevenantBody;
impl Component for RevenantBody {}

#[derive(Clone, Copy, Debug, Eq, Ord, PartialEq, PartialOrd)]
enum Rite {
    Wound,
    Chill,
}

impl Rite {
    fn label(self) -> &'static str {
        match self {
            Self::Wound => "Wound rite",
            Self::Chill => "Chill rite",
        }
    }

    fn damage(self) -> (&'static str, i32) {
        match self {
            Self::Wound => ("Cellular", 900),
            Self::Chill => ("Cold", 1200),
        }
    }
}

#[derive(Clone, Copy)]
struct Control {
    entity: EntityUid,
    at: Vec2,
}

struct Encounter {
    round: u32,
    grid: EntityUid,
    body: EntityUid,
    offer: Control,
    shop: [(Rite, Control); 2],
    owned: Vec<EntityUid>,
    mind: Option<EntityUid>,
    claiming: bool,
    essence: u8,
    drained: BTreeSet<EntityUid>,
    unlocked: BTreeSet<Rite>,
    selected: Option<Rite>,
    next_attack: Tick,
}

fn solid_floor(world: &World, grid: EntityUid, at: Vec2) -> bool {
    get_tile(world, grid, MapGrid::tile_indices(at)).is_some_and(|tile| !tile.is_empty())
}

fn control(
    world: &mut World,
    owned: &mut Vec<EntityUid>,
    grid: EntityUid,
    at: Vec2,
    prototype: &str,
    label: &str,
) -> Result<Control, String> {
    let entity = mount(world, owned, grid, prototype, at, true)?;
    world
        .add_component(entity, PrototypeOverride(Some("SignalButton".into())))
        .map_err(|error| error.to_string())?;
    world
        .add_component(entity, PresentationName(label.into()))
        .map_err(|error| error.to_string())?;
    Ok(Control { entity, at })
}

pub(crate) fn install(world: &mut World, grid: EntityUid, round: u32) -> Result<(), String> {
    if world.resource::<Encounter>().is_some()
        || [OFFER_AT, BODY_AT, STAFF_AT]
            .into_iter()
            .chain(SHOP_AT.map(|(_, at)| at))
            .any(|at| {
                !solid_floor(world, grid, at)
                    || entities_on_tile(world, grid, MapGrid::tile_indices(at))
                        .into_iter()
                        .any(|uid| world.has::<Fixtures>(uid) || world.has::<Item>(uid))
            })
    {
        return Err("Grand Revenant requires its original clear Arrivals deck".into());
    }
    let mut owned = Vec::new();
    let result = (|| {
        let body = mount(world, &mut owned, grid, BODY, BODY_AT, false)?;
        world
            .add_component(body, RevenantBody)
            .map_err(|error| error.to_string())?;
        mount(world, &mut owned, grid, STAFF, STAFF_AT, false)?;
        let offer = control(
            world,
            &mut owned,
            grid,
            OFFER_AT,
            "CrucibleGrandRevenantOffer",
            "revenant guest offer",
        )?;
        let [wound, chill] = SHOP_AT;
        let mut mount_rite = |(rite, at): (Rite, Vec2)| {
            let label = format!("{} · {PURCHASE} essence", rite.label());
            control(
                world,
                &mut owned,
                grid,
                at,
                "CrucibleGrandRevenantRite",
                &label,
            )
            .map(|site| (rite, site))
        };
        let shop = [mount_rite(wound)?, mount_rite(chill)?];
        end_round_by(world, round, crew_victory)?;
        register_objective_provider(world, round, OBJECTIVE, Results)?;
        Ok((body, offer, shop))
    })();
    match result {
        Ok((body, offer, shop)) => {
            world.insert_resource(Encounter {
                round,
                grid,
                body,
                offer,
                shop,
                owned,
                mind: None,
                claiming: false,
                essence: 0,
                drained: BTreeSet::new(),
                unlocked: BTreeSet::new(),
                selected: None,
                next_attack: Tick(0),
            });
            Ok(())
        }
        Err(error) => {
            for entity in owned.into_iter().rev() {
                world.delete(entity);
            }
            Err(error)
        }
    }
}

fn current(world: &World, phase: RoundPhase) -> Option<&Encounter> {
    let run = world.resource::<Encounter>()?;
    let active = world.resource::<CurrentRoundPhase>()?;
    (active_mode(world) == Some(PRESET) && active.round == run.round && active.phase == phase)
        .then_some(run)
}

fn alive(world: &World, actor: EntityUid) -> bool {
    !world.terminating_or_deleted(actor)
        && world
            .get::<Vitals>(actor)
            .is_some_and(|vitals| vitals.state() == VitalState::Alive)
}

fn reach(world: &World, grid: EntityUid, actor: EntityUid, target: EntityUid) -> bool {
    [actor, target]
        .into_iter()
        .all(|uid| world.get::<Transform>(uid).and_then(Transform::grid_uid) == Some(grid))
        && check_reach(
            world,
            InteractionRequest {
                actor,
                target,
                kind: InteractionKind::Hand,
                range: REACH,
            },
        )
        .is_ok()
}

fn mounted(world: &World, grid: EntityUid, control: Control) -> bool {
    !world.terminating_or_deleted(control.entity)
        && solid_floor(world, grid, control.at)
        && world.get::<Transform>(control.entity).is_some_and(|pose| {
            pose.parent() == Some(grid) && pose.anchored() && pose.local_position() == control.at
        })
}

fn target(world: &World, input: &InputCommandReceived) -> Option<(Origin, EntityUid)> {
    if input.function.as_ref() != "Use"
        || input.state != ButtonState::Down
        || !device_use_tick_is_current(world.current_tick(), input.client_tick)
    {
        return None;
    }
    Some((input.origin?, world.entity_by_net(input.target?)?))
}

fn feedback(world: &mut World, user: NetUserId, message: String) {
    send_network_event(
        world,
        EventTarget::Player(user),
        INTERACTION_FEEDBACK,
        NeutralValue::str(message),
    );
}

fn claim(world: &mut World, observer: EntityUid, input: &InputCommandReceived) -> Option<()> {
    let (origin, target) = target(world, input)?;
    let user = bound_owner(world, observer, origin)?.clone();
    let context = AdmissionContext::capture(world, &user, origin.0).ok()?;
    let run = current(world, RoundPhase::InRound)?;
    let body = run.body;
    if run.mind.is_some()
        || run.claiming
        || target != run.offer.entity
        || !hidden_role_permitted(world, &user)
        || !alive(world, body)
        || world.get::<Transform>(body)?.grid_uid() != Some(run.grid)
        || !mounted(world, run.grid, run.offer)
        || !reach(world, run.grid, observer, target)
    {
        return None;
    }
    world.resource_mut::<Encounter>()?.claiming = true;
    let assignment = PrivateRole {
        id: ROLE.into(),
        briefing: "Siphon living crew to collect essence. Buy and select a rite at an Arrivals control. The same control toggles back to siphoning.".into(),
        objectives: vec!["Siphon a living crew member, then harm the crew using a purchased rite.".into()],
    };
    let result = claim_observer_guest_body(world, &context, observer, body, assignment);
    let run = world.resource_mut::<Encounter>()?;
    run.claiming = false;
    run.mind = Some(result.ok()?.mind);
    world.delete(target);
    feedback(world, user, "You control the revenant. Essence: 0.".into());
    Some(())
}

fn revenant_user(
    world: &World,
    run: &Encounter,
    actor: EntityUid,
    origin: Origin,
) -> Option<NetUserId> {
    let user = bound_owner(world, actor, origin)?;
    let mind = world.get::<Mind>(run.mind?)?;
    (actor == run.body
        && mind.body() == actor
        && mind.user() == user
        && mind.private_role(ROLE).is_some()
        && alive(world, actor))
    .then(|| user.clone())
}

fn crew_mind(world: &World, run: &Encounter, target: EntityUid) -> Option<EntityUid> {
    if !alive(world, target) {
        return None;
    }
    let players = world.resource::<Players>()?;
    let user = players.user_of(target)?;
    let context =
        AdmissionContext::capture(world, user, players.session(user)?.connection()).ok()?;
    if !is_authoritative(world, &context, target) {
        return None;
    }
    world
        .query::<Mind>()
        .into_snapshot()
        .into_iter()
        .find(|&entity| {
            world.get::<Mind>(entity).is_some_and(|mind| {
                mind.round() == run.round
                    && mind.body() == target
                    && mind.user() == user
                    && mind.public_role().is_some()
            })
        })
}

fn visit_shop(world: &mut World, user: NetUserId, rite: Rite) -> Option<()> {
    let run = world.resource_mut::<Encounter>()?;
    if !run.unlocked.contains(&rite) {
        run.essence = run.essence.checked_sub(PURCHASE)?;
        run.unlocked.insert(rite);
    }
    let selection = if run.selected == Some(rite) {
        None
    } else {
        Some(rite)
    };
    run.selected = selection;
    let name = selection.map_or("Soul siphon", Rite::label);
    let message = format!("{name} selected. Essence: {}.", run.essence);
    feedback(world, user, message);
    Some(())
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum Attack {
    Siphon(EntityUid),
    Cast(Rite),
}

fn permitted_attack(world: &World, run: &Encounter, target: EntityUid) -> Option<Attack> {
    if world.current_tick() < run.next_attack {
        return None;
    }
    let mind = crew_mind(world, run, target)?;
    match run.selected {
        Some(rite) if run.unlocked.contains(&rite) && run.essence >= CAST => {
            Some(Attack::Cast(rite))
        }
        None if run.essence <= ESSENCE_CAP - SIPHON_GAIN && !run.drained.contains(&mind) => {
            Some(Attack::Siphon(mind))
        }
        _ => None,
    }
}

fn attack(
    world: &mut World,
    actor: EntityUid,
    origin: Origin,
    target: EntityUid,
    user: NetUserId,
) -> Option<()> {
    let run = current(world, RoundPhase::InRound)?;
    let round = run.round;
    let attack = permitted_attack(world, run, target)?;
    let (kind, amount) = match attack {
        Attack::Siphon(_) => ("Cellular", 300),
        Attack::Cast(rite) => rite.damage(),
    };
    let mut damage = DamageSpecifier::default();
    damage.set(kind, DamageAmount::from_raw(amount));
    let outcome = apply_damage_committing(world, target, damage, |world, applied| {
        let Some(run) = current(world, RoundPhase::InRound) else {
            return false;
        };
        if run.round != round
            || revenant_user(world, run, actor, origin).as_ref() != Some(&user)
            || !reach(world, run.grid, actor, target)
            || permitted_attack(world, run, target) != Some(attack)
            || applied.applied().amount(kind).raw() <= 0
        {
            return false;
        }
        let Some(next) = world.current_tick().0.checked_add(RECOVERY_TICKS) else {
            return false;
        };
        let Some(run) = world.resource_mut::<Encounter>() else {
            return false;
        };
        match attack {
            Attack::Siphon(mind) => {
                run.essence += SIPHON_GAIN;
                run.drained.insert(mind);
            }
            Attack::Cast(_) => run.essence -= CAST,
        }
        run.next_attack = Tick(next);
        true
    })
    .ok()?;
    if matches!(outcome, DamageOutcome::Changed(_)) {
        let essence = current(world, RoundPhase::InRound)?.essence;
        feedback(world, user, format!("Essence: {essence}."));
    }
    Some(())
}

fn use_rite(world: &mut World, actor: EntityUid, input: &InputCommandReceived) -> Option<()> {
    let (origin, target) = target(world, input)?;
    let run = current(world, RoundPhase::InRound)?;
    let user = revenant_user(world, run, actor, origin)?;
    if !reach(world, run.grid, actor, target) {
        return None;
    }
    check_actor_action(world, actor, ACTION_INTERACT, ActionStage::Start).ok()?;
    let run = current(world, RoundPhase::InRound)?;
    if revenant_user(world, run, actor, origin).as_ref() != Some(&user)
        || !reach(world, run.grid, actor, target)
    {
        return None;
    }
    if let Some((rite, control)) = run
        .shop
        .iter()
        .copied()
        .find(|(_, control)| control.entity == target)
    {
        if !mounted(world, run.grid, control) {
            return None;
        }
        return visit_shop(world, user, rite);
    }
    attack(world, actor, origin, target, user)
}

fn destroyed(world: &World, run: &Encounter) -> bool {
    run.mind.is_some()
        && world
            .get::<Vitals>(run.body)
            .is_some_and(|vitals| vitals.state() == VitalState::Dead)
        && world
            .get::<Damageable>(run.body)
            .is_some_and(|damage| damage.damage().amount(HOLY).raw() > 0)
}

fn crew_victory(world: &World) -> Option<&'static str> {
    destroyed(world, current(world, RoundPhase::InRound)?)
        .then_some("The crew destroyed the revenant with Holy damage.")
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
            objective: OBJECTIVE.into(),
            completed: destroyed(world, run),
            private_role_name: None,
            description: Some("Destroy the revenant using Holy damage.".into()),
        }
}

struct GrandRevenant;
impl System for GrandRevenant {
    fn initialize(&mut self, init: &mut SystemInit<'_>) {
        init.subscribe::<ObserverActions, InputCommandReceived, _>(|world, actor, input| {
            claim(world, actor, input);
        });
        init.subscribe::<RevenantBody, InputCommandReceived, _>(|world, actor, input| {
            use_rite(world, actor, input);
        });
        init.subscribe::<RevenantBody, DamageModify, _>(|_, _, event| {
            let holy = event.damage.amount(HOLY);
            event.damage = DamageSpecifier::default();
            event.damage.set(HOLY, holy);
        });
        init.subscribe_broadcast::<RoundRestartCleanup, _>(|world, event| {
            if world
                .resource::<Encounter>()
                .is_some_and(|run| run.round == event.round)
                && let Some(run) = world.remove_resource::<Encounter>()
            {
                for entity in run.owned.into_iter().rev() {
                    world.delete(entity);
                }
            }
        });
    }
}

pub(crate) fn register_revenant(ctx: &mut RegisterContext<'_>) {
    ctx.system(GrandRevenant);
}
