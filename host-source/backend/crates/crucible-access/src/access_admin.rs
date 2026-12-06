//! Server-authoritative credential administration; no client UI is assumed.
mod dual;

pub use dual::{
    IdConsoleForm, IdConsoleInput, IdConsoleSlot, IdConsoleSlotAction, IdConsoleState,
    IdConsoleView, PendingIdConsoleWrite, capture_id_console_write, close_id_console,
    execute_id_console_write, open_id_console, read_id_console, transfer_id_console_card,
};

use std::collections::{BTreeMap, BTreeSet};
use std::sync::atomic::{AtomicU64, Ordering};

use crucible_ecs::{Component, EntityUid, System, SystemInit, Tick, World};
use crucible_ext::{ComponentSpec, FieldError, RegisterContext};
use crucible_interaction::{
    ACTION_INTERACT, ActionStage, Hands, InteractionKind, InteractionRequest, active_hand_item,
    check_actor_action, check_reach,
};
use crucible_items::{
    Item, ItemLocation, TransferDestination, equipped_item, item_location, transfer,
};
use crucible_loop::{CurrentRoundPhase, RoundPhase, RoundRestartCleanup};
use crucible_map::{Vec2, set_parent_with};
use crucible_players::{
    ConnectionId, NetUserId, PlayerControlled, PlayerDetached, Players, SessionStatus,
};
use crucible_proto::FieldType;
use crucible_replication::{
    ButtonState, ClientEventReceived, EventTarget, InputCommandReceived, NeutralValue as N,
    send_network_event,
};

use crate::{ACCESS_TAG_KIND, AccessCredential, AccessReader, check_access};

const SLOT: &str = "credential";
const RANGE: f32 = 2.0;
const COMMIT: &str = "station-access-admin-commit";
const EJECT: &str = "station-access-admin-eject";
const OPENED: &str = "station-access-admin-opened";
static NEXT_FORM: AtomicU64 = AtomicU64::new(1);

#[derive(Clone, Debug, PartialEq, Eq)]
struct Control {
    user: NetUserId,
    connection: ConnectionId,
    generation: u64,
    round: u32,
}

#[derive(Clone)]
struct Form {
    control: Control,
    card: EntityUid,
    item_identity: u64,
    location_revision: u64,
    identity: u64,
    revision: u64,
    token: u64,
}

struct AccessConsole {
    delegable: BTreeSet<String>,
    forms: BTreeMap<EntityUid, Form>,
}
impl Component for AccessConsole {}

/// Confirmed server-side changes for the current round.
#[derive(Clone, Debug)]
pub struct AccessAuditEntry {
    pub tick: Tick,
    pub round: u32,
    pub operator: NetUserId,
    pub console: EntityUid,
    pub card: EntityUid,
    pub added: BTreeSet<String>,
    pub removed: BTreeSet<String>,
}
#[derive(Default)]
pub struct AccessAudit(pub Vec<AccessAuditEntry>);

fn control(world: &World, actor: EntityUid) -> Option<Control> {
    if world.terminating_or_deleted(actor) {
        return None;
    }
    let phase = world.resource::<CurrentRoundPhase>()?;
    if phase.phase != RoundPhase::InRound {
        return None;
    }
    let user = &world.get::<PlayerControlled>(actor)?.user;
    let session = world.resource::<Players>()?.session(user)?;
    (session.status() == SessionStatus::InGame && session.entity() == Some(actor)).then(|| {
        Control {
            user: user.clone(),
            connection: session.connection(),
            generation: session.control_generation(),
            round: phase.round,
        }
    })
}

fn can_reach(world: &World, actor: EntityUid, console: EntityUid) -> bool {
    world.has::<AccessConsole>(console)
        && world.has::<AccessReader>(console)
        && check_reach(
            world,
            InteractionRequest {
                actor,
                target: console,
                kind: InteractionKind::Hand,
                range: RANGE,
            },
        )
        .is_ok()
}

fn authorized(world: &mut World, actor: EntityUid, console: EntityUid, expected: &Control) -> bool {
    if control(world, actor).as_ref() != Some(expected) || !can_reach(world, actor, console) {
        return false;
    }
    check_actor_action(world, actor, ACTION_INTERACT, ActionStage::Start).is_ok()
        && check_access(world, actor, console)
        && control(world, actor).as_ref() == Some(expected)
        && can_reach(world, actor, console)
}

