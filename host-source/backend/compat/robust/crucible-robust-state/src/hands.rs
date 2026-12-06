//! SS14 hands and their containers from the state of the neutral inventory (robust-protocol §19.1).

use crucible_replication::NeutralValue;

use crate::client_value::{BuildError, ClientValue as V};

pub(crate) const HANDS_STATE: &str = "Content.Shared.Hands.Components.HandsComponentState";
pub(crate) const CONTAINER_STATE: &str =
    "Robust.Shared.Containers.ContainerManagerComponent+ContainerManagerComponentState";

pub(crate) fn client_state(state: &NeutralValue) -> Result<V, BuildError> {
    let Some(NeutralValue::Str(active)) = state.field("active") else {
        return Err(BuildError("Hands: no active slot".to_owned()));
    };
    let Some(NeutralValue::List(slots)) = state.field("slots") else {
        return Err(BuildError("Hands: no slot list".to_owned()));
    };
    let mut names = Vec::with_capacity(slots.len());
    let mut hands = Vec::with_capacity(slots.len());
    for slot in slots {
        let NeutralValue::Str(name) = slot else {
            return Err(BuildError("Hands: no slot name".to_owned()));
        };
        let location = match name.as_ref() {
            "right" => 0,
            "left" => 2,
            _ => 1,
        };
        let name = V::Str(name.to_string());
        names.push(name.clone());
        hands.push((name, V::Struct(vec![("Location", V::UInt(location))])));
    }
    Ok(V::typed(
        HANDS_STATE,
        V::Struct(vec![
            ("ActiveHandId", V::Str(active.to_string())),
            ("CanBeStripped", V::Bool(true)),
            ("Hands", V::Map(hands)),
            ("ShowInHands", V::Bool(true)),
            ("SortedHands", V::List(names)),
        ]),
    ))
}

pub(crate) fn container_entries(state: &NeutralValue) -> impl Iterator<Item = (V, V)> {
    let slots = match state {
        NeutralValue::List(slots) => slots.as_slice(),
        _ => &[],
    };
    slots.iter().filter_map(|slot| {
        let NeutralValue::Str(name) = slot.field("name")? else {
            return None;
        };
        let items = slot
            .field("item")
            .and_then(crate::status::net)
            .into_iter()
            .collect();
        // Headsets and telecom servers use the stock multi-item container name.
        let container_type = if name.as_ref() == "key_slots" {
            "Container"
        } else {
            "ContainerSlot"
        };
        Some((
            V::Str(name.to_string()),
            V::Struct(vec![
                ("ContainerType", V::Str(container_type.to_owned())),
                ("ContainedEntities", V::List(items)),
            ]),
        ))
    })
}
