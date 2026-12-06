use crucible_ext::RegisterContext;
use crucible_proto::{FieldDef, FieldType, KindDef, Prototype, PrototypeSet};

use crate::{MessageKind, SpeechMode};

const MODE: &str = "speechMode";
const POLICY: &str = "speechPolicy";
const DEFAULT: &str = "default";
const MAX_CHARACTERS: u32 = 4_096;
const MAX_MESSAGES: u32 = 256;

#[derive(Clone, Copy)]
pub(crate) struct SpeechCatalog {
    say: f64,
    whisper: f64,
    emote: f64,
    pub(crate) max_characters: usize,
    pub(crate) max_messages: usize,
    pub(crate) window_ticks: u32,
}

pub(crate) fn register(ctx: &mut RegisterContext<'_>) {
    ctx.prototype_kind(KindDef::plain(
        MODE,
        vec![FieldDef::new("radius", FieldType::Float)],
    ))
    .prototype_kind(KindDef::plain(
        POLICY,
        vec![
            FieldDef::new("maxCharacters", FieldType::Int),
            FieldDef::new("maxMessages", FieldType::Int),
            FieldDef::new("windowTicks", FieldType::Int),
        ],
    ));
}

impl SpeechCatalog {
    pub(crate) fn has_definitions(set: &PrototypeSet) -> bool {
        [MODE, POLICY]
            .into_iter()
            .any(|kind| set.iter_kind(kind).next().is_some())
    }

    pub(crate) fn read(set: &PrototypeSet) -> Result<Self, String> {
        for mode in set.iter_kind(MODE) {
            if !matches!(mode.id.as_ref(), "Say" | "Whisper" | "Emote") {
                return Err(format!("{MODE}: unknown mode {}", mode.id));
            }
        }
        let say = radius(set, "Say")?;
        let whisper = radius(set, "Whisper")?;
        let emote = radius(set, "Emote")?;
        if whisper >= say {
            return Err(format!(
                "{MODE}: the Whisper radius must be smaller than Say"
            ));
        }
        let policy = set
            .get(POLICY, DEFAULT)
            .ok_or_else(|| format!("{POLICY}: {DEFAULT} is missing"))?;
        if set.iter_kind(POLICY).count() != 1 {
            return Err(format!("{POLICY}: only {DEFAULT} is expected"));
        }
        Ok(Self {
            say,
            whisper,
            emote,
            max_characters: value(policy, "maxCharacters", MAX_CHARACTERS)? as usize,
            max_messages: value(policy, "maxMessages", MAX_MESSAGES)? as usize,
            window_ticks: value(policy, "windowTicks", u32::MAX)?,
        })
    }

    pub(crate) fn local_mode(self, mode: &SpeechMode) -> Option<(MessageKind, f64)> {
        match mode {
            SpeechMode::Say => Some((MessageKind::Say, self.say)),
            SpeechMode::Whisper => Some((MessageKind::Whisper, self.whisper)),
            SpeechMode::Emote => Some((MessageKind::Emote, self.emote)),
            SpeechMode::Channel(_) => None,
        }
    }
}

fn radius(set: &PrototypeSet, id: &str) -> Result<f64, String> {
    set.get(MODE, id)
        .and_then(|prototype| prototype.field("radius"))
        .and_then(|node| node.as_str())
        .and_then(|value| value.parse::<f64>().ok())
        .filter(|radius| radius.is_finite() && *radius >= 0.0 && *radius <= f64::from(f32::MAX))
        .ok_or_else(|| format!("{MODE} {id}: a finite non-negative radius is required"))
}

fn value(prototype: &Prototype, field: &str, maximum: u32) -> Result<u32, String> {
    prototype
        .field(field)
        .and_then(|node| node.as_str())
        .and_then(|value| value.parse::<u32>().ok())
        .filter(|value| (1..=maximum).contains(value))
        .ok_or_else(|| format!("{POLICY} {DEFAULT}: {field} must be within 1..={maximum}"))
}
