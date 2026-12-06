//! `station.interact` 1.0 for CWP peers of the own Station client (`add-station-hands-and-doors`):
//! client intents become ordinary player input of the controlled entity, queries are answered
//! from the server's interaction module, and the owner gets its long action, worn storage and
//! action results.
//!
//! No rules live here. An intent becomes the same input the Robust adapter and the agent gateway
//! queue: the `Use`, `ActivateItemInHand`, `Drop` and `TryPullObject` commands and the
//! `select-active-hand`, `OpenStorageSlot`, `TakeStoredItem`, `StoreHeldItem` and
//! `SelectContextAction` events, scoped to the session's control assignment like Robust input.
//! The game modules (`crucible-interaction`, `crucible-access`, `crucible-items`, the Station extension)
//! decide what happens. Before queueing, the adapter checks that the session controls an entity,
//! that the peer sees every entity the intent names and that a target is within [`REACH`], so a
//! refused intent is answered with a reason instead of silence.

use crucible_cwp_state::station_interact::{
    ActionLine, ActionsReply, ExamineReply, FeedbackRecord, Hand, Intent, IntentKind,
    OwnerInteract, PackItem, PackRecord, ProgressOutcome, ProgressRecord, reason,
};
use crucible_ecs::{EntityUid, NetEntity, Tick, World};
use crucible_ext::Prototypes;
use crucible_interaction::{
    ContextRequest, DoAfterInterruption, DoAfterOutcome, DoAfterProgress, Hands,
    INTERACTION_FEEDBACK, LocalizedMessage, SELECT_ACTIVE_HAND_EVENT, SELECT_CONTEXT_ACTION,
    context_actions, examine,
};
use crucible_items::{
    OPEN_STORAGE_SLOT, STORE_HELD_ITEM, StorageContainer, TAKE_STORED_ITEM, equipped_item,
    inventory_slots,
};
use crucible_loc::{FluentArgs, Localization};
use crucible_loop::CurrentRoundPhase;
use crucible_map::{MapId, Transform, Vec2};
use crucible_players::{ConnectionId, NetUserId, Players, SessionStatus};
use crucible_replication::{
    ButtonState, ClientEvent, InputAssignment, InputCommand, InputPayload, InputReceipt,
    NetCoordinates, NeutralValue, OutgoingEvent, PlayerInput, PresentationName, ReplicationState,
};

/// Farthest target or point an intent may name, in tiles from the controlled entity: the use
/// range of powered doors and the range of the Robust context and examine queries. Mechanics
/// with a shorter range (1.5 tiles for panels) still check their own.
pub(crate) const REACH: f32 = 2.0;
/// Back slot first: the storage the HUD shows.
const BACK_SLOT: &str = "back";
const LEFT_HAND: &str = "left";
const RIGHT_HAND: &str = "right";

/// Why an intent or query was not passed on.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub(crate) enum Refusal {
    /// A [`reason`] key.
    Reason(&'static str),
    /// The selected context action is not offered now.
    ActionUnavailable,
}

impl Refusal {
    pub(crate) fn feedback(self, target: u32) -> FeedbackRecord {
        match self {
            Self::Reason(key) => FeedbackRecord::refused(target, key),
            Self::ActionUnavailable => FeedbackRecord {
                target,
                key: "feedback-action-unavailable".to_owned(),
                args: String::new(),
                text: "That action is no longer available.".to_owned(),
            },
        }
    }
}

/// Control evidence of the session when the intent arrives.
pub(crate) struct Control {
    pub(crate) body: EntityUid,
    pub(crate) generation: u64,
}

pub(crate) fn control(
    world: &World,
    user: &NetUserId,
    connection: ConnectionId,
) -> Option<Control> {
    let session = world.resource::<Players>()?.session(user)?;
    if session.status() != SessionStatus::InGame || session.connection() != connection {
        return None;
    }
    let body = session
        .entity()
        .filter(|&body| !world.terminating_or_deleted(body))?;
    Some(Control {
        body,
        generation: session.control_generation(),
    })
}

pub(crate) fn entity(world: &World, net: u32) -> Option<EntityUid> {
    world.entity_by_net(NetEntity::from_raw(net))
}

pub(crate) fn net(world: &World, uid: EntityUid) -> u32 {
    world.net_entity(uid).map_or(0, NetEntity::raw)
}

/// Whether the peer's view holds `uid` (the visibility check of Robust input).
pub(crate) fn visible(world: &World, user: &NetUserId, uid: EntityUid) -> bool {
    world
        .resource::<ReplicationState>()
        .is_some_and(|replication| replication.lock().is_visible(user, uid))
}

