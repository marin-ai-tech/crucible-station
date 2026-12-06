use crucible_ecs::{EntityUid, NetEntity, World};
use crucible_ext::RegisterContext;
use crucible_loop::{CurrentRoundPhase, LateAdmissions, Participant, RoundPhase, TickPhase};
use crucible_players::{ConnectionId, NetUserId, PlayerControlled, Players, SessionStatus};
use crucible_replication::{ClientEvent, ClientEventReceived, InputControl, NeutralValue};

use crate::{
    AdmissionContext, AdmissionRequest, AdmissionResult, CharacterInfo, RoleError, admit_batch,
    character_info,
};

const CHARACTER_INFO_QUERY: &str = "roles.character_info";
const REQUEST_LIMIT: usize = 16;

/// Revalidates a previously admitted input against the current controlled body and round.
pub fn bound_input_owner(
    world: &World,
    actor: EntityUid,
    (connection, control): (ConnectionId, InputControl),
) -> Option<&NetUserId> {
    let phase = world.resource::<CurrentRoundPhase>()?;
    if control.entity != actor
        || phase.phase != RoundPhase::InRound
        || phase.round != control.round
        || world.terminating_or_deleted(actor)
    {
        return None;
    }
    let user = &world.get::<PlayerControlled>(actor)?.user;
    let players = world.resource::<Players>()?;
    let session = players.session(user)?;
    (players.user_of(actor) == Some(user)
        && session.status() == SessionStatus::InGame
        && session.entity() == Some(actor)
        && session.connection() == connection
        && session.control_generation() == control.generation)
        .then_some(user)
}

#[derive(Default)]
struct AdmissionInput {
    pending: Vec<AdmissionRequest>,
    admissions: Vec<AdmissionReply>,
    character_info: Vec<CharacterInfoReply>,
}

pub struct AdmissionReply {
    pub context: AdmissionContext,
    pub result: Result<AdmissionResult, RoleError>,
}

pub struct CharacterInfoReply {
    pub context: AdmissionContext,
    pub info: CharacterInfo,
}

pub fn enqueue_admission(world: &mut World, request: AdmissionRequest) -> Result<(), RoleError> {
    let input = world
        .resource_mut::<AdmissionInput>()
        .ok_or(RoleError::Unavailable)?;
    if input
        .pending
        .iter()
        .filter(|queued| queued.context == request.context)
        .count()
        >= REQUEST_LIMIT
    {
        return Err(RoleError::InProgress);
    }
    input.pending.push(request);
    Ok(())
}

pub fn drain_admission_replies(world: &mut World) -> Vec<AdmissionReply> {
    world
        .resource_mut::<AdmissionInput>()
        .map(|input| std::mem::take(&mut input.admissions))
        .unwrap_or_default()
}

pub fn drain_character_info(world: &mut World) -> Vec<CharacterInfoReply> {
    world
        .resource_mut::<AdmissionInput>()
        .map(|input| std::mem::take(&mut input.character_info))
        .unwrap_or_default()
}

/// A neutral input event. The adapter fills the context from the accepted connection.
pub fn character_info_request(context: &AdmissionContext, body: NetEntity) -> ClientEvent {
    use NeutralValue as V;
    ClientEvent {
        name: CHARACTER_INFO_QUERY.into(),
        value: V::Struct(vec![
            ("user".into(), V::str(context.user.as_str())),
            ("connection".into(), V::UInt(context.connection.0)),
            ("round".into(), V::UInt(context.round.into())),
            ("body".into(), V::Entity(body)),
        ]),
    }
}

pub(crate) fn register(ctx: &mut RegisterContext<'_>) {
    ctx.resource(AdmissionInput::default()).tick_phase(
        TickPhase::Input,
        "roles.admissions",
        input_phase,
    );
}

pub(crate) fn on_client_event(
    world: &mut World,
    actor: crucible_ecs::EntityUid,
    event: &mut ClientEventReceived,
) {
    if event.event.name.as_ref() != CHARACTER_INFO_QUERY {
        return;
    }
    let Some(reply) = character_info_reply(world, actor, &event.event.value) else {
        return;
    };
    if let Some(input) = world.resource_mut::<AdmissionInput>() {
        input.character_info.push(reply);
    }
}

fn character_info_reply(
    world: &World,
    actor: crucible_ecs::EntityUid,
    value: &NeutralValue,
) -> Option<CharacterInfoReply> {
    use NeutralValue as V;
    let (V::Str(user), V::UInt(connection), V::UInt(round), V::Entity(body)) = (
        value.field("user")?,
        value.field("connection")?,
        value.field("round")?,
        value.field("body")?,
    ) else {
        return None;
    };
    if world.entity_by_net(*body) != Some(actor) {
        return None;
    }
    let context = AdmissionContext {
        user: NetUserId::new(user.clone()),
        connection: ConnectionId(*connection),
        round: u32::try_from(*round).ok()?,
    };
    if world.get::<PlayerControlled>(actor)?.user != context.user {
        return None;
    }
    let info = character_info(world, &context, actor).ok()?;
    Some(CharacterInfoReply { context, info })
}

fn input_phase(world: &mut World, _dt: f32) {
    let Some(input) = world.resource_mut::<AdmissionInput>() else {
        return;
    };
    let pending = std::mem::take(&mut input.pending);
    let contacts: Vec<_> = pending
        .iter()
        .map(|request| request.context.clone())
        .collect();
    let decisions: Vec<_> = contacts
        .into_iter()
        .zip(admit_batch(world, pending))
        .map(|(context, result)| AdmissionReply { context, result })
        .collect();
    for decision in &decisions {
        if let Ok(result) = &decision.result
            && !result.reused
            && let Some(role) = &result.public_role
        {
            LateAdmissions::record(
                world,
                decision.context.round,
                Participant {
                    player: decision.context.user.clone(),
                    role: role.clone(),
                    entity: Some(result.body),
                },
            );
        }
    }
    if let Some(input) = world.resource_mut::<AdmissionInput>() {
        input.admissions.extend(decisions);
    }
}
