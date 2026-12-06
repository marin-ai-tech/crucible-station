//! Projection of solutions and needs into standard SS14 types.

use crucible_ecs::{Component, ComponentRegistry, Tick};
use crucible_replication::{
    FieldSelection, NeutralValue as N, ReplicatedComponents, StateContext, StateSerializer,
};
use crucible_substances::{METABOLISM_COMPONENT, Metabolism, SOLUTION_COMPONENT, Solution};

use crate::client_value::{BuildError, ClientValue as V};
use crate::lobby::game_time;

pub(crate) const SOLUTION_STATE: &str =
    "Content.Shared.Chemistry.Components.SolutionComponentState";
pub(crate) const TRANSFER_STATE: &str = "Content.Shared.Chemistry.Components.SolutionTransferComponent+SolutionTransferComponent_AutoState";
pub(crate) const SATIATION_STATE: &str =
    "Content.Shared.Nutrition.Components.SatiationComponent+SatiationComponent_AutoState";
pub(crate) const HEATER_COMPONENT: &str = "StationSolutionHeater";
pub(crate) const POWER_STATE: &str =
    "Content.Shared.Power.Components.ApcPowerReceiverComponentState";
const SOLUTION: &str = "Content.Shared.Chemistry.Components.Solution";
const APPEARANCE: &str = "Robust.Shared.GameObjects.AppearanceComponentState";
const SOLUTION_VISUALS: &str = "Content.Shared.Chemistry.SolutionContainerVisuals";
const HEATER_VISUALS: &str = "Content.Shared.Chemistry.SolutionHeaterVisuals";
const THIRST: &str = "Thirst";

pub(crate) fn ensure_replicated(
    components: &mut ReplicatedComponents,
    registry: &ComponentRegistry,
) {
    register::<Solution>(components, registry, SOLUTION_COMPONENT, solution_snapshot);
    register::<Metabolism>(
        components,
        registry,
        METABOLISM_COMPONENT,
        metabolism_snapshot,
    );
}

fn register<C: Component>(
    components: &mut ReplicatedComponents,
    registry: &ComponentRegistry,
    name: &str,
    serializer: StateSerializer<C>,
) {
    if registry.by_type::<C>().is_some()
        && !components.names().any(|existing| existing == name)
        && let Err(error) = components.register::<C>(registry, serializer)
    {
        tracing::error!(target: "crucible_robust", %name, %error, "substance serializer not attached");
    }
}

fn solution_snapshot(_: &StateContext<'_>, solution: &Solution, _: FieldSelection) -> N {
    N::Struct(vec![
        ("capacity".into(), N::Int(solution.capacity().raw().into())),
        ("volume".into(), N::Int(solution.volume().raw().into())),
        ("temperature".into(), N::F32(solution.temperature())),
        (
            "contents".into(),
            N::Struct(
                solution
                    .contents()
                    .iter()
                    .map(|(id, quantity)| (id.to_owned().into(), N::Int(quantity.raw().into())))
                    .collect(),
            ),
        ),
    ])
}

fn metabolism_snapshot(_: &StateContext<'_>, metabolism: &Metabolism, _: FieldSelection) -> N {
    let Some(thirst) = metabolism.need(THIRST) else {
        return N::Null;
    };
    N::Struct(vec![
        ("value".into(), N::F32(thirst.value())),
        ("rate".into(), N::F32(thirst.rate())),
        ("band".into(), thirst.band().map_or(N::Null, N::str)),
    ])
}

pub(crate) fn solution_states(state: &N) -> Result<[V; 3], BuildError> {
    let Some(N::Struct(contents)) = state.field("contents") else {
        return Err(BuildError("Solution: no composition".to_owned()));
    };
    let Some(N::F32(temperature)) = state.field("temperature") else {
        return Err(BuildError("Solution: no temperature".to_owned()));
    };
    let volume = quantity(state.field("volume"))?;
    let capacity = quantity(state.field("capacity"))?;
    let mut reagents = Vec::with_capacity(contents.len());
    let mut color = [0.0; 3];
    for (id, amount) in contents {
        let amount = quantity(Some(amount))?;
        reagents.push(V::Struct(vec![
            ("Quantity", V::Int(amount)),
            (
                "Reagent",
                V::Struct(vec![
                    ("Data", V::List(Vec::new())),
                    ("Prototype", V::Str(id.to_string())),
                ]),
            ),
        ]));
        for (channel, reagent) in color.iter_mut().zip(reagent_color(id)) {
            *channel += reagent * amount as f32;
        }
    }
    for channel in &mut color {
        *channel /= volume.max(1) as f32;
    }
    let solution = V::typed(
        SOLUTION_STATE,
        V::Struct(vec![
            ("Id", V::Str("beaker".to_owned())),
            (
                "Solution",
                V::typed(
                    SOLUTION,
                    V::Struct(vec![
                        ("CanReact", V::Bool(true)),
                        ("MaxVolume", V::Int(capacity)),
                        ("Temperature", V::F32(*temperature)),
                        ("Volume", V::Int(volume)),
                        ("Contents", V::List(reagents)),
                        ("_heatCapacityDirty", V::Bool(true)),
                    ]),
                ),
            ),
        ]),
    );
    let transfer = V::typed(
        TRANSFER_STATE,
        V::Struct(vec![
            ("CanReceive", V::Bool(true)),
            ("CanSend", V::Bool(true)),
            ("MaximumTransferAmount", V::Int(500)),
            ("MinimumTransferAmount", V::Int(500)),
            ("TransferAmount", V::Int(500)),
        ]),
    );
    let appearance = appearance(vec![
        (
            visual("Content.Shared.Nutrition.Components.FoodVisuals", 0),
            V::typed("System.Single", V::F32(volume as f32 / 100.0)),
        ),
        (
            visual(SOLUTION_VISUALS, 0),
            V::typed(
                "Robust.Shared.Maths.Color",
                V::color(color[0], color[1], color[2], 1.0),
            ),
        ),
        (
            visual(SOLUTION_VISUALS, 1),
            V::typed(
                "System.Single",
                V::F32(volume as f32 / capacity.max(1) as f32),
            ),
        ),
        (
            visual(SOLUTION_VISUALS, 3),
            V::typed("System.String", V::Str("beaker".to_owned())),
        ),
    ]);
    Ok([solution, transfer, appearance])
}

