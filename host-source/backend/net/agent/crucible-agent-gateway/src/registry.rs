//! Named action forms and translation into ordinary neutral input.

use std::collections::BTreeMap;

use crucible_comms::SpeechMode;
use crucible_ecs::NetEntity;
use crucible_interaction::SELECT_ACTIVE_HAND_EVENT;
use crucible_items::{CLOSE_STORAGE, OPEN_STORAGE_SLOT, STORE_HELD_ITEM, TAKE_STORED_ITEM};
use crucible_replication::{ButtonState, ClientEvent, InputCommand, InputPayload, NeutralValue};
use serde::{Deserialize, Serialize};
use serde_json::Value;

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ActionRequest {
    pub name: String,
    #[serde(default)]
    pub arguments: BTreeMap<String, Value>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum FieldKind {
    Entity,
    Point,
    Ticks,
    Text,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize)]
pub struct ActionField {
    pub name: &'static str,
    pub kind: FieldKind,
    pub required: bool,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize)]
pub struct ActionDefinition {
    pub name: &'static str,
    pub fields: &'static [ActionField],
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ActionReject {
    UnknownAction,
    InvalidArguments,
    TargetUnavailable,
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub enum MoveTarget {
    Entity(NetEntity),
    Position([f32; 2]),
}

#[derive(Clone, Debug, PartialEq)]
pub enum ActionPlan {
    MoveTo(MoveTarget),
    Wait {
        ticks: u16,
    },
    Input(InputPayload),
    Speech {
        mode: SpeechMode,
        text: String,
    },
    /// A catalogue line: the controller's action rules ([`crate::controller::ActionRules`])
    /// fill in the text by the character's profession. Without rules, a rejection.
    Phrase {
        mode: SpeechMode,
        phrase: String,
        room: Option<String>,
    },
    /// A goal that the controller's action rules ([`crate::controller::ActionRules::goal_step`])
    /// execute step by step: each step is ordinary body input or movement
    /// over the cells the rules gave. Without rules, the rejection `unknown_goal`.
    Pursue {
        goal: String,
    },
    /// Extension-owned task with two independently validated observed entities.
    TargetTask {
        target: NetEntity,
        item: NetEntity,
    },
    /// Extension-owned task with one independently validated observed entity.
    SingleTargetTask {
        target: NetEntity,
    },
    /// A goal window button, as for a human: `Use` on the goal opens the window, and on the next tick
    /// the controller sends the event `event` with the field `target_field` and the session context
    /// (`actor`, `connection`, `round`, `source_tick`), like the protocol adapter.
    WindowButton {
        target: NetEntity,
        target_field: &'static str,
        event: &'static str,
    },
}

#[derive(Clone, Debug, PartialEq)]
pub struct ResolvedAction {
    pub plan: ActionPlan,
    /// Checked references. The controller compares them again before queueing the input.
    pub targets: Vec<NetEntity>,
}

#[derive(Clone, Debug, PartialEq)]
enum Argument {
    Entity(NetEntity),
    Point([f32; 2]),
    Ticks(u16),
    Text(String),
}

/// Arguments checked against a registered form.
pub struct ActionArguments(BTreeMap<&'static str, Argument>);

impl ActionArguments {
    pub fn entity(&self, field: &str) -> Option<NetEntity> {
        match self.0.get(field)? {
            Argument::Entity(value) => Some(*value),
            _ => None,
        }
    }

    pub fn point(&self, field: &str) -> Option<[f32; 2]> {
        match self.0.get(field)? {
            Argument::Point(value) => Some(*value),
            _ => None,
        }
    }

    pub fn ticks(&self, field: &str) -> Option<u16> {
        match self.0.get(field)? {
            Argument::Ticks(value) => Some(*value),
            _ => None,
        }
    }

    pub fn text(&self, field: &str) -> Option<&str> {
        match self.0.get(field)? {
            Argument::Text(value) => Some(value),
            _ => None,
        }
    }
}

pub type ActionResolver = fn(&ActionArguments, NetEntity) -> Result<ActionPlan, ActionReject>;

/// The namespace of core actions. An extension does not take it.
pub const CORE_NAMESPACE: &str = "core";

/// One extension action form: the name `<namespace>.<action>`, the fields and the translation into player input.
#[derive(Clone, Copy)]
pub struct ExtensionActionForm {
    pub definition: ActionDefinition,
    pub resolve: ActionResolver,
}

/// The action forms of one extension in its namespace.
///
/// The extension supplies this set to the server; the gateway includes it in the registry only if the extension
/// is active. A decision with a foreign namespace prefix gets the rejection `unknown_action`.
#[derive(Clone, Copy)]
pub struct ExtensionActions {
    /// The namespace is the extension identifier (`station`, `sample`, `testbed`).
    pub namespace: &'static str,
    pub forms: &'static [ExtensionActionForm],
}

/// Why the extension form set is not registered.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum NamespaceError {
    /// The `core` namespace or an invalid namespace name.
    InvalidNamespace(&'static str),
    /// The form name does not start with the namespace prefix or breaks the name and field rules.
    InvalidForm(&'static str),
    /// A form with this name is already in the registry.
    Duplicate(&'static str),
}

struct RegisteredAction {
    definition: ActionDefinition,
    resolve: ActionResolver,
}

#[derive(Default)]
pub struct ActionRegistry(BTreeMap<&'static str, RegisteredAction>);

impl ActionRegistry {
    pub fn core() -> Self {
        let mut registry = Self::default();
        for (name, fields, resolve) in CORE_ACTIONS {
            assert!(registry.register(ActionDefinition { name, fields }, *resolve));
        }
        registry
    }

    /// Registered by trusted server-side extension code. The form name and fields are unique.
    pub fn register(&mut self, definition: ActionDefinition, resolve: ActionResolver) -> bool {
        if !valid_definition(&definition) || self.0.contains_key(definition.name) {
            return false;
        }
        self.0.insert(
            definition.name,
            RegisteredAction {
                definition,
                resolve,
            },
        );
        true
    }

    /// The server registry: core forms and forms of the active extension. Sets of inactive extensions
    /// are skipped, so their actions are rejected as unknown.
    pub fn for_extension(
        active: &str,
        catalogues: &[&ExtensionActions],
    ) -> Result<Self, NamespaceError> {
        let mut registry = Self::core();
        for catalogue in catalogues
            .iter()
            .filter(|catalogue| catalogue.namespace == active)
        {
            registry.register_namespace(catalogue)?;
        }
        Ok(registry)
    }

    /// Registers all forms of the extension namespace or none.
    pub fn register_namespace(&mut self, actions: &ExtensionActions) -> Result<(), NamespaceError> {
        let namespace = actions.namespace;
        if namespace == CORE_NAMESPACE || !valid_segment(namespace) {
            return Err(NamespaceError::InvalidNamespace(namespace));
        }
        for (index, form) in actions.forms.iter().enumerate() {
            let name = form.definition.name;
            let inside = name
                .strip_prefix(namespace)
                .and_then(|rest| rest.strip_prefix('.'))
                .is_some_and(|rest| !rest.is_empty());
            if !inside || !valid_definition(&form.definition) {
                return Err(NamespaceError::InvalidForm(name));
            }
            if self.0.contains_key(name)
                || actions.forms[..index]
                    .iter()
                    .any(|earlier| earlier.definition.name == name)
            {
                return Err(NamespaceError::Duplicate(name));
            }
        }
        for form in actions.forms {
            let registered = self.register(form.definition, form.resolve);
            debug_assert!(registered, "the form was checked before registration");
        }
        Ok(())
    }

    /// Namespaces whose forms are in the registry.
    pub fn namespaces(&self) -> std::collections::BTreeSet<&'static str> {
        self.0
            .keys()
            .filter_map(|name| name.split_once('.').map(|(namespace, _)| namespace))
            .collect()
    }

    pub fn definitions(&self) -> impl Iterator<Item = &ActionDefinition> {
        self.0.values().map(|action| &action.definition)
    }

    /// References to an unknown and a hidden entity get the same rejection.
    pub fn resolve(
        &self,
        request: &ActionRequest,
        controlled: NetEntity,
        can_target: impl Fn(NetEntity) -> bool,
    ) -> Result<ResolvedAction, ActionReject> {
        let action = self
            .0
            .get(request.name.as_str())
            .ok_or(ActionReject::UnknownAction)?;
        let fields = action.definition.fields;
        if request
            .arguments
            .keys()
            .any(|argument| !fields.iter().any(|field| field.name == argument.as_str()))
        {
            return Err(ActionReject::InvalidArguments);
        }
        let mut arguments = BTreeMap::new();
        for field in fields {
            match request.arguments.get(field.name) {
                Some(value) => {
                    let parsed =
                        parse_argument(field.kind, value).ok_or(ActionReject::InvalidArguments)?;
                    arguments.insert(field.name, parsed);
                }
                None if field.required => return Err(ActionReject::InvalidArguments),
                None => {}
            }
        }
        let targets: Vec<_> = arguments
            .values()
            .filter_map(|argument| match argument {
                Argument::Entity(entity) => Some(*entity),
                _ => None,
            })
            .collect();
        if targets.iter().any(|target| !can_target(*target)) {
            return Err(ActionReject::TargetUnavailable);
        }
        let plan = (action.resolve)(&ActionArguments(arguments), controlled)?;
        Ok(ResolvedAction { plan, targets })
    }
}

fn valid_definition(definition: &ActionDefinition) -> bool {
    valid_action_name(definition.name)
        && !definition.fields.iter().enumerate().any(|(index, field)| {
            !valid_segment(field.name)
                || definition.fields[..index]
                    .iter()
                    .any(|earlier| earlier.name == field.name)
        })
}

fn valid_action_name(name: &str) -> bool {
    name.contains('.') && name.split('.').all(valid_segment)
}

fn valid_segment(name: &str) -> bool {
    let mut bytes = name.bytes();
    bytes.next().is_some_and(|first| first.is_ascii_lowercase())
        && bytes.all(|byte| byte.is_ascii_lowercase() || byte.is_ascii_digit() || byte == b'_')
}

fn parse_argument(kind: FieldKind, value: &Value) -> Option<Argument> {
    match kind {
        FieldKind::Entity => {
            let id = u32::try_from(value.as_u64()?).ok()?;
            (id != 0).then(|| Argument::Entity(NetEntity::from_raw(id)))
        }
        FieldKind::Point => {
            let xy: &[Value; 2] = value.as_array()?.as_slice().try_into().ok()?;
            let point = [xy[0].as_f64()? as f32, xy[1].as_f64()? as f32];
            point
                .iter()
                .all(|coordinate| coordinate.is_finite())
                .then_some(Argument::Point(point))
        }
        FieldKind::Ticks => {
            let ticks = u16::try_from(value.as_u64()?).ok()?;
            (ticks > 0).then_some(Argument::Ticks(ticks))
        }
        FieldKind::Text => Some(Argument::Text(value.as_str()?.to_owned())),
    }
}

const fn required(name: &'static str, kind: FieldKind) -> ActionField {
    ActionField {
        name,
        kind,
        required: true,
    }
}

const fn optional(name: &'static str, kind: FieldKind) -> ActionField {
    ActionField {
        name,
        kind,
        required: false,
    }
}

const TARGET: &[ActionField] = &[required("target", FieldKind::Entity)];
const SLOT: &[ActionField] = &[required("slot", FieldKind::Text)];
const CORE_ACTIONS: &[(&str, &[ActionField], ActionResolver)] = &[
    (
        "core.move_to",
        &[
            optional("target", FieldKind::Entity),
            optional("position", FieldKind::Point),
        ],
        move_to,
    ),
    ("core.wait", &[required("ticks", FieldKind::Ticks)], wait),
    ("core.interact", TARGET, use_target),
    ("core.pick_up", TARGET, use_target),
    ("core.drop", &[], |_, _| {
        Ok(ActionPlan::Input(command("Drop", ButtonState::Down, None)))
    }),
    ("core.select_hand", SLOT, select_hand),
    ("core.toggle_storage", SLOT, |args, _| {
        slot_event(OPEN_STORAGE_SLOT, args)
    }),
    ("core.store_held", SLOT, |args, _| {
        slot_event(STORE_HELD_ITEM, args)
    }),
    (
        "core.close_storage",
        &[required("storage", FieldKind::Entity)],
        |args, _| {
            Ok(event(
                CLOSE_STORAGE,
                NeutralValue::Entity(entity(args, "storage")?),
            ))
        },
    ),
    (
        "core.take_stored",
        &[
            required("storage", FieldKind::Entity),
            required("item", FieldKind::Entity),
        ],
        take_stored,
    ),
    (
        "core.say",
        &[
            optional("text", FieldKind::Text),
            optional("phrase", FieldKind::Text),
            optional("room", FieldKind::Text),
            optional("mode", FieldKind::Text),
        ],
        say,
    ),
];

fn move_to(args: &ActionArguments, _: NetEntity) -> Result<ActionPlan, ActionReject> {
    let target = match (args.entity("target"), args.point("position")) {
        (Some(entity), None) => MoveTarget::Entity(entity),
        (None, Some(point)) => MoveTarget::Position(point),
        _ => return Err(ActionReject::InvalidArguments),
    };
    Ok(ActionPlan::MoveTo(target))
}

fn wait(args: &ActionArguments, _: NetEntity) -> Result<ActionPlan, ActionReject> {
    let ticks = args.ticks("ticks").ok_or(ActionReject::InvalidArguments)?;
    Ok(ActionPlan::Wait { ticks })
}

fn use_target(args: &ActionArguments, _: NetEntity) -> Result<ActionPlan, ActionReject> {
    Ok(ActionPlan::Input(command(
        "Use",
        ButtonState::Down,
        Some(entity(args, "target")?),
    )))
}

fn select_hand(args: &ActionArguments, actor: NetEntity) -> Result<ActionPlan, ActionReject> {
    Ok(event(
        SELECT_ACTIVE_HAND_EVENT,
        NeutralValue::Struct(vec![
            ("actor".into(), NeutralValue::Entity(actor)),
            ("slot".into(), NeutralValue::Str(slot(args)?.into())),
        ]),
    ))
}

fn take_stored(args: &ActionArguments, _: NetEntity) -> Result<ActionPlan, ActionReject> {
    Ok(event(
        TAKE_STORED_ITEM,
        NeutralValue::Struct(vec![
            (
                "storage".into(),
                NeutralValue::Entity(entity(args, "storage")?),
            ),
            ("item".into(), NeutralValue::Entity(entity(args, "item")?)),
        ]),
    ))
}

fn slot_event(name: &'static str, args: &ActionArguments) -> Result<ActionPlan, ActionReject> {
    Ok(event(name, NeutralValue::Str(slot(args)?.into())))
}

fn slot(args: &ActionArguments) -> Result<&str, ActionReject> {
    args.text("slot")
        .filter(|slot| !slot.trim().is_empty())
        .ok_or(ActionReject::InvalidArguments)
}

fn entity(args: &ActionArguments, name: &str) -> Result<NetEntity, ActionReject> {
    args.entity(name).ok_or(ActionReject::InvalidArguments)
}

/// Free text (`text`) or a catalogue line (`phrase`, optional room `room`).
fn say(args: &ActionArguments, _: NetEntity) -> Result<ActionPlan, ActionReject> {
    let mode = match args.text("mode").unwrap_or("say") {
        "say" => SpeechMode::Say,
        "whisper" => SpeechMode::Whisper,
        "emote" => SpeechMode::Emote,
        _ => return Err(ActionReject::InvalidArguments),
    };
    match (args.text("text"), args.text("phrase"), args.text("room")) {
        (Some(text), None, None) => Ok(ActionPlan::Speech {
            mode,
            text: text.to_owned(),
        }),
        (None, Some(phrase), room) => phrase_plan(mode, phrase, room),
        _ => Err(ActionReject::InvalidArguments),
    }
}

/// A catalogue line plan: the line and room identifiers without empty values.
pub fn phrase_plan(
    mode: SpeechMode,
    phrase: &str,
    room: Option<&str>,
) -> Result<ActionPlan, ActionReject> {
    let identifier = |value: &str| {
        !value.is_empty()
            && value.len() <= 64
            && value
                .bytes()
                .all(|byte| byte.is_ascii_alphanumeric() || matches!(byte, b'_' | b'-' | b'.'))
    };
    if !identifier(phrase) || room.is_some_and(|room| !identifier(room)) {
        return Err(ActionReject::InvalidArguments);
    }
    Ok(ActionPlan::Phrase {
        mode,
        phrase: phrase.to_owned(),
        room: room.map(str::to_owned),
    })
}

/// A goal execution plan by its identifier: 1 to 64 ASCII characters, letters, digits and `_-.:`
/// (`restore-panel:S3`). Whether the character has such a goal is decided by the controller rules.
pub fn pursue_plan(goal: &str) -> Result<ActionPlan, ActionReject> {
    let valid = !goal.is_empty()
        && goal.len() <= 64
        && goal
            .bytes()
            .all(|byte| byte.is_ascii_alphanumeric() || matches!(byte, b'_' | b'-' | b'.' | b':'));
    if !valid {
        return Err(ActionReject::InvalidArguments);
    }
    Ok(ActionPlan::Pursue {
        goal: goal.to_owned(),
    })
}

pub fn command(
    function: &'static str,
    state: ButtonState,
    target: Option<NetEntity>,
) -> InputPayload {
    InputPayload::Command(InputCommand {
        function: function.into(),
        state,
        coordinates: None,
        target,
    })
}

fn event(name: &'static str, value: NeutralValue) -> ActionPlan {
    ActionPlan::Input(InputPayload::Event(ClientEvent {
        name: name.into(),
        value,
    }))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn registry_rejects_unknown_action_forged_actor_and_unavailable_targets() {
        let registry = ActionRegistry::core();
        let actor = NetEntity::from_raw(1);
        let seen = NetEntity::from_raw(2);
        let visible = |candidate| candidate == seen;
        let mut request = ActionRequest {
            name: "core.run_console".to_owned(),
            arguments: BTreeMap::new(),
        };
        assert_eq!(
            registry.resolve(&request, actor, visible),
            Err(ActionReject::UnknownAction)
        );

        request.name = "core.interact".to_owned();
        request
            .arguments
            .insert("target".to_owned(), Value::from(2));
        request.arguments.insert("actor".to_owned(), Value::from(3));
        assert_eq!(
            registry.resolve(&request, actor, visible),
            Err(ActionReject::InvalidArguments)
        );
        request.arguments.remove("actor");
        for hidden_or_unknown in [3, u32::MAX] {
            request
                .arguments
                .insert("target".to_owned(), Value::from(hidden_or_unknown));
            assert_eq!(
                registry.resolve(&request, actor, visible),
                Err(ActionReject::TargetUnavailable)
            );
        }
        request
            .arguments
            .insert("target".to_owned(), Value::from(2));
        assert_eq!(
            registry.resolve(&request, actor, visible).unwrap().targets,
            [seen]
        );
    }

    #[test]
    fn registry_uses_bound_character_for_active_hand_event() {
        let actor = NetEntity::from_raw(1);
        let request = ActionRequest {
            name: "core.select_hand".to_owned(),
            arguments: BTreeMap::from([("slot".to_owned(), Value::from("left"))]),
        };
        let result = ActionRegistry::core()
            .resolve(&request, actor, |_| false)
            .unwrap();
        let ActionPlan::Input(InputPayload::Event(event)) = result.plan else {
            panic!("the regular hand selection event was expected")
        };
        assert_eq!(event.name.as_ref(), SELECT_ACTIVE_HAND_EVENT);
        assert_eq!(
            event.value.field("actor"),
            Some(&NeutralValue::Entity(actor))
        );
        assert_eq!(event.value.field("slot"), Some(&NeutralValue::str("left")));
    }
}