fn position(world: &World, uid: EntityUid) -> Option<(MapId, Vec2)> {
    let transform = world.get::<Transform>(uid)?;
    let at = transform.world_position();
    (transform.map_id() != MapId::NULLSPACE && at.x.is_finite() && at.y.is_finite())
        .then_some((transform.map_id(), at))
}

fn within(a: Vec2, b: Vec2, range: f32) -> bool {
    let (dx, dy) = (a.x - b.x, a.y - b.y);
    dx * dx + dy * dy <= range * range
}

/// The target is on the actor's map and within `range`.
pub(crate) fn reaches(world: &World, actor: EntityUid, target: EntityUid, range: f32) -> bool {
    match (position(world, actor), position(world, target)) {
        (Some((map, from)), Some((target_map, to))) => map == target_map && within(from, to, range),
        _ => false,
    }
}

/// Checks an intent and queues it as the controlled entity's input. The caller has already
/// accepted its sequence and rate.
pub(crate) fn receive_intent(
    world: &mut World,
    user: &NetUserId,
    connection: ConnectionId,
    intent: Intent,
) -> Result<(), Refusal> {
    let control = control(world, user, connection).ok_or(Refusal::Reason(reason::NO_CHARACTER))?;
    let body = control.body;
    for net in intent.kind.references() {
        let seen = entity(world, net).is_some_and(|uid| visible(world, user, uid));
        if !seen {
            return Err(Refusal::Reason(reason::NOT_VISIBLE));
        }
    }
    let body_net = NetEntity::from_raw(net(world, body));
    let command = |function: &str, target: Option<u32>| {
        InputPayload::Command(InputCommand {
            function: function.into(),
            state: ButtonState::Down,
            coordinates: None,
            target: target.map(NetEntity::from_raw),
        })
    };
    let event = |name: &str, value: NeutralValue| {
        InputPayload::Event(ClientEvent {
            name: name.into(),
            value,
        })
    };
    let near = |world: &World, target: u32| {
        entity(world, target).is_some_and(|target| reaches(world, body, target, REACH))
    };
    let payload = match &intent.kind {
        IntentKind::Use {
            target: 0,
            parent,
            x,
            y,
        } => {
            // A point in the frame the body stands in, within reach.
            let point = Vec2::new(*x, *y);
            let transform = world.get::<Transform>(body);
            let same_frame = transform.is_some_and(|transform| {
                transform.parent().map(|uid| net(world, uid)) == Some(*parent)
                    && within(transform.local_position(), point, REACH)
            });
            if !same_frame || !point.x.is_finite() || !point.y.is_finite() {
                return Err(Refusal::Reason(reason::TOO_FAR));
            }
            InputPayload::Command(InputCommand {
                function: "Use".into(),
                state: ButtonState::Down,
                coordinates: Some(NetCoordinates {
                    parent: NetEntity::from_raw(*parent),
                    position: [*x, *y],
                }),
                target: None,
            })
        }
        IntentKind::Use { target, .. } => {
            if !near(world, *target) {
                return Err(Refusal::Reason(reason::TOO_FAR));
            }
            command("Use", Some(*target))
        }
        IntentKind::Pull { target } => {
            if !near(world, *target) {
                return Err(Refusal::Reason(reason::TOO_FAR));
            }
            command("TryPullObject", Some(*target))
        }
        IntentKind::UseHeld => command("ActivateItemInHand", None),
        IntentKind::Drop => command("Drop", None),
        IntentKind::SelectHand(hand) => event(
            SELECT_ACTIVE_HAND_EVENT,
            NeutralValue::Struct(vec![
                ("actor".into(), NeutralValue::Entity(body_net)),
                (
                    "slot".into(),
                    NeutralValue::str(match hand {
                        Hand::Left => LEFT_HAND,
                        Hand::Right => RIGHT_HAND,
                    }),
                ),
            ]),
        ),
        IntentKind::OpenStorage { slot } => {
            event(OPEN_STORAGE_SLOT, NeutralValue::str(slot.as_str()))
        }
        IntentKind::StoreHeld { slot } => event(STORE_HELD_ITEM, NeutralValue::str(slot.as_str())),
        IntentKind::TakeStored { storage, item } => event(
            TAKE_STORED_ITEM,
            NeutralValue::Struct(vec![
                (
                    "storage".into(),
                    NeutralValue::Entity(NetEntity::from_raw(*storage)),
                ),
                (
                    "item".into(),
                    NeutralValue::Entity(NetEntity::from_raw(*item)),
                ),
            ]),
        ),
        IntentKind::ActionSelect { target, action } => {
            let target_uid = entity(world, *target).ok_or(Refusal::Reason(reason::NOT_VISIBLE))?;
            if !reaches(world, body, target_uid, REACH) {
                return Err(Refusal::Reason(reason::TOO_FAR));
            }
            // The game's context handlers match the rendered label, as for a Robust selection.
            let offered = context_actions(
                world,
                ContextRequest {
                    actor: body,
                    target: target_uid,
                    range: REACH,
                },
            )
            .unwrap_or_default();
            let label = offered
                .iter()
                .find(|offer| offer.id == *action)
                .map(|offer| rendered(world, &offer.label))
                .ok_or(Refusal::ActionUnavailable)?;
            event(
                SELECT_CONTEXT_ACTION,
                NeutralValue::Struct(vec![
                    (
                        "target".into(),
                        NeutralValue::Entity(NetEntity::from_raw(*target)),
                    ),
                    ("text".into(), NeutralValue::str(label.as_str())),
                ]),
            )
        }
    };
    let now = world.current_tick();
    let input = PlayerInput {
        client_tick: Tick(intent.tick.min(now.0.saturating_add(1))),
        sub_tick: 0,
        sequence: intent.sequence,
        payload,
    };
    let assignment = InputAssignment {
        entity: body,
        generation: control.generation,
        round: world
            .resource::<CurrentRoundPhase>()
            .map(|phase| phase.round),
    };
    let replication = world
        .resource::<ReplicationState>()
        .ok_or(Refusal::Reason(reason::INVALID))?;
    let mut replication = replication.lock();
    replication.set_input_connection(user, connection);
    match replication.receive_assigned_input(user, input, assignment) {
        InputReceipt::Queued => Ok(()),
        _ => Err(Refusal::Reason(reason::INVALID)),
    }
}

