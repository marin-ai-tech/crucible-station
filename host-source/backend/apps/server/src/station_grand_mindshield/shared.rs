use crucible_access::check_worn_access;
use crucible_ecs::{Component, EntityUid, System, SystemInit, World};
use crucible_ext::{ComponentSpec, RegisterContext};
use crucible_interaction::{
    Hands, INTERACTION_FEEDBACK, InteractionKind, InteractionRequest, active_hand_item,
    check_hand_interaction, check_reach,
};
use crucible_items::Item;
use crucible_loop::{CurrentRoundPhase, RoundRestartCleanup};
use crucible_map::{TileDefinitions, Transform, Vec2, Vector2i, entities_on_tile, get_tile};
use crucible_physics::ecs::Fixtures;
use crucible_players::{NetUserId, Players};
use crucible_replication::{
    ButtonState, EventTarget, InputCommandReceived, NeutralValue, send_network_event,
};
use crucible_roles::{
    AdmissionContext, ParticipantAdmitted, PrivateRole, grant_private_role, is_authoritative,
};
use crucible_transport::supply::present;
use crucible_vitals::{VitalState, Vitals};

use crucible_roles::bound_input_owner as bound_owner;

use self::station_grand_chemistry::{current_round, mount};

const CHIEF: &str = "ChiefEngineer";
const ENGINEER: &str = "StationEngineer";
const APPLICATOR: &str = "CrucibleGrandMindShieldApplicator";
#[allow(dead_code)] // The built-in revolution mode also uses the original flash.
pub(crate) const FLASH: &str = "CrucibleGrandRecruitmentFlash";
const APPLICATOR_CELL: Vector2i = Vector2i::new(15, 42);
const FLASH_CELL: Vector2i = Vector2i::new(13, 26);
const RANGE: f32 = 2.0;

const RECRUITER_ID: &str = "Revolutionary recruiter";
pub(crate) const MEMBER_ID: &str = "Revolutionary member";

struct Enabled;

/// Initial Grand crew protection lasts for the life of the actor.
pub struct StationMindShield;
impl Component for StationMindShield {}

pub(crate) fn register_protection(ctx: &mut RegisterContext<'_>) {
    ctx.component(ComponentSpec::<StationMindShield>::new("StationMindShield").persisted(false));
}

/// Command and security start a round of recruitment with a MindShield.
pub(crate) fn is_protected_job(role: &str) -> bool {
    matches!(
        role,
        "Captain"
            | "HeadOfPersonnel"
            | "HeadOfSecurity"
            | "ChiefEngineer"
            | "ChiefMedicalOfficer"
            | "ResearchDirector"
            | "Quartermaster"
            | "SecurityOfficer"
            | "Warden"
            | "Detective"
            | "SecurityCadet"
    )
}

pub(crate) fn apply_initial(world: &mut World, body: EntityUid, role: &str) {
    if !defer_initial(world, role)
        && is_protected_job(role)
        && let Err(error) = world.add_component(body, StationMindShield)
    {
        tracing::warn!(%error, ?body, "could not attach initial MindShield");
    }
}

