//! `station.device` 1.0 for CWP peers of the own Station client (`add-station-device-windows`):
//! the server lease of a device window, the owner's typed window record and the console actions.
//!
//! A window is a lease of the session: it opens on `WindowOpen` when the controlled entity may use
//! the device and stays while the same entity is controlled, sees the device within reach and the
//! device's own rules keep it; `WindowClose`, leaving reach, losing control, another window or the
//! end of the console's own viewer window close it. One window per session (its controlled
//! entity), like the machine windows of `crucible-crafting::machine_window` and the viewer
//! windows of `crucible-rounds::console`.
//!
//! No rules live here. The power panel window only shows the panel (`StationPowerPanel`, the panel
//! service of `expanded_power`); the repair is still the `Use` intent of `station.interact`. The
//! console window is the console's own viewer window: `WindowOpen` queues the same `Use` command,
//! the console checks access and records the window; its permissions, cooldown, countdown, alert
//! level and expiry are read from it ([`console_window`]). Console actions become the existing
//! console events as ordinary player input, like the Robust adapter queues them: the call and
//! recall events with the session's control assignment, the announcement and the alert
//! confirmation through `BoundClientEventPreparing`. Before queueing, the adapter checks what the
//! console publishes for this viewer, so a refused request is answered with a reason.

use crucible_access::check_access;
use crucible_cwp_state::station_device::{
    CommsWindowRecord, DeviceWindow, WindowRefusedRecord, WindowRequest, WindowRequestKind, reason,
};
use crucible_cwp_state::station_interact::{Intent, IntentKind};
use crucible_ecs::{EntityUid, NetEntity, Tick, World};
use crucible_loop::{CurrentRoundPhase, RoundPhase, SimTime};
use crucible_players::{ConnectionId, NetUserId};
use crucible_replication::{
    BoundClientEventPreparing, ClientEvent, InputAssignment, InputControl, InputPayload,
    InputReceipt, NeutralValue, PlayerInput, ReplicationState,
};
use crucible_rounds::console::{
    self, ALERT_CONFIRM_EVENT, ANNOUNCEMENT_EVENT, CALL_EVENT, ConsoleWindowView,
    StationEmergencyConsole, console_permitted, console_window,
};

use crate::cwp_interact::{self, REACH};

/// The console's recall event (`crucible-rounds::console`).
const RECALL_EVENT: &str = "round-console-recall";

/// Kind of a device window.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub(crate) enum WindowKind {
    /// A sector power panel (`StationPowerPanel`).
    Panel,
    /// A communications console (`StationEmergencyConsole`).
    Comms,
}

impl WindowKind {
    fn of(world: &World, device: EntityUid) -> Option<Self> {
        if world.has::<StationEmergencyConsole>(device) {
            return Some(Self::Comms);
        }
        is_panel(world, device).then_some(Self::Panel)
    }

    /// How far from the controlled entity the window stays open: the console's own range, the
    /// adapter reach (2 tiles) for a panel.
    fn range(self) -> f32 {
        match self {
            Self::Panel => REACH,
            Self::Comms => console::RANGE,
        }
    }
}

/// The server lease of one open window.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub(crate) struct WindowLease {
    /// Network ID of the device.
    pub(crate) target: u32,
    pub(crate) kind: WindowKind,
    device: EntityUid,
    body: EntityUid,
    generation: u64,
    opened_at: Tick,
    /// A console window exists only once the console recorded the viewer window of the body.
    confirmed: bool,
}

/// Why a request was refused: a [`reason`] key and, when the reason's default text does not say
/// enough, the server's own English text.
#[derive(Clone, Debug, Eq, PartialEq)]
pub(crate) struct Refusal {
    pub(crate) reason: &'static str,
    pub(crate) text: Option<String>,
}

impl Refusal {
    fn new(reason: &'static str) -> Self {
        Self { reason, text: None }
    }

    fn because(reason: &'static str, text: impl Into<String>) -> Self {
        Self {
            reason,
            text: Some(text.into()),
        }
    }

    pub(crate) fn record(&self, target: u32, request: &str) -> WindowRefusedRecord {
        match &self.text {
            Some(text) => WindowRefusedRecord::with_text(target, request, self.reason, text),
            None => WindowRefusedRecord::new(target, request, self.reason),
        }
    }
}

/// The window of one session: at most one lease, for the entity the session controls.
#[derive(Clone, Debug, Default)]
pub(crate) struct OwnerWindow {
    lease: Option<WindowLease>,
}

impl OwnerWindow {
    /// Handles a request whose sequence and rate the caller has already accepted.
    pub(crate) fn receive(
        &mut self,
        world: &mut World,
        user: &NetUserId,
        connection: ConnectionId,
        request: &WindowRequest,
    ) -> Result<(), Refusal> {
        let control = cwp_interact::control(world, user, connection)
            .ok_or(Refusal::new(reason::NO_CHARACTER))?;
        match &request.kind {
            WindowRequestKind::Open => self.open(world, user, connection, &control, request),
            WindowRequestKind::Close => {
                // Closing a window that is not open is a no-op: the server may have closed it.
                if self
                    .lease
                    .is_some_and(|lease| lease.target == request.target)
                {
                    self.close(world);
                }
                Ok(())
            }
            _ => {
                let lease = self.current(world, user, &control, request.target)?;
                let view = console_window(world, lease.device, lease.body)
                    .ok_or(Refusal::new(reason::NOT_OPEN))?;
                act(world, user, connection, &lease, &view, request)
            }
        }
    }