/// Context actions of the target, as the Robust verb query lists them.
pub(crate) fn actions(
    world: &mut World,
    user: &NetUserId,
    connection: ConnectionId,
    target: u32,
) -> ActionsReply {
    let request = match query_request(world, user, connection, target) {
        Ok(request) => request,
        Err(key) => return ActionsReply::refused(target, key),
    };
    match context_actions(world, request) {
        Ok(offered) => ActionsReply {
            target,
            reason: String::new(),
            actions: offered
                .iter()
                .map(|action| ActionLine {
                    id: action.id.clone(),
                    key: action.label.key.clone(),
                    args: action
                        .label
                        .arguments
                        .iter()
                        .map(|(name, value)| (name.clone(), value.clone()))
                        .collect(),
                    text: rendered(world, &action.label),
                })
                .collect(),
        },
        Err(_) => ActionsReply::refused(target, reason::UNREACHABLE),
    }
}

/// Examine text of the target: the prototype's description, then the game's detail lines.
pub(crate) fn examine_lines(
    world: &mut World,
    user: &NetUserId,
    connection: ConnectionId,
    target: u32,
) -> ExamineReply {
    let request = match query_request(world, user, connection, target) {
        Ok(request) => request,
        Err(key) => return ExamineReply::refused(target, key),
    };
    match examine(world, request) {
        Ok(lines) => {
            let mut text = vec![summary(world, request.target)];
            text.extend(lines.iter().map(|line| rendered(world, line)));
            ExamineReply {
                target,
                reason: String::new(),
                lines: text,
            }
        }
        Err(_) => ExamineReply::refused(target, reason::UNREACHABLE),
    }
}

fn query_request(
    world: &World,
    user: &NetUserId,
    connection: ConnectionId,
    target: u32,
) -> Result<ContextRequest, &'static str> {
    let control = control(world, user, connection).ok_or(reason::NO_CHARACTER)?;
    let uid = entity(world, target)
        .filter(|&uid| visible(world, user, uid))
        .ok_or(reason::NOT_VISIBLE)?;
    if !reaches(world, control.body, uid, REACH) {
        return Err(reason::TOO_FAR);
    }
    Ok(ContextRequest {
        actor: control.body,
        target: uid,
        range: REACH,
    })
}

fn summary(world: &World, target: EntityUid) -> String {
    let id = world.entity_meta(target).and_then(|meta| meta.prototype());
    let prototype = id.and_then(|id| world.resource::<Prototypes>()?.set.get("entity", id));
    let field = |name| {
        prototype?
            .field(name)?
            .as_str()
            .filter(|text| !text.trim().is_empty())
    };
    field("description")
        .or_else(|| field("name"))
        .or(id)
        .unwrap_or("Entity")
        .to_owned()
}

/// The server's English rendering of a label, with the same arguments and key fallback as the
/// context handlers that match it.
fn rendered(world: &World, message: &LocalizedMessage) -> String {
    let mut args = FluentArgs::new();
    for (name, value) in &message.arguments {
        args.set(name.as_str(), value.as_str());
    }
    world
        .resource::<Localization>()
        .and_then(|loc| loc.format(&loc.default_lang().to_string(), &message.key, Some(&args)))
        .unwrap_or_else(|| message.key.clone())
}

