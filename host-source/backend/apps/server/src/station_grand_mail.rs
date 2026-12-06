//! Bound reception and opening of one authored Grand letter.

use crucible_access::{AccessCredential, check_worn_access};
use crucible_ecs::{Component, EntityUid, System, SystemInit, Tick, World};
use crucible_ext::{ComponentSpec, RegisterContext, SpawnExt};
use crucible_interaction::{
    Hands, InteractionKind, InteractionRequest, active_hand_item, check_hand_interaction,
    check_reach,
};
use crucible_items::{Item, equipped_item, item_location};
use crucible_loop::{CurrentRoundPhase, RoundPhase};
use crucible_map::{
    TileDefinitions, Transform, Vec2, Vector2i, anchor, entities_on_tile, get_tile, set_parent_with,
};
use crucible_players::{NetUserId, Players, SessionStatus};
use crucible_replication::{
    ButtonState, EventTarget, InputCommandReceived, NeutralValue, send_network_event,
};
use crucible_roles::{AdmissionContext, character_info};

use crucible_roles::bound_input_owner as bound_owner;

use super::station_device_input::Origin;

#[path = "station_grand_mail/parcel.rs"]
mod parcel;
pub(crate) use parcel::protected_storage;
pub use parcel::{GRAND_PARCEL_OPENED, GrandParcelReceipt, grand_mail_parcel_receipt};

const TELEPORTER: &str = "CrucibleGrandMailTeleporter";
const LETTER: &str = "CrucibleGrandAddressedLetter";
const TELEPORTER_CELL: Vector2i = Vector2i::new(13, 57);
pub(crate) const OUTPUT_CELL: Vector2i = Vector2i::new(12, 57);
const RANGE: f32 = 1.75;
const INPUT_AGE: u32 = 90;
pub(crate) const CONTENT: &str =
    "Grand dispatch: today's inbound cargo inventory has been recorded.";
pub(crate) const PRESET: &str = "StationGrand";
pub const GRAND_MAIL_OPENED: &str = "station-grand-mail-opened";

#[derive(Clone, Copy, PartialEq, Eq)]
pub(crate) enum Fixture {
    #[allow(dead_code)] // The built-in integration also offers the letter-only profile.
    Letter,
    Parcel,
}

pub(crate) fn enabled(world: &World) -> bool {
    chosen_fixture(world).is_some()
}

fn chosen_fixture(world: &World) -> Option<Fixture> {
    world
        .resource::<Fixture>()
        .copied()
        .or_else(|| parcel::native_enabled().then_some(Fixture::Parcel))
}

#[derive(Clone, Copy)]
pub(crate) struct Site {
    pub(crate) map: EntityUid,
    pub(crate) grid: EntityUid,
    pub(crate) teleporter: EntityUid,
    round: u32,
    fixture: Fixture,
    native_witness: bool,
}

