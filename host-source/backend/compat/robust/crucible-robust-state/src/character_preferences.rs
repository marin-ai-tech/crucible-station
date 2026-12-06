//! Incoming character profiles and slots for `MsgPreferencesAndSettings` (robust-protocol §15.2, §16).

use std::collections::BTreeMap;

use base64::Engine;
use base64::engine::general_purpose::STANDARD_NO_PAD;
use crucible_players::{CharacterProfile, PlayerProfile, RolePriority};
use crucible_robust_net::NetBuffer;
use crucible_schema::{Codec, Schema, StringTable, WireValue};
use serde_json::{Value, json};

use crate::client_value::BuildError;

pub(crate) const CHARACTER_PROFILE: &str = "Content.Shared.Preferences.HumanoidCharacterProfile";
pub(crate) const MAX_CHARACTER_SLOTS: usize = 30;
const MAX_PROFILE_BYTES: usize = 64 * 1024;
const SLOT: &str = "robust_slot";
const SELECTED_SLOT: &str = "robust_selected_slot";
const LEGACY_ROLES: &str = "robust_legacy_role_preferences";
const ROLES: &str = "role_preferences";
const WIRE: &str = "robust_profile_wire";
const SCHEMA: &str = "robust_profile_schema";

type RolePreferences = BTreeMap<String, RolePriority>;

pub(crate) enum CharacterChange {
    Select(usize),
    Update(usize, CharacterProfile),
}

impl CharacterChange {
    pub(crate) fn read_selection(data: &mut NetBuffer) -> Result<Self, BuildError> {
        let slot = read_slot(data.read_var_i32().map_err(invalid)?)?;
        if data.remaining_bits() != 0 {
            return Err(invalid("extra data after the slot number"));
        }
        Ok(Self::Select(slot))
    }

    pub(crate) fn read_update(schema: &Schema, data: &mut NetBuffer) -> Result<Self, BuildError> {
        let slot = read_slot(data.read_i32().map_err(invalid)?)?;
        let length = usize::try_from(data.read_var_i32().map_err(invalid)?).map_err(invalid)?;
        if length > MAX_PROFILE_BYTES || data.remaining_bits() != length * 8 {
            return Err(invalid("invalid profile length"));
        }
        let bytes = data.read_bytes(length).map_err(invalid)?;
        let root = decode_character(schema, &bytes)?;
        let WireValue::Tagged(_, body) = root else {
            return Err(invalid("no profile body"));
        };
        let WireValue::Fields(fields) = *body else {
            return Err(invalid("no profile fields"));
        };
        // Fields are read in the order of the schema dump.
        let [
            age,
            WireValue::Tagged(_, _),
            _,
            _,
            name,
            _,
            _,
            _,
            species,
            voice,
            _,
            jobs,
            _,
            _,
        ] = fields.as_slice()
        else {
            return Err(invalid("expected a profile with an appearance"));
        };
        let character = CharacterProfile {
            name: required_text(name)?.to_owned(),
            data: json!({
                (SLOT): slot,
                "age": signed(age)?,
                "species": prototype_id(species)?,
                "voice": prototype_id(voice)?,
                (ROLES): read_jobs(jobs)?,
                (WIRE): STANDARD_NO_PAD.encode(bytes),
                (SCHEMA): schema.type_hash(),
            }),
        };
        Ok(Self::Update(slot, character))
    }

    pub(crate) fn apply(
        self,
        profile: &mut PlayerProfile,
        name: &str,
    ) -> Result<usize, BuildError> {
        let selected = selected_slot(profile);
        let (changed_slot, selected) = match self {
            Self::Select(slot) => {
                let slots = character_slots(profile);
                if !(slots.contains_key(&slot) || slots.is_empty() && slot == 0) {
                    return Err(invalid("slot contains no character"));
                }
                (slot, slot)
            }
            Self::Update(slot, character) => {
                if let Some(old) = profile
                    .characters
                    .iter_mut()
                    .enumerate()
                    .find_map(|(index, old)| (character_slot(index, old) == slot).then_some(old))
                {
                    old.name = character.name;
                    match (&mut old.data, character.data) {
                        (Value::Object(old), Value::Object(new)) => old.extend(new),
                        (old, new) => *old = new,
                    }
                } else {
                    if slot != 0 && character_slots(profile).is_empty() {
                        profile.characters.push(CharacterProfile {
                            name: name.to_owned(),
                            data: json!({ (SLOT): 0 }),
                        });
                    }
                    profile.characters.push(character);
                }
                (slot, selected)
            }
        };
        // Old profiles used shared preferences for every character.
        profile
            .settings
            .entry(LEGACY_ROLES)
            .or_insert_with(|| json!(profile.role_preferences));
        profile
            .settings
            .insert(SELECTED_SLOT.to_owned(), json!(selected));
        profile.role_preferences = selected_roles(profile);
        Ok(changed_slot)
    }
}

fn invalid(error: impl std::fmt::Display) -> BuildError {
    BuildError(format!("character profile: {error}"))
}

fn read_slot(slot: i32) -> Result<usize, BuildError> {
    usize::try_from(slot)
        .ok()
        .filter(|&slot| slot < MAX_CHARACTER_SLOTS)
        .ok_or_else(|| invalid("slot outside the allowed range"))
}

