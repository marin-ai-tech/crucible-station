use std::collections::{BTreeMap, hash_map::DefaultHasher};
use std::hash::{Hash, Hasher};

use crucible_access::check_worn_access;
use crucible_ecs::{EntityUid, System, SystemInit, World};
use crucible_ext::RegisterContext;
use crucible_interaction::{
    Hands, INTERACTION_FEEDBACK, InteractionKind, InteractionRequest, active_hand_item,
    check_hand_interaction, check_reach,
};
use crucible_items::equipped_item;
use crucible_loop::RoundRestartCleanup;
use crucible_map::{TileDefinitions, Transform, Vec2, Vector2i, entities_on_tile, get_tile};
use crucible_players::{NetUserId, Players};
use crucible_replication::{
    ButtonState, EventTarget, InputCommandReceived, NeutralValue, send_network_event,
};

use self::station_grand_chemistry::{current_round, mount};
use crucible_roles::bound_input_owner as bound_owner;

pub(crate) const CASE_PROTOTYPE: &str = "CrucibleGrandSealedCase";
const REFERENCE_PROTOTYPE: &str = "CrucibleGrandReferenceStand";
const ANALYZER_PROTOTYPE: &str = "CrucibleGrandTraceAnalyzer";
const KIT_PROTOTYPE: &str = "CrucibleGrandTraceKit";
const CASE_CELL: Vector2i = Vector2i::new(80, 13);
const REFERENCE_CELL: Vector2i = Vector2i::new(79, 14);
const ANALYZER_CELL: Vector2i = Vector2i::new(80, 14);
const KIT_CELL: Vector2i = Vector2i::new(78, 13);
const LAYOUT: [(&str, Vector2i, bool); 4] = [
    (CASE_PROTOTYPE, CASE_CELL, true),
    (REFERENCE_PROTOTYPE, REFERENCE_CELL, true),
    (ANALYZER_PROTOTYPE, ANALYZER_CELL, true),
    (KIT_PROTOTYPE, KIT_CELL, false),
];
const RANGE: f32 = 2.0;

#[derive(Clone, Copy, Eq, PartialEq)]
struct Workbench {
    round: u32,
    grid: EntityUid,
    case: EntityUid,
    stand: EntityUid,
    analyzer: EntityUid,
    kit: EntityUid,
}

#[derive(Clone, Debug, Eq, PartialEq)]
struct TracePair {
    fingerprint: u64,
    fibre: String,
}

struct Reference {
    traces: TracePair,
    label: String,
}

#[derive(Debug, Eq, PartialEq)]
enum Analysis {
    Incomplete,
    NoMatch,
    Ambiguous,
    Match(EntityUid),
}

struct Investigation {
    workbench: Workbench,
    latent: Option<TracePair>,
    fingerprint: Option<u64>,
    fibre: Option<String>,
    references: BTreeMap<EntityUid, Reference>,
    analysis: Option<Analysis>,
}

impl Investigation {
    fn open_case(&mut self, traces: TracePair) -> String {
        if self.latent.is_some() {
            return "The evidence case is already open.".into();
        }
        self.latent = Some(traces);
        "You break the case seal. The latch retains contact traces.".into()
    }

    fn collect(&mut self) -> String {
        let Some(latent) = &self.latent else {
            return "The sealed case has no contact traces yet.".into();
        };
        if self.fingerprint.is_none() {
            self.fingerprint = Some(latent.fingerprint);
            self.analysis = None;
            return "Fingerprint collected. Use the kit again to collect the fibre.".into();
        }
        if self.fibre.is_none() {
            self.fibre = Some(latent.fibre.clone());
            self.analysis = None;
            return "Fibre collected. Bring the kit to the analyzer.".into();
        }
        "The kit already contains both samples from this case.".into()
    }

    fn record_reference(&mut self, actor: EntityUid, reference: Reference) -> String {
        use std::collections::btree_map::Entry;
        let Entry::Vacant(entry) = self.references.entry(actor) else {
            return "Your reference is already on file for this round.".into();
        };
        entry.insert(reference);
        self.analysis = None;
        "Your comparison samples are on file.".into()
    }

    fn analyze(&mut self) -> String {
        let (result, message) = match (self.fingerprint, self.fibre.as_deref()) {
            (Some(fingerprint), Some(fibre)) => {
                let mut matches = self.references.iter().filter(|(_, reference)| {
                    reference.traces.fingerprint == fingerprint && reference.traces.fibre == fibre
                });
                match (matches.next(), matches.next()) {
                    (None, _) => (
                        Analysis::NoMatch,
                        "No reference matches both traces.".into(),
                    ),
                    (Some((&actor, reference)), None) => (
                        Analysis::Match(actor),
                        format!("Both traces match {}.", reference.label),
                    ),
                    _ => (
                        Analysis::Ambiguous,
                        "Several references match both traces.".into(),
                    ),
                }
            }
            _ => (
                Analysis::Incomplete,
                "The kit needs both a fingerprint and a fibre.".into(),
            ),
        };
        self.analysis = Some(result);
        message
    }
}

fn center(cell: Vector2i) -> Vec2 {
    Vec2::new(cell.x as f32 + 0.5, cell.y as f32 + 0.5)
}

