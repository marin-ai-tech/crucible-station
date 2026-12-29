//! Optional two-card credential console and its server-owned transaction boundary.

use std::collections::{BTreeMap, BTreeSet};
use std::sync::atomic::Ordering;

use crucible_ecs::{Component, EntityUid, System, SystemInit, World};
use crucible_ext::{ComponentSpec, FieldError, RegisterContext};
use crucible_interaction::{
    ACTION_INTERACT, ActionStage, Hands, InteractionKind, InteractionRequest, check_actor_action,
    check_reach,
};
use crucible_items::{
    EquipmentLocation, Item, ItemLocation, TransferDestination, equipped_item, transfer,
};
use crucible_loop::RoundRestartCleanup;
use crucible_map::{Transform, Vec2, set_parent_with};
use crucible_players::{ConnectionId, PlayerControlled, PlayerDetached};
use crucible_proto::FieldType;
use crucible_replication::InputControl;

use super::{AccessAudit, AccessAuditEntry, Control, NEXT_FORM, RANGE, control};
use crate::{ACCESS_TAG_KIND, AccessCredential, AccessReader};

const VIEWER_LIMIT: usize = 64;

/// The checked source of a console action before queueing any resulting transaction.
pub type IdConsoleInput = (ConnectionId, InputControl);

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum IdConsoleSlot {
    Privileged,
    Target,
}

impl IdConsoleSlot {
    pub const fn id(self) -> &'static str {
        match self {
            Self::Privileged => "IdCardConsole-privilegedId",
            Self::Target => "IdCardConsole-targetId",
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum IdConsoleSlotAction {
    Insert,
    Eject,
}

/// A read lease for one actor. Store it server-side against that actor's console view.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct IdConsoleView {
    console: EntityUid,
    actor: EntityUid,
    control: Control,
    nonce: u64,
}

/// The read state and the immutable form, when a write can be offered to the viewer.
pub struct IdConsoleState {
    pub privileged_card: Option<EntityUid>,
    pub target_card: Option<EntityUid>,
    pub authorized: bool,
    pub target_access: BTreeSet<String>,
    pub delegable: BTreeSet<String>,
    pub form: Option<IdConsoleForm>,
}

/// Snapshot to retain with the exact state shown to the viewer.
#[derive(Clone)]
pub struct IdConsoleForm {
    view: IdConsoleView,
    snapshot: FormSnapshot,
}

/// An accepted write retains its original form until execution.
pub struct PendingIdConsoleWrite {
    form: IdConsoleForm,
    desired: BTreeSet<String>,
}

struct DualConsole {
    delegable: BTreeSet<String>,
    viewers: BTreeMap<EntityUid, IdConsoleView>,
}
impl Component for DualConsole {}

#[derive(Clone, Copy, PartialEq, Eq)]
struct Mount {
    item: EntityUid,
    identity: u64,
    revision: u64,
}

fn mount(world: &World, owner: EntityUid, slot: &str) -> Option<Mount> {
    let item = equipped_item(world, owner, slot)?;
    if world.get::<Transform>(item)?.parent() != Some(owner) {
        return None;
    }
    let data = world.get::<Item>(item)?;
    Some(Mount {
        item,
        identity: data.identity(),
        revision: data.location_revision(),
    })
}

#[derive(Clone, Copy, PartialEq, Eq)]
struct Card {
    mount: Mount,
    identity: u64,
    revision: u64,
}

impl Card {
    fn in_slot(world: &World, console: EntityUid, slot: IdConsoleSlot) -> Option<Self> {
        let mount = mount(world, console, slot.id())?;
        let credential = world.get::<AccessCredential>(mount.item)?;
        Some(Self {
            mount,
            identity: credential.identity(),
            revision: credential.revision(),
        })
    }
}

#[derive(Clone, Copy, PartialEq, Eq)]
struct FormSnapshot {
    privileged: Card,
    target: Card,
    reader_identity: u64,
    reader_revision: u64,
}

fn bound(world: &World, actor: EntityUid, (connection, input): IdConsoleInput) -> Option<Control> {
    let expected = control(world, actor)?;
    (input.entity == actor
        && connection == expected.connection
        && input.generation == expected.generation
        && input.round == expected.round)
        .then_some(expected)
}

fn reachable(world: &World, actor: EntityUid, console: EntityUid) -> bool {
    world.has::<Hands>(actor)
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

fn viewer_is_local(world: &World, view: &IdConsoleView) -> bool {
    control(world, view.actor).as_ref() == Some(&view.control)
        && reachable(world, view.actor, view.console)
}

fn live_view<'a>(world: &'a World, view: &IdConsoleView) -> Option<&'a DualConsole> {
    let console = world.get::<DualConsole>(view.console)?;
    (console.viewers.get(&view.actor) == Some(view) && viewer_is_local(world, view))
        .then_some(console)
}