    fn open(
        &mut self,
        world: &mut World,
        user: &NetUserId,
        connection: ConnectionId,
        control: &cwp_interact::Control,
        request: &WindowRequest,
    ) -> Result<(), Refusal> {
        let body = control.body;
        let device = cwp_interact::entity(world, request.target)
            .filter(|&device| cwp_interact::visible(world, user, device))
            .ok_or(Refusal::new(reason::NOT_VISIBLE))?;
        let kind = WindowKind::of(world, device).ok_or(Refusal::new(reason::NOT_A_DEVICE))?;
        if !cwp_interact::reaches(world, body, device, kind.range()) {
            return Err(Refusal::new(reason::TOO_FAR));
        }
        let same = self.lease.filter(|lease| {
            lease.device == device && lease.body == body && lease.generation == control.generation
        });
        if kind == WindowKind::Panel && same.is_some() {
            return Ok(());
        }
        let mut confirmed = kind == WindowKind::Panel;
        if kind == WindowKind::Comms {
            if !check_access(world, body, device) {
                return Err(Refusal::because(
                    reason::NO_ACCESS,
                    "Your ID does not open this console.",
                ));
            }
            if !console_permitted(world, body, device, false) {
                return Err(Refusal::because(
                    reason::REFUSED,
                    "The console cannot be used now.",
                ));
            }
            confirmed = same.is_some_and(|lease| lease.confirmed)
                && console_window(world, device, body).is_some();
            if !confirmed {
                // The console's own path: `Use` on the console opens its viewer window.
                let intent = Intent {
                    tick: request.tick,
                    sequence: request.sequence,
                    kind: IntentKind::Use {
                        target: request.target,
                        parent: 0,
                        x: 0.0,
                        y: 0.0,
                    },
                };
                cwp_interact::receive_intent(world, user, connection, intent).map_err(|_| {
                    Refusal::because(reason::REFUSED, "The console cannot be used now.")
                })?;
            }
        }
        if self.lease.is_some_and(|lease| Some(lease) != same) {
            self.close(world);
        }
        self.lease = Some(WindowLease {
            target: request.target,
            kind,
            device,
            body,
            generation: control.generation,
            opened_at: same.map_or(world.current_tick(), |lease| lease.opened_at),
            confirmed,
        });
        tracing::info!(%user, target = request.target, ?kind, "CWP device window opened");
        Ok(())
    }

    /// The open console window named by an action, after the lease checks of [`Self::refresh`].
    fn current(
        &mut self,
        world: &mut World,
        user: &NetUserId,
        control: &cwp_interact::Control,
        target: u32,
    ) -> Result<WindowLease, Refusal> {
        let lease = self
            .lease
            .filter(|lease| {
                lease.target == target
                    && lease.kind == WindowKind::Comms
                    && lease.confirmed
                    && lease.body == control.body
                    && lease.generation == control.generation
            })
            .ok_or(Refusal::new(reason::NOT_OPEN))?;
        if !valid(world, user, &lease) {
            self.close(world);
            return Err(Refusal::new(reason::NOT_OPEN));
        }
        Ok(lease)
    }

    /// Checks the lease once per frame: closes it when the session lost control of the entity, the
    /// device left its view or reach, or the console ended its own viewer window. A console that
    /// did not record the window within a second refuses the open request.
    pub(crate) fn refresh(
        &mut self,
        world: &mut World,
        user: &NetUserId,
    ) -> Option<WindowRefusedRecord> {
        let lease = self.lease?;
        if !valid(world, user, &lease) {
            self.close(world);
            return None;
        }
        if lease.kind != WindowKind::Comms {
            return None;
        }
        let open = console_window(world, lease.device, lease.body).is_some();
        if lease.confirmed {
            if !open {
                tracing::info!(%user, target = lease.target, "CWP console window ended");
                self.close(world);
            }
            return None;
        }
        if open {
            self.lease = Some(WindowLease {
                confirmed: true,
                ..lease
            });
            return None;
        }
        let rate = world.resource::<SimTime>().map_or(30, SimTime::tick_rate);
        if world.current_tick().0 > lease.opened_at.0.saturating_add(rate) {
            self.lease = None;
            let refusal = Refusal::because(reason::REFUSED, "The console did not open its window.");
            return Some(refusal.record(lease.target, WindowRequestKind::Open.request_name()));
        }
        None
    }

    /// Ends the lease; a console window is closed on the console too.
    pub(crate) fn close(&mut self, world: &mut World) {
        if let Some(lease) = self.lease.take() {
            if lease.kind == WindowKind::Comms {
                console::close_window(world, lease.body, lease.device);
            }
            tracing::debug!(target = lease.target, ?lease.kind, "CWP device window closed");
        }
    }

    /// The owner's window record and the network ID of the entity it belongs to.
    pub(crate) fn window(&self, world: &World) -> Option<(u32, DeviceWindow)> {
        let lease = self.lease.filter(|lease| lease.confirmed)?;
        let owner = world.net_entity(lease.body)?.raw();
        let window = match lease.kind {
            WindowKind::Panel => DeviceWindow::Panel(panel_window(world, &lease)?),
            WindowKind::Comms => {
                let view = console_window(world, lease.device, lease.body)?;
                DeviceWindow::Comms(comms_window(world, lease.target, &view))
            }
        };
        Some((owner, window))
    }
}

