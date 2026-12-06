//! Projection of accumulated damage into the standard client state.

use crucible_replication::NeutralValue as N;

use crate::client_value::{BuildError, ClientValue as V};

pub(crate) const DAMAGEABLE_STATE: &str =
    "Content.Shared.Damage.Components.DamageableComponentState";
const DAMAGE_SPECIFIER: &str = "Content.Shared.Damage.DamageSpecifier";

pub(crate) fn client_state(state: &N) -> Result<V, BuildError> {
    let Some(N::Struct(amounts)) = state.field("damage") else {
        return Err(BuildError("Damageable: no damage dictionary".to_owned()));
    };
    let mut damage = Vec::with_capacity(amounts.len());
    for (id, amount) in amounts {
        let N::Int(raw) = amount else {
            return Err(BuildError(format!(
                "Damageable: damage {id} is not an integer"
            )));
        };
        if !(0..=i64::from(i32::MAX)).contains(raw) {
            return Err(BuildError(format!(
                "Damageable: damage {id} is out of range"
            )));
        }
        damage.push((prototype_id(id), V::Struct(vec![("Value", V::Int(*raw))])));
    }
    let modifier = match state.field("modifier_set") {
        None | Some(N::Null) => V::Null,
        Some(N::Str(id)) => prototype_id(id),
        Some(_) => return Err(BuildError("Damageable: invalid modifier_set".to_owned())),
    };
    Ok(V::typed(
        DAMAGEABLE_STATE,
        V::Struct(vec![
            (
                "Damage",
                V::typed(
                    DAMAGE_SPECIFIER,
                    V::Struct(vec![("DamageDict", V::Map(damage))]),
                ),
            ),
            ("Displacement", V::Null),
            ("ModifierSetId", modifier),
        ]),
    ))
}

fn prototype_id(id: &str) -> V {
    V::Struct(vec![("Id", V::Str(id.to_owned()))])
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::client_value::ValueBuilder;
    use crucible_schema::{Codec, Schema};

    #[test]
    fn accumulated_damage_matches_client_nested_types() {
        // Observation of the pinned client: MobMouse2, Caustic = 150 hundredths.
        let neutral = N::Struct(vec![
            (
                "damage".into(),
                N::Struct(vec![("Caustic".into(), N::Int(150))]),
            ),
            ("modifier_set".into(), N::Null),
        ]);
        let V::Typed(name, value) = client_state(&neutral).unwrap() else {
            panic!("expected a full typed state");
        };
        assert_eq!(name, DAMAGEABLE_STATE);
        let schema = Schema::client().unwrap();
        let body = ValueBuilder::new(schema).body(&name, &value).unwrap();
        let bytes = Codec::new(schema).encode_direct(&name, &body).unwrap();
        let mut expected = vec![
            0xab, 0x02, 0xa3, 0x02, 0xa4, 0x02, 0x02, 0x15, 0x01, 0x08, 0x07,
        ];
        expected.extend(b"Caustic"); // String write with an empty string table.
        expected.extend([0xac, 0x02, 0x00, 0x00]); // The written damage and both nullable fields.
        assert_eq!(bytes, expected);
    }
}
