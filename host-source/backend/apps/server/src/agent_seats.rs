//! Configuration of the closed agent round: preset, agent seats per policy and their identities.
//!
//! The server takes these values from launch configuration (`net/agent/llm-service`, requirement
//! "The closed round preset is set by configuration"). Nothing here knows the setting: the preset is
//! an opaque identifier checked by the rounds module of the active extension, and the placement of
//! seats into jobs is a seam ([`SeatPlacement`]) the extension can replace.

use std::fmt;
use std::fs::File;
use std::io::Read;
use std::path::Path;

use crucible_agent_gateway::service_protocol::MAX_LLM_SEATS;
use crucible_players::NetUserId;
use serde::{Deserialize, Deserializer, Serialize, Serializer};

/// Preset of the M2 acceptance round, used when the configuration names none.
pub(super) const DEFAULT_PRESET: &str = "StationM2Playtest";
pub(super) const DEFAULT_LLM_SEATS: u8 = 1;
pub(super) const DEFAULT_SCRIPTED_SEATS: u8 = 2;
/// Offers per LLM seat in one round in the M2 acceptance profile. `0` removes the limit.
pub(super) const DEFAULT_OFFERS_PER_SEAT: u32 = 3;
/// Closed-round agent cap; each preset still determines its playable role capacity.
pub(super) const MAX_AGENT_SEATS: u8 = 20;
const MAX_CONFIG_BYTES: u64 = 4096;
const MAX_PRESET_BYTES: usize = 64;

const LLM_PREFIX: &str = "agent:llm:";
const SCRIPT_PREFIX: &str = "agent:script:";

/// Decision policy of an agent seat (glossary: "Agent policy"). `replay` reuses the seats of
/// the journal, so it is not a seat policy of its own.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub(super) enum SeatPolicy {
    Llm,
    Scripted,
}

/// One agent seat of the closed round. The number is stable across record and replay.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub(super) struct AgentSeat {
    pub(super) policy: SeatPolicy,
    pub(super) number: u8,
}

impl AgentSeat {
    pub(super) const fn llm(number: u8) -> Self {
        Self {
            policy: SeatPolicy::Llm,
            number,
        }
    }

    /// The `ordinal`-th scripted seat. Number 1 stays free: the M2 profile numbered its three
    /// seats 0 (scripted), 1 (model) and 2 (scripted), and the scripted policy is seeded by it.
    pub(super) const fn scripted(ordinal: u8) -> Self {
        Self {
            policy: SeatPolicy::Scripted,
            number: if ordinal == 0 { 0 } else { ordinal + 1 },
        }
    }

    /// Private session identity. It is not written to the journal.
    pub(super) fn user(self) -> NetUserId {
        NetUserId::new(match self.policy {
            SeatPolicy::Llm => format!("{LLM_PREFIX}{}", self.number),
            SeatPolicy::Scripted => format!("{SCRIPT_PREFIX}{}", self.number),
        })
    }

    pub(super) fn for_user(user: &NetUserId) -> Option<Self> {
        let user = user.as_str();
        let (policy, number) = if let Some(number) = user.strip_prefix(LLM_PREFIX) {
            (SeatPolicy::Llm, number)
        } else {
            (SeatPolicy::Scripted, user.strip_prefix(SCRIPT_PREFIX)?)
        };
        let seat = Self {
            policy,
            number: canonical_number(number)?,
        };
        seat.is_well_formed().then_some(seat)
    }

    fn is_well_formed(self) -> bool {
        match self.policy {
            SeatPolicy::Llm => (1..=MAX_LLM_SEATS).contains(&self.number),
            SeatPolicy::Scripted => self.number != 1 && self.number <= MAX_AGENT_SEATS,
        }
    }

    /// Journal label: `llm_<n>` or `script_<n>`.
    pub(super) fn label(self) -> String {
        match self.policy {
            SeatPolicy::Llm => format!("llm_{}", self.number),
            SeatPolicy::Scripted => format!("script_{}", self.number),
        }
    }

    fn from_label(label: &str) -> Option<Self> {
        let (policy, number) = if let Some(number) = label.strip_prefix("llm_") {
            (SeatPolicy::Llm, number)
        } else {
            (SeatPolicy::Scripted, label.strip_prefix("script_")?)
        };
        let seat = Self {
            policy,
            number: canonical_number(number)?,
        };
        seat.is_well_formed().then_some(seat)
    }
}

