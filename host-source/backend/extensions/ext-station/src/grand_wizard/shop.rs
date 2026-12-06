//! Original spells and their physical, custody-checked purchases.

use std::num::NonZeroU32;

use crucible_ecs::{Component, EntityUid, World};
use crucible_ext::SpawnExt;
use crucible_interaction::{Hands, active_hand_item};
use crucible_items::{
    Item, ItemLocation, Stack, StackWithdrawal, consume_stacks, equipped_item, item_location,
    move_to_slot,
};
use crucible_map::{Vec2, place};

const WIZCOIN: &str = "WizCoin";
const COINS: &str = "CrucibleWizardCoins";
const BELT: &str = "belt";

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub(super) enum Spell {
    ArcStrike,
    MothForm,
}

impl Spell {
    pub(super) const ALL: [Self; 2] = [Self::ArcStrike, Self::MothForm];

    pub(super) fn catalogue_prototype(self) -> &'static str {
        match self {
            Self::ArcStrike => "CrucibleWizardArcOffer",
            Self::MothForm => "CrucibleWizardMothOffer",
        }
    }

    fn focus_prototype(self) -> &'static str {
        match self {
            Self::ArcStrike => "CrucibleWizardArcFocus",
            Self::MothForm => "CrucibleWizardMothFocus",
        }
    }

    fn index(self) -> usize {
        match self {
            Self::ArcStrike => 0,
            Self::MothForm => 1,
        }
    }

    fn cost(self) -> NonZeroU32 {
        match self {
            Self::ArcStrike => NonZeroU32::new(2).unwrap(),
            Self::MothForm => NonZeroU32::new(3).unwrap(),
        }
    }
}

pub(super) struct Spellbook {
    coins: EntityUid,
    foci: [Option<EntityUid>; 2],
    purchasing: bool,
}

impl Component for Spellbook {}

pub(super) fn issue(world: &mut World, actor: EntityUid) -> Option<EntityUid> {
    if world.has::<Spellbook>(actor) || equipped_item(world, actor, BELT).is_some() {
        return None;
    }
    let coins = world.spawn_prototype(COINS).ok()?;
    if place(world, coins, Some(actor), Vec2::ZERO, 0.0).is_err()
        || move_to_slot(world, coins, None, actor, BELT).is_err()
        || world
            .add_component(
                actor,
                Spellbook {
                    coins,
                    foci: [None; 2],
                    purchasing: false,
                },
            )
            .is_err()
    {
        world.delete(coins);
        return None;
    }
    Some(coins)
}

pub(super) fn active_spell(world: &World, actor: EntityUid) -> Option<Spell> {
    let held = active_hand_item(world, actor).ok()??;
    let book = world.get::<Spellbook>(actor)?;
    (!book.purchasing && !world.terminating_or_deleted(held)).then_some(())?;
    Spell::ALL
        .into_iter()
        .find(|spell| book.foci[spell.index()] == Some(held))
}

pub(super) fn revoke(world: &mut World, actor: EntityUid) {
    if let Some(book) = world.get::<Spellbook>(actor) {
        let coins = book.coins;
        let foci = book.foci;
        let _ = world.remove_component::<Spellbook>(actor);
        world.delete(coins);
        for focus in foci.into_iter().flatten() {
            world.delete(focus);
        }
    }
}

pub(super) fn purchase(
    world: &mut World,
    actor: EntityUid,
    spell: Spell,
    authorised: impl Fn(&World) -> bool,
) -> Option<EntityUid> {
    let book = world.get::<Spellbook>(actor)?;
    if book.purchasing || book.foci[spell.index()].is_some() || !authorised(world) {
        return None;
    }
    let coins = book.coins;
    let location = item_location(world, coins)?.clone();
    if !matches!(&location, ItemLocation::Equipment(slot) if slot.owner == actor)
        || !world
            .get::<Stack>(coins)
            .is_some_and(|stack| stack.kind() == WIZCOIN && stack.count() >= spell.cost().get())
    {
        return None;
    }
    let location_revision = world.get::<Item>(coins)?.location_revision();
    let hand = world
        .get::<Hands>(actor)?
        .slots()
        .iter()
        .find(|slot| equipped_item(world, actor, slot).is_none())?
        .clone();
    world.get_mut::<Spellbook>(actor)?.purchasing = true;
    let focus = world.spawn_prototype(spell.focus_prototype()).ok();
    let purchase = focus.filter(|&focus| {
        place(world, focus, Some(actor), Vec2::ZERO, 0.0).is_ok()
            && move_to_slot(world, focus, None, actor, &hand).is_ok()
            && equipped_item(world, actor, &hand) == Some(focus)
            && authorised(world)
            && world.get::<Spellbook>(actor).is_some_and(|current| {
                current.coins == coins
                    && current.purchasing
                    && current.foci[spell.index()].is_none()
            })
            && consume_stacks(
                world,
                &[StackWithdrawal {
                    source: coins,
                    location: &location,
                    location_revision,
                    kind: WIZCOIN,
                    amount: spell.cost(),
                }],
            )
            .is_ok()
    });
    if let Some(book) = world.get_mut::<Spellbook>(actor) {
        book.purchasing = false;
        if purchase.is_some() {
            book.foci[spell.index()] = purchase;
        }
    }
    if purchase.is_none()
        && let Some(focus) = focus
    {
        world.delete(focus);
    }
    purchase
}
