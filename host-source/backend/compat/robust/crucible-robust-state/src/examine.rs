//! Addressed examine and the context menu.

use crucible_ecs::{EntityUid, Tick, World};
use crucible_ext::Prototypes;
use crucible_interaction::{ContextRequest, LocalizedMessage, context_actions, examine};
use crucible_loc::{FluentArgs, Localization};
use crucible_players::{ConnectionId, Players, SessionStatus};
use crucible_replication::ReplicationState;
use crucible_robust_content::{EntityQuery, ExamineRequest};
use crucible_schema::Schema;

use crate::client_value::{BuildError, ClientValue, ValueBuilder};
use crate::game_state::msg_entity_event;
use crate::messages::Outgoing;
use crate::server::{Phase, RobustServer};

const ENTITY_QUERY_RANGE: f32 = 2.0;
const MAX_PENDING_QUERIES: usize = 16;
const EXAMINE_RESPONSE: &str =
    "Content.Shared.Examine.ExamineSystemMessages+ExamineInfoResponseMessage";
const VERBS_RESPONSE: &str = "Content.Shared.Verbs.VerbsResponseEvent";
const BASE_VERB: &str = "Content.Shared.Verbs.Verb";

pub(crate) struct PendingEntityQuery {
    pub(crate) connection: ConnectionId,
    pub(crate) actor: EntityUid,
    pub(crate) source_tick: Tick,
    pub(crate) query: EntityQuery,
}

impl RobustServer {
    pub(crate) fn queue_entity_query(&mut self, pending: PendingEntityQuery) {
        let count = self
            .pending_entity_queries
            .iter()
            .filter(|other| other.connection == pending.connection)
            .count();
        if count < MAX_PENDING_QUERIES {
            self.pending_entity_queries.push(pending);
        }
    }

    pub(crate) fn send_entity_query_responses(&mut self, world: &mut World) {
        let tick = world.current_tick();
        let mut due: Vec<_> = self
            .pending_entity_queries
            .extract_if(.., |pending| pending.source_tick <= tick)
            .collect();
        due.sort_by_key(|pending| pending.source_tick);
        for pending in due {
            if let Some(reply) = self.entity_query_response(world, tick, &pending) {
                self.send(pending.connection, reply);
            }
        }
    }

    fn entity_query_response(
        &self,
        world: &mut World,
        tick: Tick,
        pending: &PendingEntityQuery,
    ) -> Option<Outgoing> {
        let conn = self.connections.get(&pending.connection)?;
        if conn.phase != Phase::Connected || !conn.in_core || conn.dropping {
            return None;
        }
        let user = &conn.login.as_ref()?.user;
        let session = world.resource::<Players>()?.session(user)?;
        if session.connection() != pending.connection
            || session.status() != SessionStatus::InGame
            || session.entity() != Some(pending.actor)
        {
            return None;
        }
        let target = world.entity_by_net(pending.query.target())?;
        if !world
            .resource::<ReplicationState>()?
            .lock()
            .is_visible(user, target)
        {
            return None;
        }
        let context = ContextRequest {
            actor: pending.actor,
            target,
            range: ENTITY_QUERY_RANGE,
        };
        let schema = self.translator.schema();
        let reply = match pending.query {
            EntityQuery::Examine(request) => {
                let lines = match examine(world, context) {
                    Ok(lines) => lines,
                    Err(error) => {
                        tracing::debug!(target: "crucible_robust", ?error, %user, "examine target is unavailable");
                        return None;
                    }
                };
                let text = examine_text(world, target, &lines);
                let reply = encode_response(schema, tick, request, text);
                if reply.is_ok() {
                    tracing::debug!(
                        target: "crucible_robust",
                        %user,
                        id = request.id,
                        entity = request.target.raw(),
                        tick = tick.0,
                        "examine response"
                    );
                }
                reply
            }
            EntityQuery::Verbs {
                target,
                include_base,
            } => {
                let labels = if include_base {
                    context_actions(world, context)
                        .unwrap_or_default()
                        .iter()
                        .map(|action| localized_text(world, &action.label))
                        .collect()
                } else {
                    Vec::new()
                };
                encode_verbs(schema, tick, target.raw(), labels)
            }
        };
        match reply {
            Ok(reply) => Some(reply),
            Err(error) => {
                tracing::error!(target: "crucible_robust", %error, "entity query response was not built");
                None
            }
        }
    }
}