fn canonical_number(text: &str) -> Option<u8> {
    let number: u8 = text.parse().ok()?;
    (number.to_string() == text).then_some(number)
}

impl fmt::Display for AgentSeat {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter.write_str(&self.label())
    }
}

impl Serialize for AgentSeat {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        serializer.serialize_str(&self.label())
    }
}

impl<'de> Deserialize<'de> for AgentSeat {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        let label = String::deserialize(deserializer)?;
        Self::from_label(&label).ok_or_else(|| serde::de::Error::custom("unknown agent seat label"))
    }
}

/// Number of agent seats per policy in one round.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub(super) struct SeatLayout {
    pub(super) llm: u8,
    pub(super) scripted: u8,
}

impl SeatLayout {
    pub(super) fn is_valid(self) -> bool {
        self.llm <= MAX_LLM_SEATS
            && self
                .llm
                .checked_add(self.scripted)
                .is_some_and(|total| (1..=MAX_AGENT_SEATS).contains(&total))
    }

    /// Seats in journal order: LLM seats, then scripted seats.
    pub(super) fn seats(self) -> Vec<AgentSeat> {
        (1..=self.llm)
            .map(AgentSeat::llm)
            .chain((0..self.scripted).map(AgentSeat::scripted))
            .collect()
    }

    /// Seats actually created: at most [`MAX_LLM_SEATS`] LLM seats and no more than the service
    /// confirmed for the remaining quota. Every LLM seat left out becomes a scripted seat.
    pub(super) fn effective(requested_llm: u8, scripted: u8, confirmed: Option<u8>) -> Self {
        let llm = requested_llm
            .min(MAX_LLM_SEATS)
            .min(confirmed.unwrap_or(requested_llm));
        Self {
            llm,
            scripted: scripted.saturating_add(requested_llm - llm),
        }
    }
}

/// Launch configuration of the closed agent round.
#[derive(Clone, Debug, PartialEq, Eq, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub(super) struct ClosedRoundConfig {
    /// Round preset registered by the active extension.
    pub(super) preset: String,
    /// Optional simulation seed for a closed recording. Replay uses the journal seed.
    pub(super) seed: Option<u64>,
    /// Requested LLM seats. The round keeps at most three, see [`SeatLayout::effective`].
    pub(super) llm_seats: u8,
    pub(super) scripted_seats: u8,
    /// Optional explicit StationExpanded job requests keyed by one-based LLM seat.
    pub(super) llm_jobs: Vec<LlmJobChoice>,
    /// Offers per LLM seat in one round, `0` without a limit.
    pub(super) offers_per_seat: u32,
    /// Native clients join the same round through the protocol listener.
    pub(super) humans: bool,
    /// LLM seats consent to a hidden role. It takes effect only while the lobby parameter
    /// "LLM players may take hidden roles" is on.
    pub(super) hidden_role_consent: bool,
}

impl Default for ClosedRoundConfig {
    fn default() -> Self {
        Self {
            preset: DEFAULT_PRESET.to_owned(),
            seed: None,
            llm_seats: DEFAULT_LLM_SEATS,
            scripted_seats: DEFAULT_SCRIPTED_SEATS,
            llm_jobs: Vec::new(),
            offers_per_seat: DEFAULT_OFFERS_PER_SEAT,
            humans: false,
            hidden_role_consent: false,
        }
    }
}

/// Values given by individual flags; they override the configuration file.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub(super) struct ClosedRoundOverrides {
    pub(super) preset: Option<String>,
    pub(super) llm_seats: Option<u8>,
    pub(super) scripted_seats: Option<u8>,
    pub(super) offers_per_seat: Option<u32>,
    pub(super) humans: bool,
}

impl ClosedRoundOverrides {
    pub(super) fn is_empty(&self) -> bool {
        self == &Self::default()
    }
}