/// Opens a distinct read lease, including when both cards are absent.
pub fn open_id_console(
    world: &mut World,
    actor: EntityUid,
    console: EntityUid,
    input: IdConsoleInput,
) -> Option<IdConsoleView> {
    let expected = bound(world, actor, input)?;
    if !world.has::<DualConsole>(console) || !reachable(world, actor, console) {
        return None;
    }
    check_actor_action(world, actor, ACTION_INTERACT, ActionStage::Start).ok()?;
    if bound(world, actor, input).as_ref() != Some(&expected) || !reachable(world, actor, console) {
        return None;
    }
    let state = world.get_mut::<DualConsole>(console)?;
    if !state.viewers.contains_key(&actor) && state.viewers.len() >= VIEWER_LIMIT {
        return None;
    }
    let view = IdConsoleView {
        console,
        actor,
        control: expected,
        nonce: NEXT_FORM
            .try_update(Ordering::Relaxed, Ordering::Relaxed, |id| id.checked_add(1))
            .expect("ID console lease nonce exhausted"),
    };
    state.viewers.insert(actor, view.clone());
    Some(view)
}

/// Closes this lease without affecting any replacement view.
pub fn close_id_console(world: &mut World, view: &IdConsoleView, input: IdConsoleInput) -> bool {
    if bound(world, view.actor, input).as_ref() != Some(&view.control) {
        return false;
    }
    let Some(state) = world.get_mut::<DualConsole>(view.console) else {
        return false;
    };
    if state.viewers.get(&view.actor) != Some(view) {
        return false;
    }
    state.viewers.remove(&view.actor);
    true
}

fn approver(world: &World, console: EntityUid, reader: &AccessReader) -> Option<Card> {
    let card = Card::in_slot(world, console, IdConsoleSlot::Privileged)?;
    let tags = world.get::<AccessCredential>(card.mount.item)?.tags();
    reader
        .alternatives()
        .iter()
        .any(|set| !set.is_empty() && set.is_subset(tags))
        .then_some(card)
}

fn snapshot(world: &World, console: EntityUid, reader: &AccessReader) -> Option<FormSnapshot> {
    let privileged = approver(world, console, reader)?;
    let target = Card::in_slot(world, console, IdConsoleSlot::Target)?;
    (privileged.mount.item != target.mount.item).then_some(FormSnapshot {
        privileged,
        target,
        reader_identity: reader.identity(),
        reader_revision: reader.revision(),
    })
}

/// Resolves read state for an existing lease. Retain the returned form when presenting it.
pub fn read_id_console(world: &World, view: &IdConsoleView) -> Option<IdConsoleState> {
    let state = live_view(world, view)?;
    let reader = world.get::<AccessReader>(view.console)?;
    let privileged_card =
        mount(world, view.console, IdConsoleSlot::Privileged.id()).map(|m| m.item);
    let target_card = mount(world, view.console, IdConsoleSlot::Target.id()).map(|m| m.item);
    let authorized = approver(world, view.console, reader).is_some();
    let form = snapshot(world, view.console, reader).map(|snapshot| IdConsoleForm {
        view: view.clone(),
        snapshot,
    });
    Some(IdConsoleState {
        privileged_card,
        target_card,
        authorized,
        target_access: target_card
            .and_then(|card| world.get::<AccessCredential>(card))
            .map_or_else(BTreeSet::new, |credential| credential.tags().clone()),
        delegable: state.delegable.clone(),
        form,
    })
}