/// Localization keys of the server's known English feedback lines; other lines keep an empty key
/// and reach the player as English text.
const FEEDBACK_KEYS: &[(&str, &str)] = &[
    (
        "Restoring this panel requires Engineering access.",
        "feedback-panel-access",
    ),
    (
        "Someone is already working on this panel.",
        "feedback-panel-busy",
    ),
    (
        "That action is no longer available.",
        "feedback-action-unavailable",
    ),
    (
        "Someone is already servicing this airlock.",
        "feedback-airlock-busy",
    ),
    (
        "You cannot remove your own restraints.",
        "feedback-own-restraints",
    ),
    ("You have been restrained.", "feedback-restrained"),
    ("You mop up the toxic spill.", "feedback-spill-mopped"),
];

/// `Feedback` for each addressed `InteractionFeedback` line of a frame after `after`, and the
/// sequence of the last event seen.
pub(crate) fn feedback(events: &[OutgoingEvent], after: u64) -> (Vec<FeedbackRecord>, u64) {
    let mut last = after;
    let mut records = Vec::new();
    for event in events.iter().filter(|event| event.sequence > after) {
        last = last.max(event.sequence);
        if event.audience_entity.is_some() || event.event.name.as_ref() != INTERACTION_FEEDBACK {
            continue;
        }
        let NeutralValue::Str(text) = &event.event.value else {
            continue;
        };
        let key = FEEDBACK_KEYS
            .iter()
            .find(|(line, _)| *line == text.as_ref())
            .map_or("", |(_, key)| key);
        records.push(FeedbackRecord {
            target: 0,
            key: key.to_owned(),
            args: String::new(),
            text: text.to_string(),
        });
    }
    (records, last)
}

/// Owner records of the controlled entity.
pub(crate) fn owner_interact(world: &World, body: EntityUid) -> Option<OwnerInteract> {
    Some(OwnerInteract {
        entity: world.net_entity(body)?.raw(),
        progress: progress(world, body),
        pack: pack(world, body),
    })
}

fn progress(world: &World, body: EntityUid) -> Option<ProgressRecord> {
    let progress = world.get::<DoAfterProgress>(body)?;
    let (finished, outcome) = match progress.outcome {
        None => (0, ProgressOutcome::Running),
        Some((tick, outcome)) => (
            tick.0.max(1),
            match outcome {
                DoAfterOutcome::Completed => ProgressOutcome::Completed,
                DoAfterOutcome::Interrupted(DoAfterInterruption::Cancelled) => {
                    ProgressOutcome::Cancelled
                }
                DoAfterOutcome::Interrupted(DoAfterInterruption::Moved) => ProgressOutcome::Moved,
                DoAfterOutcome::Interrupted(DoAfterInterruption::Rejected(_)) => {
                    ProgressOutcome::Refused
                }
            },
        ),
    };
    Some(ProgressRecord {
        target: net(world, progress.request.target),
        started: progress.started_at.0,
        deadline: progress.deadline.0,
        finished,
        outcome,
    })
}

/// The storage worn in the back slot, otherwise the first worn storage outside the hands.
fn pack(world: &World, body: EntityUid) -> Option<PackRecord> {
    let hands: Vec<String> = world
        .get::<Hands>(body)
        .map(|hands| hands.slots().to_vec())
        .unwrap_or_default();
    let slots = std::iter::once(BACK_SLOT.to_owned()).chain(
        inventory_slots(world, body)
            .filter(|slot| *slot != BACK_SLOT && !hands.iter().any(|hand| hand == slot))
            .map(str::to_owned)
            .collect::<Vec<_>>(),
    );
    let (slot, storage) = slots.into_iter().find_map(|slot| {
        let item = equipped_item(world, body, &slot)?;
        world.has::<StorageContainer>(item).then_some((slot, item))
    })?;
    let container = world.get::<StorageContainer>(storage)?;
    let open = container.viewer() == Some(body);
    let mut items: Vec<PackItem> = if open {
        container
            .grid()
            .items()
            .filter_map(|(item, _)| {
                Some(PackItem {
                    entity: world.net_entity(item)?.raw(),
                    name: display_name(world, item),
                })
            })
            .collect()
    } else {
        Vec::new()
    };
    items.sort_by_key(|item| item.entity);
    Some(PackRecord {
        storage: world.net_entity(storage)?.raw(),
        slot,
        open,
        items,
    })
}

fn display_name(world: &World, item: EntityUid) -> String {
    world
        .get::<PresentationName>(item)
        .map(|name| name.0.to_string())
        .or_else(|| {
            world
                .entity_meta(item)
                .and_then(|meta| meta.prototype())
                .map(str::to_owned)
        })
        .unwrap_or_default()
}

