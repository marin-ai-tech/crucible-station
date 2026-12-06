//! Projection of active statuses and actions onto the pinned SS14 schema.

use std::time::Duration;

use crucible_ecs::Tick;
use crucible_replication::NeutralValue as N;

use crate::client_value::{BuildError, ClientValue as V};
use crate::lobby::{game_time, wire_duration};

pub(crate) const STATUS_STATE: &str = "Content.Shared.StatusEffectNew.Components.StatusEffectComponent+StatusEffectComponent_AutoState";
pub(crate) const STATUS_DELTA: &str = "Content.Shared.StatusEffectNew.Components.StatusEffectComponent+StatusEffectComponent_AutoDeltaState";
pub(crate) const ACTIONS_STATE: &str = "Content.Shared.Actions.Components.ActionsComponentState";
pub(crate) const ACTION_STATE: &str =
    "Content.Shared.Actions.Components.ActionComponent+ActionComponent_AutoState";
pub(crate) const ACTION_DELTA: &str =
    "Content.Shared.Actions.Components.ActionComponent+ActionComponent_AutoDeltaState";
pub(crate) const AUDIO_STATE: &str =
    "Robust.Shared.Audio.Components.AudioComponent+AudioComponent_AutoState";
pub(crate) const AUDIO_COMPONENT: &str = "StationStatusAudio";

/// Detention statuses (`crucible_core_states::DETAINED_STATUSES`): the status entity has no
/// client prototype, the handcuffs hang on the body without a slot. The owner sees the detention with the standard
/// `Ensnared` indicator (`Interface/Alerts/ensnared.rsi`, CC-BY-SA-3.0). The `Handcuffed` indicator
/// is not used: its resource has no license record.
const DETAINED_ALERT: &str = "Ensnared";

pub(crate) const CUFFABLE_STATE: &str = "Content.Shared.Cuffs.Components.CuffableComponentState";
/// Handcuff layer on the body, as in the client prototype: for `BaseSpeciesLayers` bodies (and other mobs
/// with `Cuffable`) the layer `enum.HumanoidVisualLayers.Handcuffs` is `Objects/Misc/handcuffs.rsi`
/// (CC-BY-SA-3.0), state `body-overlay-2`, color `#ffffff`, hidden. `Handcuffs` has
/// `bodyIconState: body-overlay`; the RSI has only `body-overlay-2` and `body-overlay-4`, that is
/// the layer state is `bodyIconState` and the number of cuffed hands.
const CUFFS_RSI: &str = "Objects/Misc/handcuffs.rsi";
const CUFFS_ICON_STATE: &str = "body-overlay-2";
/// Handcuffs cuff both hands of a Station body (`Hands`: right, left).
const CUFFED_HANDS: i64 = 2;

fn time(tick: Tick, tick_rate: u32) -> V {
    V::Int(game_time(tick, tick_rate))
}

fn snapshot_time(value: &N, field: &str, tick_rate: u32) -> V {
    match value.field(field) {
        Some(N::UInt(tick)) => time(Tick(*tick as u32), tick_rate),
        _ => V::Int(0),
    }
}

pub(crate) fn net(value: &N) -> Option<V> {
    match value {
        N::Entity(entity) => Some(V::Int(entity.raw().into())),
        _ => None,
    }
}

fn entities(value: Option<&N>) -> Vec<V> {
    match value {
        Some(N::List(items)) => items.iter().filter_map(net).collect(),
        _ => Vec::new(),
    }
}

pub(crate) fn status_state(status: &N, full: bool, tick_rate: u32) -> V {
    let end = snapshot_time(status, "end", tick_rate);
    if full {
        V::typed(
            STATUS_STATE,
            V::Struct(vec![
                (
                    "AppliedTo",
                    status.field("owner").and_then(net).unwrap_or(V::Null),
                ),
                ("StartEffectTime", snapshot_time(status, "start", tick_rate)),
                ("EndEffectTime", end),
            ]),
        )
    } else {
        V::typed(STATUS_DELTA, V::Delta(1 << 2, vec![("EndEffectTime", end)]))
    }
}

