//! Isolated cross-round state scenario for Campaign acceptance.

use std::collections::BTreeMap;

use crucible_ecs::{EntityUid, Tick, World};
use crucible_ext::{
    CampaignDefinition, Extension, ExtensionPoints, Launcher, ManifestSource, RegisterContext,
};
use crucible_loop::{
    CampaignState, GameRule, MapSelector, ObjectiveOutcome, Participant, RoundEndSource,
    RoundPreparation, RoundPreparationFailure, RoundPreparationHook, RoundResultsHook,
    RoundSummary,
};

use crate::{Testbed, TestbedMapSelector, base_launcher, with_testbed_modules};

const RULE: &str = "reserve-fixture";
const GOAL: &str = "reserve-goal";
const ROUND_TICKS: u32 = 90;

/// A Testbed build with a scenario that saves and reads a reserve between rounds.
pub fn campaign_launcher() -> Launcher {
    with_testbed_modules(base_launcher()).extension(ReserveTestbed)
}

struct ReserveTestbed;

impl Extension for ReserveTestbed {
    fn manifest(&self) -> ManifestSource {
        Testbed.manifest()
    }

    fn register(&self, ctx: &mut RegisterContext<'_>) {
        ctx.game_rule(ReserveRule::default());
        Testbed.register(ctx);
    }

    fn configure(&self, points: &mut ExtensionPoints) {
        Testbed.configure(points);
        points
            .set_campaign_definition(CampaignDefinition {
                name: "reserve".to_owned(),
                format_version: 1,
                initial_values: BTreeMap::from([("reserve".to_owned(), "0".to_owned())]),
                migrations: Vec::new(),
                validate: validate_values,
            })
            .add_round_preparation_hook(ReservePreparation)
            .add_round_results_hook(ReserveResults)
            .set_map_selector(ReserveMapSelector);
    }
}

fn validate_values(values: &BTreeMap<String, String>) -> Result<(), String> {
    let reserve = values
        .get("reserve")
        .and_then(|value| value.parse::<i64>().ok())
        .filter(|value| *value >= 0);
    if values.len() == 1 && reserve.is_some() {
        Ok(())
    } else {
        Err("expected one non-negative integer reserve".to_owned())
    }
}

#[derive(Default)]
struct ReserveRule {
    started: Tick,
}

impl ReserveRule {
    fn goal_completed(&self, world: &World) -> bool {
        world.current_tick().0.saturating_sub(self.started.0) >= ROUND_TICKS
    }
}

impl GameRule for ReserveRule {
    fn id(&self) -> &str {
        RULE
    }

    fn started(&mut self, world: &mut World, _: &[Participant]) {
        self.started = world.current_tick();
    }

    fn check_end(&mut self, world: &World) -> Option<String> {
        self.goal_completed(world)
            .then(|| "reserve goal complete".to_owned())
    }

    fn objectives(&self, world: &World, _: &[Participant]) -> Vec<ObjectiveOutcome> {
        vec![ObjectiveOutcome {
            player: None,
            objective: GOAL.to_owned(),
            completed: self.goal_completed(world),
            private_role_name: None,
            description: None,
        }]
    }
}

struct ReservePreparation;

impl RoundPreparationHook for ReservePreparation {
    fn prepare_round(&mut self, campaign: &CampaignState, preparation: &mut RoundPreparation) {
        if let Some(reserve) = campaign.values.get("reserve") {
            preparation
                .parameters
                .insert("start_reserve".to_owned(), reserve.clone());
        }
    }
}

struct ReserveMapSelector;

impl MapSelector for ReserveMapSelector {
    fn load_maps(
        &mut self,
        world: &mut World,
        preparation: &RoundPreparation,
    ) -> Result<Vec<EntityUid>, String> {
        let Some(reserve) = preparation.parameters.get("start_reserve") else {
            let reason = "Testbed setup did not receive the start_reserve value";
            RoundPreparationFailure::reject(world, reason);
            return Err(reason.to_owned());
        };
        let maps = TestbedMapSelector.load_maps(world, preparation)?;
        println!(
            "campaign-fixture preparation round={} start_reserve={reserve}",
            preparation.round
        );
        Ok(maps)
    }
}

struct ReserveResults;

impl RoundResultsHook for ReserveResults {
    fn on_round_results(&mut self, summary: &RoundSummary, campaign: &mut CampaignState) {
        if summary.rule != RULE
            || summary.end_reason.source != RoundEndSource::Rule
            || !summary.objectives.iter().any(|outcome| {
                outcome.player.is_none() && outcome.objective == GOAL && outcome.completed
            })
        {
            return;
        }
        if let Some(value) = campaign.values.get_mut("reserve")
            && let Ok(reserve) = value.parse::<i64>()
        {
            *value = (i128::from(reserve) + 3).to_string();
        }
    }
}
