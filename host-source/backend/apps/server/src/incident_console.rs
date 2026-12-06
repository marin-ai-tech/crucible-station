//! Server console command `incident <kind> <target>` for field checks: starts the
//! StationExpanded incident early in a running round, for example `incident outage S3`.
//! The command is read only from the server's standard input:
//! clients and LLM seats have no such action. Every run is written to the server log.

use crucible_ecs::World;
use ext_station::expanded_incidents::{IncidentKind, start_incident};

/// The first word of the command.
pub(super) const COMMAND: &str = "incident";
const USAGE: &str =
    "command: incident breach|outage|infestation|spill <target>, for example incident outage S3";

/// Runs a console line `incident ...`: a reply for standard output, or an error.
pub(super) fn run(world: &mut World, command: &str) -> Result<String, String> {
    let mut words = command.split_whitespace();
    let (Some(COMMAND), Some(kind), Some(target), None) =
        (words.next(), words.next(), words.next(), words.next())
    else {
        return Err(USAGE.to_owned());
    };
    let kind = IncidentKind::ALL
        .into_iter()
        .find(|known| known.id() == kind)
        .ok_or_else(|| format!("unknown incident kind \"{kind}\"; {USAGE}"))?;
    let index = start_incident(world, kind, target)?;
    tracing::info!(
        kind = %kind,
        target,
        index,
        tick = world.current_tick().0,
        "incident started from the server console"
    );
    Ok(format!("incident started: {kind} {target}"))
}

#[cfg(test)]
mod tests {
    use ext_station::expanded::sector_powered;
    use ext_station::expanded_incidents::{IncidentState, incidents};

    use super::*;
    use crate::station_agents::tests::{EXPANDED, Stand};

    /// Scenario "Outage of a sector from the server console": the command starts an incident in a running
    /// round; a malformed line, a repeat, and a command outside a round are rejected.
    #[test]
    fn console_starts_an_outage_of_the_named_sector() {
        let mut stand = Stand::new(EXPANDED);
        stand.join("human-engineer", Some("StationEngineer"));
        assert!(run(stand.world(), "incident outage S3").is_err(), "lobby");
        stand.start();
        for wrong in [
            "incident",
            "incident outage",
            "incident outage S3 now",
            "incident flood S3",
            "incidents outage S3",
            "incident outage S9",
        ] {
            assert!(run(stand.world(), wrong).is_err(), "{wrong}");
        }
        assert_eq!(sector_powered(stand.runtime.world(), "S3"), Some(true));
        assert_eq!(
            run(stand.world(), "incident outage S3").as_deref(),
            Ok("incident started: outage S3")
        );
        assert_eq!(sector_powered(stand.runtime.world(), "S3"), Some(false));
        let started = incidents(stand.runtime.world())
            .into_iter()
            .find(|incident| incident.kind == IncidentKind::Outage)
            .expect("outage incident");
        assert_eq!(started.target, "S3");
        assert_eq!(started.state, IncidentState::Active);
        let repeated = run(stand.world(), "incident outage S2").unwrap_err();
        assert!(repeated.contains("outage"), "{repeated}");
    }

    #[test]
    fn only_incident_lines_reach_this_command() {
        for line in ["incident outage S3", "llm allow", "campaign status"] {
            assert!(crate::console_command(line), "{line}");
        }
        for line in ["incidents", "say hello", "", "quit"] {
            assert!(!crate::console_command(line), "{line}");
        }
    }
}
