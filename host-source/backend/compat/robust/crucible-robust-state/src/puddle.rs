//! Spill puddle of StationExpanded (`PuddleSmear`) on the client.
//!
//! The Station server keeps only a position and the server component `StationSpillPuddle` for a puddle:
//! it has no solution. The client draws the puddle from `Appearance`, so the adapter adds to the full
//! state of the puddle a constant appearance. The keys and values are as for the reference server's puddle 35446
//! in the `cold-m2-ui` capture (message #1994, tick 987, 100 units of solution):
//! `FoodVisuals.Visual` 50, `PuddleVisuals.CurrentVolume` 1 and `PuddleVisuals.SolutionColor`.

use crate::client_value::ClientValue as V;
use crate::substances::{appearance, visual};

/// Client prototypes that the server uses as a spill puddle.
pub(crate) const SPILL_PUDDLES: &[&str] = &["PuddleSmear"];

const FOOD_VISUALS: &str = "Content.Shared.Nutrition.Components.FoodVisuals";
const PUDDLE_VISUALS: &str = "Content.Shared.Fluids.PuddleVisuals";

/// Appearance of a spill puddle: the volume and solution color of the reference puddle.
pub(crate) fn spill_appearance() -> V {
    let float = |value: f32| V::typed("System.Single", V::F32(value));
    appearance(vec![
        (visual(FOOD_VISUALS, 0), float(50.0)),
        (visual(PUDDLE_VISUALS, 0), float(1.0)),
        (
            visual(PUDDLE_VISUALS, 1),
            V::typed(
                "Robust.Shared.Maths.Color",
                V::color(
                    f32::from_bits(0x3f0a_8a8b),
                    f32::from_bits(0x3f1a_9a9b),
                    f32::from_bits(0x3eb6_b6b7),
                    f32::from_bits(0x3f33_3333),
                ),
            ),
        ),
    ])
}

#[cfg(test)]
mod tests {
    use crucible_schema::{Codec, Schema, WireValue};

    use super::*;
    use crate::client_value::ValueBuilder;

    /// Scenario: "A spill puddle is visible": the appearance matches the full `Appearance` of the reference
    /// puddle of 100 units.
    #[test]
    fn spill_appearance_matches_the_reference_puddle() {
        let schema = Schema::client().unwrap();
        let codec = Codec::new(schema);
        let state = spill_appearance();
        let V::Typed(name, _) = &state else {
            panic!("expected a typed state");
        };
        let wire = ValueBuilder::new(schema).object(name, &state).unwrap();
        let decoded = codec
            .decode_root(&codec.encode_root(&wire).unwrap())
            .unwrap();
        let tagged = |id: u16, value: WireValue| WireValue::Tagged(id, Box::new(value));
        let bytes = |value: &[u8]| WireValue::Bytes(value.to_vec());
        let entry = |key: WireValue, value: WireValue| WireValue::Fields(vec![key, value]);
        assert_eq!(
            decoded,
            tagged(
                222,
                WireValue::Fields(vec![tagged(
                    223,
                    tagged(
                        224,
                        WireValue::Sequence(Some(vec![
                            entry(
                                tagged(1614, bytes(&[0])),
                                tagged(58, bytes(&[0, 0, 72, 66]))
                            ),
                            entry(
                                tagged(2238, bytes(&[0])),
                                tagged(58, bytes(&[0, 0, 128, 63]))
                            ),
                            entry(
                                tagged(2238, bytes(&[1])),
                                tagged(
                                    57,
                                    WireValue::Fields(vec![
                                        bytes(&[51, 51, 51, 63]),
                                        bytes(&[183, 182, 182, 62]),
                                        bytes(&[155, 154, 26, 63]),
                                        bytes(&[139, 138, 10, 63]),
                                    ])
                                )
                            ),
                        ]))
                    )
                )])
            )
        );
    }
}
