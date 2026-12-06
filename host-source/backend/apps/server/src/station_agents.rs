//! The Station for LLM seats: `station.*` actions, reply rules and evacuation console rules, and the persona in
//! the offer.
//!
//! Each action becomes regular player input: `station.call_evacuation` and
//! `station.recall_evacuation` are `Use` on the console and the button of its window, `station.radio` is a message
//! on a headset channel, `station.use_tool` is `Use` on a target with the item in the active hand,
//! `station.pursue_goal` is a profession goal whose steps the Station goal executor turns into the same
//! registry actions and movement along the goal route. The rules
//! ([`StationRules`]) give a typed refusal up front where human input with the same body
//! would do nothing, and for a crew tool also where it would switch off a working panel, and
//! they substitute the catalog reply text by the character's profession.

use std::sync::Arc;

use crucible_agent_gateway::controller::{ActionRules, DecisionRejection, GoalStep, GoalStop};
use crucible_agent_gateway::observation::Observation;
use crucible_agent_gateway::registry::{
    ActionArguments, ActionDefinition, ActionField, ActionPlan, ActionRegistry, ActionReject,
    ActionRequest, ExtensionActionForm, ExtensionActions, FieldKind, command, phrase_plan,
    pursue_plan,
};
use crucible_agent_gateway::service_protocol::{
    ActionDefinitionDto, GoalDto, GoalState, GoalToolDto, HandbookEntryDto, MAX_GOALS,
    MAX_HANDBOOK_ENTRIES, MAX_MAP_RECORDS, MAX_ROUTE_POINTS, MapDoorDto, MapDto, MapPointDto,
    MapRoomDto, PersonaDto, PhraseDto, ToolPlaceDto,
};
use crucible_comms::SpeechMode;
use crucible_ecs::{EntityUid, NetEntity, World};
use crucible_map::Vector2i;
use crucible_replication::{ButtonState, InputPayload};
use ext_station::expanded_goals::{self, GoalBlock, GoalProgress, GoalTool, ToolPlace};
use ext_station::expanded_panel_repair::{RepairStep, RestoreBlock, next_repair_step};
use ext_station::llm_crew::{self, LlmCrewCatalogue};
use serde_json::json;

pub(super) const CALL_EVACUATION: &str = "station.call_evacuation";
pub(super) const RECALL_EVACUATION: &str = "station.recall_evacuation";
pub(super) const RADIO: &str = "station.radio";
pub(super) const USE_TOOL: &str = "station.use_tool";
pub(super) const TREAT_PATIENT: &str = "station.treat_patient";
pub(super) const CLEAN_SPILL: &str = "station.clean_spill";
pub(super) const DELIVER_ITEM: &str = "station.deliver_item";
pub(super) const RELEASE_RESTRAINT: &str = "station.release_restraint";
/// Carry out a whole profession goal: the Station goal executor computes the steps
/// ([`expanded_goals::next_goal_step`]), and the gateway issues them as regular body input.
pub(super) const PURSUE_GOAL: &str = "station.pursue_goal";
/// A common gateway action: "Use" of the active hand on a target.
pub(super) const INTERACT: &str = "core.interact";
const CONSOLE_FIELD: &str = "console";
const CALL_EVENT: &str = "round-console-call";
const RECALL_EVENT: &str = "round-console-recall";
const MAX_CHANNEL_BYTES: usize = 32;

const fn field(name: &'static str, kind: FieldKind, required: bool) -> ActionField {
    ActionField {
        name,
        kind,
        required,
    }
}

const CONSOLE: &[ActionField] = &[field(CONSOLE_FIELD, FieldKind::Entity, true)];

