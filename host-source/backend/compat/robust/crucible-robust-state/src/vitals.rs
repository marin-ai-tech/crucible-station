//! Projection of the vital state into standard Robust and SS14 states.

use crucible_replication::NeutralValue as N;
use crucible_vitals::{VitalState, Vitals};

use crate::client_value::{BuildError, ClientValue as V};

pub(crate) const MOB_STATE: &str =
    "Content.Shared.Mobs.Components.MobStateComponent+MobStateComponent_AutoState";
pub(crate) const THRESHOLDS_STATE: &str =
    "Content.Shared.Mobs.Components.MobThresholdsComponentState";
pub(crate) const APPEARANCE_STATE: &str = "Robust.Shared.GameObjects.AppearanceComponentState";
pub(crate) const STANDING_STATE: &str =
    "Content.Shared.Standing.StandingStateComponent+StandingStateComponent_AutoState";
pub(crate) const ALERT_STATE: &str = "Content.Shared.Alert.AlertComponentState";

const MOB_STATE_ENUM: &str = "Content.Shared.Mobs.MobState";
const MOB_STATE_VISUALS: &str = "Content.Shared.Mobs.MobStateVisuals";
const ROTATION_STATE: &str = "Content.Shared.Rotation.RotationState";
const ROTATION_VISUALS: &str = "Content.Shared.Rotation.RotationVisuals";
const HUMAN_ALERTS: [&str; 3] = ["HumanHealth", "HumanCrit", "HumanDead"];

#[derive(Clone, Copy)]
pub(crate) struct ClientVitals {
    state: VitalState,
    critical_at: i64,
    dead_at: i64,
}

impl From<&Vitals> for ClientVitals {
    fn from(vitals: &Vitals) -> Self {
        Self {
            state: vitals.state(),
            critical_at: vitals.profile().critical_at().raw().into(),
            dead_at: vitals.profile().dead_at().raw().into(),
        }
    }
}

impl ClientVitals {
    pub(crate) fn from_snapshot(value: &N) -> Result<Self, BuildError> {
        let state = match value.field("state") {
            Some(N::Str(name)) if name.as_ref() == "alive" => VitalState::Alive,
            Some(N::Str(name)) if name.as_ref() == "critical" => VitalState::Critical,
            Some(N::Str(name)) if name.as_ref() == "dead" => VitalState::Dead,
            _ => {
                return Err(BuildError("Vitals: invalid vital state".to_owned()));
            }
        };
        let (Some(N::Int(critical_at)), Some(N::Int(dead_at))) =
            (value.field("critical_at"), value.field("dead_at"))
        else {
            return Err(BuildError("Vitals: no thresholds".to_owned()));
        };
        Ok(Self {
            state,
            critical_at: *critical_at,
            dead_at: *dead_at,
        })
    }

    fn code(self) -> u64 {
        match self.state {
            VitalState::Alive => 1,
            VitalState::Critical => 2,
            VitalState::Dead => 3,
        }
    }

    pub(crate) fn downed(self) -> bool {
        self.state != VitalState::Alive
    }

    pub(crate) fn mob_state(self) -> V {
        V::typed(
            MOB_STATE,
            V::Struct(vec![
                ("AllowedStates", V::List((1..=3).map(V::UInt).collect())),
                ("CurrentState", V::UInt(self.code())),
            ]),
        )
    }

    pub(crate) fn thresholds(self) -> V {
        let alerts = HUMAN_ALERTS
            .iter()
            .enumerate()
            .map(|(index, name)| (V::UInt(index as u64 + 1), V::Str((*name).to_owned())))
            .collect();
        let thresholds = [0, self.critical_at, self.dead_at]
            .into_iter()
            .enumerate()
            .map(|(index, raw)| (V::Int(raw), V::UInt(index as u64 + 1)))
            .collect();
        V::typed(
            THRESHOLDS_STATE,
            V::Struct(vec![
                // In the reference 1761 this field is Invalid for Alive and Critical.
                ("CurrentThresholdState", V::UInt(0)),
                ("ShowOverlays", V::Bool(true)),
                ("StateAlertDict", V::Map(alerts)),
                ("TriggersAlerts", V::Bool(true)),
                ("UnsortedThresholds", V::Map(thresholds)),
            ]),
        )
    }

    pub(crate) fn appearance(self) -> V {
        V::typed(
            APPEARANCE_STATE,
            V::Struct(vec![(
                "Data",
                V::Map(vec![
                    (
                        V::typed(ROTATION_VISUALS, V::UInt(0)),
                        V::typed(ROTATION_STATE, V::UInt(u64::from(self.downed()))),
                    ),
                    (
                        V::typed(MOB_STATE_VISUALS, V::UInt(0)),
                        V::typed(MOB_STATE_ENUM, V::UInt(self.code())),
                    ),
                ]),
            )]),
        )
    }

    pub(crate) fn standing(self) -> V {
        let standing = !self.downed();
        V::typed(
            STANDING_STATE,
            V::Struct(vec![
                (
                    "ChangedFixtures",
                    V::List(if standing {
                        Vec::new()
                    } else {
                        vec![V::Str("fix1".to_owned())]
                    }),
                ),
                ("DownFrictionMod", V::F32(0.4)),
                ("Standing", V::Bool(standing)),
            ]),
        )
    }

    pub(crate) fn alert_entry(self, total: i64) -> (V, V) {
        let alert = match self.state {
            VitalState::Alive => HUMAN_ALERTS[0],
            VitalState::Critical => HUMAN_ALERTS[1],
            VitalState::Dead => HUMAN_ALERTS[2],
        };
        let severity = if self.state == VitalState::Alive {
            V::Int(((total * 4 + self.critical_at / 2) / self.critical_at).clamp(0, 4))
        } else {
            V::Null
        };
        (
            V::Struct(vec![
                ("AlertType", V::Str(alert.to_owned())),
                ("AlertCategory", V::Str("Health".to_owned())),
            ]),
            V::Struct(vec![
                ("Severity", severity),
                ("ShowCooldown", V::Bool(true)),
                ("Type", V::Str(alert.to_owned())),
            ]),
        )
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::client_value::ValueBuilder;
    use crucible_schema::{Codec, Schema, WireValue};

    #[test]
    fn mob_state_and_profile_match_the_reference_contract() {
        let vitals = ClientVitals {
            state: VitalState::Critical,
            critical_at: 10000,
            dead_at: 20000,
        };
        let schema = Schema::client().unwrap();
        let builder = ValueBuilder::new(schema);
        let codec = Codec::new(schema);
        let V::Typed(name, mob_state) = vitals.mob_state() else {
            panic!("expected a MobState state");
        };
        let body = builder.body(&name, &mob_state).unwrap();
        let encoded = codec.encode_direct(&name, &body).unwrap();
        assert_eq!(encoded, [0xe9, 0x0d, 0xea, 0x0d, 0x04, 1, 2, 3, 2]);

        let V::Typed(name, thresholds) = vitals.thresholds() else {
            panic!("expected a MobThresholds profile");
        };
        let body = builder.body(&name, &thresholds).unwrap();
        let WireValue::Fields(fields) = &body else {
            panic!("expected profile fields");
        };
        assert_eq!(fields[1], WireValue::Bytes(vec![0]));
        assert_eq!(
            vitals.thresholds(),
            ClientVitals {
                state: VitalState::Alive,
                ..vitals
            }
            .thresholds()
        );
        codec.encode_direct(&name, &body).unwrap();
    }
}
