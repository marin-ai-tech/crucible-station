use std::collections::BTreeSet;

use crucible_ecs::NetworkPolicy;
use crucible_ext::{ComponentData, ComponentSpec, FieldError, RegisterContext};
use crucible_proto::{FieldDef, FieldType, KindDef, Node, PrototypeSet};

use crate::{
    ACCESS_GROUP_KIND, ACCESS_PROFILE_KIND, ACCESS_TAG_KIND, AccessCredential, AccessDoor,
    AccessReader, DOOR_COMPONENT,
};

const READER_COMPONENT: &str = "CredentialReader";

pub(crate) fn register(ctx: &mut RegisterContext<'_>) {
    let tags = FieldType::List(Box::new(FieldType::Prototype(ACCESS_TAG_KIND.to_owned())));
    ctx.prototype_kind(KindDef::plain(ACCESS_TAG_KIND, Vec::new()))
        .prototype_kind(KindDef::plain(
            ACCESS_GROUP_KIND,
            vec![FieldDef::new("tags", tags.clone())],
        ))
        .prototype_kind(KindDef::plain(
            ACCESS_PROFILE_KIND,
            vec![FieldDef::new(
                "allowed",
                FieldType::List(Box::new(tags.clone())),
            )],
        ))
        .component(
            ComponentSpec::<AccessCredential>::new("AccessCredential")
                .field("tags", tags.clone())
                .from_prototype(|data| {
                    Ok(AccessCredential::new(
                        data.string_list("tags")?.unwrap_or_default(),
                    ))
                }),
        )
        .component(
            ComponentSpec::<AccessReader>::new(READER_COMPONENT)
                .field("allowed", FieldType::List(Box::new(tags)))
                .field("slots", FieldType::List(Box::new(FieldType::String)))
                .from_prototype(reader_from_prototype),
        )
        .component(
            ComponentSpec::<AccessDoor>::new(DOOR_COMPONENT)
                .field("locked", FieldType::Bool)
                .network(NetworkPolicy::AllViewers)
                .from_prototype(|data| {
                    Ok(AccessDoor::closed(data.bool("locked")?.unwrap_or(false)))
                }),
        );
}

pub(crate) fn validate(set: &PrototypeSet) -> Vec<String> {
    let mut diagnostics = Vec::new();
    for profile in set
        .iter_kind(ACCESS_PROFILE_KIND)
        .filter(|profile| !profile.is_abstract)
    {
        if let Err(error) = profile_rules(set, profile) {
            diagnostics.push(format!("{}: {}: {error}", profile.file, profile.id));
        }
    }
    for group in set
        .iter_kind(ACCESS_GROUP_KIND)
        .filter(|group| !group.is_abstract)
    {
        let Some(tags) = group
            .field("tags")
            .and_then(Node::as_seq)
            .filter(|tags| !tags.is_empty())
        else {
            diagnostics.push(format!(
                "{}: {}: access group requires a nonempty tag list",
                group.file, group.id
            ));
            continue;
        };
        let mut distinct = BTreeSet::new();
        for tag in tags {
            let Some(id) = tag.as_str() else {
                diagnostics.push(format!(
                    "{}: {}: access group tag must be an identifier",
                    group.file, group.id
                ));
                continue;
            };
            if !distinct.insert(id) {
                diagnostics.push(format!(
                    "{}: {}: duplicate access group tag {id}",
                    group.file, group.id
                ));
            }
            if set.instantiable(ACCESS_TAG_KIND, id).is_err() {
                diagnostics.push(format!(
                    "{}: {}: unknown or abstract access group tag {id}",
                    group.file, group.id
                ));
            }
        }
    }
    for proto in set.iter_kind("entity").filter(|proto| !proto.is_abstract) {
        if let Some(reader) = proto.component(READER_COMPONENT)
            && let Err(error) =
                reader_from_prototype(&ComponentData::new(READER_COMPONENT, &reader.data))
        {
            diagnostics.push(format!("{}: {}: {error}", proto.file, proto.id));
        }
        if proto.component(DOOR_COMPONENT).is_some() {
            for required in [READER_COMPONENT, "Physics", "Fixtures"] {
                if proto.component(required).is_none() {
                    diagnostics.push(format!(
                        "{}: {}: {DOOR_COMPONENT} requires {required}",
                        proto.file, proto.id
                    ));
                }
            }
        }
    }
    diagnostics
}

pub(crate) fn profile_rules(
    set: &PrototypeSet,
    profile: &crucible_proto::Prototype,
) -> Result<Vec<BTreeSet<String>>, String> {
    let alternatives = profile
        .field("allowed")
        .and_then(Node::as_seq)
        .filter(|rules| !rules.is_empty())
        .ok_or("access profile requires nonempty alternatives")?;
    let mut rules = Vec::with_capacity(alternatives.len());
    for alternative in alternatives {
        let tags = alternative
            .as_seq()
            .filter(|tags| !tags.is_empty())
            .ok_or("access profile alternative must be nonempty")?;
        let mut rule = BTreeSet::new();
        for tag in tags {
            let id = tag
                .as_str()
                .filter(|id| !id.trim().is_empty())
                .ok_or("access profile tag must be an identifier")?;
            if !rule.insert(id.to_owned()) {
                return Err(format!("duplicate access tag {id}"));
            }
            if set.instantiable(ACCESS_TAG_KIND, id).is_err() {
                return Err(format!("unknown access tag {id}"));
            }
        }
        if rules.contains(&rule) {
            return Err("duplicate access profile alternative".into());
        }
        rules.push(rule);
    }
    Ok(rules)
}

fn reader_from_prototype(data: &ComponentData<'_>) -> Result<AccessReader, FieldError> {
    let allowed = data
        .get("allowed")
        .and_then(Node::as_seq)
        .ok_or_else(|| field_error(data, "allowed", "specify a list of allowed sets"))?;
    let mut rules = Vec::with_capacity(allowed.len());
    for rule in allowed {
        let tags = rule.as_seq().ok_or_else(|| {
            field_error(
                data,
                "allowed",
                "an allowed set must be a list of identifiers",
            )
        })?;
        let mut parsed = BTreeSet::new();
        for tag in tags {
            let tag = tag
                .as_str()
                .ok_or_else(|| field_error(data, "allowed", "an access identifier is expected"))?;
            parsed.insert(tag.to_owned());
        }
        rules.push(parsed);
    }
    let slots = data.string_list("slots")?.unwrap_or_default();
    if slots.iter().any(|slot| slot.trim().is_empty()) {
        return Err(field_error(data, "slots", "a slot name cannot be empty"));
    }
    Ok(AccessReader::new(rules, slots))
}

fn field_error(data: &ComponentData<'_>, field: &str, message: &str) -> FieldError {
    FieldError {
        component: data.component().to_owned(),
        field: field.to_owned(),
        pos: data.get(field).map(|node| node.pos),
        message: message.to_owned(),
    }
}