impl ClosedRoundConfig {
    pub(super) fn load(path: &Path) -> Result<Self, String> {
        let describe = |error: &dyn fmt::Display| format!("{}: {error}", path.display());
        let file = File::open(path).map_err(|error| describe(&error))?;
        let mut text = String::new();
        file.take(MAX_CONFIG_BYTES + 1)
            .read_to_string(&mut text)
            .map_err(|error| describe(&error))?;
        if text.len() as u64 > MAX_CONFIG_BYTES {
            return Err(describe(&"the configuration file is larger than 4 KiB"));
        }
        serde_json::from_str(&text).map_err(|error| describe(&error))
    }

    pub(super) fn resolve(
        file: Option<&Path>,
        overrides: &ClosedRoundOverrides,
    ) -> Result<Self, String> {
        let mut config = file.map(Self::load).transpose()?.unwrap_or_default();
        if let Some(preset) = &overrides.preset {
            config.preset.clone_from(preset);
        }
        if let Some(seats) = overrides.llm_seats {
            config.llm_seats = seats;
        }
        if let Some(seats) = overrides.scripted_seats {
            config.scripted_seats = seats;
        }
        if let Some(offers) = overrides.offers_per_seat {
            config.offers_per_seat = offers;
        }
        config.humans |= overrides.humans;
        config.validate()?;
        Ok(config)
    }

    pub(super) fn validate(&self) -> Result<(), String> {
        if !valid_preset_id(&self.preset) {
            return Err(format!(
                "invalid closed round preset identifier \"{}\"",
                self.preset
            ));
        }
        if !self.llm_jobs.is_empty() && self.preset != "StationExpanded" {
            return Err("explicit LLM jobs require StationExpanded".into());
        }
        let effective_llm = self.llm_seats.min(MAX_LLM_SEATS);
        let mut seen = std::collections::BTreeSet::new();
        if self.llm_jobs.iter().any(|choice| {
            choice.seat == 0
                || choice.seat > effective_llm
                || !seen.insert(choice.seat)
                || !ext_station::llm_crew::valid_llm_job(&choice.job)
        }) {
            return Err("invalid explicit LLM job or seat".into());
        }
        // Requested LLM seats above three are replaced by scripted seats, but the total stays
        // within the closed-round agent cap. The selected preset determines role capacity.
        let total = u16::from(self.llm_seats) + u16::from(self.scripted_seats);
        if !(1..=u16::from(MAX_AGENT_SEATS)).contains(&total) {
            return Err(format!(
                "a closed round needs from 1 to {MAX_AGENT_SEATS} agent seats, got {total}"
            ));
        }
        Ok(())
    }
}

#[derive(Clone, Debug, PartialEq, Eq, Deserialize, serde::Serialize)]
#[serde(deny_unknown_fields)]
pub(super) struct LlmJobChoice {
    pub(super) seat: u8,
    pub(super) job: String,
}

pub(super) fn valid_preset_id(id: &str) -> bool {
    !id.is_empty()
        && id.len() <= MAX_PRESET_BYTES
        && id
            .bytes()
            .all(|byte| byte.is_ascii_alphanumeric() || byte == b'_' || byte == b'-')
}

/// What the lobby shows for an agent seat and which job it asks for.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(super) struct SeatEntry {
    pub(super) name: String,
    /// Job with high priority, or `None` to leave the choice to the round's job assignment.
    pub(super) preferred_job: Option<String>,
}

/// Seam for the active extension: names and job preferences of agent seats in the lobby.
///
/// The M2 profile keeps its lobby preferences. In other Station presets the rounds module of the
/// extension places the seats into vacancies after the humans (llm-crew task 2.4).
pub(super) trait SeatPlacement: Send {
    fn lobby_entry(&self, seat: AgentSeat) -> SeatEntry;
}

/// M2 profile: LLM seats and later scripted seats ask for `Passenger`, the first scripted seat
/// for `Captain`.
pub(super) struct M2Placement;

impl SeatPlacement for M2Placement {
    fn lobby_entry(&self, seat: AgentSeat) -> SeatEntry {
        let (name, job) = match seat.policy {
            SeatPolicy::Llm => ("Agent-Passenger", "Passenger"),
            SeatPolicy::Scripted if seat.number == 0 => ("Scripted-Captain", "Captain"),
            SeatPolicy::Scripted => ("Scripted-Passenger", "Passenger"),
        };
        let first = match seat.policy {
            SeatPolicy::Llm => seat.number == 1,
            SeatPolicy::Scripted => seat.number <= 2,
        };
        SeatEntry {
            name: if first {
                name.to_owned()
            } else {
                format!("{name}-{}", seat.number)
            },
            preferred_job: Some(job.to_owned()),
        }
    }
}

