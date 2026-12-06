//! The `station.crew.CrewTask` 1.0 message for CWP peers of the Station's own client:
//! the current task of the controlled character is the duty of its profession,
//! or the task of a started incident that the profession is responsible for.
//!
//! The duty catalog is read when the server of the Station extension starts: a profession without a duty
//! stops the launch. Active incidents are counted once per tick, and the task choice of each peer is a
//! comparison of the key and arguments; the text is built and sent only when they change. The profession
//! is taken from the owner's briefing, so a hidden role does not change the task: an antagonist gets
//! the task of the cover profession.

use crucible_cwp_state::station_crew::CrewTaskRecord;
use crucible_ecs::World;

/// The task choice for a character: a localization key and arguments. An equal choice is not sent again.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct CrewTaskChoice {
    key: String,
    args: Vec<(String, String)>,
}

/// The duty catalog and the active incidents of the current tick.
pub(crate) struct CrewTasks {
    #[cfg(feature = "builtin-station")]
    catalogue: ext_station::crew_duties::CrewDutyCatalogue,
    #[cfg(feature = "builtin-station")]
    active: Vec<ext_station::crew_duties::ActiveIncident>,
}

impl CrewTasks {
    /// The catalog of the Station extension; other extensions have no crew tasks. A data error
    /// stops the launch.
    pub(crate) fn load(world: &World, extension: &str) -> Result<Option<Self>, String> {
        #[cfg(feature = "builtin-station")]
        if extension == ext_station::ID {
            let catalogue = ext_station::crew_duties::CrewDutyCatalogue::from_world(world)
                .map_err(|error| format!("Station crew duties: {error}"))?;
            return Ok(Some(Self {
                catalogue,
                active: Vec::new(),
            }));
        }
        let _ = (world, extension);
        Ok(None)
    }

    /// Updates the active incidents; once per tick, before tasks are chosen.
    pub(crate) fn refresh(&mut self, world: &World) {
        #[cfg(feature = "builtin-station")]
        {
            self.active = ext_station::crew_duties::active_incidents(world);
        }
        let _ = world;
    }

    /// A new task for profession `job` if it differs from `last`: the choice and a record to send.
    /// `None` means the task did not change or the profession has no duty.
    #[cfg(feature = "builtin-station")]
    pub(crate) fn update(
        &self,
        job: &str,
        last: Option<&CrewTaskChoice>,
    ) -> Option<(CrewTaskChoice, CrewTaskRecord)> {
        use crucible_cwp_state::station_crew::CrewTaskSource;
        use ext_station::crew_duties::TaskSource;

        let (key, args) = self.catalogue.current_key(job, &self.active)?;
        let choice = CrewTaskChoice {
            key: key.localization_key(),
            args,
        };
        if last == Some(&choice) {
            return None;
        }
        let task = self.catalogue.render(key, choice.args.clone());
        let record = CrewTaskRecord {
            source: match task.source {
                TaskSource::Duty => CrewTaskSource::Duty,
                TaskSource::Incident => CrewTaskSource::Incident,
            },
            args: task.args_text(),
            steps: task.steps_text(),
            objective: task.objective,
            key: task.key,
        };
        Some((choice, record))
    }

    /// Without the Station extension there are no crew tasks.
    #[cfg(not(feature = "builtin-station"))]
    pub(crate) fn update(
        &self,
        job: &str,
        last: Option<&CrewTaskChoice>,
    ) -> Option<(CrewTaskChoice, CrewTaskRecord)> {
        let _ = (job, last);
        None
    }
}

#[cfg(all(test, feature = "builtin-station"))]
mod tests {
    use crucible_cwp::message::MessageCodec;
    use crucible_cwp_state::station_crew::{CREW_TASK, CrewTaskSource};
    use crucible_cwp_state::station_hud::endpoint_schema;
    use crucible_players::{NetUserId, Players};
    use ext_station::expanded::set_sector_powered;

    use super::*;
    use crate::station_agents::tests::{EXPANDED, Stand};

