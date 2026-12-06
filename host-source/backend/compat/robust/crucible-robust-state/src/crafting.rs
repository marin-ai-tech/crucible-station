//! Projection of a machine and a stack quantity according to the pinned client schema.

use crucible_ecs::NetEntity;
use crucible_items::Stack;
use crucible_replication::{FieldSelection, NeutralValue as N, StateContext};

use crate::client_value::{BuildError, ClientValue as V};
use crate::substances::POWER_STATE;
use crate::vitals::APPEARANCE_STATE;

pub(crate) const STACK_STATE: &str = "Content.Shared.Stacks.StackComponentState";
pub(crate) const MATERIAL_STATE: &str =
    "Content.Shared.Materials.MaterialStorageComponent+MaterialStorageComponent_AutoState";
pub(crate) const LATHE_STATE: &str = "Content.Shared.Lathe.LatheComponent+LatheComponent_AutoState";
const KEY: &str = "Content.Shared.Lathe.LatheUiKey";
const LATHE_UPDATE: &str = "Content.Shared.Lathe.LatheUpdateState";
const LATHE_VISUALS: &str = "Content.Shared.Lathe.LatheVisuals";
const POWER_VISUALS: &str = "Content.Shared.Power.PowerDeviceVisuals";

pub(crate) fn stack_snapshot(_: &StateContext<'_>, stack: &Stack, _: FieldSelection) -> N {
    N::UInt(stack.count().into())
}

pub(crate) fn stack_state(state: &N) -> Result<V, BuildError> {
    let N::UInt(count) = state else {
        return Err(BuildError("Stack: no quantity".into()));
    };
    let count =
        i32::try_from(*count).map_err(|_| BuildError("Stack: quantity exceeds i32".into()))?;
    Ok(V::typed(
        STACK_STATE,
        V::Struct(vec![("Count", V::Int(count.into()))]),
    ))
}

pub(crate) fn machine_states(
    state: &N,
    controlled: Option<NetEntity>,
) -> Result<[V; 5], BuildError> {
    let enabled = state.field("enabled") == Some(&N::Bool(true));
    let active = match state.field("active") {
        Some(N::Str(active)) => Some(active.as_ref()),
        Some(N::Null) => None,
        _ => {
            return Err(BuildError("CraftingMachine: no order in progress".into()));
        }
    };
    let viewer = controlled.filter(|entity| {
        matches!(state.field("viewers"), Some(N::List(viewers)) if viewers.contains(&N::Entity(*entity)))
    });
    let materials = entries(state, "materials")?
        .iter()
        .map(|entry| {
            let id = text(entry, "id")?;
            let count = positive_i32(entry, "count")?;
            Ok((V::Str(id.to_owned()), V::Int(count)))
        })
        .collect::<Result<Vec<_>, BuildError>>()?;
    let recipes = entries(state, "recipes")?
        .iter()
        .map(|entry| match entry {
            N::Str(id) => Ok(V::Str(id.to_string())),
            _ => Err(BuildError("CraftingMachine: invalid recipe ID".into())),
        })
        .collect::<Result<Vec<_>, _>>()?;
    let queue = entries(state, "queue")?
        .iter()
        .map(|entry| {
            let recipe = text(entry, "recipe")?;
            let quantity = positive_i32(entry, "quantity")?;
            Ok(V::Struct(vec![
                ("Recipe", V::Str(recipe.to_owned())),
                ("ItemsRequested", V::Int(quantity)),
                ("ItemsPrinted", V::Int(0)),
            ]))
        })
        .collect::<Result<Vec<_>, BuildError>>()?;
    let ui = crate::bound_ui::single(
        V::typed(KEY, V::UInt(0)),
        "LatheBoundUserInterface",
        2.0,
        viewer,
        Some(V::typed(
            LATHE_UPDATE,
            V::Struct(vec![
                ("CurrentlyProducing", V::opt_str(active)),
                ("Queue", V::List(queue)),
                ("Recipes", V::List(recipes)),
            ]),
        )),
    );
    let material = V::typed(
        MATERIAL_STATE,
        V::Struct(vec![
            (
                "MaterialWhiteList",
                V::List(["Steel", "Plastic"].map(|id| V::Str(id.into())).into()),
            ),
            ("Storage", V::Map(materials)),
        ]),
    );
    let lathe = V::typed(
        LATHE_STATE,
        V::Struct(vec![
            ("DefaultProductionAmount", V::Int(1)),
            ("MaterialUseMultiplier", V::F32(1.0)),
        ]),
    );
    let power = V::typed(
        POWER_STATE,
        V::Struct(vec![
            ("NeedsPower", V::Bool(!enabled)),
            ("Powered", V::Bool(enabled)),
        ]),
    );
    let appearance = V::typed(
        APPEARANCE_STATE,
        V::Struct(vec![(
            "Data",
            V::Map(vec![
                (
                    V::typed(LATHE_VISUALS, V::UInt(0)),
                    V::typed("System.Boolean", V::Bool(active.is_some())),
                ),
                (
                    V::typed(POWER_VISUALS, V::UInt(1)),
                    V::typed("System.Boolean", V::Bool(enabled)),
                ),
            ]),
        )]),
    );
    Ok([ui, material, lathe, power, appearance])
}

fn entries<'a>(state: &'a N, name: &str) -> Result<&'a [N], BuildError> {
    match state.field(name) {
        Some(N::List(values)) => Ok(values),
        _ => Err(BuildError(format!("CraftingMachine: no list {name}"))),
    }
}

fn text<'a>(state: &'a N, name: &str) -> Result<&'a str, BuildError> {
    match state.field(name) {
        Some(N::Str(text)) => Ok(text),
        _ => Err(BuildError(format!("CraftingMachine: no string {name}"))),
    }
}

fn positive_i32(state: &N, name: &str) -> Result<i64, BuildError> {
    let Some(N::UInt(value)) = state.field(name) else {
        return Err(BuildError(format!("CraftingMachine: no quantity {name}")));
    };
    i32::try_from(*value)
        .ok()
        .filter(|count| *count > 0)
        .map(Into::into)
        .ok_or_else(|| BuildError(format!("CraftingMachine: invalid quantity {name}")))
}