/// Forms of Station actions in the `station` namespace.
pub(super) static STATION_ACTIONS: ExtensionActions = ExtensionActions {
    namespace: ext_station::ID,
    forms: &[
        ExtensionActionForm {
            definition: ActionDefinition {
                name: DELIVER_ITEM,
                fields: &[
                    field("recipient", FieldKind::Entity, true),
                    field("item", FieldKind::Entity, true),
                ],
            },
            resolve: deliver_item,
        },
        ExtensionActionForm {
            definition: ActionDefinition {
                name: CLEAN_SPILL,
                fields: &[
                    field("puddle", FieldKind::Entity, true),
                    field("mop", FieldKind::Entity, true),
                ],
            },
            resolve: clean_spill,
        },
        ExtensionActionForm {
            definition: ActionDefinition {
                name: RELEASE_RESTRAINT,
                fields: &[field("target", FieldKind::Entity, true)],
            },
            resolve: release_restraint,
        },
        ExtensionActionForm {
            definition: ActionDefinition {
                name: TREAT_PATIENT,
                fields: &[
                    field("patient", FieldKind::Entity, true),
                    field("dose", FieldKind::Entity, true),
                ],
            },
            resolve: treat_patient,
        },
        ExtensionActionForm {
            definition: ActionDefinition {
                name: CALL_EVACUATION,
                fields: CONSOLE,
            },
            resolve: call_evacuation,
        },
        ExtensionActionForm {
            definition: ActionDefinition {
                name: RECALL_EVACUATION,
                fields: CONSOLE,
            },
            resolve: recall_evacuation,
        },
        ExtensionActionForm {
            definition: ActionDefinition {
                name: RADIO,
                fields: &[
                    field("channel", FieldKind::Text, true),
                    field("phrase", FieldKind::Text, true),
                    field("room", FieldKind::Text, false),
                ],
            },
            resolve: radio,
        },
        ExtensionActionForm {
            definition: ActionDefinition {
                name: USE_TOOL,
                fields: &[field("target", FieldKind::Entity, true)],
            },
            resolve: use_tool,
        },
        ExtensionActionForm {
            definition: ActionDefinition {
                name: PURSUE_GOAL,
                fields: &[field("goal", FieldKind::Text, true)],
            },
            resolve: pursue_goal,
        },
    ],
};

fn deliver_item(args: &ActionArguments, _: NetEntity) -> Result<ActionPlan, ActionReject> {
    Ok(ActionPlan::TargetTask {
        target: args
            .entity("recipient")
            .ok_or(ActionReject::InvalidArguments)?,
        item: args.entity("item").ok_or(ActionReject::InvalidArguments)?,
    })
}

fn clean_spill(args: &ActionArguments, _: NetEntity) -> Result<ActionPlan, ActionReject> {
    Ok(ActionPlan::TargetTask {
        target: args
            .entity("puddle")
            .ok_or(ActionReject::InvalidArguments)?,
        item: args.entity("mop").ok_or(ActionReject::InvalidArguments)?,
    })
}

fn release_restraint(args: &ActionArguments, _: NetEntity) -> Result<ActionPlan, ActionReject> {
    Ok(ActionPlan::SingleTargetTask {
        target: args
            .entity("target")
            .ok_or(ActionReject::InvalidArguments)?,
    })
}

fn treat_patient(args: &ActionArguments, _: NetEntity) -> Result<ActionPlan, ActionReject> {
    Ok(ActionPlan::TargetTask {
        target: args
            .entity("patient")
            .ok_or(ActionReject::InvalidArguments)?,
        item: args.entity("dose").ok_or(ActionReject::InvalidArguments)?,
    })
}

fn pursue_goal(args: &ActionArguments, _: NetEntity) -> Result<ActionPlan, ActionReject> {
    pursue_plan(args.text("goal").ok_or(ActionReject::InvalidArguments)?)
}

fn console(args: &ActionArguments, event: &'static str) -> Result<ActionPlan, ActionReject> {
    Ok(ActionPlan::WindowButton {
        target: args
            .entity(CONSOLE_FIELD)
            .ok_or(ActionReject::InvalidArguments)?,
        target_field: CONSOLE_FIELD,
        event,
    })
}

fn call_evacuation(args: &ActionArguments, _: NetEntity) -> Result<ActionPlan, ActionReject> {
    console(args, CALL_EVENT)
}

fn recall_evacuation(args: &ActionArguments, _: NetEntity) -> Result<ActionPlan, ActionReject> {
    console(args, RECALL_EVENT)
}

/// A department channel by name, as on a headset; the right to transmit is checked by the comms module.
fn radio(args: &ActionArguments, _: NetEntity) -> Result<ActionPlan, ActionReject> {
    let channel = args
        .text("channel")
        .filter(|channel| {
            !channel.is_empty()
                && channel.len() <= MAX_CHANNEL_BYTES
                && channel.bytes().all(|byte| byte.is_ascii_alphanumeric())
        })
        .ok_or(ActionReject::InvalidArguments)?;
    let phrase = args.text("phrase").ok_or(ActionReject::InvalidArguments)?;
    phrase_plan(
        SpeechMode::Channel(channel.to_owned()),
        phrase,
        args.text("room"),
    )
}

