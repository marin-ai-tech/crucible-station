use crucible_ecs::{EntityUid, Tick, World};
use crucible_items::{
    Item, ItemLocation, StorageContainer, StorageLocation, TransferDestination, item_location,
    transfer,
};
use crucible_map::{Vec2, set_parent_with};

use crucible_transport::supply::{CargoOffice, current_office};

use super::super::INITIAL_BALANCE;
use super::{
    Desk, GrandBountyDispatch, Phase, Site, current_docket, flight_custody,
    layout::arrived_at_receiver, manifest_and_goods_intact, stored_revision,
};

const REWARD: u32 = 85;
const RETRY_TICKS: u32 = 15;

#[derive(Clone, Copy)]
pub(super) enum Account {
    Office,
    Standalone(u32),
}

impl Account {
    pub(super) fn for_site(world: &World, site: Site) -> Self {
        if world.has::<CargoOffice>(site.map) {
            Self::Office
        } else {
            Self::Standalone(INITIAL_BALANCE)
        }
    }

    fn balance(self, world: &World, site: Site) -> Option<u32> {
        match self {
            Self::Office => {
                let office = current_office(world, site.map)?;
                (office.round == site.round && office.grid == site.grid).then_some(office.balance)
            }
            Self::Standalone(balance) => Some(balance),
        }
    }
}

/// Receipt for a committed transfer of the original packed crate and its one reward.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct GrandBountySettlement {
    pub dispatch: GrandBountyDispatch,
    pub receiver: EntityUid,
    pub received_revision: u64,
    pub reward: u32,
    pub balance_before: u32,
    pub balance_after: u32,
    pub tick: Tick,
}

/// The current G-42 round's Cargo account.
pub fn grand_bounty_balance(world: &World, map: EntityUid) -> Option<u32> {
    let site = current_docket(world, map)?.site;
    let desk = world.get::<Desk>(map)?;
    (desk.site == site).then_some(())?;
    desk.account.balance(world, site)
}

/// The committed settlement, if any, for the active Grand bounty round.
pub fn grand_bounty_settlement(world: &World, map: EntityUid) -> Option<GrandBountySettlement> {
    let site = current_docket(world, map)?.site;
    let desk = world.get::<Desk>(map)?;
    (desk.site == site && desk.phase == Phase::Delivered)
        .then_some(desk.settlement)
        .flatten()
}

fn matching_desk(world: &World, site: Site, dispatch: GrandBountyDispatch) -> Option<&Desk> {
    let docket = current_docket(world, site.map)?;
    let desk = world.get::<Desk>(site.map)?;
    (docket.site == site && desk.site == site && desk.flight == Some(dispatch)).then_some(desk)
}

fn set_phase(world: &mut World, site: Site, dispatch: GrandBountyDispatch, phase: Phase) {
    if let Some(desk) = world.get_mut::<Desk>(site.map)
        && desk.site == site
        && desk.flight == Some(dispatch)
        && matches!(desk.phase, Phase::AwaitingUnload(_) | Phase::Unloading)
    {
        desk.phase = phase;
    }
}