/// The lease's entity is still controlled by the session and sees the device within reach.
fn valid(world: &World, user: &NetUserId, lease: &WindowLease) -> bool {
    let controlled = world
        .resource::<crucible_players::Players>()
        .and_then(|players| players.session(user))
        .is_some_and(|session| {
            session.status() == crucible_players::SessionStatus::InGame
                && session.entity() == Some(lease.body)
                && session.control_generation() == lease.generation
        });
    controlled
        && !world.terminating_or_deleted(lease.body)
        && !world.terminating_or_deleted(lease.device)
        && WindowKind::of(world, lease.device) == Some(lease.kind)
        && cwp_interact::visible(world, user, lease.device)
        && cwp_interact::reaches(world, lease.body, lease.device, lease.kind.range())
}

/// A console action of an open window: the existing console event as the body's input.
fn act(
    world: &mut World,
    user: &NetUserId,
    connection: ConnectionId,
    lease: &WindowLease,
    view: &ConsoleWindowView,
    request: &WindowRequest,
) -> Result<(), Refusal> {
    let now = world.current_tick();
    let round = world
        .resource::<CurrentRoundPhase>()
        .filter(|phase| phase.phase == RoundPhase::InRound)
        .map(|phase| phase.round)
        .ok_or_else(|| Refusal::because(reason::REFUSED, "The round is not running."))?;
    let source_tick = Tick(request.tick.min(now.0.saturating_add(1)));
    let console = NetEntity::from_raw(lease.target);
    let origin = (
        connection,
        InputControl {
            entity: lease.body,
            generation: lease.generation,
            round,
            track_held: false,
        },
    );
    let queue = |world: &mut World, name: &'static str| {
        queue_console_event(
            world,
            user,
            origin,
            source_tick,
            request.sequence,
            console,
            name,
        )
    };
    match &request.kind {
        WindowRequestKind::Announce { text } => {
            if now < view.next_announcement_at {
                let seconds = (view.next_announcement_at.0 - now.0)
                    .div_ceil(world.resource::<SimTime>().map_or(30, SimTime::tick_rate));
                return Err(Refusal::because(
                    reason::COOLDOWN,
                    format!("The next announcement is accepted in {seconds} seconds."),
                ));
            }
            if !view.may_announce {
                return Err(Refusal::because(
                    reason::NO_ACCESS,
                    "You cannot make announcements from this console.",
                ));
            }
            let fields = [("text", NeutralValue::str(text.as_str()))];
            prepare(
                world,
                user,
                origin,
                source_tick,
                console,
                ANNOUNCEMENT_EVENT,
                fields,
            )
            .then_some(())
            .ok_or_else(|| {
                Refusal::because(
                    reason::REFUSED,
                    "The console did not accept the announcement.",
                )
            })
        }
        WindowRequestKind::CallEvacuation => {
            if !view.can_call {
                let text = if view.countdown_end.is_some() {
                    "An evacuation is already called."
                } else {
                    "The evacuation cannot be called now."
                };
                return Err(Refusal::because(reason::REFUSED, text));
            }
            queue(world, CALL_EVENT)
        }
        WindowRequestKind::RecallEvacuation => {
            if !view.may_recall {
                return Err(Refusal::because(
                    reason::NO_ACCESS,
                    "Your ID cannot recall the evacuation.",
                ));
            }
            if !view.can_recall {
                return Err(Refusal::because(
                    reason::REFUSED,
                    "There is no evacuation to recall.",
                ));
            }
            queue(world, RECALL_EVENT)
        }
        WindowRequestKind::SetAlert { level } => {
            if view.alert_level == Some(level.as_str()) {
                return Err(Refusal::because(
                    reason::REFUSED,
                    format!("The alert level is already {level}."),
                ));
            }
            if !view.may_set_alert {
                return Err(Refusal::because(
                    reason::NO_ACCESS,
                    "You cannot change the alert level from this console.",
                ));
            }
            let fields = [("level", NeutralValue::str(level.as_str()))];
            prepare(
                world,
                user,
                origin,
                source_tick,
                console,
                ALERT_CONFIRM_EVENT,
                fields,
            )
            .then_some(())
            .ok_or_else(|| {
                Refusal::because(
                    reason::REFUSED,
                    format!("The console cannot set the alert level to {level}."),
                )
            })
        }
        WindowRequestKind::Open | WindowRequestKind::Close => Ok(()),
    }
}

/// The call or recall event of the open window, queued like a Robust console request: the body's
/// input with the session's control assignment and the request's sequence.
fn queue_console_event(
    world: &mut World,
    user: &NetUserId,
    (connection, control): (ConnectionId, InputControl),
    source_tick: Tick,
    sequence: u32,
    console: NetEntity,
    name: &'static str,
) -> Result<(), Refusal> {
    let actor = world
        .net_entity(control.entity)
        .ok_or(Refusal::new(reason::NO_CHARACTER))?;
    let event = ClientEvent {
        name: name.into(),
        value: NeutralValue::Struct(vec![
            ("actor".into(), NeutralValue::Entity(actor)),
            ("console".into(), NeutralValue::Entity(console)),
            ("connection".into(), NeutralValue::UInt(connection.0)),
            ("round".into(), NeutralValue::UInt(control.round.into())),
            (
                "source_tick".into(),
                NeutralValue::UInt(source_tick.0.into()),
            ),
        ]),
    };
    let input = PlayerInput {
        client_tick: source_tick,
        sub_tick: 0,
        sequence,
        payload: InputPayload::Event(event),
    };
    let assignment = InputAssignment {
        entity: control.entity,
        generation: control.generation,
        round: Some(control.round),
    };
    let replication = world
        .resource::<ReplicationState>()
        .ok_or(Refusal::new(reason::INVALID))?;
    let mut replication = replication.lock();
    replication.set_input_connection(user, connection);
    match replication.receive_assigned_input(user, input, assignment) {
        InputReceipt::Queued => Ok(()),
        InputReceipt::Duplicate => Err(Refusal::new(reason::INVALID)),
    }
}

