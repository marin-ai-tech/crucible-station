//! Projection of an airlock according to the schema and a capture.

use crucible_replication::NeutralValue;

use crate::client_value::ClientValue as V;

pub(crate) const AIRLOCK_COMPONENT: &str = "StationAirlock";
pub(crate) const DOOR_COMPONENT: &str = "AccessDoor";
pub(crate) const DOOR: &str =
    "Content.Shared.Doors.Components.DoorComponent+DoorComponent_AutoState";
pub(crate) const AIRLOCK: &str =
    "Content.Shared.Doors.Components.AirlockComponent+AirlockComponent_AutoState";
pub(crate) const BOLTS: &str =
    "Content.Shared.Doors.Components.DoorBoltComponent+DoorBoltComponent_AutoState";
pub(crate) const APPEARANCE: &str = "Robust.Shared.GameObjects.AppearanceComponentState";
pub(crate) const OCCLUDER: &str =
    "Robust.Shared.GameObjects.OccluderComponent+OccluderComponent_AutoState";
pub(crate) const OCCLUSION_PROTOTYPE: &str = "Airlock";
const DOOR_STATE: &str = "Content.Shared.Doors.Components.DoorState";
const DOOR_VISUAL: &str = "Content.Shared.Doors.Components.DoorVisuals";
const POWER_VISUAL: &str = "Content.Shared.Power.PowerDeviceVisuals";
const BOOL: &str = "System.Boolean";

pub(crate) fn states(state: &NeutralValue) -> (V, V, V, V) {
    let yes = |field| matches!(state.field(field), Some(NeutralValue::Bool(true)));
    let open = yes("open");
    let locked = yes("locked");
    let powered = yes("powered");
    let phase = if open {
        2
    } else if yes("denying") {
        4
    } else {
        0
    };
    let door = V::typed(
        DOOR,
        V::Struct(vec![
            ("CurrentlyCrushing", V::List(Vec::new())),
            ("PerformCollisionCheck", V::Bool(true)),
            ("State", V::UInt(phase)),
        ]),
    );
    let airlock = V::typed(
        AIRLOCK,
        V::Struct(vec![
            ("AutoClose", V::Bool(true)),
            ("Powered", V::Bool(powered)),
            ("Safety", V::Bool(true)),
        ]),
    );
    let bolts = V::typed(
        BOLTS,
        V::Struct(vec![
            ("BoltLightsEnabled", V::Bool(true)),
            ("BoltsDown", V::Bool(locked)),
            ("Powered", V::Bool(powered)),
        ]),
    );
    let appearance = V::typed(
        APPEARANCE,
        V::Struct(vec![(
            "Data",
            V::Map(vec![
                (
                    V::typed(DOOR_VISUAL, V::UInt(0)),
                    V::typed(DOOR_STATE, V::UInt(phase)),
                ),
                (
                    V::typed(DOOR_VISUAL, V::UInt(1)),
                    V::typed(BOOL, V::Bool(locked)),
                ),
                (
                    V::typed(POWER_VISUAL, V::UInt(1)),
                    V::typed(BOOL, V::Bool(powered)),
                ),
            ]),
        )]),
    );
    (door, airlock, bolts, appearance)
}

/// The stock airlock's tile-sized light blocker follows its physical passage.
pub(crate) fn occluder(enabled: bool) -> V {
    V::typed(
        OCCLUDER,
        V::Struct(vec![
            ("Enabled", V::Bool(enabled)),
            (
                "_polygon",
                V::List(vec![
                    V::Vec2([-0.5, 0.5]),
                    V::Vec2([0.5, 0.5]),
                    V::Vec2([0.5, -0.5]),
                    V::Vec2([-0.5, -0.5]),
                ]),
            ),
        ]),
    )
}
