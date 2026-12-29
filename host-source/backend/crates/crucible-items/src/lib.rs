//! Items, inventory and grid storage.

mod inventory;
mod prototypes;
mod stack;
mod storage;

pub use inventory::{
    EquipmentLocation, Inventory, InventoryError, Item, ItemLocation, StorageContainer,
    StorageLocation, TransferDestination, equipment_location, equipped_item, has_inventory_slot,
    inventory_contents, inventory_slots, item_location, move_to_slot, relay_equipment_event,
    slot_accepts, transfer, unequip,
};
pub use prototypes::{INVENTORY_TEMPLATE_KIND, ItemsModule, SLOT_CATEGORY_KIND};
pub use stack::{
    ServerOnlyStack, Stack, StackError, StackWithdrawal, consume_stacks, merge_stacks,
};
pub use storage::{GridPosition, ItemSize, StorageError, StorageGrid, StoredItem};

/// Storage query names defined by the game.
pub const OPEN_STORAGE_SLOT: &str = "OpenStorageSlot";
pub const CLOSE_STORAGE: &str = "CloseStorage";
pub const STORE_HELD_ITEM: &str = "StoreHeldItem";
pub const TAKE_STORED_ITEM: &str = "TakeStoredItem";