/// Station presets other than the M2 profile: seat names only. At round start the extension
/// gives LLM seats the vacancies after the humans and scripted seats `Passenger`
/// (`ext_station::llm_crew`).
pub(super) struct StationPlacement;

impl SeatPlacement for StationPlacement {
    fn lobby_entry(&self, seat: AgentSeat) -> SeatEntry {
        SeatEntry {
            name: match seat.policy {
                SeatPolicy::Llm => format!("Agent-{}", seat.number),
                SeatPolicy::Scripted => format!("Scripted-{}", seat.number),
            },
            preferred_job: None,
        }
    }
}

/// Placement of the closed round's preset: the M2 profile or the Station vacancies.
pub(super) fn placement_for(preset: &str) -> Box<dyn SeatPlacement> {
    if preset == DEFAULT_PRESET {
        Box::new(M2Placement)
    } else {
        Box::new(StationPlacement)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn explicit_jobs_are_bounded_and_opt_in() {
        let parse = |body: &str| serde_json::from_str::<ClosedRoundConfig>(body).unwrap();
        let good = parse(
            r#"{"preset":"StationExpanded","llm_seats":1,"llm_jobs":[{"seat":1,"job":"CargoTechnician"}]}"#,
        );
        assert!(good.validate().is_ok());
        for input in [
            r#"{"preset":"StationClassic","llm_jobs":[{"seat":1,"job":"CargoTechnician"}]}"#,
            r#"{"preset":"StationExpanded","llm_jobs":[{"seat":1,"job":"Captain"}]}"#,
            r#"{"preset":"StationExpanded","llm_jobs":[{"seat":1,"job":"NotAJob"}]}"#,
            r#"{"preset":"StationExpanded","llm_seats":1,"llm_jobs":[{"seat":2,"job":"CargoTechnician"}]}"#,
            r#"{"preset":"StationExpanded","llm_jobs":[{"seat":1,"job":"CargoTechnician"},{"seat":1,"job":"Janitor"}]}"#,
        ] {
            assert!(
                serde_json::from_str::<ClosedRoundConfig>(input)
                    .unwrap()
                    .validate()
                    .is_err(),
                "{input}"
            );
        }
    }

    #[test]
    fn default_layout_keeps_the_m2_seat_identities() {
        let config = ClosedRoundConfig::resolve(None, &ClosedRoundOverrides::default()).unwrap();
        assert_eq!(config, ClosedRoundConfig::default());
        assert_eq!(config.preset, "StationM2Playtest");
        let layout = SeatLayout::effective(config.llm_seats, config.scripted_seats, None);
        let users: Vec<_> = layout
            .seats()
            .into_iter()
            .map(|seat| seat.user().as_str().to_owned())
            .collect();
        assert_eq!(users, ["agent:llm:1", "agent:script:0", "agent:script:2"]);
        let placement = M2Placement;
        let entries: Vec<_> = layout
            .seats()
            .into_iter()
            .map(|seat| placement.lobby_entry(seat))
            .collect();
        assert_eq!(entries[0].name, "Agent-Passenger");
        assert_eq!(entries[1].preferred_job.as_deref(), Some("Captain"));
        assert_eq!(entries[2].name, "Scripted-Passenger");
    }

    #[test]
    fn seat_identity_round_trips_through_user_and_label() {
        let layout = SeatLayout {
            llm: 3,
            scripted: 5,
        };
        for seat in layout.seats() {
            assert_eq!(AgentSeat::for_user(&seat.user()), Some(seat));
            let json = serde_json::to_string(&seat).unwrap();
            assert_eq!(serde_json::from_str::<AgentSeat>(&json).unwrap(), seat);
            assert!(!json.contains("agent:"));
        }
        for foreign in [
            "agent:llm:4",
            "agent:llm:01",
            "agent:script:1",
            "human",
            "agent:llm:",
        ] {
            assert_eq!(AgentSeat::for_user(&NetUserId::new(foreign)), None);
        }
        assert!(serde_json::from_str::<AgentSeat>("\"llm_9\"").is_err());
    }

    #[test]
    fn twenty_scripted_seats_round_trip_and_exceeding_limit_is_rejected() {
        let layout = SeatLayout {
            llm: 0,
            scripted: 20,
        };
        assert!(layout.is_valid());
        let seats = layout.seats();
        assert_eq!(seats.len(), 20);
        for seat in seats {
            assert_eq!(AgentSeat::for_user(&seat.user()), Some(seat));
            let json = serde_json::to_string(&seat).unwrap();
            assert_eq!(serde_json::from_str::<AgentSeat>(&json).unwrap(), seat);
        }
        assert!(
            !SeatLayout {
                llm: 0,
                scripted: 21
            }
            .is_valid()
        );
        assert!(AgentSeat::for_user(&NetUserId::new("agent:script:21")).is_none());
        let overrides = ClosedRoundOverrides {
            llm_seats: Some(0),
            scripted_seats: Some(20),
            ..Default::default()
        };
        let config = ClosedRoundConfig::resolve(None, &overrides).unwrap();
        assert_eq!(config.scripted_seats, 20);
    }

    #[test]
    fn llm_seats_are_capped_and_replaced_by_scripted_seats() {
        assert_eq!(
            SeatLayout::effective(4, 0, None),
            SeatLayout {
                llm: 3,
                scripted: 1
            }
        );
        assert_eq!(
            SeatLayout::effective(3, 0, Some(1)),
            SeatLayout {
                llm: 1,
                scripted: 2
            }
        );
        assert_eq!(
            SeatLayout::effective(1, 2, Some(3)),
            SeatLayout {
                llm: 1,
                scripted: 2
            }
        );
    }

    #[test]
    fn flags_override_the_file_and_limits_are_checked() {
        let directory = std::env::temp_dir().join(format!(
            "crucible-closed-round-config-{}",
            std::process::id()
        ));
        std::fs::create_dir_all(&directory).unwrap();
        let path = directory.join("round.json");
        std::fs::write(
            &path,
            r#"{"preset":"StationClassic","llm_seats":3,"scripted_seats":6,"offers_per_seat":0}"#,
        )
        .unwrap();
        let from_file = ClosedRoundConfig::resolve(Some(&path), &Default::default()).unwrap();
        assert_eq!(from_file.preset, "StationClassic");
        assert_eq!((from_file.llm_seats, from_file.scripted_seats), (3, 6));
        assert_eq!(from_file.offers_per_seat, 0);
        let overrides = ClosedRoundOverrides {
            preset: Some("StationM2Playtest".into()),
            llm_seats: Some(2),
            humans: true,
            ..Default::default()
        };
        let merged = ClosedRoundConfig::resolve(Some(&path), &overrides).unwrap();
        assert_eq!(merged.preset, "StationM2Playtest");
        assert_eq!((merged.llm_seats, merged.scripted_seats), (2, 6));
        assert!(merged.humans);

        std::fs::write(
            &path,
            r#"{"preset":"StationExpandedCovert","llm_seats":3,"hidden_role_consent":true}"#,
        )
        .unwrap();
        let consent = ClosedRoundConfig::resolve(Some(&path), &Default::default()).unwrap();
        assert!(consent.hidden_role_consent);
        assert!(!ClosedRoundConfig::default().hidden_role_consent);

        std::fs::write(&path, r#"{"preset":"StationClassic","model":"x"}"#).unwrap();
        assert!(ClosedRoundConfig::resolve(Some(&path), &Default::default()).is_err());
        let too_many = ClosedRoundOverrides {
            scripted_seats: Some(MAX_AGENT_SEATS),
            ..Default::default()
        };
        assert!(ClosedRoundConfig::resolve(None, &too_many).is_err());
        let bad_preset = ClosedRoundOverrides {
            preset: Some("../x".into()),
            ..Default::default()
        };
        assert!(
            ClosedRoundConfig::resolve(None, &bad_preset)
                .unwrap_err()
                .contains("../x")
        );
        std::fs::remove_dir_all(&directory).unwrap();
    }
}