#[cfg(all(test, feature = "builtin-station"))]
mod tests {
    use crucible_access::AccessDoor;
    use crucible_cwp_state::station_world::DoorAccess;
    use crucible_items::{ItemLocation, item_location};
    use crucible_map::set_local_position;
    use crucible_replication::OutgoingUpdates;
    use ext_station::expanded::StationPowerPanel;
    use ext_station::expanded_incidents::{IncidentKind, IncidentState, incidents, start_incident};

    use super::*;
    use crate::station_agents::tests::{EXPANDED, Stand};

    const PANEL_S2: Vec2 = Vec2::new(1.5, 28.5);
    const NEAR_PANEL_S2: Vec2 = Vec2::new(2.5, 27.5);
    const ENGINEERING_DOOR: Vec2 = Vec2::new(8.5, 24.5);
    const INSIDE_ENGINEERING: Vec2 = Vec2::new(8.5, 25.5);
    const RING_BELOW_ENGINEERING: Vec2 = Vec2::new(8.5, 23.5);

    /// A CWP-like player of the stand: its own sequence counter, intents through
    /// [`receive_intent`] and the frames' feedback through [`feedback`].
    struct Player {
        user: NetUserId,
        sequence: u32,
        last_event: u64,
        feedback: Vec<FeedbackRecord>,
    }

    impl Player {
        fn new(user: NetUserId) -> Self {
            Self {
                user,
                sequence: 0,
                last_event: 0,
                feedback: Vec::new(),
            }
        }

        fn connection(&self, stand: &Stand) -> ConnectionId {
            stand
                .runtime
                .world()
                .resource::<Players>()
                .unwrap()
                .session(&self.user)
                .unwrap()
                .connection()
        }

        fn send(&mut self, stand: &mut Stand, kind: IntentKind) -> Result<(), Refusal> {
            self.sequence += 1;
            let connection = self.connection(stand);
            let tick = stand.runtime.world().current_tick().0;
            receive_intent(
                stand.world(),
                &self.user,
                connection,
                Intent {
                    tick,
                    sequence: self.sequence,
                    kind,
                },
            )
        }

        fn body(&self, stand: &Stand) -> EntityUid {
            stand.body(&self.user)
        }

        fn owner(&self, stand: &Stand) -> OwnerInteract {
            owner_interact(stand.runtime.world(), self.body(stand)).unwrap()
        }
    }

    /// Ticks the stand and collects every player's addressed feedback from the frames.
    fn tick(stand: &mut Stand, players: &mut [&mut Player]) {
        stand.runtime.tick();
        let updates = stand
            .world()
            .resource_mut::<OutgoingUpdates>()
            .map(OutgoingUpdates::drain)
            .unwrap_or_default();
        for update in updates {
            for player in players.iter_mut() {
                if update.user == player.user {
                    let (records, last) = feedback(&update.events, player.last_event);
                    player.last_event = last;
                    player.feedback.extend(records);
                }
            }
        }
    }

    fn ticks(stand: &mut Stand, players: &mut [&mut Player], count: usize) {
        for _ in 0..count {
            tick(stand, players);
        }
    }

    fn net_of(stand: &Stand, uid: EntityUid) -> u32 {
        net(stand.runtime.world(), uid)
    }

    fn at(stand: &Stand, wanted: impl Fn(&World, EntityUid) -> bool, point: Vec2) -> EntityUid {
        let world = stand.runtime.world();
        world
            .entities()
            .into_iter()
            .filter(|&uid| wanted(world, uid))
            .find(|&uid| {
                world
                    .get::<Transform>(uid)
                    .is_some_and(|transform| within(transform.local_position(), point, 0.1))
            })
            .expect("entity at the point")
    }

    fn held(stand: &Stand, body: EntityUid) -> Option<EntityUid> {
        crucible_interaction::active_hand_item(stand.runtime.world(), body)
            .ok()
            .flatten()
    }

    fn prototype(stand: &Stand, uid: EntityUid) -> Option<String> {
        stand
            .runtime
            .world()
            .entity_meta(uid)
            .and_then(|meta| meta.prototype())
            .map(str::to_owned)
    }