pub(crate) fn actions_state(actions: Option<&N>) -> V {
    V::typed(
        ACTIONS_STATE,
        V::Struct(vec![("Actions", V::List(entities(actions)))]),
    )
}

pub(crate) fn action_state(action: &N, full: bool, tick_rate: u32, presentation: Option<&N>) -> V {
    let cooldown = match action.field("cooldown") {
        Some(value @ N::Struct(_)) => V::Struct(vec![
            ("Start", snapshot_time(value, "start", tick_rate)),
            ("End", snapshot_time(value, "end", tick_rate)),
        ]),
        _ => V::Null,
    };
    if full {
        let owner = action.field("owner").and_then(net).unwrap_or(V::Null);
        let delay = match action.field("delay") {
            Some(N::UInt(ticks)) => {
                Duration::from_nanos(ticks * 1_000_000_000 / u64::from(tick_rate))
            }
            _ => Duration::ZERO,
        };
        let mut fields = vec![
            ("AttachedEntity", owner.clone()),
            ("Container", owner),
            ("AutoPopulate", V::Bool(true)),
            ("Enabled", V::Bool(true)),
            (
                "ClientExclusive",
                V::Bool(action.field("client_exclusive") == Some(&N::Bool(true))),
            ),
            (
                "CheckConsciousness",
                V::Bool(action.field("consciousness") == Some(&N::Bool(true))),
            ),
            (
                "CheckCanInteract",
                V::Bool(action.field("interact") == Some(&N::Bool(true))),
            ),
            ("Keywords", V::List(Vec::new())),
            ("Cooldown", cooldown),
            ("UseDelay", V::Int(wire_duration(delay))),
        ];
        if let Some(snapshot) = presentation {
            fields.extend(crate::combat::action_fields(snapshot));
        }
        V::typed(ACTION_STATE, V::Struct(fields))
    } else {
        let mut mask = 1 << 3;
        let mut fields = vec![("Cooldown", cooldown)];
        if let Some(snapshot) = presentation {
            mask |= crate::combat::ACTION_MASK;
            fields.extend(crate::combat::action_fields(snapshot));
        }
        V::typed(ACTION_DELTA, V::Delta(mask, fields))
    }
}

pub(crate) fn audio_state(value: &N, tick_rate: u32) -> Result<V, BuildError> {
    let (Some(N::UInt(tick)), Some(N::Str(path))) =
        (value.field("started_at"), value.field("path"))
    else {
        return Err(BuildError(
            "StationStatusAudio: no time or resource path".into(),
        ));
    };
    let tick = Tick(
        u32::try_from(*tick).map_err(|_| BuildError("StationStatusAudio: invalid tick".into()))?,
    );
    Ok(V::typed(
        AUDIO_STATE,
        V::Struct(vec![
            ("AudioStart", time(tick, tick_rate)),
            ("FileName", V::Str(path.to_string())),
            (
                "Params",
                V::Struct(vec![
                    ("MaxDistance", V::F32(15.0)),
                    ("ReferenceDistance", V::F32(1.0)),
                    ("RolloffFactor", V::F32(1.0)),
                    ("Variation", V::F32(0.125)),
                    ("_pitch", V::F32(1.0)),
                ]),
            ),
            ("State", V::UInt(1)),
        ]),
    ))
}

pub(crate) fn stun_alert(statuses: &N, tick_rate: u32) -> Option<(V, V)> {
    let window @ N::Struct(_) = statuses.field("stun")? else {
        return None;
    };
    Some((
        V::Struct(vec![("AlertType", V::Str("Stun".to_owned()))]),
        V::Struct(vec![
            ("Type", V::Str("Stun".to_owned())),
            ("ShowCooldown", V::Bool(true)),
            (
                "Cooldown",
                V::Struct(vec![
                    ("Item1", snapshot_time(window, "start", tick_rate)),
                    ("Item2", snapshot_time(window, "end", tick_rate)),
                ]),
            ),
        ]),
    ))
}

