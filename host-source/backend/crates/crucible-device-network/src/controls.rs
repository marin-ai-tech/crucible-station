//! Opt-in server-side controls for explicitly wired devices.
use crucible_access::check_access;
use crucible_ecs::{Component, ComponentRemove, EntityUid, System, SystemInit, World};
use crucible_ext::{ComponentSpec, CoreModule, RegisterContext};
use crucible_interaction::{
    ACTION_INTERACT, ActionStage, Hands, InteractHand, InteractionKind, InteractionRequest,
    active_hand_item, check_actor_action, check_reach, interact_from_hand,
};
use crucible_proto::{FieldType, PrototypeSet};
use crucible_replication::{ButtonState, InputCommandReceived};

use crate::{BridgeError, Direction, enqueue_signal, register_port, unregister_port};

const OUTPUT: &str = "out";

/// An original switch; activation and wiring are explicit content setup operations.
#[derive(Default)]
pub struct BinaryDeviceSwitch {
    value: bool,
    active: bool,
}
impl Component for BinaryDeviceSwitch {}
impl BinaryDeviceSwitch {
    pub fn value(&self) -> bool {
        self.value
    }
}

/// Enables the switch's output. Returns errors without changing the switch state.
pub fn activate_binary_switch(world: &mut World, uid: EntityUid) -> Result<(), BridgeError> {
    let switch = world
        .get::<BinaryDeviceSwitch>(uid)
        .ok_or_else(|| BridgeError::Component("binary switch missing".into()))?;
    if switch.active {
        return Err(BridgeError::Component(
            "binary switch already active".into(),
        ));
    }
    register_port(world, uid, OUTPUT, Direction::Output)?;
    if let Some(switch) = world.get_mut::<BinaryDeviceSwitch>(uid) {
        switch.active = true;
        Ok(())
    } else {
        let _ = unregister_port(world, uid, OUTPUT);
        Err(BridgeError::EntityUnavailable)
    }
}

struct SwitchSystem;
impl System for SwitchSystem {
    fn initialize(&mut self, init: &mut SystemInit<'_>) {
        init.subscribe::<Hands, InputCommandReceived, _>(|world, actor, input| {
            if input.function.as_ref() != "Use" || input.state != ButtonState::Down {
                return;
            }
            let Some(target) = input.target.and_then(|net| world.entity_by_net(net)) else {
                return;
            };
            if !world.has::<BinaryDeviceSwitch>(target)
                || active_hand_item(world, actor) != Ok(None)
            {
                return;
            }
            let _ = interact_from_hand(
                world,
                InteractionRequest {
                    actor,
                    target,
                    kind: InteractionKind::Hand,
                    range: 2.0,
                },
            );
        });
        init.subscribe::<BinaryDeviceSwitch, InteractHand, _>(|world, uid, event| {
            if event.handled {
                return;
            }
            event.handled = true;
            let request = event.request;
            if request.target != uid
                || check_actor_action(world, request.actor, ACTION_INTERACT, ActionStage::Start)
                    .is_err()
                || check_reach(world, request).is_err()
                || !check_access(world, request.actor, uid)
                || check_reach(world, request).is_err()
            {
                return;
            }
            let Some(switch) = world.get::<BinaryDeviceSwitch>(uid) else {
                return;
            };
            if !switch.active {
                return;
            }
            let next = !switch.value;
            if enqueue_signal(world, uid, OUTPUT, &[u8::from(next)]).is_err() {
                return;
            }
            if let Some(switch) = world.get_mut::<BinaryDeviceSwitch>(uid) {
                switch.value = next;
            }
        });
        init.subscribe::<BinaryDeviceSwitch, ComponentRemove, _>(|world, uid, _| {
            if world
                .get::<BinaryDeviceSwitch>(uid)
                .is_some_and(|switch| switch.active)
            {
                let _ = unregister_port(world, uid, OUTPUT);
            }
        });
    }
}

/// Optional module; no existing preset requires it.
pub struct DeviceControlsModule;
impl CoreModule for DeviceControlsModule {
    fn id(&self) -> &'static str {
        "device-controls"
    }
    fn dependencies(&self) -> &'static [&'static str] {
        &["device-network", "interaction", "access"]
    }
    fn register(&self, ctx: &mut RegisterContext<'_>) {
        ctx.component(
            ComponentSpec::<BinaryDeviceSwitch>::new("BinaryDeviceSwitch")
                .field("initial", FieldType::Bool)
                .from_prototype(|data| {
                    Ok(BinaryDeviceSwitch {
                        value: data.bool("initial")?.unwrap_or(false),
                        active: false,
                    })
                }),
        );
        ctx.system(SwitchSystem);
    }
    fn validate(&self, set: &PrototypeSet) -> Vec<String> {
        set.iter_kind("entity")
            .filter(|proto| {
                !proto.is_abstract
                    && proto.component("BinaryDeviceSwitch").is_some()
                    && proto.component("CredentialReader").is_none()
            })
            .map(|proto| {
                format!(
                    "{}: {}: BinaryDeviceSwitch requires CredentialReader",
                    proto.file, proto.id
                )
            })
            .collect()
    }
}
