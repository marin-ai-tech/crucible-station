//! Server-side evidence for a repair tied to one accepted input and action.

use crucible_ecs::{Component, EntityUid, World};
use crucible_ext::{ComponentSpec, RegisterContext};
use crucible_interaction::{DoAfterId, DoAfterOutcome, DoAfterProgress, InteractionRequest};
use crucible_players::{ConnectionId, Players};
use crucible_replication::InputControl;
use crucible_roles::AdmissionContext;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct MechanicInput {
    pub connection: ConnectionId,
    pub generation: u64,
    pub round: u32,
    pub sequence: u32,
}

impl MechanicInput {
    pub(crate) fn new((connection, control): (ConnectionId, InputControl), sequence: u32) -> Self {
        Self {
            connection,
            generation: control.generation,
            round: control.round,
            sequence,
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct GridRepairReceipt {
    id: DoAfterId,
    request: InteractionRequest,
    input: MechanicInput,
}

struct RecordedGridRepair {
    receipt: GridRepairReceipt,
    committed: bool,
}
impl Component for RecordedGridRepair {}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum GridRepairReceiptState {
    Pending,
    Committed,
    Interrupted,
}

impl GridRepairReceipt {
    pub fn capture(
        world: &World,
        actor: EntityUid,
        target: EntityUid,
        input: MechanicInput,
    ) -> Option<Self> {
        let receipt = world.get::<RecordedGridRepair>(actor)?.receipt;
        (receipt.request.actor == actor
            && receipt.request.target == target
            && receipt.input == input
            && receipt.state(world) == GridRepairReceiptState::Pending)
            .then_some(receipt)
    }

    pub fn state(self, world: &World) -> GridRepairReceiptState {
        let actor = self.request.actor;
        if !current_session(world, actor, self.input) {
            return GridRepairReceiptState::Interrupted;
        }
        let Some(record) = world
            .get::<RecordedGridRepair>(actor)
            .filter(|r| r.receipt == self)
        else {
            return GridRepairReceiptState::Interrupted;
        };
        let Some(progress) = world
            .get::<DoAfterProgress>(actor)
            .filter(|p| p.id == self.id && p.request == self.request)
        else {
            return GridRepairReceiptState::Interrupted;
        };
        match progress.outcome {
            None if !record.committed => GridRepairReceiptState::Pending,
            Some((_, DoAfterOutcome::Completed)) if record.committed => {
                GridRepairReceiptState::Committed
            }
            _ => GridRepairReceiptState::Interrupted,
        }
    }

    pub fn record_start(
        world: &mut World,
        id: DoAfterId,
        request: InteractionRequest,
        input: MechanicInput,
    ) {
        let record = RecordedGridRepair {
            receipt: Self { id, request, input },
            committed: false,
        };
        if let Some(previous) = world.get_mut::<RecordedGridRepair>(request.actor) {
            *previous = record;
        } else {
            let _ = world.add_component(request.actor, record);
        }
    }

    pub fn record_commit(
        world: &mut World,
        id: DoAfterId,
        request: InteractionRequest,
        input: MechanicInput,
    ) {
        if let Some(record) = world.get_mut::<RecordedGridRepair>(request.actor)
            && record.receipt == (Self { id, request, input })
        {
            record.committed = true;
        }
    }
}

fn current_session(world: &World, actor: EntityUid, input: MechanicInput) -> bool {
    let Some(players) = world.resource::<Players>() else {
        return false;
    };
    let Some(user) = players.user_of(actor) else {
        return false;
    };
    players
        .session(user)
        .is_some_and(|session| session.control_generation() == input.generation)
        && AdmissionContext::capture(world, user, input.connection)
            .is_ok_and(|context| context.round == input.round)
}

pub fn register_grid_repair_receipts(ctx: &mut RegisterContext<'_>, name: &'static str) {
    ctx.component(ComponentSpec::<RecordedGridRepair>::new(name));
}