fn insert(world: &mut World, actor: EntityUid, console: EntityUid, expected: &Control) -> bool {
    if !authorized(world, actor, console, expected) || equipped_item(world, console, SLOT).is_some()
    {
        return false;
    }
    let Ok(Some(card)) = active_hand_item(world, actor) else {
        return false;
    };
    if !world.has::<AccessCredential>(card) {
        return false;
    }
    let Some(item) = world.get::<Item>(card) else {
        return false;
    };
    let (item_identity, item_revision) = (item.identity(), item.location_revision());
    let Some(slot) = world
        .get::<Hands>(actor)
        .map(|hands| hands.active_slot().to_owned())
    else {
        return false;
    };
    let Some(source @ ItemLocation::Equipment(_)) = item_location(world, card).cloned() else {
        return false;
    };
    if !matches!(&source, ItemLocation::Equipment(place) if place.owner == actor) {
        return false;
    }
    if !authorized(world, actor, console, expected)
        || active_hand_item(world, actor) != Ok(Some(card))
        || world
            .get::<Hands>(actor)
            .is_none_or(|hands| hands.active_slot() != slot)
        || world.get::<Item>(card).is_none_or(|item| {
            item.identity() != item_identity || item.location_revision() != item_revision
        })
        || item_location(world, card) != Some(&source)
        || equipped_item(world, console, SLOT).is_some()
    {
        return false;
    }
    if transfer(
        world,
        card,
        Some(&source),
        TransferDestination::Equipment {
            owner: console,
            slot: SLOT,
        },
    )
    .is_err()
    {
        return false;
    }
    if set_parent_with(world, card, console, Vec2::ZERO, 0.0).is_err() {
        if let ItemLocation::Equipment(place) = &source {
            let current = item_location(world, card).cloned();
            let _ = transfer(
                world,
                card,
                current.as_ref(),
                TransferDestination::Equipment {
                    owner: place.owner,
                    slot: &place.slot,
                },
            );
        }
        return false;
    }
    if let Some(console) = world.get_mut::<AccessConsole>(console) {
        console.forms.clear();
    }
    world.dirty::<Hands>(actor);
    true
}

fn open(world: &mut World, actor: EntityUid, console: EntityUid, expected: &Control) -> bool {
    if !authorized(world, actor, console, expected) {
        return false;
    }
    let Some(card) = equipped_item(world, console, SLOT) else {
        return false;
    };
    let Some(item) = world.get::<Item>(card) else {
        return false;
    };
    let location_revision = item.location_revision();
    let item_identity = item.identity();
    let Some(credential) = world.get::<AccessCredential>(card) else {
        return false;
    };
    let (identity, revision) = (credential.identity(), credential.revision());
    let tags = credential
        .tags()
        .iter()
        .map(|tag| N::str(tag.as_str()))
        .collect();
    let Some(console_net) = world.net_entity(console) else {
        return false;
    };
    let Some(card_net) = world.net_entity(card) else {
        return false;
    };
    let token = NEXT_FORM
        .try_update(Ordering::Relaxed, Ordering::Relaxed, |id| id.checked_add(1))
        .expect("access form nonce exhausted");
    let form = Form {
        control: expected.clone(),
        card,
        item_identity,
        location_revision,
        identity,
        revision,
        token,
    };
    let Some(state) = world.get_mut::<AccessConsole>(console) else {
        return false;
    };
    if !state.forms.contains_key(&actor) && state.forms.len() >= 64 {
        return false;
    }
    state.forms.insert(actor, form);
    let delegable = state
        .delegable
        .iter()
        .map(|tag| N::str(tag.as_str()))
        .collect();
    send_network_event(
        world,
        EventTarget::Player(expected.user.clone()),
        OPENED,
        N::Struct(vec![
            ("console".into(), N::Entity(console_net)),
            ("card".into(), N::Entity(card_net)),
            ("token".into(), N::UInt(token)),
            ("revision".into(), N::UInt(revision)),
            ("tags".into(), N::List(tags)),
            ("delegable".into(), N::List(delegable)),
        ]),
    );
    true
}

