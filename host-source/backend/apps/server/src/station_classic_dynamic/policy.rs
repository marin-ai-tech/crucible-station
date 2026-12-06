use crucible_ecs::World;
use crucible_rounds::{DynamicRuleChoice, configure_dynamic};

pub(crate) const PRESET: &str = "StationDynamic";
const BUDGET: u32 = 5;
const CADENCE: u32 = 1800;

pub(crate) fn supports_classic_breach(preset: &str) -> bool {
    matches!(preset, "StationClassic" | "StationClassicCovert" | PRESET)
}

fn configure_with_covert(
    world: &mut World,
    round: u32,
    covert_eligible: fn(&World, u32) -> bool,
) -> Result<(), &'static str> {
    configure_dynamic(
        world,
        round,
        BUDGET,
        CADENCE,
        &[
            DynamicRuleChoice {
                prototype: "StationClassicBreachRule",
                cost: 2,
                enabled: true,
                eligible: super::incidents::dynamic_eligible,
            },
            DynamicRuleChoice {
                prototype: "StationDynamicCovertRule",
                cost: 3,
                enabled: true,
                eligible: covert_eligible,
            },
        ],
    )
}
