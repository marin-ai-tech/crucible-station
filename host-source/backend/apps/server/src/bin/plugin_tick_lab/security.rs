use crucible_combat::{
    AppliedDamage, CombatAction, CombatGuard, CombatIntent, CombatOutcome, CombatReply,
    CombatResolved, CombatSource, MeleeKind, ShieldAction, apply_melee_hit_status,
    apply_melee_reaction, melee_profile_of, register_melee_hit_status, register_melee_reaction,
    register_shield_action, submit, synchronize_shield_action, toggle_shield_action,
};
use crucible_ecs::{EntityUid, System, SystemInit, World};
use crucible_ext::{RegisterContext, ServerRuntime};
use crucible_interaction::{ActionStage, active_hand_item, check_actor_action, release_held_at};
use crucible_map::{Transform, Vec2, set_local_rotation};
use crucible_players::{NetUserId, PlayerControlled, Players, SessionStatus};
use crucible_status::{
    ActionError, ActionPerformed, ActionTarget, ActiveStatus, ActiveStatuses, grant_action,
    perform_action,
};

const BLOCK_ACTION: &str = "StationToggleBlock";
const STUN: &str = "StationBatonStun";

pub(super) fn register(ctx: &mut RegisterContext<'_>) {
    register_melee_reaction(ctx, "StationMeleeReaction");
    register_melee_hit_status(ctx, "StationStunOnHit");
    register_shield_action(ctx, "StationShieldAction");
    ctx.system(SecurityFixture);
}

struct SecurityFixture;

impl System for SecurityFixture {
    fn initialize(&mut self, init: &mut SystemInit<'_>) {
        init.subscribe_broadcast::<CombatResolved, _>(|world, event| {
            apply_melee_reaction(world, event);
            apply_melee_hit_status(world, event, |_, _, _| {});
        });
        init.subscribe::<PlayerControlled, ActionPerformed, _>(|world, actor, event| {
            if let Some(source) = player_source(world, actor) {
                toggle_shield_action(world, actor, event.action, &source);
            }
        });
    }

    fn update(&mut self, world: &mut World, _: f32) {
        for shield in world.query::<ShieldAction>().into_snapshot() {
            synchronize_shield_action(
                world,
                shield,
                |world, actor| player_source(world, actor).is_some(),
                |world, actor, _| grant_action(world, actor, BLOCK_ACTION).ok(),
            );
        }
    }
}

fn player_source(world: &World, actor: EntityUid) -> Option<CombatSource> {
    let players = world.resource::<Players>()?;
    let user = players.user_of(actor)?;
    let session = players.session(user)?;
    (session.status() == SessionStatus::InGame && session.entity() == Some(actor)).then(|| {
        CombatSource::Player {
            user: user.clone(),
            connection: session.connection(),
        }
    })
}

pub(crate) fn verify_fixture(runtime: &mut ServerRuntime) -> bool {
    let world = runtime.world();
    if !world.entities().into_iter().any(|uid| {
        world.entity_meta(uid).and_then(|meta| meta.prototype()) == Some("LabSecurityProbe")
    }) {
        return true;
    }
    verify_equipment(runtime).is_some()
}

fn verify_equipment(runtime: &mut ServerRuntime) -> Option<()> {
    let world = runtime.world();
    let players = world.resource::<Players>()?;
    let actor = players
        .session(&NetUserId::new("signed-map-player-1"))?
        .entity()?;
    let target = players
        .session(&NetUserId::new("signed-map-player-2"))?
        .entity()?;
    let baton = active_hand_item(world, actor).ok()??;
    (world.entity_meta(baton)?.prototype()? == "Stunbaton").then_some(())?;
    verify_shield(runtime, actor, target)?;
    verify_baton(runtime, actor, target, baton)?;
    super::timed_use::verify_restraints(runtime, actor, target, baton)
}

fn verify_shield(runtime: &mut ServerRuntime, other: EntityUid, owner: EntityUid) -> Option<()> {
    let world = runtime.world_mut();
    let shield = active_hand_item(world, owner).ok()??;
    (world.entity_meta(shield)?.prototype()? == "RiotShield").then_some(())?;
    let state = world.get::<ShieldAction>(shield)?;
    (state.owner == Some(owner)).then_some(())?;
    let action = state.action?;
    matches!(
        perform_action(world, other, action, ActionTarget::Instant),
        Err(ActionError::NotOwner)
    )
    .then_some(())?;
    world
        .get::<CombatGuard>(shield)?
        .raised_by()
        .is_none()
        .then_some(())?;
    perform_action(world, owner, action, ActionTarget::Instant).ok()?;
    (world.get::<CombatGuard>(shield)?.raised_by() == Some(owner)).then_some(())?;
    let pose = world.get::<Transform>(owner)?;
    let grid = pose.grid_uid()?;
    let at = pose.local_position() + Vec2::new(0.0, 1.0);
    release_held_at(world, owner, shield, grid, at).then_some(())?;
    runtime.run_ticks(2);
    let world = runtime.world();
    let state = world.get::<ShieldAction>(shield)?;
    (state.owner.is_none()
        && state.action.is_none()
        && world.terminating_or_deleted(action)
        && world.get::<CombatGuard>(shield)?.raised_by().is_none())
    .then_some(())
}

fn verify_baton(
    runtime: &mut ServerRuntime,
    actor: EntityUid,
    target: EntityUid,
    baton: EntityUid,
) -> Option<()> {
    let world = runtime.world_mut();
    let source = player_source(world, actor)?;
    let interval = melee_profile_of(world, baton, MeleeKind::Light)?.interval_ticks;
    let strike = |world: &mut World, id| {
        submit(
            world,
            CombatIntent {
                id,
                source: source.clone(),
                actor,
                weapon: baton,
                action: CombatAction::Melee {
                    kind: MeleeKind::Light,
                    target: Some(target),
                },
            },
        )
    };
    set_local_rotation(world, actor, 0.0).ok()?;
    matches!(strike(world, 1), CombatReply::Resolved(CombatOutcome::Melee { contacts, .. }) if contacts.is_empty())
        .then_some(())?;
    stun(world, target).is_none().then_some(())?;
    runtime.run_ticks(interval);

    let world = runtime.world_mut();
    set_local_rotation(world, actor, std::f64::consts::FRAC_PI_2).ok()?;
    matches!(strike(world, 2), CombatReply::Resolved(CombatOutcome::Melee { contacts, .. })
        if matches!(contacts.as_slice(), [hit] if hit.target == target && matches!(hit.damage, AppliedDamage::Changed(_))))
        .then_some(())?;
    let ends_at = stun(world, target)?.ends_at().0;
    (ends_at == world.current_tick().0 + 100
        && check_actor_action(world, target, "move", ActionStage::Start).is_err())
    .then_some(())?;
    runtime.run_ticks(interval);

    let world = runtime.world_mut();
    matches!(
        strike(world, 3),
        CombatReply::Resolved(CombatOutcome::Melee { .. })
    )
    .then_some(())?;
    let refreshed = stun(world, target)?.ends_at().0;
    (refreshed == ends_at + interval).then_some(())?;
    runtime.run_ticks(100);
    let world = runtime.world_mut();
    (stun(world, target).is_none()
        && check_actor_action(world, target, "move", ActionStage::Start).is_ok())
    .then_some(())
}

fn stun(world: &World, target: EntityUid) -> Option<&ActiveStatus> {
    world
        .get::<ActiveStatuses>(target)?
        .iter()
        .filter_map(|uid| world.get::<ActiveStatus>(uid))
        .find(|status| status.definition_id() == STUN)
}