fn decode_character(schema: &Schema, bytes: &[u8]) -> Result<WireValue, BuildError> {
    // The adapter negotiates an empty string table, so inline strings are allowed.
    let strings = StringTable::from_payload(&[0]).map_err(invalid)?;
    let root = Codec::with_string_table(schema, &strings)
        .decode_root(bytes)
        .map_err(invalid)?;
    if !matches!(&root, WireValue::Tagged(id, _) if Some(*id) == schema.type_id(CHARACTER_PROFILE))
    {
        return Err(invalid("invalid profile type"));
    }
    Ok(root)
}

fn required_text(value: &WireValue) -> Result<&str, BuildError> {
    let WireValue::Tagged(_, value) = value else {
        return Err(invalid("no string"));
    };
    let WireValue::String {
        tag: 1,
        inline: Some(text),
    } = value.as_ref()
    else {
        return Err(invalid("string is not inline"));
    };
    let WireValue::String {
        inline: Some(bytes),
        ..
    } = text.as_ref()
    else {
        return Err(invalid("empty string"));
    };
    let WireValue::Bytes(bytes) = bytes.as_ref() else {
        return Err(invalid("invalid string"));
    };
    std::str::from_utf8(bytes).map_err(invalid)
}

fn prototype_id(value: &WireValue) -> Result<&str, BuildError> {
    if let WireValue::Fields(fields) = value
        && let [id] = fields.as_slice()
    {
        return required_text(id);
    }
    Err(invalid("invalid prototype ID"))
}

fn signed(value: &WireValue) -> Result<i32, BuildError> {
    let WireValue::Number(raw) = value else {
        return Err(invalid("expected an integer"));
    };
    let raw = u32::try_from(*raw).map_err(invalid)?;
    Ok(((raw >> 1) as i32) ^ -((raw & 1) as i32))
}

fn read_jobs(value: &WireValue) -> Result<RolePreferences, BuildError> {
    if let WireValue::Tagged(_, dict) = value
        && let WireValue::Tagged(_, array) = dict.as_ref()
        && let WireValue::Sequence(Some(pairs)) = array.as_ref()
    {
        let mut jobs = BTreeMap::new();
        for pair in pairs {
            let WireValue::Fields(fields) = pair else {
                return Err(invalid("invalid job priority pair"));
            };
            let [job, priority] = fields.as_slice() else {
                return Err(invalid("invalid job priority pair"));
            };
            let job = prototype_id(job)?.to_owned();
            let priority = match signed(priority)? {
                0 => RolePriority::Never,
                1 => RolePriority::Low,
                2 => RolePriority::Medium,
                3 => RolePriority::High,
                _ => return Err(invalid("unknown job priority")),
            };
            if jobs.insert(job, priority).is_some() {
                return Err(invalid("duplicate job ID"));
            }
        }
        return Ok(jobs);
    }
    Err(invalid("no job priority dictionary"))
}

fn stored_slot(value: &Value) -> Option<usize> {
    usize::try_from(value.as_u64()?)
        .ok()
        .filter(|&slot| slot < MAX_CHARACTER_SLOTS)
}

fn character_slot(index: usize, character: &CharacterProfile) -> usize {
    character
        .data
        .get(SLOT)
        .and_then(stored_slot)
        .unwrap_or(index)
}

pub(crate) fn character_slots(profile: &PlayerProfile) -> BTreeMap<usize, &CharacterProfile> {
    let mut slots = BTreeMap::new();
    for (index, character) in profile.characters.iter().enumerate() {
        let slot = character_slot(index, character);
        if slot < MAX_CHARACTER_SLOTS {
            slots.entry(slot).or_insert(character);
        }
    }
    slots
}

pub(crate) fn selected_slot(profile: &PlayerProfile) -> usize {
    let slots = character_slots(profile);
    profile
        .settings
        .get(SELECTED_SLOT)
        .and_then(stored_slot)
        .filter(|slot| slots.contains_key(slot))
        .or_else(|| slots.keys().next().copied())
        .unwrap_or(0)
}

pub(crate) fn character_roles(
    profile: &PlayerProfile,
    character: Option<&CharacterProfile>,
) -> RolePreferences {
    character
        .and_then(|character| character.data.get(ROLES))
        .or_else(|| profile.settings.get(LEGACY_ROLES))
        .and_then(|roles| serde_json::from_value(roles.clone()).ok())
        .unwrap_or_else(|| profile.role_preferences.clone())
}

pub(crate) fn selected_roles(profile: &PlayerProfile) -> RolePreferences {
    let slots = character_slots(profile);
    character_roles(profile, slots.get(&selected_slot(profile)).copied())
}

pub(crate) fn saved_wire(schema: &Schema, character: &CharacterProfile) -> Option<WireValue> {
    if character.data.get(SCHEMA)?.as_str()? != schema.type_hash() {
        return None;
    }
    let bytes = STANDARD_NO_PAD
        .decode(character.data.get(WIRE)?.as_str()?)
        .ok()?;
    decode_character(schema, &bytes).ok()
}