#[derive(Clone, Copy, Eq, PartialEq)]
struct Site {
    round: u32,
    grid: EntityUid,
    applicator: EntityUid,
    flash: EntityUid,
    chief: Option<EntityUid>,
    recruiter: Option<EntityUid>,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub(crate) enum Revolutionary {
    Recruiter,
    Member,
}

impl Component for Revolutionary {}

pub(crate) enum Recruitment {
    Protected,
    Joined,
}

pub(crate) fn enabled(world: &World) -> bool {
    world.resource::<Enabled>().is_some()
        || std::env::var("CRUCIBLE_STATION_GRAND_MINDSHIELD_FIXTURE").as_deref() == Ok("1")
}

fn defer_initial(world: &World, role: &str) -> bool {
    role == CHIEF
        && world.resource::<Site>().is_some_and(|site| {
            world
                .resource::<CurrentRoundPhase>()
                .is_some_and(|phase| phase.round == site.round)
        })
}

fn center(cell: Vector2i) -> Vec2 {
    Vec2::new(cell.x as f32 + 0.5, cell.y as f32 + 0.5)
}

pub(crate) fn install(world: &mut World, grid: EntityUid, round: u32) -> Result<(), String> {
    let steel = world
        .resource::<TileDefinitions>()
        .and_then(|tiles| tiles.id("FloorSteel"))
        .ok_or("Grand MindShield needs FloorSteel")?;
    for cell in [APPLICATOR_CELL, FLASH_CELL] {
        if get_tile(world, grid, cell).is_none_or(|tile| tile.type_id != steel)
            || entities_on_tile(world, grid, cell)
                .into_iter()
                .any(|entity| world.has::<Fixtures>(entity) || world.has::<Item>(entity))
        {
            return Err(format!(
                "Grand MindShield needs a clear deck tile at {cell:?}"
            ));
        }
    }
    let mut created = Vec::new();
    let result = (|| {
        let applicator = mount(
            world,
            &mut created,
            grid,
            APPLICATOR,
            center(APPLICATOR_CELL),
            false,
        )?;
        let flash = mount(world, &mut created, grid, FLASH, center(FLASH_CELL), false)?;
        present(world, applicator, Some("MindShieldImplanter"), "MindShield applicator")?;
        present(world, flash, Some("ProximitySensor"), "Recruitment flash")?;
        Ok(Site {
            round,
            grid,
            applicator,
            flash,
            chief: None,
            recruiter: None,
        })
    })();
    match result {
        Ok(site) => {
            world.insert_resource(site);
            Ok(())
        }
        Err(error) => {
            for entity in created {
                world.delete(entity);
            }
            Err(error)
        }
    }
}

fn current(world: &World) -> Option<Site> {
    let site = *world.resource::<Site>()?;
    (current_round(world) == Some(site.round) && !world.terminating_or_deleted(site.grid))
        .then_some(site)
}

fn admit(world: &mut World, event: &ParticipantAdmitted) -> Option<()> {
    let site = *world.resource::<Site>()?;
    if event.context.round != site.round {
        return None;
    }
    let actor = event.admission.body;
    match event.admission.public_role.as_deref()? {
        CHIEF if site.chief.is_none() => {
            world.resource_mut::<Site>()?.chief = Some(actor);
        }
        ENGINEER if site.recruiter.is_none() => {
            assign(world, actor, &event.context, Revolutionary::Recruiter)?;
            world.resource_mut::<Site>()?.recruiter = Some(actor);
        }
        _ => return None,
    }
    Some(())
}

pub(crate) fn assign(
    world: &mut World,
    actor: EntityUid,
    context: &AdmissionContext,
    role: Revolutionary,
) -> Option<()> {
    let (id, briefing, objective) = match role {
        Revolutionary::Recruiter => (
            RECRUITER_ID,
            "You are the recruiter in this Grand encounter.",
            "Use the supplied flash to recruit an unprotected crewmember.",
        ),
        Revolutionary::Member => (
            MEMBER_ID,
            "You joined the revolutionary group.",
            "Coordinate with the recruiter.",
        ),
    };
    world.add_component(actor, role).ok()?;
    let assignment = PrivateRole {
        id: id.into(),
        briefing: briefing.into(),
        objectives: vec![objective.into()],
    };
    if grant_private_role(world, context, assignment).is_err() {
        world.remove_component::<Revolutionary>(actor);
        return None;
    }
    Some(())
}

fn live_crew(world: &World, site: Site, actor: EntityUid) -> Option<AdmissionContext> {
    round_crew(world, site.grid, site.round, actor)
}

pub(crate) fn round_crew(
    world: &World,
    grid: EntityUid,
    round: u32,
    actor: EntityUid,
) -> Option<AdmissionContext> {
    if world.get::<Transform>(actor)?.grid_uid() != Some(grid)
        || world.get::<Vitals>(actor)?.state() != VitalState::Alive
    {
        return None;
    }
    let players = world.resource::<Players>()?;
    let user = players.user_of(actor)?;
    let session = players.session(user)?;
    let context = AdmissionContext::capture(world, user, session.connection()).ok()?;
    (context.round == round && is_authoritative(world, &context, actor)).then_some(context)
}

fn apply(
    world: &mut World,
    site: Site,
    medic: EntityUid,
    target: EntityUid,
    medic_user: NetUserId,
) -> Option<()> {
    if site.chief != Some(target) || world.has::<StationMindShield>(target) {
        return None;
    }
    if !check_worn_access(world, medic, site.applicator) {
        tell(
            world,
            medic_user,
            "You need a worn Medical credential to install the MindShield.",
        );
        return None;
    }
    world.add_component(target, StationMindShield).ok()?;
    if !world.queue_delete(site.applicator) {
        world.remove_component::<StationMindShield>(target);
        return None;
    }
    tell(world, medic_user, "MindShield installed.");
    Some(())
}

fn flash(
    world: &mut World,
    site: Site,
    recruiter: EntityUid,
    target: EntityUid,
    recruiter_user: NetUserId,
    target_context: &AdmissionContext,
) -> Option<()> {
    if site.recruiter != Some(recruiter)
        || world.get::<Revolutionary>(recruiter) != Some(&Revolutionary::Recruiter)
    {
        return None;
    }
    recruit(world, target, recruiter_user, target_context)?;
    Some(())
}

pub(crate) fn recruit(
    world: &mut World,
    target: EntityUid,
    recruiter_user: NetUserId,
    target_context: &AdmissionContext,
) -> Option<Recruitment> {
    if world.has::<StationMindShield>(target) {
        tell(
            world,
            recruiter_user,
            "The target's MindShield blocked recruitment.",
        );
        tell(
            world,
            target_context.user.clone(),
            "Your MindShield blocked the flash.",
        );
        return Some(Recruitment::Protected);
    }
    if world.has::<Revolutionary>(target) {
        return None;
    }
    assign(world, target, target_context, Revolutionary::Member)?;
    tell(world, recruiter_user, "The crewmember joined your group.");
    tell(
        world,
        target_context.user.clone(),
        "You joined the revolutionary group.",
    );
    Some(Recruitment::Joined)
}

fn use_tool(world: &mut World, actor: EntityUid, input: &InputCommandReceived) -> Option<()> {
    if input.function.as_ref() != "Use" || input.state != ButtonState::Down {
        return None;
    }
    let origin = input.origin?;
    let user = bound_owner(world, actor, origin)?.clone();
    let site = current(world)?;
    let tool = active_hand_item(world, actor).ok()??;
    if tool != site.applicator && tool != site.flash {
        return None;
    }
    let target = world.entity_by_net(input.target?)?;
    if target == actor {
        return None;
    }
    let request = InteractionRequest {
        actor,
        target,
        kind: InteractionKind::Using { used: tool },
        range: RANGE,
    };
    check_hand_interaction(world, request).ok()?;
    if current(world) != Some(site)
        || bound_owner(world, actor, origin) != Some(&user)
        || active_hand_item(world, actor).ok()? != Some(tool)
        || check_reach(world, request).is_err()
    {
        return None;
    }
    live_crew(world, site, actor)?;
    let target_context = live_crew(world, site, target)?;
    if tool == site.applicator {
        apply(world, site, actor, target, user)
    } else {
        flash(world, site, actor, target, user, &target_context)
    }
}

fn tell(world: &mut World, user: NetUserId, message: &str) {
    send_network_event(
        world,
        EventTarget::Player(user),
        INTERACTION_FEEDBACK,
        NeutralValue::str(message),
    );
}

struct GrandMindShield;

impl System for GrandMindShield {
    fn initialize(&mut self, init: &mut SystemInit<'_>) {
        init.subscribe_broadcast::<ParticipantAdmitted, _>(|world, event| {
            let _ = admit(world, event);
        });
        init.subscribe::<Hands, InputCommandReceived, _>(|world, actor, input| {
            let _ = use_tool(world, actor, input);
        });
        init.subscribe_broadcast::<RoundRestartCleanup, _>(|world, event| {
            if world
                .resource::<Site>()
                .is_some_and(|site| site.round == event.round)
            {
                world.remove_resource::<Site>();
            }
        });
    }
}

pub(crate) fn register(ctx: &mut RegisterContext<'_>) {
    ctx.component(ComponentSpec::<Revolutionary>::new("GrandRevolutionary").persisted(false))
        .system(GrandMindShield);
}