fn examine_text(world: &World, target: EntityUid, lines: &[LocalizedMessage]) -> String {
    let id = world.entity_meta(target).and_then(|meta| meta.prototype());
    let prototype = id.and_then(|id| world.resource::<Prototypes>()?.set.get("entity", id));
    let field = |name| {
        prototype?
            .field(name)?
            .as_str()
            .filter(|text| !text.trim().is_empty())
    };
    let summary = field("description").or_else(|| field("name")).or(id);
    let mut text = vec![summary.unwrap_or("Entity").to_owned()];
    text.extend(lines.iter().map(|line| localized_text(world, line)));
    text.join("\n")
}

fn localized_text(world: &World, line: &LocalizedMessage) -> String {
    let formatted = world.resource::<Localization>().and_then(|loc| {
        let mut args = FluentArgs::new();
        for (name, value) in &line.arguments {
            args.set(name.as_str(), value.as_str());
        }
        loc.format(&loc.default_lang().to_string(), &line.key, Some(&args))
    });
    formatted.unwrap_or_else(|| line.key.clone())
}

fn encode_verbs(
    schema: &Schema,
    tick: Tick,
    target: u32,
    labels: Vec<String>,
) -> Result<Outgoing, BuildError> {
    use ClientValue as V;
    let verbs = labels
        .into_iter()
        .map(|label| {
            V::typed(
                BASE_VERB,
                V::Struct(vec![
                    ("Text", V::Str(label)),
                    ("TextStyleClass", V::Str("Verb".to_owned())),
                ]),
            )
        })
        .collect();
    let response = V::Struct(vec![
        ("Entity", V::Int(target.into())),
        ("Verbs", V::List(verbs)),
    ]);
    let event = ValueBuilder::new(schema).object(VERBS_RESPONSE, &response)?;
    msg_entity_event(tick, &event, schema)
}

fn encode_response(
    schema: &Schema,
    tick: Tick,
    request: ExamineRequest,
    text: String,
) -> Result<Outgoing, BuildError> {
    use ClientValue as V;
    // A single FormattedMessage text node with empty attributes and no tags.
    let node = V::Struct(vec![
        ("Attributes", V::Map(Vec::new())),
        ("Value", V::Struct(vec![("StringValue", V::Str(text))])),
    ]);
    let message = V::Struct(vec![("_nodes", V::List(vec![node]))]);
    let value = V::Struct(vec![
        ("CenterAtCursor", V::Bool(true)),
        ("EntityUid", V::Int(request.target.raw().into())),
        ("Id", V::Int(request.id.into())),
        ("KnowTarget", V::Bool(true)),
        ("Message", message),
        ("OpenAtOldTooltip", V::Bool(true)),
        ("Verbs", V::List(Vec::new())),
    ]);
    let event = ValueBuilder::new(schema).object(EXAMINE_RESPONSE, &value)?;
    msg_entity_event(tick, &event, schema)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crucible_ecs::NetEntity;
    use crucible_robust_net::NetDeliveryMethod;

    #[test]
    fn response_has_the_plain_text_layout_from_the_wire_contract() {
        let reply = encode_response(
            Schema::client().unwrap(),
            Tick(8759),
            ExamineRequest {
                id: 2,
                target: NetEntity::from_raw(110733),
            },
            "é🦀".to_owned(),
        )
        .unwrap();
        assert_eq!(reply.method, NetDeliveryMethod::ReliableOrdered);
        assert_eq!(reply.channel, 0);
        let mut data = reply.data;
        assert_eq!(data.read_u8().unwrap(), crate::messages::id::ENTITY);
        assert_eq!(data.read_u8().unwrap(), 1);
        assert_eq!(data.read_u32().unwrap(), 8759);
        assert_eq!(data.read_u32().unwrap(), 0);
        let length = data.read_var_i32().unwrap() as usize;
        let expected = [
            &[0xfe, 0x11, 1, 0x9a, 0xc2, 0x0d, 4, 1][..],
            &[
                0x3f, 0x42, 2, 0x3b, 0x3c, 0x3d, 1, 0, 0, 0, 0, 0x15, 1, 7, 3,
            ],
            "é🦀".as_bytes(),
            &[0, 1, 0xb7, 3, 1],
        ]
        .concat();
        assert_eq!(data.read_bytes(length).unwrap(), expected);
        assert_eq!(data.remaining_bits(), 0);
    }
}
