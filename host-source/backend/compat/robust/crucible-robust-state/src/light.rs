//! PointLight state from the dumped schema and the §20 observations of robust-protocol.

use crucible_ecs::{ComponentRegistry, Tick};
use crucible_light::{LightState, STATE_COMPONENT};
use crucible_replication::{FieldSelection, NeutralValue, ReplicatedComponents, StateContext};

use crate::client_value::ClientValue;
use crate::lobby::game_time;
use crate::substances::{POWER_STATE, appearance, visual};

pub(crate) const COMPONENT: &str = "PointLight";
pub(crate) const STATE: &str = "Robust.Shared.GameObjects.PointLightComponentState";
pub(crate) const POWERED_LAMP_COMPONENT: &str = "PoweredLight";
pub(crate) const POWERED_LAMP_STATE: &str =
    "Content.Shared.Light.Components.PoweredLightComponent+PoweredLightComponent_AutoState";

/// Client wall lamps: their entries (`Structures/Lighting/base_lighting.yml`) have
/// `PoweredLightVisuals`, `ApcPowerReceiver` and the `glow` glow layer, which only `Appearance` turns off.
pub(crate) const LAMPS: &[&str] = &["Poweredlight", "PoweredSmallLight"];
const POWER_VISUALS: &str = "Content.Shared.Power.PowerDeviceVisuals";
const LAMP_VISUALS: &str = "Content.Shared.Light.PoweredLightVisuals";
const LAMP_STATE: &str = "Content.Shared.Light.PoweredLightState";

pub(crate) fn ensure_replicated(
    components: &mut ReplicatedComponents,
    registry: &ComponentRegistry,
) {
    if registry.by_type::<LightState>().is_some()
        && !components.names().any(|name| name == STATE_COMPONENT)
        && let Err(error) = components.register::<LightState>(registry, neutral_state)
    {
        tracing::error!(target: "crucible_robust", %error, "light serializer not attached");
    }
}

fn neutral_state(_: &StateContext<'_>, light: &LightState, _: FieldSelection) -> NeutralValue {
    NeutralValue::Struct(vec![
        ("radius".into(), NeutralValue::F64(light.radius())),
        ("enabled".into(), NeutralValue::Bool(light.enabled())),
        (
            "switched_on".into(),
            NeutralValue::Bool(light.switched_on()),
        ),
        (
            "last_ignited_at".into(),
            NeutralValue::UInt(light.last_ignited_at().0.into()),
        ),
    ])
}

pub(crate) fn state(light: &NeutralValue) -> Option<ClientValue> {
    let (Some(NeutralValue::F64(radius)), Some(NeutralValue::Bool(enabled))) =
        (light.field("radius"), light.field("enabled"))
    else {
        return None;
    };
    let radius = *radius as f32;
    if !radius.is_finite() || radius <= 0.0 {
        return None;
    }

    // Display profile from the PoweredSmallLight entry, without borrowing the sprite.
    Some(ClientValue::typed(
        STATE,
        ClientValue::Struct(vec![
            ("CastShadows", ClientValue::Bool(true)),
            (
                "Color",
                ClientValue::color(1.0, 209.0 / 255.0, 163.0 / 255.0, 1.0),
            ),
            ("ContainerOccluded", ClientValue::Bool(false)),
            ("CurveFactor", ClientValue::F32(0.0)),
            ("Enabled", ClientValue::Bool(*enabled)),
            ("Energy", ClientValue::F32(1.0)),
            ("Falloff", ClientValue::F32(6.8)),
            ("Offset", ClientValue::Vec2([0.0, 0.0])),
            ("Radius", ClientValue::F32(radius)),
            ("Softness", ClientValue::F32(1.1)),
        ]),
    ))
}

/// Power and appearance of a wall lamp with the same effective light as `PointLight`.
///
/// When a sector's power is cut and restored, the reference server changes, together with `PointLight`,
/// `ApcPowerReceiver` (`Powered`) and `Appearance`: `PowerDeviceVisuals.Powered` and
/// `PoweredLightVisuals.BulbState` On/Off (the `cold-m2-ui` capture, messages #2008 and #2027, lamps
/// 11843 and 12062). Without `Appearance` the client leaves the glow layer of an unpowered lamp visible.
pub(crate) fn lamp_states(light: &NeutralValue, tick_rate: u32) -> Option<[ClientValue; 3]> {
    let (
        Some(NeutralValue::Bool(lit)),
        Some(NeutralValue::Bool(switched_on)),
        Some(NeutralValue::UInt(last_ignited_at)),
    ) = (
        light.field("enabled"),
        light.field("switched_on"),
        light.field("last_ignited_at"),
    )
    else {
        return None;
    };
    let lit = *lit;
    Some([
        ClientValue::typed(
            POWERED_LAMP_STATE,
            ClientValue::Struct(vec![
                ("CurrentLit", ClientValue::Bool(lit)),
                (
                    "LastThunk",
                    ClientValue::Int(game_time(
                        Tick(u32::try_from(*last_ignited_at).ok()?),
                        tick_rate,
                    )),
                ),
                ("On", ClientValue::Bool(*switched_on)),
            ]),
        ),
        ClientValue::typed(
            POWER_STATE,
            ClientValue::Struct(vec![
                ("NeedsPower", ClientValue::Bool(true)),
                ("PowerDisabled", ClientValue::Bool(false)),
                ("Powered", ClientValue::Bool(lit)),
            ]),
        ),
        appearance(vec![
            (
                visual(POWER_VISUALS, 1),
                ClientValue::typed("System.Boolean", ClientValue::Bool(lit)),
            ),
            (
                visual(LAMP_VISUALS, 0),
                // PoweredLightState: On 1, Off 2.
                ClientValue::typed(LAMP_STATE, ClientValue::UInt(if lit { 1 } else { 2 })),
            ),
        ]),
    ])
}