fn commit(world: &mut World, actor: EntityUid, value: &N) {
    if !try_commit(world, actor, value)
        && let Some(current) = control(world, actor)
    {
        send_network_event(
            world,
            EventTarget::Player(current.user),
            "station-access-admin-rejected",
            N::str("Access change rejected"),
        );
    }
}
fn try_commit(world: &mut World, actor: EntityUid, value: &N) -> bool {
    let (
        Some(N::Entity(console_net)),
        Some(N::UInt(token)),
        Some(N::UInt(revision)),
        Some(N::List(values)),
    ) = (
        value.field("console"),
        value.field("token"),
        value.field("revision"),
        value.field("tags"),
    )
    else {
        return false;
    };
    let Some(console) = world.entity_by_net(*console_net) else {
        return false;
    };
    let Some(form) = world
        .get::<AccessConsole>(console)
        .and_then(|state| state.forms.get(&actor))
        .cloned()
    else {
        return false;
    };
    if form.token != *token
        || form.revision != *revision
        || !authorized(world, actor, console, &form.control)
    {
        return false;
    }
    let mut tags = BTreeSet::new();
    for value in values {
        let N::Str(tag) = value else {
            return false;
        };
        if !tags.insert(tag.to_string()) {
            return false;
        }
    }
    let Some(state) = world.get::<AccessConsole>(console) else {
        return false;
    };
    if state
        .forms
        .get(&actor)
        .is_none_or(|current| current.token != form.token)
        || equipped_item(world, console, SLOT) != Some(form.card)
        || world.get::<Item>(form.card).is_none_or(|item| {
            item.identity() != form.item_identity
                || item.location_revision() != form.location_revision
        })
    {
        return false;
    }
    let Some(credential) = world.get::<AccessCredential>(form.card) else {
        return false;
    };
    if credential.identity() != form.identity || credential.revision() != form.revision {
        return false;
    }
    let added: BTreeSet<_> = tags.difference(credential.tags()).cloned().collect();
    let removed: BTreeSet<_> = credential.tags().difference(&tags).cloned().collect();
    if added.is_empty() && removed.is_empty()
        || !added
            .union(&removed)
            .all(|tag| state.delegable.contains(tag))
    {
        return false;
    }
    if control(world, actor).as_ref() != Some(&form.control)
        || !can_reach(world, actor, console)
        || world.resource::<AccessAudit>().is_none()
    {
        return false;
    }
    let Some(credential) = world.get_mut::<AccessCredential>(form.card) else {
        return false;
    };
    if credential.identity() != form.identity || credential.revision() != form.revision {
        return false;
    }
    if !credential.replace_tags(tags) {
        return false;
    }
    world.dirty::<AccessCredential>(form.card);
    if let Some(state) = world.get_mut::<AccessConsole>(console) {
        state.forms.clear();
    }
    let tick = world.current_tick();
    if let Some(audit) = world.resource_mut::<AccessAudit>() {
        audit.0.push(AccessAuditEntry {
            tick,
            round: form.control.round,
            operator: form.control.user,
            console,
            card: form.card,
            added,
            removed,
        });
    }
    true
}

fn eject(world: &mut World, actor: EntityUid, value: &N) -> bool {
    let Some(N::Entity(net)) = value.field("console") else {
        return false;
    };
    let Some(console) = world.entity_by_net(*net) else {
        return false;
    };
    let Some(expected) = control(world, actor) else {
        return false;
    };
    if !authorized(world, actor, console, &expected) || active_hand_item(world, actor) != Ok(None) {
        return false;
    }
    let Some(card) = equipped_item(world, console, SLOT) else {
        return false;
    };
    let Some(source) = item_location(world, card).cloned() else {
        return false;
    };
    let Some(item) = world.get::<Item>(card) else {
        return false;
    };
    let (item_identity, item_revision) = (item.identity(), item.location_revision());
    let Some(slot) = world
        .get::<Hands>(actor)
        .map(|hands| hands.active_slot().to_owned())
    else {
        return false;
    };
    if !authorized(world, actor, console, &expected)
        || equipped_item(world, console, SLOT) != Some(card)
        || item_location(world, card) != Some(&source)
        || active_hand_item(world, actor) != Ok(None)
        || world
            .get::<Hands>(actor)
            .is_none_or(|hands| hands.active_slot() != slot)
        || world.get::<Item>(card).is_none_or(|item| {
            item.identity() != item_identity || item.location_revision() != item_revision
        })
    {
        return false;
    }
    if transfer(
        world,
        card,
        Some(&source),
        TransferDestination::Equipment {
            owner: actor,
            slot: &slot,
        },
    )
    .is_err()
    {
        return false;
    }
    if set_parent_with(world, card, actor, Vec2::ZERO, 0.0).is_err() {
        let current = item_location(world, card).cloned();
        let _ = transfer(
            world,
            card,
            current.as_ref(),
            TransferDestination::Equipment {
                owner: console,
                slot: SLOT,
            },
        );
        return false;
    }
    if let Some(state) = world.get_mut::<AccessConsole>(console) {
        state.forms.clear();
    }
    world.dirty::<Hands>(actor);
    true
}