fn quantity(value: Option<&N>) -> Result<i64, BuildError> {
    match value {
        Some(N::Int(amount)) if (0..=i64::from(i32::MAX)).contains(amount) => Ok(*amount),
        _ => Err(BuildError("Solution: quantity out of range".to_owned())),
    }
}

fn reagent_color(id: &str) -> [f32; 3] {
    match id {
        "IcedTea" => [0.42, 0.22, 0.09],
        "Lemonade" => [0.94, 0.85, 0.38],
        "ArnoldPalmer" => [0.57, 0.40, 0.14],
        "CocoaPowder" | "HotCocoa" => [0.39, 0.26, 0.10],
        _ => [0.52, 0.69, 0.86],
    }
}

pub(crate) fn heater_states(state: &N) -> [V; 2] {
    let heating = state.field("heating") == Some(&N::Bool(true));
    [
        V::typed(POWER_STATE, V::Struct(vec![("Powered", V::Bool(true))])),
        appearance(vec![(
            visual(HEATER_VISUALS, 0),
            V::typed("System.Boolean", V::Bool(heating)),
        )]),
    ]
}

pub(crate) fn appearance(entries: Vec<(V, V)>) -> V {
    V::typed(APPEARANCE, V::Struct(vec![("Data", V::Map(entries))]))
}

pub(crate) fn visual(enumeration: &str, discriminant: u64) -> V {
    V::typed(enumeration, V::UInt(discriminant))
}

pub(crate) fn satiation(state: &N, tick: Tick, tick_rate: u32) -> Result<V, BuildError> {
    let (Some(N::F32(value)), Some(N::F32(rate))) = (state.field("value"), state.field("rate"))
    else {
        return Err(BuildError("Satiation: no need value".to_owned()));
    };
    let thirst = V::Str(THIRST.to_owned());
    Ok(V::typed(
        SATIATION_STATE,
        V::Struct(vec![(
            "_satiations",
            V::Struct(vec![(
                "Data",
                V::Map(vec![(
                    thirst.clone(),
                    V::Struct(vec![
                        ("ActualChangeRate", V::F32(*rate)),
                        (
                            "LastAuthoritativeChangeTime",
                            V::Int(game_time(tick, tick_rate)),
                        ),
                        ("LastAuthoritativeValue", V::F32(*value)),
                        ("Prototype", V::Str("NormalSatiationThirst".to_owned())),
                        ("SatiationType", thirst),
                    ]),
                )]),
            )]),
        )]),
    ))
}

pub(crate) fn thirst_alert(state: &N) -> Option<(V, V)> {
    let Some(N::Str(band)) = state.field("band") else {
        return None;
    };
    let alert = match band.as_ref() {
        "Thirsty" | "Parched" => V::Str(band.to_string()),
        _ => return None,
    };
    Some((
        V::Struct(vec![
            ("AlertType", alert.clone()),
            ("AlertCategory", V::Str(THIRST.to_owned())),
        ]),
        V::Struct(vec![("Type", alert), ("ShowCooldown", V::Bool(true))]),
    ))
}

#[cfg(test)]
mod tests {
    use crucible_schema::{Codec, Schema, WireValue};

    use super::*;
    use crate::client_value::ValueBuilder;

    #[test]
    fn stock_solution_heater_and_owner_needs_encode_with_the_pinned_schema() {
        let solution = N::Struct(vec![
            ("capacity".into(), N::Int(6000)),
            ("volume".into(), N::Int(2000)),
            ("temperature".into(), N::F32(350.2158)),
            (
                "contents".into(),
                N::Struct(vec![("HotCocoa".into(), N::Int(2000))]),
            ),
        ]);
        let heater = N::Struct(vec![("heating".into(), N::Bool(true))]);
        let needs = N::Struct(vec![
            ("value".into(), N::F32(297.9)),
            ("rate".into(), N::F32(-0.08)),
            ("band".into(), N::str("Thirsty")),
        ]);
        let (key, alert) = thirst_alert(&needs).unwrap();
        let alerts = V::typed(
            crate::vitals::ALERT_STATE,
            V::Struct(vec![("Alerts", V::Map(vec![(key, alert)]))]),
        );
        let schema = Schema::client().unwrap();
        let codec = Codec::new(schema);
        for state in solution_states(&solution)
            .unwrap()
            .into_iter()
            .chain(heater_states(&heater))
            .chain([satiation(&needs, Tick(31), 30).unwrap(), alerts])
        {
            let V::Typed(name, body) = state else {
                panic!("expected a typed client state");
            };
            let wire = ValueBuilder::new(schema).body(&name, &body).unwrap();
            let bytes = codec.encode_direct(&name, &wire).unwrap();
            assert!(matches!(
                codec.decode_direct(&name, &bytes).unwrap(),
                WireValue::Fields(_)
            ));
        }
        let recovered = N::Struct(vec![("band".into(), N::str("Okay"))]);
        assert!(thirst_alert(&recovered).is_none());
    }
}
