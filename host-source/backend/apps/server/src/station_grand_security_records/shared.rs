use std::collections::{BTreeMap, BTreeSet};

use crucible_access::check_worn_access;
use crucible_ecs::{EntityUid, System, SystemInit, Tick, World};
use crucible_ext::RegisterContext;
use crucible_interaction::{
    Hands, InteractionKind, InteractionRequest, active_hand_item, check_hand_interaction,
    check_reach,
};
use crucible_items::{Item, equipped_item};
use crucible_loop::RoundRestartCleanup;
use crucible_map::{TileDefinitions, Transform, Vec2, Vector2i, entities_on_tile, get_tile};
use crucible_players::{PlayerControlled, Players, SessionStatus};
use crucible_replication::{
    AuthoritativeStaticPhysics, ButtonState, ClientEventReceived, InputCommandReceived,
    InputControl, NeutralValue as N,
};
use crucible_roles::{AdmissionContext, Mind, character_info};
use crucible_transport::supply::present;
use crucible_vitals::{VitalState, Vitals};

use self::station_grand_chemistry::{current_round, mount};
use crucible_roles::bound_input_owner as bound_owner;

use self::station_device_input::Origin;
pub(crate) use view::register_replicated;

pub(crate) const TERMINAL: &str = "CrucibleGrandSecurityRecordsTerminal";
const CELL: Vector2i = Vector2i::new(44, 17);
const CENTER: Vec2 = Vec2::new(44.5, 17.5);
const USE_RANGE: f32 = 2.0;
const PANEL_TICKS: u32 = 900;
const WRITE_EVENT: &str = "station.security-records.write";

#[derive(Clone, Copy, PartialEq, Eq)]
struct Site {
    round: u32,
    grid: EntityUid,
    terminal: EntityUid,
}

#[derive(Clone, Copy, PartialEq, Eq)]
struct Officer {
    origin: Origin,
    card: EntityUid,
    card_revision: u64,
}

struct Window {
    officer: Officer,
    token: u64,
    expires: Tick,
    rows: BTreeSet<u64>,
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum Status {
    Clear,
    Wanted,
}

impl Status {
    fn parse(value: &N) -> Option<Self> {
        match value {
            N::Str(text) if text.as_ref() == "clear" => Some(Self::Clear),
            N::Str(text) if text.as_ref() == "wanted" => Some(Self::Wanted),
            _ => None,
        }
    }

    fn label(self) -> &'static str {
        match self {
            Self::Clear => "clear",
            Self::Wanted => "wanted",
        }
    }
}

struct Record {
    mind: EntityUid,
    status: Status,
    revision: u64,
}

struct Records {
    site: Site,
    next_window: u64,
    entries: BTreeMap<u64, Record>,
    windows: BTreeMap<EntityUid, Window>,
    observers: BTreeSet<EntityUid>,
}

pub(crate) fn install(world: &mut World, grid: EntityUid, round: u32) -> Result<(), String> {
    if world.resource::<Records>().is_some() {
        return Err("Grand security records are already installed".into());
    }
    let steel = world
        .resource::<TileDefinitions>()
        .and_then(|tiles| tiles.id("FloorSteel"))
        .ok_or("Grand security records need FloorSteel")?;
    if get_tile(world, grid, CELL).is_none_or(|tile| tile.type_id != steel)
        || !entities_on_tile(world, grid, CELL).is_empty()
    {
        return Err("Grand security records need a vacant steel deck tile".into());
    }
    let mut created = Vec::new();
    let terminal = mount(world, &mut created, grid, TERMINAL, CENTER, true).and_then(|terminal| {
        present(
            world,
            terminal,
            Some("ComputerCriminalRecords"),
            "criminal records terminal",
        )?;
        world
            .add_component(terminal, AuthoritativeStaticPhysics)
            .map_err(|error| error.to_string())?;
        Ok(terminal)
    });
    let terminal = match terminal {
        Ok(entity) => entity,
        Err(error) => {
            for entity in created {
                world.delete(entity);
            }
            return Err(error);
        }
    };
    world.insert_resource(Records {
        site: Site {
            round,
            grid,
            terminal,
        },
        next_window: 0,
        entries: BTreeMap::new(),
        windows: BTreeMap::new(),
        observers: BTreeSet::new(),
    });
    Ok(())
}