fn use_tool(args: &ActionArguments, _: NetEntity) -> Result<ActionPlan, ActionReject> {
    Ok(ActionPlan::Input(command(
        "Use",
        ButtonState::Down,
        Some(
            args.entity("target")
                .ok_or(ActionReject::InvalidArguments)?,
        ),
    )))
}

/// Rules of a Station LLM seat: replies only from the common catalog and the catalog of the
/// character's profession, and the evacuation console and tool under the same conditions as for a human. One
/// exception: a tool that would switch off a working panel is not given to an LLM seat without the hidden
/// saboteur role (`working_equipment`),
/// so the crew does not cut a sector's power by mistake. Human input bypasses these rules.
pub(super) struct StationRules {
    catalogue: Arc<LlmCrewCatalogue>,
    /// The registry the goal executor builds its steps with: the same action forms as the model has.
    registry: ActionRegistry,
}

impl StationRules {
    pub(super) fn new(catalogue: Arc<LlmCrewCatalogue>) -> Self {
        Self {
            catalogue,
            registry: ActionRegistry::for_extension(ext_station::ID, &[&STATION_ACTIONS])
                .expect("Station action forms were checked when the registry was built"),
        }
    }
}

impl ActionRules for StationRules {
    fn render_phrase(
        &self,
        world: &World,
        actor: EntityUid,
        _mode: &SpeechMode,
        phrase: &str,
        room: Option<&str>,
    ) -> Result<String, DecisionRejection> {
        let job = llm_crew::job_of(world, actor);
        self.catalogue
            .render(job.as_deref(), phrase, room)
            .map_err(|_| DecisionRejection::SpeechRejected)
    }

    fn check(
        &self,
        world: &mut World,
        actor: EntityUid,
        action: &str,
        plan: &ActionPlan,
    ) -> Result<(), DecisionRejection> {
        match (action, plan) {
            (CALL_EVACUATION | RECALL_EVACUATION, ActionPlan::WindowButton { target, .. }) => {
                let permitted = world.entity_by_net(*target).is_some_and(|console| {
                    llm_crew::console_permitted(world, actor, console, action == RECALL_EVACUATION)
                });
                if permitted {
                    Ok(())
                } else {
                    Err(DecisionRejection::AccessDenied)
                }
            }
            (USE_TOOL, _) if !llm_crew::holds_item(world, actor) => {
                Err(DecisionRejection::HandEmpty)
            }
            // core.interact with a tool in hand gives the same Use input as station.use_tool.
            (USE_TOOL | INTERACT, ActionPlan::Input(InputPayload::Command(command)))
                if command
                    .target
                    .and_then(|target| world.entity_by_net(target))
                    .is_some_and(|panel| llm_crew::cuts_working_panel(world, actor, panel))
                    && !llm_crew::has_hidden_role(world, actor) =>
            {
                Err(DecisionRejection::WorkingEquipment)
            }
            _ => Ok(()),
        }
    }

    /// The executor of a Station profession goal: the step [`expanded_goals::next_goal_step`] becomes
    /// an action of the same registry as the model has (`core.toggle_storage`, `core.take_stored`,
    /// `core.select_hand`, `core.store_held`, `station.use_tool`), movement along the authoritative
    /// route, or waiting for the work to end.
    fn goal_step(&self, world: &mut World, actor: EntityUid, goal: &str) -> GoalStep {
        let Some(job) = llm_crew::job_of(world, actor) else {
            return GoalStep::Stop(GoalStop::UnknownGoal);
        };
        let (panel, step) =
            match expanded_goals::next_goal_step(world, actor, &job, &self.catalogue, goal) {
                Ok(GoalProgress::Done) => return GoalStep::Done,
                Ok(GoalProgress::Repair { panel, step }) => (panel, step),
                Err(GoalBlock::UnknownGoal) => return GoalStep::Stop(GoalStop::UnknownGoal),
                Err(GoalBlock::Restore(RestoreBlock::NoTool)) => {
                    return GoalStep::Stop(GoalStop::NoTool);
                }
                Err(GoalBlock::Restore(RestoreBlock::NoRoute)) => {
                    return GoalStep::Stop(GoalStop::NoRoute);
                }
                Err(GoalBlock::Restore(RestoreBlock::AccessDenied)) => {
                    return GoalStep::Stop(GoalStop::AccessDenied);
                }
            };
        match step {
            RepairStep::Working => GoalStep::Wait {
                ticks: REPAIR_WAIT_TICKS,
            },
            RepairStep::Walk { route } => match ext_station::expanded::grid(world) {
                Some(grid) => GoalStep::Walk { grid, route },
                None => GoalStep::Stop(GoalStop::NoRoute),
            },
            step => {
                let world: &World = world;
                let request = world
                    .net_entity(actor)
                    .zip(
                        repair_request(world, panel, &step).map(|(name, arguments)| {
                            ActionRequest {
                                name: name.to_owned(),
                                arguments: serde_json::from_value(arguments).unwrap_or_default(),
                            }
                        }),
                    );
                // The gateway checks the step's targets against the seat's observation, as for a model decision.
                match request.and_then(|(controlled, request)| {
                    self.registry
                        .resolve(&request, controlled, |_| true)
                        .ok()
                        .map(|resolved| (request.name, resolved))
                }) {
                    Some((action, resolved)) => GoalStep::Act { action, resolved },
                    None => GoalStep::Stop(GoalStop::UnknownGoal),
                }
            }
        }
    }

