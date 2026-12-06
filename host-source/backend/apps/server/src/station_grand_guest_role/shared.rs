use crucible_ecs::{EntityUid, System, SystemInit, World};
use crucible_ext::RegisterContext;
use crucible_interaction::{
    INTERACTION_FEEDBACK, InteractionKind, InteractionRequest, check_reach,
};
use crucible_items::Item;
use crucible_loop::RoundRestartCleanup;
use crucible_map::{TileDefinitions, Transform, Vec2, Vector2i, entities_on_tile, get_tile};
use crucible_physics::ecs::Fixtures;
use crucible_replication::{
    ButtonState, EventTarget, InputCommandReceived, NeutralValue, PresentationName,
    PrototypeOverride, send_network_event,
};
use crucible_roles::{
    AdmissionContext, ObserverActions, PrivateRole, bound_input_owner, claim_guest_body,
    temporary_observed_body,
};
use crucible_vitals::{VitalState, Vitals};

const VOLUNTEER: &str = "CrucibleGrandReliefVolunteer";
const VOLUNTEER_NAME: &str = "Emergency response volunteer";
const ARRIVALS_CELL: Vector2i = Vector2i::new(104, 15);

struct Enabled;

#[derive(Clone, Copy)]
struct Site {
    round: u32,
    grid: EntityUid,
    volunteer: EntityUid,
    claimed: bool,
}

fn install_site(
    world: &mut World,
    grid: EntityUid,
    round: u32,
    prepare_actor: impl FnOnce(&mut World, EntityUid),
) -> Result<(), String> {
    let steel = world
        .resource::<TileDefinitions>()
        .and_then(|tiles| tiles.id("FloorSteel"))
        .ok_or("Grand guest role needs FloorSteel")?;
    if world.resource::<Site>().is_some()
        || get_tile(world, grid, ARRIVALS_CELL).is_none_or(|tile| tile.type_id != steel)
        || entities_on_tile(world, grid, ARRIVALS_CELL)
            .into_iter()
            .any(|entity| world.has::<Fixtures>(entity) || world.has::<Item>(entity))
    {
        return Err("Grand guest role requires the clear Arrivals cell".into());
    }

    let mut created = Vec::new();
    let result = (|| {
        let volunteer = mount(
            world,
            &mut created,
            grid,
            VOLUNTEER,
            Vec2::new(104.5, 15.5),
            false,
        )?;
        world
            .add_component(volunteer, PrototypeOverride(Some("MobHuman".into())))
            .map_err(|error| format!("Grand guest model: {error:?}"))?;
        world
            .add_component(volunteer, PresentationName(VOLUNTEER_NAME.into()))
            .map_err(|error| format!("Grand guest name: {error:?}"))?;
        if !world
            .get::<Vitals>(volunteer)
            .is_some_and(|vitals| vitals.state() == VitalState::Alive)
        {
            return Err("Grand guest role needs a living volunteer".into());
        }
        prepare_actor(world, volunteer);
        Ok(Site {
            round,
            grid,
            volunteer,
            claimed: false,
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

fn claim(world: &mut World, observer: EntityUid, input: &InputCommandReceived) -> Option<()> {
    if input.function.as_ref() != "Use" || input.state != ButtonState::Down {
        return None;
    }
    let site = *world.resource::<Site>()?;
    let guest = world.entity_by_net(input.target?)?;
    if site.claimed || site.volunteer != guest || current_round(world)? != site.round {
        return None;
    }
    let origin = input.origin?;
    let user = bound_input_owner(world, observer, origin)?;
    let owner = AdmissionContext::capture(world, user, origin.0).ok()?;
    let original = temporary_observed_body(world, &owner, observer)?;
    if world.get::<Vitals>(original)?.state() != VitalState::Dead
        || world.get::<Vitals>(guest)?.state() != VitalState::Alive
        || world.get::<Transform>(observer)?.grid_uid() != Some(site.grid)
        || world.get::<Transform>(guest)?.grid_uid() != Some(site.grid)
    {
        return None;
    }
    check_reach(
        world,
        InteractionRequest {
            actor: observer,
            target: guest,
            kind: InteractionKind::Hand,
            range: 2.0,
        },
    )
    .ok()?;
    let assignment = PrivateRole {
        id: VOLUNTEER_NAME.into(),
        briefing: "Help the arrivals crew receive and direct passengers.".into(),
        objectives: Vec::new(),
    };
    claim_guest_body(world, &owner, original, guest, assignment).ok()?;
    release_medical_observation(world, original);
    world.resource_mut::<Site>()?.claimed = true;
    send_network_event(
        world,
        EventTarget::Player(owner.user),
        INTERACTION_FEEDBACK,
        NeutralValue::str("You joined the emergency response as a relief volunteer."),
    );
    Some(())
}

struct GrandGuestRole;

impl System for GrandGuestRole {
    fn initialize(&mut self, init: &mut SystemInit<'_>) {
        init.subscribe::<ObserverActions, InputCommandReceived, _>(|world, observer, input| {
            let _ = claim(world, observer, input);
        });
        init.subscribe_broadcast::<RoundRestartCleanup, _>(|world, event| {
            if let Some(site) = world.resource::<Site>().copied()
                && site.round == event.round
            {
                world.remove_resource::<Site>();
                world.delete(site.volunteer);
            }
        });
    }
}

pub(crate) fn register(ctx: &mut RegisterContext<'_>) {
    ctx.system(GrandGuestRole);
}