/// Detention indicator without a countdown: the detention status duration replaces an indefinite one.
pub(crate) fn detained_alert(statuses: &N) -> Option<(V, V)> {
    let N::Struct(_) = statuses.field("detained")? else {
        return None;
    };
    Some((
        V::Struct(vec![("AlertType", V::Str(DETAINED_ALERT.to_owned()))]),
        V::Struct(vec![
            ("Type", V::Str(DETAINED_ALERT.to_owned())),
            ("ShowCooldown", V::Bool(false)),
        ]),
    ))
}

/// Whether the body is detained: the `ActiveStatuses` snapshot contains a detention status.
pub(crate) fn detained(statuses: Option<&N>) -> bool {
    matches!(
        statuses.and_then(|statuses| statuses.field("detained")),
        Some(N::Struct(_))
    )
}

/// `Cuffable` state of a body: a detained one gets two cuffed hands and a handcuff layer, otherwise none
/// (the layer is hidden). The resource and the layer state are the same as in the client prototype, only the
/// number of cuffed hands and the ability to act change.
pub(crate) fn cuffable_state(cuffed: bool) -> V {
    V::typed(
        CUFFABLE_STATE,
        V::Struct(vec![
            ("CanStillInteract", V::Bool(!cuffed)),
            ("Color", V::color(1.0, 1.0, 1.0, 1.0)),
            ("IconState", V::Str(CUFFS_ICON_STATE.to_owned())),
            (
                "NumHandsCuffed",
                V::Int(if cuffed { CUFFED_HANDS } else { 0 }),
            ),
            ("RSI", V::Str(CUFFS_RSI.to_owned())),
        ]),
    )
}

pub(crate) fn container_entry(key: &str, items: Option<&N>, show_contents: bool) -> (V, V) {
    (
        V::Str(key.to_owned()),
        V::Struct(vec![
            ("ContainerType", V::Str("Container".to_owned())),
            ("ContainedEntities", V::List(entities(items))),
            ("ShowContents", V::Bool(show_contents)),
            ("OccludesLight", V::Bool(!show_contents)),
        ]),
    )
}

#[cfg(test)]
mod tests {
    use crucible_schema::{Codec, Schema, WireValue};

    use super::*;
    use crate::client_value::ValueBuilder;
    use crucible_core_states::status_window as window;

    /// Scenario: "A detained player sees the indicator": the indicator dictionary with stun and detention
    /// is encoded per the schema; without a detention status there is no `Ensnared`.
    #[test]
    fn detained_alert_uses_the_licensed_ensnared_indicator() {
        let schema = Schema::client().unwrap();
        let both = N::Struct(vec![
            ("stun".into(), window(Tick(10), Tick(110))),
            ("detained".into(), window(Tick(20), Tick(20_020))),
        ]);
        let (key, alert) = detained_alert(&both).unwrap();
        assert_eq!(
            key,
            V::Struct(vec![("AlertType", V::Str("Ensnared".to_owned()))])
        );
        assert!(!format!("{alert:?}").contains("Handcuffed"));
        let entries: Vec<_> = stun_alert(&both, 30)
            .into_iter()
            .chain([(key, alert)])
            .collect();
        let alerts = V::typed(
            crate::vitals::ALERT_STATE,
            V::Struct(vec![("Alerts", V::Map(entries))]),
        );
        let V::Typed(name, body) = alerts else {
            panic!("expected state type");
        };
        let wire = ValueBuilder::new(schema).body(&name, &body).unwrap();
        let codec = Codec::new(schema);
        let bytes = codec.encode_direct(&name, &wire).unwrap();
        assert!(matches!(
            codec.decode_direct(&name, &bytes).unwrap(),
            WireValue::Fields(_)
        ));

        let stunned_only = N::Struct(vec![
            ("stun".into(), window(Tick(10), Tick(110))),
            ("detained".into(), N::Null),
        ]);
        assert!(detained_alert(&stunned_only).is_none());
    }

