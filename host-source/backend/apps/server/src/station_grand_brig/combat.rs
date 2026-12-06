//! Bound combat input for weapons enabled by the installed round.

use crucible_combat::{
    ACTION_ATTACK, COMBAT_INPUT_EVENT, CombatAction, CombatIntent, CombatSource, MeleeKind,
    stop_melee_reaction, submit,
};
use crucible_ecs::{
    Component, ComponentRegistry, EntityUid, NetworkPolicy, System, SystemInit, World,
};
use crucible_ext::{ComponentSpec, RegisterContext};
use crucible_interaction::{ActionStage, Hands, active_hand_item, check_actor_action};
use crucible_map::{Transform, Vec2, place, set_local_rotation, to_world};
use crucible_players::PlayerControlled;
use crucible_replication::{
    ClientEventReceived, NeutralValue as N, ReplicatedComponents, ReplicationError,
};
use crucible_status::{
    ActionPerformed, ActionTarget, PERFORM_ACTION_EVENT, grant_action, perform_action,
    revoke_action,
};

use super::super::{
    station_arena_deathmatch, station_grand_dragon, station_grand_revenant,
    station_grand_revolution, station_grand_xenoborgs, station_grand_zombie::is_turned,
};
use super::{allows_baton_stun, bound_owner, enabled};

pub(crate) const TOGGLE: &str = "StationToggleCombat";

#[derive(Default)]
struct CombatMode {
    action: Option<EntityUid>,
    enabled: bool,
}

impl Component for CombatMode {}

struct ActionView {
    icon: EntityUid,
    toggled: bool,
}

impl Component for ActionView {}

fn current_weapon(world: &World, actor: EntityUid) -> Option<EntityUid> {
    active_hand_item(world, actor)
        .ok()
        .flatten()
        .filter(|&weapon| {
            allows_baton_stun(world, actor, weapon)
                || station_grand_revolution::allows_baton(world, actor, weapon)
                || station_grand_revenant::allows_staff(world, actor, weapon)
                || station_grand_dragon::allows_pike(world, actor, weapon)
                || station_arena_deathmatch::allows_weapon(world, actor, weapon)
                || station_grand_xenoborgs::allows_wrench(world, actor, weapon)
        })
}

fn action_icon(world: &World, actor: EntityUid) -> Option<EntityUid> {
    current_weapon(world, actor).or_else(|| is_turned(world, actor).then_some(actor))
}

pub(crate) fn install_actor(world: &mut World, actor: EntityUid) {
    let _ = synchronize(world, actor);
}

pub(crate) fn is_combat_enabled(world: &World, actor: EntityUid) -> bool {
    world
        .get::<CombatMode>(actor)
        .is_some_and(|mode| mode.enabled)
}

fn synchronize(world: &mut World, actor: EntityUid) -> Option<()> {
    let action = world.get::<CombatMode>(actor).and_then(|mode| mode.action);
    match (action, action_icon(world, actor)) {
        (None, Some(icon)) => {
            let action = grant_action(world, actor, TOGGLE).ok()?;
            if place(world, action, Some(actor), Vec2::ZERO, 0.0).is_err()
                || world
                    .add_component(
                        action,
                        ActionView {
                            icon,
                            toggled: false,
                        },
                    )
                    .is_err()
            {
                revoke_action(world, action);
                return None;
            }
            if let Some(mode) = world.get_mut::<CombatMode>(actor) {
                mode.action = Some(action);
                world.dirty::<CombatMode>(actor);
            } else if world
                .add_component(
                    actor,
                    CombatMode {
                        action: Some(action),
                        enabled: false,
                    },
                )
                .is_err()
            {
                revoke_action(world, action);
                return None;
            }
        }
        (Some(action), None) => {
            *world.get_mut::<CombatMode>(actor)? = CombatMode::default();
            world.dirty::<CombatMode>(actor);
            revoke_action(world, action);
        }
        _ => {}
    }
    Some(())
}

fn toggle(world: &mut World, actor: EntityUid, event: &ActionPerformed) {
    if action_icon(world, actor).is_none() {
        return;
    }
    let Some(mode) = world.get_mut::<CombatMode>(actor) else {
        return;
    };
    if mode.action != Some(event.action) {
        return;
    }
    mode.enabled = !mode.enabled;
    let toggled = mode.enabled;
    world.dirty::<CombatMode>(actor);
    if let Some(view) = world.get_mut::<ActionView>(event.action) {
        view.toggled = toggled;
        world.dirty::<ActionView>(event.action);
    }
}

fn entity(world: &World, value: &N, field: &str) -> Option<EntityUid> {
    match value.field(field)? {
        N::Entity(entity) => world.entity_by_net(*entity),
        _ => None,
    }
}

fn aim_at(world: &mut World, actor: EntityUid, value: &N) -> Option<()> {
    let Some(N::Vec2([x, y])) = value.field("position") else {
        return None;
    };
    let frame = entity(world, value, "frame")?;
    let pose = world.get::<Transform>(actor)?;
    if world.get::<Transform>(frame)?.map_id() != pose.map_id() {
        return None;
    }
    let point = to_world(world, frame, Vec2::new(*x, *y))?;
    rotate_attack_toward(world, actor, point)
}

