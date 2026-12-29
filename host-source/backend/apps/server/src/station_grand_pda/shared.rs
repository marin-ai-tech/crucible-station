use crucible_ecs::{EntityUid, System, SystemInit, World};
use crucible_ext::RegisterContext;
use crucible_interaction::{
    ACTION_INTERACT, ActionStage, Hands, InteractionKind, InteractionRequest, active_hand_item,
    check_actor_action, check_hand_interaction,
};
use crucible_items::{Item, equipment_location, equipped_item, move_to_slot};
use crucible_loop::RoundRestartCleanup;
use crucible_map::{
    TileDefinitions, Transform, Vec2, Vector2i, entities_on_tile, get_tile, set_parent_with,
};
use crucible_physics::ecs::Fixtures;
use crucible_players::{NetUserId, Players, SessionStatus};
use crucible_replication::{
    ButtonState, ClientEventReceived, EventTarget, InputCommandReceived, NeutralValue as N,
    send_network_event,
};
use crucible_vitals::{VitalState, Vitals};

use crucible_roles::bound_input_owner as bound_owner;

use super::station_device_input::Origin;
use station_grand_chemistry::{current_round, mount};

const PDA: &str = "CrucibleGrandPda";
const CARTRIDGE: &str = "CrucibleGrandMessagingCartridge";
const SLOT: &str = "messaging-cartridge";
const SEND: &str = "station.pda.send";
const PANEL: &str = "station.pda.panel";
const MESSAGE: &str = "station.pda.message";
const CELLS: [Vector2i; 2] = [Vector2i::new(14, 27), Vector2i::new(14, 29)];

struct Enabled;

#[derive(Clone, Copy, PartialEq, Eq)]
struct Kit {
    pda: EntityUid,
    cartridge: EntityUid,
}

#[derive(Clone, Copy, PartialEq, Eq)]
struct Site {
    round: u32,
    grid: EntityUid,
    kits: [Kit; 2],
}

pub(crate) fn enabled(world: &World) -> bool {
    world.resource::<Enabled>().is_some()
        || std::env::var("CRUCIBLE_STATION_GRAND_PDA_FIXTURE").as_deref() == Ok("1")
}

pub(crate) fn install(world: &mut World, grid: EntityUid, round: u32) -> Result<(), String> {
    install_at(world, grid, round, CELLS)
}

pub(crate) fn install_at(
    world: &mut World,
    grid: EntityUid,
    round: u32,
    cells: [Vector2i; 2],
) -> Result<(), String> {
    let steel = world
        .resource::<TileDefinitions>()
        .and_then(|tiles| tiles.id("FloorSteel"))
        .ok_or("Grand PDA fixture needs FloorSteel")?;
    if world.resource::<Site>().is_some()
        || cells.into_iter().any(|cell| {
            get_tile(world, grid, cell).is_none_or(|tile| tile.type_id != steel)
                || entities_on_tile(world, grid, cell)
                    .into_iter()
                    .any(|entity| world.has::<Fixtures>(entity) || world.has::<Item>(entity))
        })
    {
        return Err("Grand PDA fixture needs two clear Engineering cells".into());
    }
    let mut created = Vec::new();
    let result = (|| {
        let mut kit = |cell: Vector2i| -> Result<Kit, String> {
            let y = cell.y as f32 + 0.5;
            let pda = mount(
                world,
                &mut created,
                grid,
                PDA,
                Vec2::new(cell.x as f32 + 0.3, y),
                false,
            )?;
            let cartridge = mount(
                world,
                &mut created,
                grid,
                CARTRIDGE,
                Vec2::new(cell.x as f32 + 0.7, y),
                false,
            )?;
            Ok(Kit { pda, cartridge })
        };
        Ok(Site {
            round,
            grid,
            kits: [kit(cells[0])?, kit(cells[1])?],
        })
    })();
    match result {
        Ok(site) => {
            world.insert_resource(site);
            Ok(())
        }
        Err(error) => {
            for item in created {
                world.delete(item);
            }
            Err(error)
        }
    }
}

fn current(world: &World) -> Option<Site> {
    let site = *world.resource::<Site>()?;
    (current_round(world)? == site.round && !world.terminating_or_deleted(site.grid))
        .then_some(site)
}

fn holder(world: &World, site: Site, device: EntityUid) -> Option<(EntityUid, &NetUserId)> {
    if !site.kits.iter().any(|kit| kit.pda == device) {
        return None;
    }
    let grip = equipment_location(world, device)?;
    let actor = grip.owner;
    if !world.get::<Hands>(actor)?.slots().contains(&grip.slot)
        || world.get::<Vitals>(actor)?.state() != VitalState::Alive
        || world.get::<Transform>(actor)?.grid_uid() != Some(site.grid)
        || world.get::<Transform>(device)?.parent() != Some(actor)
    {
        return None;
    }
    let players = world.resource::<Players>()?;
    let user = players.user_of(actor)?;
    let session = players.session(user)?;
    (session.status() == SessionStatus::InGame && session.entity() == Some(actor))
        .then_some((actor, user))
}

fn ready(world: &World, site: Site, device: EntityUid) -> bool {
    equipped_item(world, device, SLOT).is_some_and(|item| {
        site.kits.iter().any(|kit| kit.cartridge == item)
            && world.get::<Transform>(item).and_then(Transform::parent) == Some(device)
    })
}