    fn job(stand: &Stand, user: &NetUserId) -> String {
        let connection = stand
            .runtime
            .world()
            .resource::<Players>()
            .unwrap()
            .session(user)
            .unwrap()
            .connection();
        crate::cwp_hud::briefing(stand.runtime.world(), user, connection)
            .unwrap()
            .job
    }

    /// Scenario "An incident task on top of a duty" on the CWP server: the engineer gets a duty;
    /// when a sector is switched off from the server console, a task with a target; after the panel is restored,
    /// the duty again; the passenger keeps the duty throughout, and nothing is sent twice.
    #[test]
    fn cwp_crew_task_follows_the_outage_and_returns_to_the_duty() {
        let mut stand = Stand::new(EXPANDED);
        let engineer = stand.join("crew-engineer", Some("StationEngineer"));
        let passenger = stand.join("crew-passenger", Some("Passenger"));
        stand.start();
        let mut crew = CrewTasks::load(stand.runtime.world(), ext_station::ID)
            .unwrap()
            .expect("the Station catalog");
        assert!(
            CrewTasks::load(stand.runtime.world(), "other-extension")
                .unwrap()
                .is_none()
        );
        let (schema, ids) = endpoint_schema(false).unwrap();
        let messages = MessageCodec::new(&schema, &ids, 4096, 4096).unwrap();
        let wire = |record: &CrewTaskRecord| {
            let encoded = messages.encode(CREW_TASK, &record.values()).unwrap();
            let decoded = messages.decode(encoded.channel, &encoded.payload).unwrap();
            CrewTaskRecord::decode(&decoded.values).unwrap()
        };
        let (engineer_job, passenger_job) = (job(&stand, &engineer), job(&stand, &passenger));
        assert_eq!(
            (engineer_job.as_str(), passenger_job.as_str()),
            ("StationEngineer", "Passenger")
        );

        crew.refresh(stand.runtime.world());
        let (engineer_duty, record) = crew.update(&engineer_job, None).unwrap();
        let record = wire(&record);
        assert_eq!(
            (
                record.source,
                record.key.as_str(),
                record.args.as_str(),
                record.objective.as_str()
            ),
            (
                CrewTaskSource::Duty,
                "duty-StationEngineer",
                "",
                "Keep power and hull intact"
            )
        );
        assert_eq!(
            record.steps,
            "Check the sector panels\nPatch any hull breach with steel sheets"
        );
        let (passenger_duty, record) = crew.update(&passenger_job, None).unwrap();
        assert_eq!(record.key, "duty-Passenger");
        assert_eq!(crew.update(&engineer_job, Some(&engineer_duty)), None);

        assert_eq!(
            crate::incident_console::run(stand.world(), "incident outage S2").as_deref(),
            Ok("incident started: outage S2")
        );
        crew.refresh(stand.runtime.world());
        let (outage, record) = crew.update(&engineer_job, Some(&engineer_duty)).unwrap();
        let record = wire(&record);
        assert_eq!(
            (record.source, record.key.as_str(), record.args.as_str()),
            (
                CrewTaskSource::Incident,
                "task-outage",
                "target=sector S2 (engineering)\ntarget_id=S2"
            )
        );
        assert_eq!(record.objective, "Restore power in sector S2 (engineering)");
        assert_eq!(
            record.steps.lines().collect::<Vec<_>>(),
            [
                "Take a screwdriver",
                "Go to the power panel of sector S2 (engineering)",
                "Restore the panel with the screwdriver"
            ]
        );
        assert_eq!(crew.update(&engineer_job, Some(&outage)), None);
        assert_eq!(crew.update(&passenger_job, Some(&passenger_duty)), None);

        assert!(set_sector_powered(stand.world(), "S2", true));
        stand.runtime.tick();
        stand.runtime.tick();
        crew.refresh(stand.runtime.world());
        let (back, record) = crew.update(&engineer_job, Some(&outage)).unwrap();
        assert_eq!(back, engineer_duty);
        assert_eq!(record.key, "duty-StationEngineer");
        assert_eq!(crew.update(&passenger_job, Some(&passenger_duty)), None);
    }
}
