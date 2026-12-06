//! Single-interface state for entity-bound UI projected to its authorized viewer.

use crucible_ecs::NetEntity;

use crate::client_value::ClientValue as V;

pub(crate) const STATE: &str = "Robust.Shared.GameObjects.UserInterfaceComponentState";

pub(crate) fn single(
    key: V,
    client_type: &str,
    interaction_range: f32,
    viewer: Option<NetEntity>,
    state: Option<V>,
) -> V {
    let actors = V::List(
        viewer
            .into_iter()
            .map(|entity| V::Int(entity.raw().into()))
            .collect(),
    );
    let states = viewer.zip(state).map(|(_, state)| (key.clone(), state));
    V::typed(
        STATE,
        V::Struct(vec![
            ("Actors", V::Map(vec![(key.clone(), actors)])),
            (
                "Data",
                V::Map(vec![(
                    key,
                    V::Struct(vec![
                        ("ClientType", V::Str(client_type.to_owned())),
                        ("InteractionRange", V::F32(interaction_range)),
                        ("RequireInputValidation", V::Bool(true)),
                    ]),
                )]),
            ),
            ("States", V::Map(states.into_iter().collect())),
        ]),
    )
}
