//! Original, server-only binary signal receiver for opt-in device networks.
use crucible_ecs::{Component, ComponentRemove, EntityUid, System, SystemInit, World};

use crate::{BridgeError, DeviceSignal, Direction, register_port, unregister_port};

pub(crate) const INPUT: &str = "set";

/// Original prototype-defined receiver configuration; it does not register a port by itself.
#[derive(Default)]
pub struct BinaryReceiverDefinition {
    pub initial: bool,
}
impl Component for BinaryReceiverDefinition {}

/// Activates a receiver defined by a loaded prototype.
pub fn activate_binary_receiver(world: &mut World, uid: EntityUid) -> Result<(), BridgeError> {
    let initial = world
        .get::<BinaryReceiverDefinition>(uid)
        .ok_or_else(|| BridgeError::Component("binary receiver definition missing".into()))?
        .initial;
    install_binary_receiver(world, uid)?;
    let receiver = world
        .get_mut::<BinarySignalReceiver>(uid)
        .ok_or(BridgeError::EntityUnavailable)?;
    receiver.value = initial;
    Ok(())
}

/// A receiver state; only payloads `[0]` and `[1]` change it.
#[derive(Default)]
pub struct BinarySignalReceiver {
    value: bool,
}
impl Component for BinarySignalReceiver {}
impl BinarySignalReceiver {
    pub fn value(&self) -> bool {
        self.value
    }
}

pub(crate) struct BinaryReceiverSystem;
impl System for BinaryReceiverSystem {
    fn initialize(&mut self, init: &mut SystemInit<'_>) {
        init.subscribe::<BinarySignalReceiver, DeviceSignal, _>(|world, uid, event| {
            if event.port != INPUT {
                return;
            }
            let value = match event.payload.as_slice() {
                [0] => false,
                [1] => true,
                _ => return,
            };
            if let Some(receiver) = world.get_mut::<BinarySignalReceiver>(uid) {
                receiver.value = value;
            }
        });
        init.subscribe::<BinarySignalReceiver, ComponentRemove, _>(|world, uid, _| {
            let _ = unregister_port(world, uid, INPUT);
        });
    }
}

/// Installs a receiver and its input on a live entity, rolling back the port on failure.
pub fn install_binary_receiver(world: &mut World, uid: EntityUid) -> Result<(), BridgeError> {
    if world.has::<BinarySignalReceiver>(uid) {
        return Err(BridgeError::Component(
            "binary receiver already installed".into(),
        ));
    }
    register_port(world, uid, INPUT, Direction::Input)?;
    if let Err(error) = world.add_component(uid, BinarySignalReceiver::default()) {
        let _ = unregister_port(world, uid, INPUT);
        return Err(BridgeError::Component(error.to_string()));
    }
    if world.terminating_or_deleted(uid) || !world.has::<BinarySignalReceiver>(uid) {
        let _ = unregister_port(world, uid, INPUT);
        return Err(BridgeError::EntityUnavailable);
    }
    Ok(())
}