    /// Opens the back storage and takes the screwdriver into the active hand through intents.
    fn take_screwdriver(stand: &mut Stand, player: &mut Player) -> EntityUid {
        let body = player.body(stand);
        let closed = player.owner(stand).pack.expect("a worn backpack");
        assert_eq!((closed.slot.as_str(), closed.open), ("back", false));
        assert!(closed.items.is_empty(), "contents only while open");
        player
            .send(
                stand,
                IntentKind::OpenStorage {
                    slot: "back".into(),
                },
            )
            .unwrap();
        ticks(stand, &mut [player], 3);
        let pack = player.owner(stand).pack.unwrap();
        assert!(pack.open, "{pack:?}");
        let screwdriver = pack
            .items
            .iter()
            .find(|item| {
                entity(stand.runtime.world(), item.entity)
                    .is_some_and(|uid| prototype(stand, uid).as_deref() == Some("Screwdriver"))
            })
            .unwrap_or_else(|| panic!("screwdriver in {pack:?}"))
            .entity;
        player
            .send(
                stand,
                IntentKind::TakeStored {
                    storage: pack.storage,
                    item: screwdriver,
                },
            )
            .unwrap();
        ticks(stand, &mut [player], 3);
        let item = entity(stand.runtime.world(), screwdriver).unwrap();
        assert_eq!(held(stand, body), Some(item));
        item
    }

    /// Scenario «Outage loop»: an engineer takes the screwdriver from the backpack, uses it on the
    /// dead S2 panel, the owner sees the long action run and complete, the panel is restored, the
    /// outage resolves and the crew task falls back to the duty; then the screwdriver is dropped
    /// and picked up again.
    #[test]
    fn engineer_restores_a_dead_panel_through_intents_and_the_task_returns_to_the_duty() {
        let mut stand = Stand::new(EXPANDED);
        let engineer = stand.join("hands-engineer", Some("StationEngineer"));
        stand.start();
        assert_eq!(stand.job(&engineer).as_deref(), Some("StationEngineer"));
        let mut player = Player::new(engineer.clone());
        ticks(&mut stand, &mut [&mut player], 2);
        let index = start_incident(stand.world(), IncidentKind::Outage, "S2").unwrap();
        let panel = at(
            &stand,
            |world, uid| world.has::<StationPowerPanel>(uid),
            PANEL_S2,
        );
        let operational = |stand: &Stand| {
            stand
                .runtime
                .world()
                .get::<StationPowerPanel>(panel)
                .unwrap()
                .operational()
        };
        assert!(!operational(&stand));
        let crew = crate::cwp_crew::CrewTasks::load(stand.runtime.world(), ext_station::ID)
            .unwrap()
            .unwrap();
        let task_key = |stand: &Stand, crew: &mut crate::cwp_crew::CrewTasks| {
            crew.refresh(stand.runtime.world());
            crew.update("StationEngineer", None).unwrap().1.key
        };
        let mut crew = crew;
        assert_eq!(task_key(&stand, &mut crew), "task-outage");

        let screwdriver = take_screwdriver(&mut stand, &mut player);
        let body = player.body(&stand);
        stand.place(&engineer, NEAR_PANEL_S2);
        ticks(&mut stand, &mut [&mut player], 2);
        let panel_net = net_of(&stand, panel);
        player
            .send(
                &mut stand,
                IntentKind::Use {
                    target: panel_net,
                    parent: 0,
                    x: 0.0,
                    y: 0.0,
                },
            )
            .unwrap();
        ticks(&mut stand, &mut [&mut player], 2);
        let running = player.owner(&stand).progress.expect("a long action");
        assert_eq!(
            (running.target, running.outcome, running.finished),
            (panel_net, ProgressOutcome::Running, 0)
        );
        assert!(running.deadline > running.started, "{running:?}");
        let mut done = None;
        for _ in 0..600 {
            tick(&mut stand, &mut [&mut player]);
            let progress = player.owner(&stand).progress.unwrap();
            if progress.outcome != ProgressOutcome::Running {
                done = Some(progress);
                break;
            }
        }
        let done = done.expect("the long action finished");
        assert_eq!(done.outcome, ProgressOutcome::Completed, "{done:?}");
        assert!(done.finished >= running.deadline, "{done:?}");
        assert!(operational(&stand));
        ticks(&mut stand, &mut [&mut player], 5);
        assert!(
            !matches!(
                incidents(stand.runtime.world())[index].state,
                IncidentState::Active
            ),
            "the outage resolves"
        );
        assert_eq!(task_key(&stand, &mut crew), "duty-StationEngineer");

        // Drop at the feet, then pick it up again with Use.
        player.send(&mut stand, IntentKind::Drop).unwrap();
        ticks(&mut stand, &mut [&mut player], 3);
        assert_eq!(held(&stand, body), None);
        assert!(item_location(stand.runtime.world(), screwdriver).is_none());
        let screwdriver_net = net_of(&stand, screwdriver);
        player
            .send(
                &mut stand,
                IntentKind::Use {
                    target: screwdriver_net,
                    parent: 0,
                    x: 0.0,
                    y: 0.0,
                },
            )
            .unwrap();
        ticks(&mut stand, &mut [&mut player], 3);
        assert_eq!(held(&stand, body), Some(screwdriver));
        assert!(matches!(
            item_location(stand.runtime.world(), screwdriver),
            Some(ItemLocation::Equipment(_))
        ));

        // Hands: the other hand becomes active, then back.
        player
            .send(&mut stand, IntentKind::SelectHand(Hand::Right))
            .unwrap();
        ticks(&mut stand, &mut [&mut player], 2);
        let active = |stand: &Stand| {
            stand
                .runtime
                .world()
                .get::<Hands>(body)
                .unwrap()
                .active_slot()
                .to_owned()
        };
        let first = active(&stand);
        player
            .send(&mut stand, IntentKind::SelectHand(Hand::Left))
            .unwrap();
        ticks(&mut stand, &mut [&mut player], 2);
        assert_ne!(first, active(&stand));
    }