#[cfg(test)]
mod tests {
    use crucible_schema::{Codec, Schema, WireValue};

    use super::*;
    use crate::client_value::ValueBuilder;

    /// Scenario: "A lamp without power goes fully dark": the lamp's power and appearance match
    /// what the reference server sent to lamps 11843 and 12062 when power was cut and restored.
    #[test]
    fn lamp_power_and_appearance_match_the_reference_outage() {
        let schema = Schema::client().unwrap();
        let codec = Codec::new(schema);
        let byte = |value: u8| WireValue::Bytes(vec![value]);
        for (lit, bulb) in [(false, 2), (true, 1)] {
            let light = NeutralValue::Struct(vec![
                ("radius".into(), NeutralValue::F64(4.0)),
                ("enabled".into(), NeutralValue::Bool(lit)),
                ("switched_on".into(), NeutralValue::Bool(true)),
                ("last_ignited_at".into(), NeutralValue::UInt(929)),
            ]);
            let [_, power, look] = lamp_states(&light, 30).unwrap();
            let decoded = |state: &ClientValue| {
                let ClientValue::Typed(name, _) = state else {
                    panic!("expected a typed state");
                };
                let wire = ValueBuilder::new(schema).object(name, state).unwrap();
                codec
                    .decode_root(&codec.encode_root(&wire).unwrap())
                    .unwrap()
            };
            assert_eq!(
                decoded(&power),
                WireValue::Tagged(
                    1443,
                    Box::new(WireValue::Fields(vec![
                        byte(1),
                        byte(0),
                        byte(u8::from(lit))
                    ]))
                )
            );
            let entry = |key: WireValue, value: WireValue| WireValue::Fields(vec![key, value]);
            let tagged = |id: u16, value: WireValue| WireValue::Tagged(id, Box::new(value));
            assert_eq!(
                decoded(&look),
                tagged(
                    222,
                    WireValue::Fields(vec![tagged(
                        223,
                        tagged(
                            224,
                            WireValue::Sequence(Some(vec![
                                entry(tagged(1408, byte(1)), tagged(8, byte(u8::from(lit)))),
                                entry(tagged(1926, byte(0)), tagged(1927, byte(bulb))),
                            ]))
                        )
                    )])
                )
            );
        }
    }

    #[test]
    fn powered_lamp_state_matches_reference_entry_outage_and_restore() {
        let schema = Schema::client().unwrap();
        let codec = Codec::new(schema);
        assert_eq!(schema.component_net_id(POWERED_LAMP_COMPONENT), Some(877));
        assert_eq!(schema.type_id(POWERED_LAMP_STATE), Some(1943));

        // Poweredlight 11843, messages 1964, 2008 and 2027.
        for (lit, ignition_tick, hex) in [
            (true, 929, "970f01c0b080a70201"),
            (false, 929, "970f00c0b080a70201"),
            (true, 1014, "970f01b28483c20201"),
        ] {
            let light = NeutralValue::Struct(vec![
                ("enabled".into(), NeutralValue::Bool(lit)),
                ("switched_on".into(), NeutralValue::Bool(true)),
                ("last_ignited_at".into(), NeutralValue::UInt(ignition_tick)),
            ]);
            let [powered_lamp, _, _] = lamp_states(&light, 30).unwrap();
            let wire = ValueBuilder::new(schema)
                .object(POWERED_LAMP_STATE, &powered_lamp)
                .unwrap();
            let expected = (0..hex.len())
                .step_by(2)
                .map(|index| u8::from_str_radix(&hex[index..index + 2], 16).unwrap())
                .collect::<Vec<_>>();
            assert_eq!(codec.encode_root(&wire).unwrap(), expected);
        }
    }

    #[test]
    fn state_matches_reference_lamp_on_and_off() {
        let schema = Schema::client().unwrap();
        assert_eq!(schema.component_net_id(COMPONENT), Some(863));
        assert_eq!(schema.type_id(STATE), Some(197));
        let codec = Codec::new(schema);
        for (enabled, hex) in [
            (
                false,
                "c501010000803fa4a3233fd2d1513f0000803f0000000000000000803f9a99d94000000000000000000000c040cdcc8c3f",
            ),
            (
                true,
                "c501010000803fa4a3233fd2d1513f0000803f0000000000010000803f9a99d94000000000000000000000c040cdcc8c3f",
            ),
        ] {
            let value = NeutralValue::Struct(vec![
                ("radius".into(), NeutralValue::F64(6.0)),
                ("enabled".into(), NeutralValue::Bool(enabled)),
            ]);
            let state = state(&value).unwrap();
            let wire = ValueBuilder::new(schema).object(STATE, &state).unwrap();
            let actual = codec.encode_root(&wire).unwrap();
            let expected = (0..hex.len())
                .step_by(2)
                .map(|index| u8::from_str_radix(&hex[index..index + 2], 16).unwrap())
                .collect::<Vec<_>>();
            assert_eq!(actual, expected);
        }
    }
}