pub(super) fn unload(world: &mut World, site: Site, dispatch: GrandBountyDispatch) {
    let Some(desk) = matching_desk(world, site, dispatch).filter(|desk| {
        matches!(desk.phase, Phase::AwaitingUnload(retry_at) if world.current_tick() >= retry_at)
    }) else { return; };
    let route = desk.route;
    let crate_entity = site.packing_crate;
    if !arrived_at_receiver(world, site.map, route, dispatch.flight)
        || !flight_custody(world, desk, dispatch)
    {
        set_phase(world, site, dispatch, Phase::Failed);
        return;
    }
    let balance = desk
        .account
        .balance(world, site)
        .and_then(|before| before.checked_add(REWARD).map(|after| (before, after)));
    let (Some((before, after)), Some(ItemLocation::Storage(source)), Some(size)) = (
        balance,
        item_location(world, crate_entity).cloned(),
        world.get::<Item>(crate_entity).map(Item::size),
    ) else {
        set_phase(world, site, dispatch, Phase::Failed);
        return;
    };
    let receiver = route.receiving_store;
    let receiving = world
        .get::<StorageContainer>(receiver)
        .expect("checked arrival has a receiving store");
    let Some(position) = receiving.grid().first_fit(size) else {
        let retry_at = Tick(world.current_tick().0.saturating_add(RETRY_TICKS));
        set_phase(world, site, dispatch, Phase::AwaitingUnload(retry_at));
        return;
    };

    set_phase(world, site, dispatch, Phase::Unloading);
    let from = ItemLocation::Storage(source);
    if transfer(
        world,
        crate_entity,
        Some(&from),
        TransferDestination::Storage {
            owner: receiver,
            position: Some(position),
        },
    )
    .is_err()
    {
        set_phase(world, site, dispatch, Phase::Failed);
        return;
    }
    let revision = world
        .get::<Item>(crate_entity)
        .expect("successful transfer has an item")
        .location_revision();
    let receipt = GrandBountySettlement {
        dispatch,
        receiver,
        received_revision: revision,
        reward: REWARD,
        balance_before: before,
        balance_after: after,
        tick: world.current_tick(),
    };
    if set_parent_with(world, crate_entity, receiver, Vec2::ZERO, 0.0).is_ok()
        && commit(world, site, receipt)
    {
        world.dirty::<StorageContainer>(source.owner);
        world.dirty::<StorageContainer>(receiver);
        return;
    }
    restore(world, crate_entity, receipt, source);
    set_phase(world, site, dispatch, Phase::Failed);
}

fn commit(world: &mut World, site: Site, receipt: GrandBountySettlement) -> bool {
    let Some(desk) =
        matching_desk(world, site, receipt.dispatch).filter(|desk| desk.phase == Phase::Unloading)
    else {
        return false;
    };
    let dispatch = receipt.dispatch;
    if desk.route.receiving_store != receipt.receiver
        || !arrived_at_receiver(world, site.map, desk.route, dispatch.flight)
        || stored_revision(
            world,
            site.packing_crate,
            dispatch.crate_identity,
            receipt.receiver,
        ) != Some(receipt.received_revision)
        || !manifest_and_goods_intact(world, desk, dispatch.checkout, dispatch.payload)
        || desk.account.balance(world, site) != Some(receipt.balance_before)
    {
        return false;
    }
    // All remaining writes are synchronous, and neither changes entity custody.
    if matches!(desk.account, Account::Office) {
        world
            .get_mut::<CargoOffice>(site.map)
            .expect("the current Cargo office was verified")
            .balance = receipt.balance_after;
    }
    let desk = world
        .get_mut::<Desk>(site.map)
        .expect("the arriving bounty reservation was verified");
    if matches!(desk.account, Account::Standalone(_)) {
        desk.account = Account::Standalone(receipt.balance_after);
    }
    desk.settlement = Some(receipt);
    desk.phase = Phase::Delivered;
    true
}

fn restore(
    world: &mut World,
    crate_entity: EntityUid,
    receipt: GrandBountySettlement,
    source: StorageLocation,
) {
    let expected = item_location(world, crate_entity).cloned();
    if !matches!(&expected, Some(ItemLocation::Storage(place)) if place.owner == receipt.receiver)
        || !world.get::<Item>(crate_entity).is_some_and(|item| {
            item.identity() == receipt.dispatch.crate_identity
                && item.location_revision() == receipt.received_revision
        })
    {
        return;
    }
    let returned = transfer(
        world,
        crate_entity,
        expected.as_ref(),
        TransferDestination::Storage {
            owner: source.owner,
            position: Some(source.position),
        },
    )
    .is_ok()
        && set_parent_with(world, crate_entity, source.owner, Vec2::ZERO, 0.0).is_ok();
    world.dirty::<StorageContainer>(source.owner);
    world.dirty::<StorageContainer>(receipt.receiver);
    if !returned {
        tracing::error!(target: "ext_station", ?crate_entity, "Grand bounty could not restore crate custody after a failed settlement");
    }
}