fn valid_form<'a>(world: &'a World, form: &IdConsoleForm) -> Option<&'a DualConsole> {
    let state = live_view(world, &form.view)?;
    let console = form.view.console;
    let reader = world.get::<AccessReader>(console)?;
    (snapshot(world, console, reader) == Some(form.snapshot)).then_some(state)
}

fn changes(
    world: &World,
    form: &IdConsoleForm,
    desired: &BTreeSet<String>,
) -> Option<(BTreeSet<String>, BTreeSet<String>)> {
    let state = valid_form(world, form)?;
    let credential = world.get::<AccessCredential>(form.snapshot.target.mount.item)?;
    let added: BTreeSet<_> = desired.difference(credential.tags()).cloned().collect();
    let removed: BTreeSet<_> = credential.tags().difference(desired).cloned().collect();
    ((!added.is_empty() || !removed.is_empty())
        && added
            .union(&removed)
            .all(|tag| state.delegable.contains(tag)))
    .then_some((added, removed))
}

/// Accepts a write against the exact form previously shown to this bound viewer.
pub fn capture_id_console_write(
    world: &World,
    form: &IdConsoleForm,
    input: IdConsoleInput,
    requested_access: Vec<String>,
) -> Option<PendingIdConsoleWrite> {
    if bound(world, form.view.actor, input).as_ref() != Some(&form.view.control) {
        return None;
    }
    let count = requested_access.len();
    let desired: BTreeSet<_> = requested_access.into_iter().collect();
    if desired.len() != count {
        return None;
    }
    changes(world, form, &desired)?;
    Some(PendingIdConsoleWrite {
        form: form.clone(),
        desired,
    })
}

/// Revalidates and consumes an accepted write without obtaining a new form.
pub fn execute_id_console_write(world: &mut World, write: PendingIdConsoleWrite) -> bool {
    let PendingIdConsoleWrite { form, desired } = write;
    if valid_form(world, &form).is_none()
        || check_actor_action(world, form.view.actor, ACTION_INTERACT, ActionStage::Start).is_err()
    {
        return false;
    }
    let Some((added, removed)) = changes(world, &form, &desired) else {
        return false;
    };
    if world.resource::<AccessAudit>().is_none() {
        return false;
    }
    let card = form.snapshot.target.mount.item;
    let Some(credential) = world.get_mut::<AccessCredential>(card) else {
        return false;
    };
    if !credential.replace_tags(desired) {
        return false;
    }
    world.dirty::<AccessCredential>(card);
    let tick = world.current_tick();
    world
        .resource_mut::<AccessAudit>()
        .unwrap()
        .0
        .push(AccessAuditEntry {
            tick,
            round: form.view.control.round,
            operator: form.view.control.user,
            console: form.view.console,
            card,
            added,
            removed,
            identity: None,
        });
    true
}

fn can_reparent(world: &World, item: EntityUid, destination: EntityUid) -> bool {
    let mut next = Some(destination);
    while let Some(entity) = next {
        if entity == item {
            return false;
        }
        let Some(transform) = world.get::<Transform>(entity) else {
            return false;
        };
        next = transform.parent();
    }
    true
}