/// An announcement or alert confirmation: the console admits it against the open window
/// (`BoundClientEventPreparing`), then it runs as the body's bound input, as with Robust.
fn prepare<const N: usize>(
    world: &mut World,
    user: &NetUserId,
    origin: (ConnectionId, InputControl),
    source_tick: Tick,
    console: NetEntity,
    name: &'static str,
    fields: [(&'static str, NeutralValue); N],
) -> bool {
    let Some(replication) = world.resource::<ReplicationState>().cloned() else {
        return false;
    };
    let mut value = vec![("console".into(), NeutralValue::Entity(console))];
    value.extend(fields.into_iter().map(|(name, field)| (name.into(), field)));
    let mut request = BoundClientEventPreparing {
        event: ClientEvent {
            name: name.into(),
            value: NeutralValue::Struct(value),
        },
        origin,
        source_tick,
        accepted: false,
    };
    world.raise(origin.1.entity, &mut request);
    if !request.accepted {
        return false;
    }
    replication.lock().receive_bound_ordered_event(
        user,
        origin.0,
        source_tick,
        request.event,
        origin.1,
    );
    true
}

/// The console window record. Ticks are 0 when nothing is pending.
fn comms_window(world: &World, target: u32, view: &ConsoleWindowView) -> CommsWindowRecord {
    let now = world.current_tick();
    CommsWindowRecord {
        target,
        can_announce: view.may_announce,
        cooldown_end: if now < view.next_announcement_at {
            view.next_announcement_at.0
        } else {
            0
        },
        can_call: view.can_call,
        can_recall: view.can_recall,
        countdown_end: view.countdown_end.map_or(0, |tick| tick.0),
        alert_level: view.alert_level.unwrap_or_default().to_owned(),
        can_set_alert: view.may_set_alert,
        expires: view.expires_at.0,
    }
}

#[cfg(feature = "builtin-station")]
fn is_panel(world: &World, device: EntityUid) -> bool {
    world.has::<ext_station::expanded::StationPowerPanel>(device)
}

#[cfg(not(feature = "builtin-station"))]
fn is_panel(_: &World, _: EntityUid) -> bool {
    false
}

/// The panel window: the panel's sector and state, the tool its service needs, whether the active
/// hand holds such a tool and whether the owner's restore action on it runs now.
#[cfg(feature = "builtin-station")]
fn panel_window(
    world: &World,
    lease: &WindowLease,
) -> Option<crucible_cwp_state::station_device::PanelWindowRecord> {
    use crucible_crafting::ToolQualities;
    use crucible_interaction::{DoAfterProgress, active_hand_item};
    use crucible_power_grid::SectorPanelService;
    use ext_station::expanded::StationPowerPanel;

    let panel = world.get::<StationPowerPanel>(lease.device)?;
    let operational = panel.operational();
    let service = world.get::<SectorPanelService>(lease.device);
    let quality = service.map(SectorPanelService::tool);
    let tool_held = quality.is_some_and(|quality| {
        active_hand_item(world, lease.body)
            .ok()
            .flatten()
            .and_then(|item| world.get::<ToolQualities>(item))
            .is_some_and(|tool| tool.provides(quality))
    });
    // A running action of the owner on a dead panel is its restore: the panel mechanics start
    // `PanelRestore` only on a dead panel and `PanelCut` only on a working one.
    let repairing = !operational
        && world
            .get::<DoAfterProgress>(lease.body)
            .is_some_and(|progress| {
                progress.outcome.is_none() && progress.request.target == lease.device
            });
    Some(crucible_cwp_state::station_device::PanelWindowRecord {
        target: lease.target,
        sector: panel.sector().to_owned(),
        operational,
        tool: quality
            .and_then(|quality| tool_prototype(world, quality))
            .unwrap_or_default(),
        tool_held,
        repairing,
        repair_ticks: service.map_or(0, SectorPanelService::restore_ticks),
    })
}

#[cfg(not(feature = "builtin-station"))]
fn panel_window(
    _: &World,
    _: &WindowLease,
) -> Option<crucible_cwp_state::station_device::PanelWindowRecord> {
    None
}

/// The first concrete entity prototype, by ID, whose tool qualities provide `quality`: the panel
/// service names a tool quality, the window names a tool the player can look for.
#[cfg(feature = "builtin-station")]
fn tool_prototype(world: &World, quality: &str) -> Option<String> {
    use crucible_crafting::TOOL_QUALITIES_COMPONENT;

    let prototypes = world.resource::<crucible_ext::Prototypes>()?;
    prototypes
        .set
        .iter_kind("entity")
        .filter(|prototype| !prototype.is_abstract)
        .find(|prototype| {
            prototype
                .component(TOOL_QUALITIES_COMPONENT)
                .and_then(|component| component.data.get("qualities"))
                .and_then(|qualities| qualities.as_seq())
                .is_some_and(|qualities| {
                    qualities
                        .iter()
                        .any(|provided| provided.as_str() == Some(quality))
                })
        })
        .map(|prototype| prototype.id.to_string())
}

#[cfg(all(test, feature = "builtin-station"))]
mod tests {
    use crucible_comms::CommsEvent;
    use crucible_cwp_state::station_device::{MAX_ANNOUNCEMENT_BYTES, PanelWindowRecord};
    use crucible_map::{Transform, Vec2};
    use crucible_players::Players;
    use crucible_replication::OutgoingUpdates;
    use ext_station::expanded::StationPowerPanel;
    use ext_station::expanded_incidents::{IncidentKind, start_incident};

    use super::*;
    use crate::station_agents::tests::{EXPANDED, Stand};

    const PANEL_S2: Vec2 = Vec2::new(1.5, 28.5);
    const NEAR_PANEL_S2: Vec2 = Vec2::new(2.5, 27.5);
    const THREE_TILES_FROM_S2: Vec2 = Vec2::new(4.5, 28.5);
    const INSIDE_ENGINEERING: Vec2 = Vec2::new(8.5, 25.5);
    const ENGINEERING_DOOR: Vec2 = Vec2::new(8.5, 24.5);
    const CONSOLE: Vec2 = Vec2::new(14.5, 19.5);
    const AT_CONSOLE: Vec2 = Vec2::new(14.5, 18.5);
    const NEAR_CONSOLE: Vec2 = Vec2::new(13.5, 18.5);
    const FAR_FROM_CONSOLE: Vec2 = Vec2::new(14.5, 15.5);
    /// The approach of the mapped Grand communications console (the Station extension console tests).
    const GRAND_CONSOLE_APPROACH: Vec2 = Vec2::new(11.562441, 13.5);

    /// A CWP-like player of the stand: its own sequence counter, requests through
    /// [`OwnerWindow::receive`], the lease checked every tick like the server's frame.
    struct Player {
        user: NetUserId,
        sequence: u32,
        window: OwnerWindow,
        refused: Vec<WindowRefusedRecord>,
    }

    impl Player {
        fn new(user: NetUserId) -> Self {
            Self {
                user,
                sequence: 0,
                window: OwnerWindow::default(),
                refused: Vec::new(),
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

        fn request(
            &mut self,
            stand: &mut Stand,
            target: u32,
            kind: WindowRequestKind,
        ) -> Result<(), Refusal> {
            self.sequence += 1;
            let request = WindowRequest {
                tick: stand.runtime.world().current_tick().0,
                sequence: self.sequence,
                target,
                kind,
            };
            let connection = self.connection(stand);
            self.window
                .receive(stand.world(), &self.user, connection, &request)
        }

        /// A `station.interact` intent on the same sequence counter.
        fn intent(&mut self, stand: &mut Stand, kind: IntentKind) {
            self.sequence += 1;
            let intent = Intent {
                tick: stand.runtime.world().current_tick().0,
                sequence: self.sequence,
                kind,
            };
            let connection = self.connection(stand);
            cwp_interact::receive_intent(stand.world(), &self.user, connection, intent).unwrap();
        }

        fn body(&self, stand: &Stand) -> EntityUid {
            stand.body(&self.user)
        }

        /// The owner's window record; it always sits on the controlled entity.
        fn shown(&self, stand: &Stand) -> Option<DeviceWindow> {
            let (owner, window) = self.window.window(stand.runtime.world())?;
            assert_eq!(owner, net(stand, self.body(stand)));
            Some(window)
        }

        fn panel(&self, stand: &Stand) -> PanelWindowRecord {
            match self.shown(stand) {
                Some(DeviceWindow::Panel(panel)) => panel,
                other => panic!("expected a panel window, got {other:?}"),
            }
        }

        fn comms(&self, stand: &Stand) -> CommsWindowRecord {
            match self.shown(stand) {
                Some(DeviceWindow::Comms(comms)) => comms,
                other => panic!("expected a console window, got {other:?}"),
            }
        }
    }

    /// One server tick, then the frame's lease check of every player.
    fn tick(stand: &mut Stand, players: &mut [&mut Player]) {
        stand.runtime.tick();
        let _ = stand
            .world()
            .resource_mut::<OutgoingUpdates>()
            .map(OutgoingUpdates::drain);
        for player in players.iter_mut() {
            if let Some(refused) = player.window.refresh(stand.world(), &player.user) {
                player.refused.push(refused);
            }
        }
    }

    fn ticks(stand: &mut Stand, players: &mut [&mut Player], count: usize) {
        for _ in 0..count {
            tick(stand, players);
        }
    }

    fn net(stand: &Stand, uid: EntityUid) -> u32 {
        cwp_interact::net(stand.runtime.world(), uid)
    }

    fn now(stand: &Stand) -> u32 {
        stand.runtime.world().current_tick().0
    }

    fn at(stand: &Stand, wanted: impl Fn(&World, EntityUid) -> bool, point: Vec2) -> EntityUid {
        let world = stand.runtime.world();
        world
            .entities()
            .into_iter()
            .filter(|&uid| wanted(world, uid))
            .find(|&uid| {
                world.get::<Transform>(uid).is_some_and(|transform| {
                    let at = transform.local_position();
                    (at.x - point.x).abs() < 0.1 && (at.y - point.y).abs() < 0.1
                })
            })
            .expect("entity at the point")
    }

    /// Chat lines the comms module delivered to the player since the last call.
    fn chat(stand: &mut Stand, player: &Player) -> Vec<String> {
        crucible_comms::drain_events_for(stand.world(), &player.user)
            .into_iter()
            .filter_map(|event| match event {
                CommsEvent::Delivery(delivery) => {
                    Some(crate::cwp_hud::chat_line(stand.runtime.world(), &delivery).text)
                }
                CommsEvent::Rejected { .. } => None,
            })
            .collect()
    }

    fn refused(result: Result<(), Refusal>) -> &'static str {
        result.expect_err("the request is refused").reason
    }

    #[test]
    fn announcement_limit_matches_the_console() {
        assert_eq!(MAX_ANNOUNCEMENT_BYTES, console::ANNOUNCEMENT_MAX_BYTES);
    }

    /// Scenario «Panel window through the outage»: an engineer at the dead S2 panel opens its
    /// window and sees the sector, the needed screwdriver and the restore length; the window
    /// follows the screwdriver into the hand, the running restore and the restored panel; the
    /// crew task falls back to the duty.
    #[test]
    fn engineer_follows_the_outage_repair_in_the_panel_window() {
        let mut stand = Stand::new(EXPANDED);
        let engineer = stand.join("window-engineer", Some("StationEngineer"));
        stand.start();
        let mut player = Player::new(engineer.clone());
        ticks(&mut stand, &mut [&mut player], 2);
        start_incident(stand.world(), IncidentKind::Outage, "S2").unwrap();
        let panel = at(
            &stand,
            |world, uid| world.has::<StationPowerPanel>(uid),
            PANEL_S2,
        );
        let panel_net = net(&stand, panel);
        stand.place(&engineer, NEAR_PANEL_S2);
        ticks(&mut stand, &mut [&mut player], 2);
        player
            .request(&mut stand, panel_net, WindowRequestKind::Open)
            .unwrap();
        ticks(&mut stand, &mut [&mut player], 1);
        let shown = player.panel(&stand);
        assert_eq!(
            (
                shown.target,
                shown.sector.as_str(),
                shown.operational,
                shown.tool.as_str(),
                shown.tool_held,
                shown.repairing,
                shown.repair_ticks,
            ),
            (panel_net, "S2", false, "Screwdriver", false, false, 150)
        );

        // The screwdriver from the backpack into the active hand.
        player.intent(
            &mut stand,
            IntentKind::OpenStorage {
                slot: "back".into(),
            },
        );
        ticks(&mut stand, &mut [&mut player], 3);
        let body = player.body(&stand);
        let pack = cwp_interact::owner_interact(stand.runtime.world(), body)
            .and_then(|owner| owner.pack)
            .expect("a worn backpack");
        let screwdriver = pack
            .items
            .iter()
            .find(|item| {
                cwp_interact::entity(stand.runtime.world(), item.entity).is_some_and(|uid| {
                    stand
                        .runtime
                        .world()
                        .entity_meta(uid)
                        .and_then(|meta| meta.prototype())
                        == Some("Screwdriver")
                })
            })
            .unwrap_or_else(|| panic!("a screwdriver in {pack:?}"))
            .entity;
        player.intent(
            &mut stand,
            IntentKind::TakeStored {
                storage: pack.storage,
                item: screwdriver,
            },
        );
        ticks(&mut stand, &mut [&mut player], 3);
        assert!(player.panel(&stand).tool_held, "the window sees the tool");

        // The repair is still the `Use` intent; the window only shows it.
        player.intent(
            &mut stand,
            IntentKind::Use {
                target: panel_net,
                parent: 0,
                x: 0.0,
                y: 0.0,
            },
        );
        ticks(&mut stand, &mut [&mut player], 2);
        assert!(player.panel(&stand).repairing, "{:?}", player.panel(&stand));
        let mut restored = false;
        for _ in 0..600 {
            tick(&mut stand, &mut [&mut player]);
            let shown = player.panel(&stand);
            if shown.operational {
                restored = true;
                assert!(!shown.repairing, "{shown:?}");
                break;
            }
            assert!(shown.repairing, "the restore runs until the panel works");
        }
        assert!(restored, "the panel window shows the restored panel");
        assert!(
            stand
                .runtime
                .world()
                .get::<StationPowerPanel>(panel)
                .unwrap()
                .operational()
        );
        ticks(&mut stand, &mut [&mut player], 5);
        let mut crew = crate::cwp_crew::CrewTasks::load(stand.runtime.world(), ext_station::ID)
            .unwrap()
            .unwrap();
        crew.refresh(stand.runtime.world());
        assert_eq!(
            crew.update("StationEngineer", None).unwrap().1.key,
            "duty-StationEngineer"
        );
        assert!(player.refused.is_empty(), "{:?}", player.refused);
    }

    /// Scenario «Refusals and reach»: requests without a character, of unseen entities, of things
    /// without a window, out of reach and console actions without an open console window are
    /// refused with their keys; a panel window closes once its owner leaves reach.
    #[test]
    fn window_requests_are_refused_with_reasons_and_the_window_closes_out_of_reach() {
        let mut stand = Stand::new(EXPANDED);
        let engineer = stand.join("window-refusals", Some("StationEngineer"));
        let lobby = stand.join("window-lobby", None);
        let mut waiting = Player::new(lobby);
        assert_eq!(
            refused(waiting.request(&mut stand, 1, WindowRequestKind::Open)),
            reason::NO_CHARACTER
        );
        stand.start();
        let mut player = Player::new(engineer.clone());
        ticks(&mut stand, &mut [&mut player], 2);
        let panel = at(
            &stand,
            |world, uid| world.has::<StationPowerPanel>(uid),
            PANEL_S2,
        );
        let panel_net = net(&stand, panel);
        let door = at(
            &stand,
            |world, uid| world.has::<crucible_access::AccessDoor>(uid),
            ENGINEERING_DOOR,
        );
        let door_net = net(&stand, door);

        assert_eq!(
            refused(player.request(&mut stand, u32::MAX - 1, WindowRequestKind::Open)),
            reason::NOT_VISIBLE
        );
        stand.place(&engineer, INSIDE_ENGINEERING);
        ticks(&mut stand, &mut [&mut player], 3);
        assert_eq!(
            refused(player.request(&mut stand, door_net, WindowRequestKind::Open)),
            reason::NOT_A_DEVICE
        );
        stand.place(&engineer, THREE_TILES_FROM_S2);
        ticks(&mut stand, &mut [&mut player], 3);
        assert_eq!(
            refused(player.request(&mut stand, panel_net, WindowRequestKind::Open)),
            reason::TOO_FAR
        );
        assert_eq!(
            refused(player.request(&mut stand, panel_net, WindowRequestKind::CallEvacuation)),
            reason::NOT_OPEN
        );

        stand.place(&engineer, NEAR_PANEL_S2);
        ticks(&mut stand, &mut [&mut player], 3);
        player
            .request(&mut stand, panel_net, WindowRequestKind::Open)
            .unwrap();
        // Opening the same window again keeps it.
        player
            .request(&mut stand, panel_net, WindowRequestKind::Open)
            .unwrap();
        ticks(&mut stand, &mut [&mut player], 1);
        assert_eq!(player.panel(&stand).target, panel_net);
        // A panel window has no console actions.
        assert_eq!(
            refused(player.request(
                &mut stand,
                panel_net,
                WindowRequestKind::Announce {
                    text: "hello".into()
                }
            )),
            reason::NOT_OPEN
        );

        // Leaving reach closes the window; closing a closed window is a no-op.
        stand.place(&engineer, INSIDE_ENGINEERING);
        ticks(&mut stand, &mut [&mut player], 2);
        assert_eq!(player.shown(&stand), None);
        player
            .request(&mut stand, panel_net, WindowRequestKind::Close)
            .unwrap();
        assert!(player.refused.is_empty(), "{:?}", player.refused);

        // WindowClose closes an open window.
        stand.place(&engineer, NEAR_PANEL_S2);
        ticks(&mut stand, &mut [&mut player], 3);
        player
            .request(&mut stand, panel_net, WindowRequestKind::Open)
            .unwrap();
        ticks(&mut stand, &mut [&mut player], 1);
        assert!(player.shown(&stand).is_some());
        player
            .request(&mut stand, panel_net, WindowRequestKind::Close)
            .unwrap();
        ticks(&mut stand, &mut [&mut player], 1);
        assert_eq!(player.shown(&stand), None);
    }

    /// Scenario «Console window on StationExpanded»: the passenger's ID does not open the console;
    /// the captain opens its window through the console's own `Use`, calls the evacuation (the
    /// countdown appears and the evacuation announcement reaches the chat) and recalls it;
    /// closing ends the console's viewer window.
    #[test]
    fn captain_calls_and_recalls_the_evacuation_from_the_console_window() {
        let mut stand = Stand::new(EXPANDED);
        let captain = stand.join("window-captain", Some("Captain"));
        let passenger = stand.join("window-passenger", Some("Passenger"));
        stand.start();
        assert_eq!(stand.job(&captain).as_deref(), Some("Captain"));
        let mut alpha = Player::new(captain.clone());
        let mut beta = Player::new(passenger.clone());
        ticks(&mut stand, &mut [&mut alpha, &mut beta], 2);
        let console = at(
            &stand,
            |world, uid| world.has::<StationEmergencyConsole>(uid),
            CONSOLE,
        );
        let console_net = net(&stand, console);
        stand.place(&captain, FAR_FROM_CONSOLE);
        stand.place(&passenger, NEAR_CONSOLE);
        ticks(&mut stand, &mut [&mut alpha, &mut beta], 3);

        assert_eq!(
            refused(alpha.request(&mut stand, console_net, WindowRequestKind::Open)),
            reason::TOO_FAR
        );
        let denied = beta
            .request(&mut stand, console_net, WindowRequestKind::Open)
            .unwrap_err();
        assert_eq!(denied.reason, reason::NO_ACCESS);
        assert!(denied.record(console_net, "WindowOpen").text.contains("ID"));
        assert_eq!(
            refused(beta.request(&mut stand, console_net, WindowRequestKind::CallEvacuation)),
            reason::NOT_OPEN
        );

        stand.place(&captain, AT_CONSOLE);
        ticks(&mut stand, &mut [&mut alpha, &mut beta], 3);
        alpha
            .request(&mut stand, console_net, WindowRequestKind::Open)
            .unwrap();
        // The console records the window when it runs the queued `Use`.
        assert_eq!(alpha.shown(&stand), None);
        ticks(&mut stand, &mut [&mut alpha, &mut beta], 2);
        let body = alpha.body(&stand);
        assert!(
            stand
                .runtime
                .world()
                .get::<StationEmergencyConsole>(console)
                .unwrap()
                .has_viewer(body)
        );
        let open = alpha.comms(&stand);
        assert_eq!(
            (
                open.target,
                open.can_call,
                open.can_recall,
                open.countdown_end,
                open.can_announce,
                open.alert_level.as_str(),
                open.can_set_alert,
            ),
            (console_net, true, false, 0, false, "", false)
        );
        assert!(open.expires > now(&stand));
        // StationExpanded has no command announcements.
        assert_eq!(
            refused(alpha.request(
                &mut stand,
                console_net,
                WindowRequestKind::Announce {
                    text: "Bridge muster".into()
                }
            )),
            reason::NO_ACCESS
        );
        assert_eq!(
            refused(alpha.request(&mut stand, console_net, WindowRequestKind::RecallEvacuation)),
            reason::REFUSED
        );

        chat(&mut stand, &alpha);
        alpha
            .request(&mut stand, console_net, WindowRequestKind::CallEvacuation)
            .unwrap();
        ticks(&mut stand, &mut [&mut alpha, &mut beta], 2);
        let called = alpha.comms(&stand);
        assert!(called.countdown_end > now(&stand), "{called:?}");
        assert!(!called.can_call && called.can_recall, "{called:?}");
        let lines = chat(&mut stand, &alpha);
        assert!(
            lines
                .iter()
                .any(|line| line.contains("An emergency evacuation has been called")),
            "{lines:?}"
        );
        let again = alpha
            .request(&mut stand, console_net, WindowRequestKind::CallEvacuation)
            .unwrap_err();
        assert_eq!(
            (again.reason, again.text.as_deref()),
            (reason::REFUSED, Some("An evacuation is already called."))
        );

        alpha
            .request(&mut stand, console_net, WindowRequestKind::RecallEvacuation)
            .unwrap();
        ticks(&mut stand, &mut [&mut alpha, &mut beta], 2);
        let recalled = alpha.comms(&stand);
        assert_eq!((recalled.countdown_end, recalled.can_call), (0, true));
        assert_eq!(
            crucible_rounds::evacuation_countdown(stand.runtime.world()),
            None
        );

        alpha
            .request(&mut stand, console_net, WindowRequestKind::Close)
            .unwrap();
        ticks(&mut stand, &mut [&mut alpha, &mut beta], 1);
        assert_eq!(alpha.shown(&stand), None);
        assert!(
            !stand
                .runtime
                .world()
                .get::<StationEmergencyConsole>(console)
                .unwrap()
                .has_viewer(body)
        );
        assert!(alpha.refused.is_empty(), "{:?}", alpha.refused);
    }

    /// Scenario «Console window on Grand»: the captain announces (the line reaches the chat and
    /// the window shows the cooldown), a second announcement waits for the cooldown, and the
    /// captain declares Red alert from the window.
    #[test]
    fn grand_captain_announces_and_declares_red_alert_from_the_console_window() {
        let mut stand = Stand::new("StationGrandGreenshift");
        let captain = stand.join("window-grand-captain", Some("Captain"));
        stand.start();
        let mut alpha = Player::new(captain.clone());
        ticks(&mut stand, &mut [&mut alpha], 2);
        let console = {
            let world = stand.runtime.world();
            let distance = |uid: EntityUid| {
                let at = world.get::<Transform>(uid).unwrap().local_position();
                (at.x - GRAND_CONSOLE_APPROACH.x).powi(2)
                    + (at.y - GRAND_CONSOLE_APPROACH.y).powi(2)
            };
            world
                .entities()
                .into_iter()
                .filter(|&uid| world.has::<StationEmergencyConsole>(uid))
                .min_by(|&a, &b| distance(a).total_cmp(&distance(b)))
                .expect("a Grand communications console")
        };
        let console_net = net(&stand, console);
        stand.place(&captain, GRAND_CONSOLE_APPROACH);
        ticks(&mut stand, &mut [&mut alpha], 3);
        alpha
            .request(&mut stand, console_net, WindowRequestKind::Open)
            .unwrap();
        ticks(&mut stand, &mut [&mut alpha], 2);
        let open = alpha.comms(&stand);
        assert_eq!(
            (
                open.can_announce,
                open.cooldown_end,
                open.alert_level.as_str(),
                open.can_set_alert,
            ),
            (true, 0, "green", true),
            "{open:?}"
        );

        chat(&mut stand, &alpha);
        alpha
            .request(
                &mut stand,
                console_net,
                WindowRequestKind::Announce {
                    text: "Bridge muster in five minutes".into(),
                },
            )
            .unwrap();
        ticks(&mut stand, &mut [&mut alpha], 2);
        let lines = chat(&mut stand, &alpha);
        assert!(
            lines
                .iter()
                .any(|line| line.contains("Bridge muster in five minutes")),
            "{lines:?}"
        );
        let cooling = alpha.comms(&stand);
        assert!(
            !cooling.can_announce && cooling.cooldown_end > now(&stand),
            "{cooling:?}"
        );
        assert_eq!(
            refused(alpha.request(
                &mut stand,
                console_net,
                WindowRequestKind::Announce {
                    text: "Again".into()
                }
            )),
            reason::COOLDOWN
        );

        alpha
            .request(
                &mut stand,
                console_net,
                WindowRequestKind::SetAlert {
                    level: "red".into(),
                },
            )
            .unwrap();
        ticks(&mut stand, &mut [&mut alpha], 2);
        let red = alpha.comms(&stand);
        assert_eq!(
            (red.alert_level.as_str(), red.can_set_alert),
            ("red", false),
            "{red:?}"
        );
        assert_eq!(
            refused(alpha.request(
                &mut stand,
                console_net,
                WindowRequestKind::SetAlert {
                    level: "red".into()
                }
            )),
            reason::REFUSED
        );
        assert!(alpha.refused.is_empty(), "{:?}", alpha.refused);
    }
}
