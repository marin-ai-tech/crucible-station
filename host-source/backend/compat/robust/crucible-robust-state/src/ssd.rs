//! SSD "zZ" badge over player bodies (`SSDIndicator`, state 933, network ID 977).
//!
//! Humanoid bodies of the pinned client carry `SSDIndicator` from their prototype
//! (`species_base.yml`). Until the server sends a state, the client takes the prototype's value and
//! draws the badge over every foreign body, including bodies of connected players (StationExpanded
//! acceptance, wave 1). The adapter sends `IsSSD` for bodies with a controlling player: `false` while
//! the player is connected, and `true` when their session has disconnected and the body stayed in the world
//! (`PlayerDisconnected`). The adapter does not describe a body without a controlling player.
//!
//! The core has no component for this: control of a body is the server-side `PlayerControlled` and
//! `PlayerDisconnected`. So the adapter marks the tick of the value change itself (as with the player list) and
//! delivers it in the frame: together with the entity record, and if the entity is not in the frame, as a separate
//! record with a single change, until the client acknowledges the change tick.

use std::collections::BTreeMap;

use crucible_ecs::{NetEntity, Tick, World};
use crucible_players::{PlayerControlled, PlayerDisconnected};
use crucible_replication::PlayerStateFrame;

use crate::client_value::ClientValue as V;

pub(crate) const STATE: &str =
    "Content.Shared.SSDIndicator.SSDIndicatorComponent+SSDIndicatorComponent_AutoState";

/// SSD badge of a body in a frame: the entity, the `IsSSD` value and the change tick on the wire.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct SsdChange {
    pub(crate) entity: NetEntity,
    pub(crate) ssd: bool,
    pub(crate) tick: Tick,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct BodyMark {
    ssd: bool,
    changed: Tick,
}

/// Bodies with a controlling player and the ticks of changes to their SSD badge.
#[derive(Debug, Default)]
pub(crate) struct PlayerBodies(BTreeMap<NetEntity, BodyMark>);

impl PlayerBodies {
    /// Reconciliation with the world after tick `tick`. A change is visible to the first frame of the next tick: the frame of this
    /// tick has already been built, and the client may have acknowledged it before it receives the change.
    pub(crate) fn refresh(&mut self, world: &World, tick: Tick) {
        let changed = Tick(tick.0.saturating_add(1));
        let mut current = BTreeMap::new();
        for uid in world.query::<PlayerControlled>().into_snapshot() {
            let Some(net) = world.net_entity(uid) else {
                continue;
            };
            let ssd = world.has::<PlayerDisconnected>(uid);
            let mark = match self.0.get(&net) {
                Some(previous) if previous.ssd == ssd => *previous,
                _ => BodyMark { ssd, changed },
            };
            current.insert(net, mark);
        }
        self.0 = current;
    }

    /// Badge changes for frame `frame`. An entity of the frame gets the badge in its full record and
    /// after a change not yet acknowledged by the client. An entity outside the frame gets it only after such a
    /// change and only if the entity had already been introduced by the frame's source tick.
    pub(crate) fn changes(
        &self,
        frame: &PlayerStateFrame,
        mut known_at_baseline: impl FnMut(NetEntity) -> bool,
    ) -> Vec<SsdChange> {
        let unconfirmed =
            |mark: &BodyMark| mark.changed > frame.from_tick && mark.changed <= frame.to_tick;
        self.0
            .iter()
            .filter(|(net, mark)| match frame.entity(**net) {
                Some(entity) => entity.full || unconfirmed(mark),
                None => {
                    !frame.is_full()
                        && unconfirmed(mark)
                        && !frame.deletions.contains(net)
                        && !frame.left_view.contains(net)
                        && known_at_baseline(**net)
                }
            })
            .map(|(&entity, mark)| SsdChange {
                entity,
                ssd: mark.ssd,
                tick: Tick(mark.changed.0.min(frame.to_tick.0).max(1)),
            })
            .collect()
    }
}

/// `SSDIndicatorComponent_AutoState`. The server does not track sleep deadlines: both deadlines are the maximum
/// `TimeSpan`, so that the client does not start anything of its own from them.
pub(crate) fn state(ssd: bool) -> V {
    V::typed(
        STATE,
        V::Struct(vec![
            ("FallAsleepTime", V::Int(i64::MAX)),
            ("IsSSD", V::Bool(ssd)),
            ("NextUpdate", V::Int(i64::MAX)),
        ]),
    )
}

#[cfg(test)]
mod tests {
    use crucible_schema::{Codec, Schema, WireValue};

    use super::*;
    use crate::client_value::ValueBuilder;

    #[test]
    fn full_state_does_not_create_a_body_from_an_indicator_only() {
        let body = NetEntity::from_raw(17);
        let marks = PlayerBodies(BTreeMap::from([(
            body,
            BodyMark {
                ssd: false,
                changed: Tick(4),
            },
        )]));
        let full = PlayerStateFrame {
            to_tick: Tick(5),
            ..PlayerStateFrame::default()
        };
        assert!(marks.changes(&full, |_| true).is_empty());

        let delta = PlayerStateFrame {
            from_tick: Tick(3),
            ..full
        };
        assert!(marks.changes(&delta, |_| false).is_empty());
        assert_eq!(marks.changes(&delta, |entity| entity == body).len(), 1);
    }

    #[test]
    fn state_encodes_the_auto_state_with_is_ssd() {
        let schema = Schema::client().unwrap();
        let codec = Codec::new(schema);
        for ssd in [false, true] {
            let value = ValueBuilder::new(schema)
                .object(STATE, &state(ssd))
                .unwrap();
            let bytes = codec.encode_root(&value).unwrap();
            let WireValue::Tagged(933, body) = codec.decode_root(&bytes).unwrap() else {
                panic!("expected state 933");
            };
            let WireValue::Fields(fields) = body.as_ref() else {
                panic!("expected fields: {body:?}");
            };
            assert_eq!(fields[1], WireValue::Bytes(vec![u8::from(ssd)]));
        }
    }
}