    /// Scenario "Two clients see the lights go out and the detention" (handcuffs on the body): the
    /// `Cuffable` state 270/2528 of the detained body is two cuffed hands, the `handcuffs.rsi` layer /
    /// `body-overlay-2`, cannot act; after removal it is zero hands, can act.
    #[test]
    fn cuffable_state_draws_the_cuffs_layer_only_while_detained() {
        let schema = Schema::client().unwrap();
        let codec = Codec::new(schema);
        let builder = ValueBuilder::new(schema);
        let detained_statuses = N::Struct(vec![
            ("stun".into(), N::Null),
            ("detained".into(), window(Tick(20), Tick(20_020))),
        ]);
        let stunned_only = N::Struct(vec![
            ("stun".into(), window(Tick(10), Tick(110))),
            ("detained".into(), N::Null),
        ]);
        assert!(detained(Some(&detained_statuses)));
        assert!(!detained(Some(&stunned_only)));
        assert!(!detained(None));

        let decode = |cuffed: bool| {
            let state = builder
                .object(CUFFABLE_STATE, &cuffable_state(cuffed))
                .unwrap();
            let bytes = codec.encode_root(&state).unwrap();
            let WireValue::Tagged(2528, body) = codec.decode_root(&bytes).unwrap() else {
                panic!("expected CuffableComponentState");
            };
            let WireValue::Fields(fields) = *body else {
                panic!("expected fields");
            };
            fields
        };
        fn text(value: &WireValue) -> Option<String> {
            match value {
                WireValue::Tagged(_, inner) => text(inner),
                WireValue::String {
                    inline: Some(inner),
                    ..
                } => text(inner),
                WireValue::Bytes(bytes) => String::from_utf8(bytes.clone()).ok(),
                _ => None,
            }
        }
        // Fields by schema: CanStillInteract, Color, IconState, NumHandsCuffed, RSI.
        let cuffed = decode(true);
        assert_eq!(cuffed[0], WireValue::Bytes(vec![0]));
        assert_ne!(cuffed[1], WireValue::Null);
        assert_eq!(text(&cuffed[2]).as_deref(), Some("body-overlay-2"));
        assert_eq!(cuffed[3], WireValue::Number(4)); // zigzag(2)
        assert_eq!(
            text(&cuffed[4]).as_deref(),
            Some("Objects/Misc/handcuffs.rsi")
        );

        let released = decode(false);
        assert_eq!(released[0], WireValue::Bytes(vec![1]));
        assert_eq!(released[1], cuffed[1]);
        assert_eq!(released[2], cuffed[2]);
        assert_eq!(released[3], WireValue::Number(0));
        assert_eq!(released[4], cuffed[4]);
    }

    #[test]
    fn refresh_and_action_use_the_pinned_delta_masks() {
        let schema = Schema::client().unwrap();
        let value = N::Struct(vec![
            ("cooldown".into(), window(Tick(10), Tick(310))),
            ("end".into(), N::UInt(310)),
        ]);
        for (state, expected_type, expected_mask) in [
            (status_state(&value, false, 30), STATUS_DELTA, 1 << 2),
            (action_state(&value, false, 30, None), ACTION_DELTA, 1 << 3),
        ] {
            let V::Typed(name, body) = state else {
                panic!("expected state type");
            };
            assert_eq!(name, expected_type);
            let wire = ValueBuilder::new(schema).body(&name, &body).unwrap();
            let codec = Codec::new(schema);
            let bytes = codec.encode_direct(&name, &wire).unwrap();
            let WireValue::Delta { mask, fields } = codec.decode_direct(&name, &bytes).unwrap()
            else {
                panic!("expected a delta");
            };
            assert_eq!(mask, expected_mask);
            assert_eq!(fields.len(), 1);
        }
    }
}