#[derive(PartialEq, Eq)]
pub(crate) struct Address {
    user: NetUserId,
    body: EntityUid,
    card: EntityUid,
    card_identity: u64,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct GrandMailReceipt {
    pub letter: EntityUid,
    pub identity: u64,
    pub courier: EntityUid,
    pub recipient: EntityUid,
    pub id_card: EntityUid,
    pub arrived: Tick,
    pub opened: Option<Tick>,
    pub round: u32,
}

pub(crate) enum Issuance {
    Pending,
    Receiving,
    Arrived {
        address: Address,
        receipt: GrandMailReceipt,
    },
}

pub(crate) struct Mailbox {
    pub(crate) site: Site,
    pub(crate) issuance: Issuance,
}

impl Component for Mailbox {}

pub fn grand_mail_receipt(world: &World, map: EntityUid) -> Option<GrandMailReceipt> {
    let Issuance::Arrived { receipt, .. } = &live_mailbox(world, map)?.issuance else {
        return None;
    };
    Some(*receipt)
}

pub(crate) fn center(cell: Vector2i) -> Vec2 {
    Vec2::new(cell.x as f32 + 0.5, cell.y as f32 + 0.5)
}

pub(crate) fn at_cell(world: &World, entity: EntityUid, grid: EntityUid, cell: Vector2i) -> bool {
    !world.terminating_or_deleted(entity)
        && world.get::<Transform>(entity).is_some_and(|pose| {
            pose.parent() == Some(grid) && pose.local_position() == center(cell)
        })
}

pub(crate) fn free_floor(
    world: &World,
    grid: EntityUid,
    cell: Vector2i,
    except: Option<EntityUid>,
) -> bool {
    let Some(steel) = world
        .resource::<TileDefinitions>()
        .and_then(|tiles| tiles.id("FloorSteel"))
    else {
        return false;
    };
    get_tile(world, grid, cell).is_some_and(|tile| tile.type_id == steel)
        && entities_on_tile(world, grid, cell)
            .into_iter()
            .all(|entity| Some(entity) == except)
}

pub(crate) fn install(
    world: &mut World,
    map: EntityUid,
    grid: EntityUid,
    round: u32,
) -> Result<(), String> {
    let fixture = chosen_fixture(world).ok_or("Grand mail is disabled")?;
    if world.has::<Mailbox>(map)
        || ![TELEPORTER_CELL, OUTPUT_CELL]
            .into_iter()
            .all(|cell| free_floor(world, grid, cell, None))
    {
        return Err("Grand mail needs an unused deck and two free steel cells".into());
    }
    let prototype = match fixture {
        Fixture::Letter => TELEPORTER,
        Fixture::Parcel => parcel::TELEPORTER,
    };
    let teleporter = world
        .spawn_prototype(prototype)
        .map_err(|error| error.to_string())?;
    let result = (|| {
        set_parent_with(world, teleporter, grid, center(TELEPORTER_CELL), 0.0)
            .map_err(|error| error.to_string())?;
        anchor(world, teleporter).map_err(|error| error.to_string())?;
        let site = Site {
            map,
            grid,
            teleporter,
            round,
            fixture,
            native_witness: fixture == Fixture::Parcel && parcel::native_enabled(),
        };
        world
            .add_component(
                map,
                Mailbox {
                    site,
                    issuance: Issuance::Pending,
                },
            )
            .map_err(|error| error.to_string())?;
        if fixture == Fixture::Parcel
            && let Err(error) = parcel::install(world, site)
        {
            world.remove_component::<Mailbox>(map);
            return Err(error);
        }
        Ok(())
    })();
    if result.is_err() {
        world.delete(teleporter);
    }
    result
}

pub(crate) fn live_mailbox(world: &World, map: EntityUid) -> Option<&Mailbox> {
    let mailbox = world.get::<Mailbox>(map)?;
    let phase = world.resource::<CurrentRoundPhase>()?;
    (phase.phase == RoundPhase::InRound
        && phase.round == mailbox.site.round
        && crucible_rounds::active_preset(world) == Some(PRESET)
        && !world.terminating_or_deleted(map)
        && !world.terminating_or_deleted(mailbox.site.grid)
        && world
            .get::<Transform>(mailbox.site.grid)
            .and_then(Transform::map_uid)
            == Some(map))
    .then_some(mailbox)
}

fn on_grid(world: &World, actor: EntityUid, site: Site) -> bool {
    world.get::<Transform>(actor).and_then(Transform::grid_uid) == Some(site.grid)
}

pub(crate) fn worn_card(world: &World, actor: EntityUid) -> Option<(EntityUid, u64)> {
    let card = equipped_item(world, actor, "id")?;
    world.has::<AccessCredential>(card).then_some(())?;
    Some((card, world.get::<Item>(card)?.identity()))
}

fn recipient(world: &World, site: Site) -> Option<Address> {
    let mut eligible = world
        .resource::<Players>()?
        .sessions()
        .filter_map(|session| {
            let body = session.entity()?;
            if session.status() != SessionStatus::InGame || !on_grid(world, body, site) {
                return None;
            }
            let context = AdmissionContext {
                user: session.user().clone(),
                connection: session.connection(),
                round: site.round,
            };
            if character_info(world, &context, body).ok()?.job.as_deref() != Some("Quartermaster") {
                return None;
            }
            let (card, card_identity) = worn_card(world, body)?;
            Some(Address {
                user: context.user,
                body,
                card,
                card_identity,
            })
        });
    let address = eligible.next()?;
    eligible.next().is_none().then_some(address)
}

fn can_receive(world: &World, site: Site, actor: EntityUid, origin: Origin) -> Option<()> {
    if !on_grid(world, actor, site)
        || !at_cell(world, site.teleporter, site.grid, TELEPORTER_CELL)
        || !world.get::<Transform>(site.teleporter)?.anchored()
        || !check_worn_access(world, actor, site.teleporter)
        || active_hand_item(world, actor) != Ok(None)
    {
        return None;
    }
    let context = AdmissionContext {
        user: bound_owner(world, actor, origin)?.clone(),
        connection: origin.0,
        round: site.round,
    };
    (character_info(world, &context, actor).ok()?.job.as_deref() == Some("CargoTechnician"))
        .then_some(())
}

fn receiving(world: &World, site: Site) -> bool {
    live_mailbox(world, site.map).is_some_and(|mailbox| {
        mailbox.site.teleporter == site.teleporter
            && matches!(mailbox.issuance, Issuance::Receiving)
    })
}

fn receive(world: &mut World, site: Site, actor: EntityUid, origin: Origin) -> Option<()> {
    if !matches!(live_mailbox(world, site.map)?.issuance, Issuance::Pending)
        || !free_floor(world, site.grid, OUTPUT_CELL, None)
    {
        return None;
    }
    can_receive(world, site, actor, origin)?;
    let address = recipient(world, site)?;
    let request = InteractionRequest {
        actor,
        target: site.teleporter,
        kind: InteractionKind::Hand,
        range: RANGE,
    };
    world.get_mut::<Mailbox>(site.map)?.issuance = Issuance::Receiving;
    let mut prepared = None;
    let result = (|| {
        check_hand_interaction(world, request).ok()?;
        can_receive(world, site, actor, origin)?;
        if !receiving(world, site) || !free_floor(world, site.grid, OUTPUT_CELL, None) {
            return None;
        }
        let letter = world.spawn_prototype(LETTER).ok()?;
        prepared = Some(letter);
        set_parent_with(world, letter, site.grid, center(OUTPUT_CELL), 0.0).ok()?;
        can_receive(world, site, actor, origin)?;
        check_reach(world, request).ok()?;
        if !receiving(world, site)
            || recipient(world, site).as_ref() != Some(&address)
            || !free_floor(world, site.grid, OUTPUT_CELL, Some(letter))
            || !at_cell(world, letter, site.grid, OUTPUT_CELL)
            || item_location(world, letter).is_some()
        {
            return None;
        }
        let receipt = GrandMailReceipt {
            letter,
            identity: world.get::<Item>(letter)?.identity(),
            courier: actor,
            recipient: address.body,
            id_card: address.card,
            arrived: world.current_tick(),
            opened: None,
            round: site.round,
        };
        world.get_mut::<Mailbox>(site.map)?.issuance = Issuance::Arrived { address, receipt };
        Some(())
    })();
    if result.is_none() {
        if let Some(letter) = prepared {
            world.delete(letter);
        }
        if receiving(world, site) {
            world.get_mut::<Mailbox>(site.map)?.issuance = Issuance::Pending;
        }
    }
    result
}

fn opening_revision(
    world: &World,
    site: Site,
    actor: EntityUid,
    letter: EntityUid,
    origin: Origin,
) -> Option<u64> {
    let Issuance::Arrived { address, receipt } = &live_mailbox(world, site.map)?.issuance else {
        return None;
    };
    if receipt.letter != letter
        || receipt.opened.is_some()
        || !on_grid(world, actor, site)
        || actor != address.body
        || bound_owner(world, actor, origin) != Some(&address.user)
        || worn_card(world, actor) != Some((address.card, address.card_identity))
        || active_hand_item(world, actor) != Ok(Some(letter))
        || world.get::<Transform>(letter)?.parent() != Some(actor)
    {
        return None;
    }
    let item = world.get::<Item>(letter)?;
    (item.identity() == receipt.identity).then_some(item.location_revision())
}

fn open(
    world: &mut World,
    site: Site,
    actor: EntityUid,
    letter: EntityUid,
    origin: Origin,
) -> Option<()> {
    let revision = opening_revision(world, site, actor, letter, origin)?;
    let request = InteractionRequest {
        actor,
        target: letter,
        kind: InteractionKind::Using { used: letter },
        range: RANGE,
    };
    check_hand_interaction(world, request).ok()?;
    if opening_revision(world, site, actor, letter, origin) != Some(revision) {
        return None;
    }
    let user = bound_owner(world, actor, origin)?.clone();
    let target = world.net_entity(letter)?;
    let tick = world.current_tick();
    let Issuance::Arrived { receipt, .. } = &mut world.get_mut::<Mailbox>(site.map)?.issuance
    else {
        return None;
    };
    receipt.opened = Some(tick);
    send_network_event(
        world,
        EventTarget::Player(user),
        GRAND_MAIL_OPENED,
        NeutralValue::Struct(vec![
            ("letter".into(), NeutralValue::Entity(target)),
            ("text".into(), NeutralValue::str(CONTENT)),
        ]),
    );
    Some(())
}

fn operate(world: &mut World, actor: EntityUid, input: &InputCommandReceived) -> Option<()> {
    if input.state != ButtonState::Down
        || world.current_tick().0.abs_diff(input.client_tick.0) > INPUT_AGE
    {
        return None;
    }
    let origin = input.origin?;
    let map = world.get::<Transform>(actor)?.map_uid()?;
    let site = live_mailbox(world, map)?.site;
    if site.fixture == Fixture::Parcel {
        parcel::observe_native_input(world, site, actor, input);
        if input.function.as_ref() == "ActivateItemInHand" {
            return parcel::open(world, site, actor, origin);
        }
        return None;
    }
    match input.function.as_ref() {
        "Use" if world.entity_by_net(input.target?)? == site.teleporter => {
            receive(world, site, actor, origin)
        }
        "ActivateItemInHand" => {
            let letter = active_hand_item(world, actor).ok()??;
            open(world, site, actor, letter, origin)
        }
        _ => None,
    }
}

struct MailSystem;

impl System for MailSystem {
    fn initialize(&mut self, init: &mut SystemInit<'_>) {
        init.subscribe::<Hands, InputCommandReceived, _>(|world, actor, input| {
            let _ = operate(world, actor, input);
        });
    }
}

pub(crate) fn register(ctx: &mut RegisterContext<'_>) {
    ctx.component(ComponentSpec::<Mailbox>::new("CrucibleGrandMailbox"))
        .system(MailSystem);
    parcel::register(ctx);
}