fn current(world: &World) -> Option<Site> {
    let site = world.resource::<Records>()?.site;
    (current_round(world) == Some(site.round)
        && !world.terminating_or_deleted(site.grid)
        && !world.terminating_or_deleted(site.terminal)
        && world.get::<Transform>(site.terminal).is_some_and(|pose| {
            pose.anchored() && pose.parent() == Some(site.grid) && pose.local_position() == CENTER
        }))
    .then_some(site)
}

fn subject(world: &World, site: Site, mind: EntityUid) -> Option<(EntityUid, &str)> {
    let mind = world.get::<Mind>(mind)?;
    let actor = mind.body();
    let players = world.resource::<Players>()?;
    let session = players.session(mind.user())?;
    (mind.round() == site.round
        && mind.public_role().is_some()
        && session.entity() == Some(actor)
        && session.status() == SessionStatus::InGame
        && players.user_of(actor) == Some(mind.user())
        && !world.terminating_or_deleted(actor)
        && world.get::<Transform>(actor)?.grid_uid() == Some(site.grid)
        && world.get::<Vitals>(actor)?.state() != VitalState::Dead)
        .then_some((actor, session.name()))
}

fn officer(world: &World, site: Site, actor: EntityUid, origin: Origin) -> Option<Officer> {
    let (connection, control) = origin;
    let user = bound_owner(world, actor, origin)?;
    if control.round != site.round
        || world.get::<Transform>(actor)?.grid_uid() != Some(site.grid)
        || world.get::<Vitals>(actor)?.state() != VitalState::Alive
        || !check_worn_access(world, actor, site.terminal)
    {
        return None;
    }
    let context = AdmissionContext {
        user: user.clone(),
        connection,
        round: site.round,
    };
    let role = character_info(world, &context, actor).ok()?.job?;
    if !matches!(
        role.as_str(),
        "SecurityOfficer" | "Warden" | "HeadOfSecurity" | "Detective"
    ) {
        return None;
    }
    let card = equipped_item(world, actor, "id")?;
    Some(Officer {
        origin: (
            connection,
            InputControl {
                track_held: false,
                ..control
            },
        ),
        card,
        card_revision: world.get::<Item>(card)?.location_revision(),
    })
}

fn observer(world: &World, site: Site, actor: EntityUid) -> Option<Officer> {
    let user = &world.get::<PlayerControlled>(actor)?.user;
    let session = world.resource::<Players>()?.session(user)?;
    officer(
        world,
        site,
        actor,
        (
            session.connection(),
            InputControl {
                entity: actor,
                generation: session.control_generation(),
                round: site.round,
                track_held: false,
            },
        ),
    )
}

fn interaction(actor: EntityUid, target: EntityUid, range: f32) -> InteractionRequest {
    InteractionRequest {
        actor,
        target,
        kind: InteractionKind::Hand,
        range,
    }
}

fn panel_use(world: &mut World, actor: EntityUid, site: Site, origin: Origin) -> Option<Officer> {
    let original = officer(world, site, actor, origin)?;
    let request = interaction(actor, site.terminal, USE_RANGE);
    check_hand_interaction(world, request).ok()?;
    (current(world) == Some(site)
        && officer(world, site, actor, origin) == Some(original)
        && active_hand_item(world, actor).ok()?.is_none()
        && check_reach(world, request).is_ok()
        && view::clear_path(world, site, actor, site.terminal))
    .then_some(original)
}