fn insert(
    world: &mut World,
    site: Site,
    actor: EntityUid,
    origin: Origin,
    device: EntityUid,
    cartridge: EntityUid,
) -> Option<()> {
    if equipped_item(world, device, SLOT).is_some()
        || !site.kits.iter().any(|kit| kit.cartridge == cartridge)
    {
        return None;
    }
    let source = equipment_location(world, cartridge)?.clone();
    let request = InteractionRequest {
        actor,
        target: device,
        kind: InteractionKind::Using { used: cartridge },
        range: 2.0,
    };
    check_hand_interaction(world, request).ok()?;
    if current(world) != Some(site)
        || holder(world, site, device) != Some((actor, bound_owner(world, actor, origin)?))
        || active_hand_item(world, actor).ok()? != Some(cartridge)
        || equipment_location(world, cartridge) != Some(&source)
        || world.get::<Transform>(cartridge)?.parent() != Some(actor)
    {
        return None;
    }
    move_to_slot(world, cartridge, Some(&source), device, SLOT).ok()?;
    if set_parent_with(world, cartridge, device, Vec2::ZERO, 0.0).is_err() {
        let installed = equipment_location(world, cartridge).cloned();
        let _ = move_to_slot(
            world,
            cartridge,
            installed.as_ref(),
            source.owner,
            &source.slot,
        );
        return None;
    }
    world.dirty::<Hands>(actor);
    Some(())
}

fn show_panel(world: &mut World, site: Site, device: EntityUid, user: NetUserId) {
    let contacts = site
        .kits
        .iter()
        .filter_map(|kit| {
            let peer = kit.pda;
            if peer == device || !ready(world, site, peer) {
                return None;
            }
            let (_, owner) = holder(world, site, peer)?;
            let name = world.resource::<Players>()?.session(owner)?.name();
            Some(N::Struct(vec![
                ("pda".into(), N::entity(world.net_entity(peer))),
                ("name".into(), N::str(name)),
            ]))
        })
        .collect();
    let panel = N::Struct(vec![
        ("pda".into(), N::entity(world.net_entity(device))),
        ("ready".into(), N::Bool(ready(world, site, device))),
        ("contacts".into(), N::List(contacts)),
    ]);
    send_network_event(world, EventTarget::Player(user), PANEL, panel);
}

fn use_device(world: &mut World, actor: EntityUid, input: &InputCommandReceived) -> Option<()> {
    if input.function.as_ref() != "Use" || input.state != ButtonState::Down {
        return None;
    }
    let site = current(world)?;
    let origin = input.origin?;
    let user = bound_owner(world, actor, origin)?.clone();
    let device = world.entity_by_net(input.target?)?;
    if holder(world, site, device) != Some((actor, &user)) {
        return None;
    }
    match active_hand_item(world, actor).ok()? {
        Some(item) if item != device => insert(world, site, actor, origin, device, item)?,
        _ => check_actor_action(world, actor, ACTION_INTERACT, ActionStage::Start).ok()?,
    }
    if current(world) != Some(site)
        || bound_owner(world, actor, origin) != Some(&user)
        || holder(world, site, device) != Some((actor, &user))
    {
        return None;
    }
    show_panel(world, site, device, user);
    Some(())
}

fn send(world: &mut World, actor: EntityUid, input: &ClientEventReceived) -> Option<()> {
    if input.event.name.as_ref() != SEND {
        return None;
    }
    let origin = input.origin?;
    let value = &input.event.value;
    let (N::Entity(source), N::Entity(destination), N::Str(text)) = (
        value.field("from")?,
        value.field("to")?,
        value.field("text")?,
    ) else {
        return None;
    };
    let text = text.trim();
    if text.is_empty() || text.len() > 160 || text.chars().any(char::is_control) {
        return None;
    }
    check_actor_action(world, actor, ACTION_INTERACT, ActionStage::Start).ok()?;
    let user = bound_owner(world, actor, origin)?;
    let site = current(world)?;
    let from = world.entity_by_net(*source)?;
    let to = world.entity_by_net(*destination)?;
    let (_, recipient) = holder(world, site, to)?;
    if from == to
        || recipient == user
        || holder(world, site, from) != Some((actor, user))
        || !ready(world, site, from)
        || !ready(world, site, to)
    {
        return None;
    }
    let sender = world.resource::<Players>()?.session(user)?.name();
    let envelope = N::Struct(vec![
        ("from".into(), N::Entity(*source)),
        ("to".into(), N::Entity(*destination)),
        ("sender".into(), N::str(sender)),
        ("text".into(), N::str(text)),
    ]);
    let (sender, recipient) = (user.clone(), recipient.clone());
    send_network_event(
        world,
        EventTarget::Player(recipient),
        MESSAGE,
        envelope.clone(),
    );
    send_network_event(world, EventTarget::Player(sender), MESSAGE, envelope);
    Some(())
}

struct GrandPda;

impl System for GrandPda {
    fn initialize(&mut self, init: &mut SystemInit<'_>) {
        init.subscribe::<Hands, InputCommandReceived, _>(|world, actor, input| {
            let _ = use_device(world, actor, input);
        });
        init.subscribe::<Hands, ClientEventReceived, _>(|world, actor, input| {
            let _ = send(world, actor, input);
        });
        init.subscribe_broadcast::<RoundRestartCleanup, _>(|world, event| {
            if let Some(site) = world.resource::<Site>().copied()
                && site.round == event.round
            {
                world.remove_resource::<Site>();
                for kit in site.kits {
                    world.delete(kit.cartridge);
                    world.delete(kit.pda);
                }
            }
        });
    }
}

pub(crate) fn register(ctx: &mut RegisterContext<'_>) {
    ctx.system(GrandPda);
}