pub(crate) fn face_aim(world: &mut World, actor: EntityUid, point: Vec2) {
    let _ = rotate_attack_toward(world, actor, point);
}

fn rotate_attack_toward(world: &mut World, actor: EntityUid, point: Vec2) -> Option<()> {
    check_actor_action(world, actor, ACTION_ATTACK, ActionStage::Start).ok()?;
    let pose = world.get::<Transform>(actor)?;
    let offset = point - pose.world_position();
    if !offset.x.is_finite() || !offset.y.is_finite() || offset.length_squared() <= 1.0e-6 {
        return None;
    }
    let facing = f64::from(offset.x).atan2(-f64::from(offset.y));
    let parent_rotation = pose.world_rotation() - pose.local_rotation();
    set_local_rotation(world, actor, facing - parent_rotation).ok()
}

fn handle(world: &mut World, actor: EntityUid, input: &ClientEventReceived) -> Option<()> {
    let origin = input.origin?;
    let (connection, _) = origin;
    let user = bound_owner(world, actor, origin)?.clone();
    let value = &input.event.value;
    if entity(world, value, "actor")? != actor
        || value.field("connection") != Some(&N::UInt(connection.0))
    {
        return None;
    }
    let mode = world.get::<CombatMode>(actor)?;
    match input.event.name.as_ref() {
        PERFORM_ACTION_EVENT if value.field("target") == Some(&N::Null) => {
            let action = entity(world, value, "action")?;
            if mode.action == Some(action) {
                perform_action(world, actor, action, ActionTarget::Instant).ok()?;
            }
        }
        COMBAT_INPUT_EVENT => {
            if !station_arena_deathmatch::allows_combat_input(world, actor, input) {
                return None;
            }
            let weapon = current_weapon(world, actor)?;
            if entity(world, value, "weapon") != Some(weapon) {
                return None;
            }
            let (Some(N::UInt(id)), Some(N::Str(kind))) =
                (value.field("sequence"), value.field("kind"))
            else {
                return None;
            };
            let source = CombatSource::Player { user, connection };
            if kind.as_ref() == "stop-melee" {
                stop_melee_reaction(world, weapon, source, *id);
                return Some(());
            }
            if !mode.enabled {
                return None;
            }
            let action = match kind.as_ref() {
                "light" => CombatAction::Melee {
                    kind: MeleeKind::Light,
                    target: Some(entity(world, value, "target")?),
                },
                "heavy" => CombatAction::Melee {
                    kind: MeleeKind::Heavy,
                    target: None,
                },
                _ => return None,
            };
            aim_at(world, actor, value)?;
            submit(
                world,
                CombatIntent {
                    id: *id,
                    source,
                    actor,
                    weapon,
                    action,
                },
            );
        }
        _ => return None,
    }
    Some(())
}

struct BrigCombat;

impl System for BrigCombat {
    fn initialize(&mut self, init: &mut SystemInit<'_>) {
        init.subscribe::<CombatMode, ClientEventReceived, _>(|world, actor, event| {
            let _ = handle(world, actor, event);
        });
        init.subscribe::<CombatMode, ActionPerformed, _>(|world, actor, event| {
            toggle(world, actor, event);
        });
    }

    fn update(&mut self, world: &mut World, _: f32) {
        if enabled(world)
            || matches!(
                crucible_rounds::active_preset(world),
                Some(
                    station_grand_revolution::PRESET
                        | station_grand_revenant::PRESET
                        | station_grand_dragon::PRESET
                        | station_arena_deathmatch::PRESET
                        | station_grand_xenoborgs::PRESET
                )
            )
        {
            for actor in world.query::<(PlayerControlled, Hands)>().into_snapshot() {
                let _ = synchronize(world, actor);
            }
        }
    }
}

pub(super) fn register(ctx: &mut RegisterContext<'_>) {
    ctx.component(
        ComponentSpec::<CombatMode>::new("StationCombatMode").network(NetworkPolicy::AllViewers),
    )
    .component(
        ComponentSpec::<ActionView>::new("StationCombatAction").network(NetworkPolicy::AllViewers),
    )
    .system(BrigCombat);
}

pub(crate) fn register_replicated(
    replicated: &mut ReplicatedComponents,
    registry: &ComponentRegistry,
) -> Result<(), ReplicationError> {
    replicated.register::<CombatMode>(registry, |ctx, mode, _| {
        N::Struct(vec![
            ("action".into(), ctx.entity(mode.action)),
            ("enabled".into(), N::Bool(mode.enabled)),
        ])
    })?;
    replicated.register::<ActionView>(registry, |ctx, view, _| {
        N::Struct(vec![
            ("icon".into(), ctx.entity(Some(view.icon))),
            ("toggled".into(), N::Bool(view.toggled)),
        ])
    })
}