/// Transfers a card between an explicit console slot and the viewer's active hand.
pub fn transfer_id_console_card(
    world: &mut World,
    view: &IdConsoleView,
    input: IdConsoleInput,
    slot: IdConsoleSlot,
    action: IdConsoleSlotAction,
) -> bool {
    if bound(world, view.actor, input).as_ref() != Some(&view.control)
        || live_view(world, view).is_none()
    {
        return false;
    }
    let Some(hand) = world
        .get::<Hands>(view.actor)
        .map(|hands| hands.active_slot().to_owned())
    else {
        return false;
    };
    let hand_slot = (view.actor, hand.as_str());
    let console_slot = (view.console, slot.id());
    let (from, to) = match action {
        IdConsoleSlotAction::Insert => (hand_slot, console_slot),
        IdConsoleSlotAction::Eject => (console_slot, hand_slot),
    };
    let Some(card) = mount(world, from.0, from.1) else {
        return false;
    };
    let usable = |world: &World| {
        (action != IdConsoleSlotAction::Insert || world.has::<AccessCredential>(card.item))
            && equipped_item(world, to.0, to.1).is_none()
    };
    if !usable(world)
        || check_actor_action(world, view.actor, ACTION_INTERACT, ActionStage::Start).is_err()
        || live_view(world, view).is_none()
        || world
            .get::<Hands>(view.actor)
            .is_none_or(|hands| hands.active_slot() != hand)
        || mount(world, from.0, from.1) != Some(card)
        || !usable(world)
        || !can_reparent(world, card.item, to.0)
    {
        return false;
    }
    let source = ItemLocation::Equipment(EquipmentLocation {
        owner: from.0,
        slot: from.1.to_owned(),
    });
    if transfer(
        world,
        card.item,
        Some(&source),
        TransferDestination::Equipment {
            owner: to.0,
            slot: to.1,
        },
    )
    .is_err()
    {
        return false;
    }
    if set_parent_with(world, card.item, to.0, Vec2::ZERO, 0.0).is_err() {
        let moved = ItemLocation::Equipment(EquipmentLocation {
            owner: to.0,
            slot: to.1.to_owned(),
        });
        let _ = transfer(
            world,
            card.item,
            Some(&moved),
            TransferDestination::Equipment {
                owner: from.0,
                slot: from.1,
            },
        );
        return false;
    }
    world.dirty::<Hands>(view.actor);
    true
}

struct DualConsoleSystem;

impl System for DualConsoleSystem {
    fn initialize(&mut self, init: &mut SystemInit<'_>) {
        init.subscribe::<PlayerControlled, PlayerDetached, _>(|world, actor, _| {
            for entity in world.query::<DualConsole>().into_snapshot() {
                world
                    .get_mut::<DualConsole>(entity)
                    .unwrap()
                    .viewers
                    .remove(&actor);
            }
        });
        init.subscribe_broadcast::<RoundRestartCleanup, _>(|world, _| {
            for entity in world.query::<DualConsole>().into_snapshot() {
                world
                    .get_mut::<DualConsole>(entity)
                    .unwrap()
                    .viewers
                    .clear();
            }
        });
    }

    fn update(&mut self, world: &mut World, _: f32) {
        for entity in world.query::<DualConsole>().into_snapshot() {
            let expired: Vec<_> = world
                .get::<DualConsole>(entity)
                .unwrap()
                .viewers
                .values()
                .filter(|view| !viewer_is_local(world, view))
                .map(|view| view.actor)
                .collect();
            let state = world.get_mut::<DualConsole>(entity).unwrap();
            for actor in expired {
                state.viewers.remove(&actor);
            }
        }
    }
}

pub(super) fn register(ctx: &mut RegisterContext<'_>) {
    ctx.component(
        ComponentSpec::<DualConsole>::new("DualAccessAdminConsole")
            .field(
                "delegable",
                FieldType::List(Box::new(FieldType::Prototype(ACCESS_TAG_KIND.to_owned()))),
            )
            .from_prototype(|data| {
                let values = data.string_list("delegable")?.unwrap_or_default();
                let delegable: BTreeSet<_> = values.iter().cloned().collect();
                if delegable.is_empty() || delegable.len() != values.len() {
                    return Err(FieldError {
                        component: "DualAccessAdminConsole".into(),
                        field: "delegable".into(),
                        pos: None,
                        message: "expected nonempty unique access levels".into(),
                    });
                }
                Ok(DualConsole {
                    delegable,
                    viewers: BTreeMap::new(),
                })
            }),
    )
    .system(DualConsoleSystem);
}