    /// Scenario «Doors»: the engineering door tells each viewer whether its ID opens it; the
    /// engineer opens it with Use, a passenger's Use is refused with the denial flash and the door
    /// stays closed; a door out of reach is refused by the adapter.
    #[test]
    fn engineer_opens_the_engineering_door_and_a_passenger_is_denied() {
        let mut stand = Stand::new(EXPANDED);
        let engineer = stand.join("doors-engineer", Some("StationEngineer"));
        let passenger = stand.join("doors-passenger", Some("Passenger"));
        stand.start();
        let mut alpha = Player::new(engineer.clone());
        let mut beta = Player::new(passenger.clone());
        let door = at(
            &stand,
            |world, uid| world.has::<AccessDoor>(uid),
            ENGINEERING_DOOR,
        );
        let door_net = net_of(&stand, door);
        let is_open = |stand: &Stand| {
            stand
                .runtime
                .world()
                .get::<AccessDoor>(door)
                .unwrap()
                .is_open()
        };
        stand.place(&engineer, INSIDE_ENGINEERING);
        stand.place(&passenger, RING_BELOW_ENGINEERING);
        ticks(&mut stand, &mut [&mut alpha, &mut beta], 3);
        let view = |stand: &Stand, player: &Player| {
            crate::cwp_world::door(stand.runtime.world(), Some(player.body(stand)), door_net)
                .unwrap()
        };
        let engineer_view = view(&stand, &alpha);
        let passenger_view = view(&stand, &beta);
        assert_eq!(engineer_view.access, [vec!["Engineering".to_owned()]]);
        assert_eq!(
            (engineer_view.allowed, passenger_view.allowed),
            (DoorAccess::Allowed, DoorAccess::Denied)
        );
        assert!(!engineer_view.open && engineer_view.powered && !engineer_view.locked);
        let card = |player: &Player| {
            crate::cwp_world::credential(stand.runtime.world(), player.body(&stand)).tags
        };
        assert!(card(&alpha).contains(&"Engineering".to_owned()));
        assert_eq!(card(&beta), ["Common"]);

        let use_door = |player: &mut Player, stand: &mut Stand| {
            player.send(
                stand,
                IntentKind::Use {
                    target: door_net,
                    parent: 0,
                    x: 0.0,
                    y: 0.0,
                },
            )
        };
        use_door(&mut beta, &mut stand).unwrap();
        let mut denied = false;
        for _ in 0..5 {
            tick(&mut stand, &mut [&mut alpha, &mut beta]);
            denied |= view(&stand, &beta).denying;
        }
        assert!(denied, "the passenger sees the denial flash");
        assert!(!is_open(&stand));

        use_door(&mut alpha, &mut stand).unwrap();
        ticks(&mut stand, &mut [&mut alpha, &mut beta], 3);
        assert!(is_open(&stand));
        assert!(view(&stand, &alpha).open);

        // Out of reach: refused by the adapter, nothing queued.
        stand.place(&passenger, Vec2::new(8.5, 18.5));
        ticks(&mut stand, &mut [&mut alpha, &mut beta], 2);
        assert_eq!(
            use_door(&mut beta, &mut stand),
            Err(Refusal::Reason(reason::TOO_FAR))
        );
    }

