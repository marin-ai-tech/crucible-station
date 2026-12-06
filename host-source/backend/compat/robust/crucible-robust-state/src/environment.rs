//! Notifications to the owner about the state of the environment.

use crucible_replication::NeutralValue as N;

use crate::client_value::ClientValue as V;

pub(crate) fn alert_entries(state: &N) -> impl Iterator<Item = (V, V)> + '_ {
    [
        ("low_pressure", "Pressure", "LowPressure", V::Int(1)),
        ("breathless", "Breathing", "LowOxygen", V::Null),
        ("hot", "Temperature", "Hot", V::Int(1)),
    ]
    .into_iter()
    .filter(|(field, _, _, _)| state.field(field) == Some(&N::Bool(true)))
    .map(|(_, category, alert, severity)| {
        let alert = V::Str(alert.to_owned());
        (
            V::Struct(vec![
                ("AlertType", alert.clone()),
                ("AlertCategory", V::Str(category.to_owned())),
            ]),
            V::Struct(vec![
                ("Type", alert),
                ("Severity", severity),
                ("ShowCooldown", V::Bool(true)),
            ]),
        )
    })
}