    fn start_named_target_task(
        &self,
        world: &mut World,
        actor: EntityUid,
        action: &str,
        target: NetEntity,
        item: NetEntity,
    ) -> Result<Box<dyn crucible_agent_gateway::controller::TargetTask>, DecisionRejection> {
        if action == DELIVER_ITEM || (cfg!(test) && action == "test.cargo_delivery") {
            return crate::station_cargo::CargoTask::new(world, actor, target, item)
                .map(|task| {
                    Box::new(task) as Box<dyn crucible_agent_gateway::controller::TargetTask>
                })
                .ok_or(DecisionRejection::UnknownGoal);
        }
        if action == CLEAN_SPILL {
            crate::station_janitor::JanitorTask::new(world, actor, target, item)
                .map(|task| {
                    Box::new(task) as Box<dyn crucible_agent_gateway::controller::TargetTask>
                })
                .ok_or(DecisionRejection::UnknownGoal)
        } else if action == TREAT_PATIENT {
            crate::station_medic::MedicTask::new(world, actor, target, item)
                .map(|task| {
                    Box::new(task) as Box<dyn crucible_agent_gateway::controller::TargetTask>
                })
                .ok_or(DecisionRejection::UnknownGoal)
        } else {
            Err(DecisionRejection::UnknownGoal)
        }
    }

    fn start_named_single_target_task(
        &self,
        world: &mut World,
        actor: EntityUid,
        action: &str,
        target: NetEntity,
    ) -> Result<Box<dyn crucible_agent_gateway::controller::TargetTask>, DecisionRejection> {
        if action != RELEASE_RESTRAINT {
            return Err(DecisionRejection::UnknownGoal);
        }
        crate::station_security_agent::ReleaseTask::new(world, actor, target)
            .map(|task| Box::new(task) as Box<dyn crucible_agent_gateway::controller::TargetTask>)
            .ok_or(DecisionRejection::UnknownGoal)
    }
}

/// A registry action for panel repair step `panel`, other than movement and waiting: the name and arguments with
/// network identifiers, as the model sends them.
fn repair_request(
    world: &World,
    panel: EntityUid,
    step: &RepairStep,
) -> Option<(&'static str, serde_json::Value)> {
    let net = |uid| world.net_entity(uid).map(NetEntity::raw);
    Some(match step {
        RepairStep::OpenStorage { slot } => ("core.toggle_storage", json!({ "slot": slot })),
        RepairStep::SelectHand { slot } => ("core.select_hand", json!({ "slot": slot })),
        RepairStep::StoreHeld { slot } => ("core.store_held", json!({ "slot": slot })),
        RepairStep::TakeTool { storage, item } => (
            "core.take_stored",
            json!({ "storage": net(*storage)?, "item": net(*item)? }),
        ),
        RepairStep::UseTool => (USE_TOOL, json!({ "target": net(panel)? })),
        RepairStep::Walk { .. } | RepairStep::Working => return None,
    })
}