pub(crate) fn install(world: &mut World, grid: EntityUid, round: u32) -> Result<(), String> {
    let steel = world
        .resource::<TileDefinitions>()
        .and_then(|tiles| tiles.id("FloorSteel"))
        .ok_or("Grand forensics needs FloorSteel")?;
    for (_, cell, _) in LAYOUT {
        if get_tile(world, grid, cell).is_none_or(|tile| tile.type_id != steel)
            || !entities_on_tile(world, grid, cell).is_empty()
        {
            return Err(format!(
                "Grand forensics needs a free deck tile at {cell:?}"
            ));
        }
    }
    let mut created = Vec::new();
    let result = (|| {
        for (prototype, cell, anchored) in LAYOUT {
            mount(world, &mut created, grid, prototype, center(cell), anchored)?;
        }
        let [case, stand, analyzer, kit] = created.as_slice() else {
            return Err("Grand forensics workbench has the wrong assembly".to_owned());
        };
        Ok(Workbench {
            round,
            grid,
            case: *case,
            stand: *stand,
            analyzer: *analyzer,
            kit: *kit,
        })
    })();
    match result {
        Ok(workbench) => {
            world.insert_resource(Investigation {
                workbench,
                latent: None,
                fingerprint: None,
                fibre: None,
                references: BTreeMap::new(),
                analysis: None,
            });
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

fn current(world: &World) -> Option<Workbench> {
    let workbench = world.resource::<Investigation>()?.workbench;
    (current_round(world) == Some(workbench.round) && !world.terminating_or_deleted(workbench.grid))
        .then_some(workbench)
}

fn mounted(world: &World, grid: EntityUid, target: EntityUid, cell: Vector2i) -> bool {
    !world.terminating_or_deleted(target)
        && world.get::<Transform>(target).is_some_and(|pose| {
            pose.anchored() && pose.parent() == Some(grid) && pose.local_position() == center(cell)
        })
}

fn trace_pair(world: &World, round: u32, actor: EntityUid) -> Option<TracePair> {
    let garment = equipped_item(world, actor, "back")?;
    let fibre = world.entity_meta(garment)?.prototype()?.to_owned();
    let mut fingerprint = DefaultHasher::new();
    (round, actor).hash(&mut fingerprint);
    Some(TracePair {
        fingerprint: fingerprint.finish(),
        fibre,
    })
}

fn reference(world: &World, round: u32, actor: EntityUid, user: &NetUserId) -> Option<Reference> {
    let label = world
        .resource::<Players>()?
        .session(user)?
        .name()
        .to_owned();
    Some(Reference {
        traces: trace_pair(world, round, actor)?,
        label,
    })
}

fn use_bench(world: &mut World, actor: EntityUid, input: &InputCommandReceived) -> Option<()> {
    if input.function.as_ref() != "Use" || input.state != ButtonState::Down {
        return None;
    }
    let origin = input.origin?;
    let user = bound_owner(world, actor, origin)?.clone();
    let bench = current(world)?;
    let target = world.entity_by_net(input.target?)?;
    let cell = if target == bench.case {
        CASE_CELL
    } else if target == bench.stand {
        REFERENCE_CELL
    } else if target == bench.analyzer {
        ANALYZER_CELL
    } else {
        return None;
    };
    let held = active_hand_item(world, actor).ok()?;
    let using_kit = held == Some(bench.kit) && target != bench.stand;
    if (!using_kit && held.is_some()) || (target == bench.analyzer && !using_kit) {
        return None;
    }
    let request = InteractionRequest {
        actor,
        target,
        kind: held.map_or(InteractionKind::Hand, |used| InteractionKind::Using {
            used,
        }),
        range: RANGE,
    };
    if !mounted(world, bench.grid, target, cell) {
        return None;
    }
    check_hand_interaction(world, request).ok()?;
    if current(world) != Some(bench)
        || bound_owner(world, actor, origin) != Some(&user)
        || active_hand_item(world, actor).ok()? != held
        || !mounted(world, bench.grid, target, cell)
        || check_reach(world, request).is_err()
    {
        return None;
    }
    if using_kit && !check_worn_access(world, actor, target) {
        tell(
            world,
            user,
            "This evidence needs a worn Detective credential.".into(),
        );
        return None;
    }
    let message = if target == bench.stand {
        let sample = reference(world, bench.round, actor, &user)?;
        world
            .resource_mut::<Investigation>()?
            .record_reference(actor, sample)
    } else if target == bench.analyzer {
        world.resource_mut::<Investigation>()?.analyze()
    } else if using_kit {
        world.resource_mut::<Investigation>()?.collect()
    } else {
        let traces = trace_pair(world, bench.round, actor)?;
        world.resource_mut::<Investigation>()?.open_case(traces)
    };
    tell(world, user, message);
    Some(())
}

fn tell(world: &mut World, user: NetUserId, message: String) {
    send_network_event(
        world,
        EventTarget::Player(user),
        INTERACTION_FEEDBACK,
        NeutralValue::str(message),
    );
}

struct GrandForensics;

impl System for GrandForensics {
    fn initialize(&mut self, init: &mut SystemInit<'_>) {
        init.subscribe::<Hands, InputCommandReceived, _>(|world, actor, input| {
            let _ = use_bench(world, actor, input);
        });
        init.subscribe_broadcast::<RoundRestartCleanup, _>(|world, event| {
            if world
                .resource::<Investigation>()
                .is_some_and(|investigation| investigation.workbench.round == event.round)
            {
                world.remove_resource::<Investigation>();
            }
        });
    }
}

pub(crate) fn register(ctx: &mut RegisterContext<'_>) {
    ctx.system(GrandForensics);
}
