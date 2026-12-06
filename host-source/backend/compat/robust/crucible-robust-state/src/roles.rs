use crucible_ecs::{EntityUid, NetEntity, Tick, World};
use crucible_players::{ConnectionId, NetUserId};
use crucible_replication::NeutralValue as N;
use crucible_robust_content::CommandCall;
use crucible_roles::{
    AdmissionContext, AdmissionRequest, AdmissionSelection, CharacterInfo, RoleHub,
    enqueue_admission,
};
use crucible_schema::Schema;

use crate::client_value::{BuildError, ClientValue as V, ValueBuilder};
use crate::game_state::msg_entity_event;
use crate::messages::Outgoing;

const CHARACTER_INFO: &str = "Content.Shared.CharacterInfo.CharacterInfoEvent";
const RSI: &str = "Robust.Shared.Utility.SpriteSpecifier+Rsi";
pub(crate) const ID_CARD_STATE: &str =
    "Content.Shared.Access.Components.IdCardComponent+IdCardComponent_AutoState";

pub(crate) fn id_card(value: &N) -> Result<V, BuildError> {
    let string = |name| match value.field(name) {
        Some(N::Str(value)) => Ok(V::Str(value.to_string())),
        _ => Err(BuildError(format!("RoleDocument: no field {name}"))),
    };
    Ok(V::typed(
        ID_CARD_STATE,
        V::Struct(vec![
            ("FullName", string("holder").unwrap_or(V::Null)),
            ("JobDepartments", V::List(vec![string("department")?])),
            ("JobIcon", string("icon")?),
            ("JobPrototype", string("role")?),
        ]),
    ))
}

pub(crate) fn hubs(world: &World) -> Vec<EntityUid> {
    let mut hubs = world.query::<RoleHub>().into_snapshot();
    hubs.retain(|&entity| !world.terminating_or_deleted(entity));
    hubs.sort_by_key(|&entity| world.net_entity(entity));
    hubs
}

/// The hub choice and the certified address are remembered until processed in the Input phase.
pub(crate) fn queue_command(
    world: &mut World,
    user: &NetUserId,
    connection: ConnectionId,
    call: &CommandCall,
) -> Result<bool, String> {
    let command = call.command.name;
    if !matches!(command, "joingame" | "observe") {
        return Ok(false);
    }
    let hubs = hubs(world);
    if command == "joingame" && hubs.is_empty() {
        return Ok(false);
    }
    let (hub, selection) = match (command, call.args.as_slice()) {
        ("joingame", [role, station]) => {
            let hub = station
                .parse()
                .ok()
                .and_then(|net| world.entity_by_net(NetEntity::from_raw(net)))
                .filter(|entity| hubs.contains(entity))
                .ok_or("The requested station is not available.")?;
            (hub, AdmissionSelection::LateJoin { role: role.clone() })
        }
        ("observe", []) => {
            let hub = hubs
                .first()
                .copied()
                .ok_or("Observer admission is not available.")?;
            (hub, AdmissionSelection::Observe)
        }
        ("observe", _) => return Err("Usage: observe".into()),
        _ => return Err("Usage: joingame <job> <station>".into()),
    };
    let context =
        AdmissionContext::capture(world, user, connection).map_err(|error| error.to_string())?;
    let tick = world.current_tick();
    enqueue_admission(
        world,
        AdmissionRequest {
            context,
            hub,
            tick,
            selection,
        },
    )
    .map_err(|error| error.to_string())?;
    Ok(true)
}

pub(crate) fn character_info_message(
    schema: &Schema,
    tick: Tick,
    body: NetEntity,
    info: CharacterInfo,
) -> Result<Outgoing, BuildError> {
    let briefing = info
        .private_roles
        .iter()
        .filter(|role| !role.briefing.is_empty())
        .map(|role| role.briefing.as_str())
        .collect::<Vec<_>>()
        .join("\n\n");
    let objectives = info
        .private_roles
        .into_iter()
        .filter(|role| !role.objectives.is_empty())
        .map(|role| {
            (
                V::Str(role.id),
                V::List(role.objectives.into_iter().map(objective).collect()),
            )
        })
        .collect();
    let result = V::Struct(vec![
        (
            "Briefing",
            if briefing.is_empty() {
                V::Null
            } else {
                V::Str(briefing)
            },
        ),
        ("Job", info.job.map_or(V::Null, V::Str)),
        ("NetEntity", V::Int(i64::from(body.raw()))),
        ("Objectives", V::Map(objectives)),
    ]);
    let wire = ValueBuilder::new(schema).object(CHARACTER_INFO, &result)?;
    msg_entity_event(tick, &wire, schema)
}

fn objective(title: String) -> V {
    let icon = V::typed(
        RSI,
        V::Struct(vec![
            ("RsiPath", V::Str("Interface/Misc/job_icons.rsi".into())),
            ("RsiState", V::Str("StationEngineer".into())),
        ]),
    );
    V::Struct(vec![
        ("Description", V::Str(title.clone())),
        ("Icon", icon),
        ("Progress", V::F32(0.0)),
        ("Title", V::Str(title)),
    ])
}