/// The seat persona for an offer: role, duties, style, replies, rooms, channels of its own
/// headset and access tags of its own ID. The profession comes from the character's own observation. The hint
/// for the next step (`next_step`, [`repair_hint`]) is appended to the duties.
pub(super) fn persona(
    catalogue: &LlmCrewCatalogue,
    job: Option<&str>,
    channels: Vec<String>,
    access: Vec<String>,
    next_step: Option<&str>,
) -> Option<PersonaDto> {
    let persona = catalogue.persona(job?)?;
    let duties = match next_step {
        Some(step) => format!("{} {step}", persona.duties),
        None => persona.duties.clone(),
    };
    Some(PersonaDto {
        id: persona.id.clone(),
        job: persona.role.clone(),
        duties,
        style: persona.style.clone(),
        phrases: catalogue
            .phrases(persona)
            .map(|phrase| PhraseDto {
                id: phrase.id.clone(),
                text: phrase.text.clone(),
                room: phrase.takes_room(),
            })
            .collect(),
        rooms: llm_crew::rooms().map(str::to_owned).collect(),
        channels,
        access,
    })
}

/// The action reference for the service: the action entries declared in the registry `advertised`,
/// in name order.
pub(super) fn handbook(
    catalogue: &LlmCrewCatalogue,
    advertised: &[ActionDefinitionDto],
) -> Vec<HandbookEntryDto> {
    catalogue
        .handbook()
        .iter()
        .filter(|entry| advertised.iter().any(|action| action.name == entry.action))
        .take(MAX_HANDBOOK_ENTRIES)
        .map(|entry| HandbookEntryDto {
            action: entry.action.clone(),
            does: entry.does.clone(),
            needs: entry.needs.clone(),
            fails: entry.fails.clone(),
        })
        .collect()
}

/// A reference action that is not in the registry: a gateway launch error.
pub(super) fn unknown_handbook_action(
    catalogue: &LlmCrewCatalogue,
    advertised: &[ActionDefinitionDto],
) -> Option<String> {
    catalogue
        .handbook()
        .iter()
        .find(|entry| !advertised.iter().any(|action| action.name == entry.action))
        .map(|entry| {
            format!(
                "{}: action \"{}\" is not advertised",
                entry.id, entry.action
            )
        })
}

/// Goals of the profession of observation character `view` from the authoritative world state with network
/// identifiers. A goal without a network identifier of the panel is not shown. The goal tool
/// carries its place on the character and a prototype from the character's own observation: this is how the model learns of
/// a screwdriver in a closed backpack, while other contents of closed storage do not go into the offer.
/// The goal route is recomputed in every offer from the character's cell; a mutable world is needed
/// only to check access of its doors.
pub(super) fn goals(
    world: &mut World,
    catalogue: &LlmCrewCatalogue,
    view: &Observation,
) -> Vec<GoalDto> {
    let Some(job) = view.own_role.as_ref().and_then(|role| role.job.as_deref()) else {
        return Vec::new();
    };
    let Some(actor) = world.entity_by_net(view.controlled) else {
        return Vec::new();
    };
    let computed = expanded_goals::crew_goals(world, actor, job, catalogue);
    let world: &World = world;
    let net = |uid| world.net_entity(uid).map(NetEntity::raw);
    computed
        .into_iter()
        .filter_map(|goal| {
            Some(GoalDto {
                id: goal.key,
                text: goal.text,
                target: Some(net(goal.target)?),
                cell: Some([goal.cell.x, goal.cell.y]),
                room: goal.room,
                needs: goal.needs,
                tools: goal
                    .tools
                    .iter()
                    .filter_map(|tool| goal_tool(world, view, tool))
                    .collect(),
                route: goal.route.map(|route| {
                    route
                        .iter()
                        .take(MAX_ROUTE_POINTS)
                        .map(|cell| [cell.x, cell.y])
                        .collect()
                }),
                work_ticks: goal.work_ticks,
                state: if goal.working {
                    GoalState::Working
                } else {
                    GoalState::Open
                },
            })
        })
        .take(MAX_GOALS)
        .collect()
}

/// A tool prototype in the offer is no longer than this.
const TOOL_PROTOTYPE_CHARS: usize = 64;