struct AccessAdminSystem;
impl System for AccessAdminSystem {
    fn initialize(&mut self, init: &mut SystemInit<'_>) {
        init.insert_resource(AccessAudit::default());
        init.subscribe::<Hands, InputCommandReceived, _>(|world, actor, input| {
            if input.function.as_ref() != "Use" || input.state != ButtonState::Down {
                return;
            }
            let Some(expected) = control(world, actor) else {
                return;
            };
            let Some((connection, binding)) = input.origin else {
                return;
            };
            if connection != expected.connection
                || binding.entity != actor
                || binding.generation != expected.generation
                || binding.round != expected.round
            {
                return;
            }
            let Some(console) = input.target.and_then(|target| world.entity_by_net(target)) else {
                return;
            };
            if !world.has::<AccessConsole>(console) {
                return;
            }
            let accepted = if active_hand_item(world, actor).ok().flatten().is_some() {
                insert(world, actor, console, &expected)
            } else {
                open(world, actor, console, &expected)
            };
            if !accepted {
                send_network_event(
                    world,
                    EventTarget::Player(expected.user),
                    "station-access-admin-rejected",
                    N::str("Console request rejected"),
                );
            }
        });
        init.subscribe::<Hands, ClientEventReceived, _>(|world, actor, input| {
            let Some(expected) = control(world, actor) else {
                return;
            };
            let Some((connection, binding)) = input.origin else {
                return;
            };
            if connection != expected.connection
                || binding.entity != actor
                || binding.generation != expected.generation
                || binding.round != expected.round
            {
                return;
            }
            match input.event.name.as_ref() {
                COMMIT => commit(world, actor, &input.event.value),
                EJECT if !eject(world, actor, &input.event.value) => send_network_event(
                    world,
                    EventTarget::Player(expected.user),
                    "station-access-admin-rejected",
                    N::str("Console request rejected"),
                ),
                _ => {}
            }
        });
        init.subscribe::<PlayerControlled, PlayerDetached, _>(|world, actor, _| {
            let mut consoles = world.query::<AccessConsole>();
            while let Some(console) = consoles.next(world) {
                if let Some(state) = world.get_mut::<AccessConsole>(console) {
                    state.forms.remove(&actor);
                }
            }
        });
        init.subscribe_broadcast::<RoundRestartCleanup, _>(|world, _| {
            if let Some(audit) = world.resource_mut::<AccessAudit>() {
                audit.0.clear();
            }
            let mut consoles = world.query::<AccessConsole>();
            while let Some(console) = consoles.next(world) {
                if let Some(state) = world.get_mut::<AccessConsole>(console) {
                    state.forms.clear();
                }
            }
        });
    }
}

/// Registers the opt-in credential administration consoles and their audit resource.
pub fn register(ctx: &mut RegisterContext<'_>) {
    ctx.component(
        ComponentSpec::<AccessConsole>::new("AccessAdminConsole")
            .field(
                "delegable",
                FieldType::List(Box::new(FieldType::Prototype(ACCESS_TAG_KIND.to_owned()))),
            )
            .from_prototype(|data| {
                let values = data.string_list("delegable")?.unwrap_or_default();
                let delegable: BTreeSet<_> = values.iter().cloned().collect();
                if delegable.is_empty() || delegable.len() != values.len() {
                    return Err(FieldError {
                        component: "AccessAdminConsole".into(),
                        field: "delegable".into(),
                        pos: None,
                        message: "expected nonempty unique access levels".into(),
                    });
                }
                Ok(AccessConsole {
                    delegable,
                    forms: BTreeMap::new(),
                })
            }),
    )
    .system(AccessAdminSystem);
    dual::register(ctx);
}