fn open(world: &mut World, actor: EntityUid, input: &InputCommandReceived) -> Option<()> {
    if input.function.as_ref() != "Use" || input.state != ButtonState::Down {
        return None;
    }
    let site = current(world)?;
    if world.entity_by_net(input.target?) != Some(site.terminal) {
        return None;
    }
    let officer = panel_use(world, actor, site, input.origin?)?;
    let minds: BTreeSet<_> = world
        .query::<Mind>()
        .into_snapshot()
        .into_iter()
        .filter(|&mind| subject(world, site, mind).is_some())
        .collect();
    let expires = Tick(world.current_tick().0.saturating_add(PANEL_TICKS));
    let records = world.resource_mut::<Records>()?;
    let known: BTreeSet<_> = records.entries.values().map(|row| row.mind).collect();
    for &mind in minds.difference(&known) {
        let id = records
            .entries
            .last_key_value()
            .map_or(0, |(&last, _)| last)
            .checked_add(1)?;
        records.entries.insert(
            id,
            Record {
                mind,
                status: Status::Clear,
                revision: 0,
            },
        );
    }
    records.next_window = records.next_window.checked_add(1)?;
    records.windows.insert(
        actor,
        Window {
            officer,
            token: records.next_window,
            expires,
            rows: records
                .entries
                .iter()
                .filter_map(|(&id, record)| minds.contains(&record.mind).then_some(id))
                .collect(),
        },
    );
    Some(())
}

fn live_window(world: &World, site: Site, actor: EntityUid) -> Option<&Window> {
    let window = world.resource::<Records>()?.windows.get(&actor)?;
    (officer(world, site, actor, window.officer.origin) == Some(window.officer)
        && world.current_tick() < window.expires
        && active_hand_item(world, actor).ok()?.is_none()
        && check_reach(world, interaction(actor, site.terminal, USE_RANGE)).is_ok()
        && view::clear_path(world, site, actor, site.terminal))
    .then_some(window)
}

fn write(world: &mut World, actor: EntityUid, input: &ClientEventReceived) -> Option<()> {
    if input.event.name.as_ref() != WRITE_EVENT {
        return None;
    }
    let origin = input.origin?;
    let site = current(world)?;
    let value = &input.event.value;
    let N::Entity(terminal) = value.field("terminal")? else {
        return None;
    };
    if world.entity_by_net(*terminal) != Some(site.terminal) {
        return None;
    }
    let (N::UInt(token), N::UInt(id), N::UInt(revision)) = (
        value.field("window")?,
        value.field("record")?,
        value.field("revision")?,
    ) else {
        return None;
    };
    let desired = Status::parse(value.field("status")?)?;
    let authority = panel_use(world, actor, site, origin)?;
    let window = live_window(world, site, actor)?;
    if window.officer != authority || window.token != *token || !window.rows.contains(id) {
        return None;
    }
    let row = world.resource::<Records>()?.entries.get(id)?;
    if row.revision != *revision
        || row.status == desired
        || subject(world, site, row.mind).is_none()
    {
        return None;
    }
    let row = world.resource_mut::<Records>()?.entries.get_mut(id)?;
    row.revision = row.revision.checked_add(1)?;
    row.status = desired;
    Some(())
}

struct SecurityRecords;

impl System for SecurityRecords {
    fn initialize(&mut self, init: &mut SystemInit<'_>) {
        init.subscribe::<Hands, InputCommandReceived, _>(|world, actor, input| {
            let _ = open(world, actor, input);
        });
        init.subscribe::<Hands, ClientEventReceived, _>(|world, actor, input| {
            let _ = write(world, actor, input);
        });
        init.subscribe_broadcast::<RoundRestartCleanup, _>(|world, event| {
            if world
                .resource::<Records>()
                .is_some_and(|records| records.site.round == event.round)
            {
                view::cleanup(world);
            }
        });
    }

    fn update(&mut self, world: &mut World, _: f32) {
        view::refresh(world);
    }
}

pub(crate) fn register(ctx: &mut RegisterContext<'_>) {
    view::register(ctx);
    ctx.system(SecurityRecords);
}