fn goal_tool(world: &World, view: &Observation, tool: &GoalTool) -> Option<GoalToolDto> {
    let net = |uid| world.net_entity(uid).map(NetEntity::raw);
    let item = world.net_entity(tool.item)?;
    let (place, storage) = match tool.place {
        ToolPlace::ActiveHand => (ToolPlaceDto::ActiveHand, None),
        ToolPlace::OtherHand => (ToolPlaceDto::OtherHand, None),
        ToolPlace::Worn => (ToolPlaceDto::Worn, None),
        ToolPlace::Storage { storage, open } => (
            if open {
                ToolPlaceDto::OpenStorage
            } else {
                ToolPlaceDto::ClosedStorage
            },
            Some(net(storage)?),
        ),
    };
    Some(GoalToolDto {
        item: item.raw(),
        prototype: view
            .entities
            .get(&item)
            .and_then(|entity| entity.prototype.as_deref())
            .map(|prototype| prototype.chars().take(TOOL_PROTOTYPE_CHARS).collect()),
        place,
        slot: tool.slot.clone(),
        storage,
    })
}

/// A rough StationExpanded round map for the step plan: rooms with a sector, doors with
/// access, panels.
pub(super) fn plan_map(world: &World) -> Option<MapDto> {
    let map = expanded_goals::plan_map(world)?;
    let cell = |cell: Vector2i| [cell.x, cell.y];
    Some(MapDto {
        version: ext_station::loaded_station_map_version(world)?.into(),
        rooms: map
            .rooms
            .into_iter()
            .take(MAX_MAP_RECORDS)
            .map(|area| MapRoomDto {
                id: area.room,
                sector: area.sector,
                min: cell(area.min),
                max: cell(area.max),
            })
            .collect(),
        doors: map
            .doors
            .into_iter()
            .take(MAX_MAP_RECORDS)
            .map(|door| MapDoorDto {
                cell: cell(door.cell),
                rooms: door.rooms,
                access: door.access,
            })
            .collect(),
        points: map
            .panels
            .into_iter()
            .take(MAX_MAP_RECORDS)
            .map(|(sector, at)| MapPointDto {
                kind: "panel".to_owned(),
                id: sector,
                cell: cell(at),
            })
            .collect(),
    })
}

/// Access tags of the ID that character `body` carries.
pub(super) fn own_access(world: &World, body: EntityUid) -> Vec<String> {
    expanded_goals::own_access(world, body)
}

/// A hint for the next panel repair step for StationEngineer while the round has a de-energized
/// panel. The Station computes the step from the authoritative
/// state ([`next_repair_step`]); here it becomes one ready decision with
/// entity identifiers, as the model sends them. The route point is the farthest cell of the
/// route all of whose cells are already visible in observation `view` or occupied by a visible closed
/// door: the gateway accepts such a point now.
pub(super) fn repair_hint(world: &mut World, view: &Observation) -> Option<String> {
    if view.own_role.as_ref()?.job.as_deref() != Some(ENGINEER) {
        return None;
    }
    let actor = world.entity_by_net(view.controlled)?;
    let repair = next_repair_step(world, actor)?;
    let world: &World = world;
    let panel = world.net_entity(repair.panel)?.raw();
    let (name, arguments) = match &repair.step {
        RepairStep::Walk { route } => {
            let doors = view.closed_doors();
            let cell = route
                .iter()
                .take_while(|cell| {
                    view.tiles.contains_key(&(cell.x, cell.y))
                        || doors.contains_key(&(cell.x, cell.y))
                })
                .last()?;
            (
                "core.move_to",
                json!({ "position": [cell.x as f32 + 0.5, cell.y as f32 + 0.5] }),
            )
        }
        RepairStep::Working => ("core.wait", json!({ "ticks": REPAIR_WAIT_TICKS })),
        step => repair_request(world, repair.panel, step)?,
    };
    // The action name first, as in the service response examples.
    Some(format!(
        "Power is out in sector {} (panel {panel}). {NEXT_STEP}{{\"name\":\"{name}\",\"arguments\":{arguments}}}",
        repair.sector
    ))
}

/// The start of a ready decision in the hint ([`repair_hint`]).
pub(super) const NEXT_STEP: &str = "Next step: ";
const ENGINEER: &str = "StationEngineer";
/// Waiting in the hint while a panel is being restored: 1 s.
const REPAIR_WAIT_TICKS: u16 = 30;

/// Channels the headset of character `body` transmits on.
pub(super) fn transmit_channels(world: &World, body: EntityUid) -> Vec<String> {
    ext_station::headset_channels(world, body)
        .into_iter()
        .filter(|(_, transmit, _)| *transmit)
        .map(|(channel, _, _)| channel)
        .collect()
}

#[cfg(test)]
#[path = "station_agents_tests.rs"]
pub(super) mod tests;