    /// Scenario «Owner-only and refusals»: the pack, the long action and the card exist only for
    /// the owner's body; intents without control, of unseen entities or with an unknown context
    /// action are refused with a reason; queries answer for a reachable door; a passenger with a
    /// screwdriver at a dead panel gets the server's access feedback with its key.
    #[test]
    fn owner_records_refusals_queries_and_keyed_feedback() {
        let mut stand = Stand::new(EXPANDED);
        let engineer = stand.join("owner-engineer", Some("StationEngineer"));
        let passenger = stand.join("owner-passenger", Some("Passenger"));
        let lobby = stand.join("owner-lobby", None);
        let mut gamma = Player::new(lobby.clone());
        assert_eq!(
            gamma.send(&mut stand, IntentKind::Drop),
            Err(Refusal::Reason(reason::NO_CHARACTER))
        );
        stand.start();
        let mut alpha = Player::new(engineer.clone());
        let mut beta = Player::new(passenger.clone());
        ticks(&mut stand, &mut [&mut alpha, &mut beta], 3);
        let alpha_body = alpha.body(&stand);
        let beta_body = beta.body(&stand);
        let owner = alpha.owner(&stand);
        assert_eq!(owner.entity, net_of(&stand, alpha_body));
        assert_ne!(owner.entity, beta.owner(&stand).entity);

        // A far entity the passenger does not see and a nonexistent one.
        let far_panel = at(
            &stand,
            |world, uid| world.has::<StationPowerPanel>(uid),
            Vec2::new(20.5, 8.5),
        );
        for target in [net_of(&stand, far_panel), u32::MAX - 1] {
            assert_eq!(
                alpha.send(
                    &mut stand,
                    IntentKind::Use {
                        target,
                        parent: 0,
                        x: 0.0,
                        y: 0.0
                    }
                ),
                Err(Refusal::Reason(reason::NOT_VISIBLE))
            );
        }

        let door = at(
            &stand,
            |world, uid| world.has::<AccessDoor>(uid),
            ENGINEERING_DOOR,
        );
        let door_net = net_of(&stand, door);
        stand.place(&engineer, INSIDE_ENGINEERING);
        ticks(&mut stand, &mut [&mut alpha, &mut beta], 3);
        assert_eq!(
            alpha.send(
                &mut stand,
                IntentKind::ActionSelect {
                    target: door_net,
                    action: "no-such-action".into()
                }
            ),
            Err(Refusal::ActionUnavailable)
        );
        let connection = alpha.connection(&stand);
        let listed = actions(stand.world(), &engineer, connection, door_net);
        assert_eq!((listed.target, listed.reason.as_str()), (door_net, ""));
        let looked = examine_lines(stand.world(), &engineer, connection, door_net);
        assert_eq!(looked.reason, "");
        assert!(!looked.lines.is_empty() && !looked.lines[0].is_empty());
        let beta_net = net_of(&stand, beta_body);
        let far = examine_lines(stand.world(), &engineer, connection, beta_net);
        assert!(
            far.reason == reason::TOO_FAR || far.reason == reason::NOT_VISIBLE,
            "{far:?}"
        );

        // The spare screwdriver in the tunnels: the passenger picks it up and tries the dead
        // S2 panel; the server refuses for access and the feedback carries its key.
        start_incident(stand.world(), IncidentKind::Outage, "S2").unwrap();
        let spare = at(
            &stand,
            |world, uid| {
                world
                    .entity_meta(uid)
                    .and_then(|meta| meta.prototype())
                    .is_some_and(|id| id == "Screwdriver")
            },
            Vec2::new(20.5, 30.5),
        );
        let spare_net = net_of(&stand, spare);
        stand.place(&passenger, Vec2::new(20.5, 29.9));
        ticks(&mut stand, &mut [&mut alpha, &mut beta], 3);
        beta.send(
            &mut stand,
            IntentKind::Use {
                target: spare_net,
                parent: 0,
                x: 0.0,
                y: 0.0,
            },
        )
        .unwrap();
        ticks(&mut stand, &mut [&mut alpha, &mut beta], 3);
        assert_eq!(held(&stand, beta_body), Some(spare));
        let panel = at(
            &stand,
            |world, uid| world.has::<StationPowerPanel>(uid),
            PANEL_S2,
        );
        let panel_net = net_of(&stand, panel);
        set_local_position(stand.world(), beta_body, NEAR_PANEL_S2).unwrap();
        ticks(&mut stand, &mut [&mut alpha, &mut beta], 3);
        beta.send(
            &mut stand,
            IntentKind::Use {
                target: panel_net,
                parent: 0,
                x: 0.0,
                y: 0.0,
            },
        )
        .unwrap();
        ticks(&mut stand, &mut [&mut alpha, &mut beta], 3);
        assert!(
            beta.feedback
                .iter()
                .any(|record| record.key == "feedback-panel-access"
                    && record.text == "Restoring this panel requires Engineering access."),
            "{:?}",
            beta.feedback
        );
        assert!(
            alpha
                .feedback
                .iter()
                .all(|record| record.key != "feedback-panel-access"),
            "feedback is addressed: {:?}",
            alpha.feedback
        );
        assert!(
            beta.owner(&stand)
                .progress
                .is_none_or(|progress| { progress.target != net_of(&stand, panel) })
        );
    }
}
