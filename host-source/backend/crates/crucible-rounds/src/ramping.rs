//! Validated decreasing cadence for a declared sequence of one-shot round rules.

use crucible_proto::{FieldDef, FieldType, Node};

const FIELDS: [&str; 4] = [
    "firstAfterTicks",
    "firstIntervalTicks",
    "intervalStepTicks",
    "minimumIntervalTicks",
];

pub(crate) fn field_type() -> FieldType {
    FieldType::Struct(
        FIELDS
            .map(|field| FieldDef::new(field, FieldType::Int))
            .into(),
    )
}

#[derive(Clone, Copy)]
struct Cadence {
    first_after: u32,
    first_interval: u32,
    interval_step: u32,
    minimum_interval: u32,
}

pub(crate) fn read_offsets(config: &Node, count: usize) -> Result<Vec<u32>, String> {
    let positive = |key: &str| {
        config
            .get(key)
            .and_then(Node::as_str)
            .and_then(|value| value.parse::<u32>().ok())
            .filter(|value| *value > 0)
            .ok_or_else(|| format!("ramping.{key} must be a positive tick count"))
    };
    Cadence {
        first_after: positive(FIELDS[0])?,
        first_interval: positive(FIELDS[1])?,
        interval_step: positive(FIELDS[2])?,
        minimum_interval: positive(FIELDS[3])?,
    }
    .offsets(count)
}

impl Cadence {
    fn offsets(self, count: usize) -> Result<Vec<u32>, String> {
        if count == 0 {
            return Err("ramping requires declared round rules".into());
        }
        if self.first_interval < self.minimum_interval {
            return Err("ramping first interval is shorter than its minimum".into());
        }
        let mut offsets = Vec::with_capacity(count);
        let mut after = self.first_after;
        let mut interval = self.first_interval;
        offsets.push(after);
        for _ in 1..count {
            after = after
                .checked_add(interval)
                .ok_or("ramping deadline overflows the tick range")?;
            offsets.push(after);
            interval = interval
                .saturating_sub(self.interval_step)
                .max(self.minimum_interval);
        }
        Ok(offsets)
    }
}

#[cfg(test)]
mod tests {
    use crucible_ecs::{System, SystemInit, Tick, World};
    use crucible_loop::{CurrentRoundPhase, EventDirector, RoundPhase};

    use crate::{
        ActiveRound, RoundRuleInvoked, Rounds,
        director::{Director, RoundRule, RoundRuleInstance},
    };

    use super::*;

    const CADENCE: Cadence = Cadence {
        first_after: 20,
        first_interval: 12,
        interval_step: 5,
        minimum_interval: 4,
    };

    #[test]
    fn ramping_decreases_intervals_until_the_configured_floor() {
        assert_eq!(CADENCE.offsets(5).unwrap(), [20, 32, 39, 43, 47]);
    }

    #[test]
    fn ramping_rejects_an_empty_list_invalid_floor_and_tick_overflow() {
        assert!(CADENCE.offsets(0).is_err());
        assert!(
            Cadence {
                minimum_interval: 13,
                ..CADENCE
            }
            .offsets(2)
            .is_err()
        );
        assert!(
            Cadence {
                first_after: u32::MAX,
                ..CADENCE
            }
            .offsets(2)
            .is_err()
        );
    }

    #[derive(Default)]
    struct Observed(Vec<(Tick, usize)>);

    struct Recorder;

    impl System for Recorder {
        fn initialize(&mut self, init: &mut SystemInit<'_>) {
            init.subscribe_broadcast::<RoundRuleInvoked, _>(|world, invoked| {
                world
                    .resource_mut::<Observed>()
                    .unwrap()
                    .0
                    .push((invoked.tick, invoked.ordinal));
            });
        }
    }

    #[test]
    fn ordinary_director_emits_ramping_deadlines_once_and_checks_eligibility() {
        let mut builder = World::builder();
        builder.add_system(Recorder);
        let (mut world, _) = builder.build().unwrap();
        world.insert_resource(Observed::default());
        world.insert_resource(CurrentRoundPhase {
            round: 1,
            phase: RoundPhase::InRound,
        });
        let rules = CADENCE
            .offsets(4)
            .unwrap()
            .into_iter()
            .enumerate()
            .map(|(ordinal, after_ticks)| RoundRuleInstance {
                entity: world.spawn(),
                rule: RoundRule {
                    event: format!("test-event-{ordinal}"),
                    after_ticks,
                    min_participants: if ordinal == 1 { 1 } else { 0 },
                    chance: 10_000,
                },
                attempted: false,
            })
            .collect();
        world.insert_resource(Rounds {
            selected: "ramping-test".into(),
            active: Some(ActiveRound {
                number: 1,
                preset: "ramping-test".into(),
                hub_key: "test".into(),
                evacuation_ticks: 1,
                started_at: Some(Tick(10)),
                rules,
                dynamic: None,
                hub: None,
                countdown: None,
                snapshot: None,
                additional_objectives: Default::default(),
                objective_providers: Default::default(),
                completion: None,
            }),
        });
        let mut director = Director;
        for tick in [29, 30, 30, 42, 43, 49, 53, 53, 54] {
            world.set_current_tick(Tick(tick));
            director.update(&mut world, 0.0);
        }
        assert_eq!(
            world.resource::<Observed>().unwrap().0,
            [(Tick(30), 0), (Tick(49), 2), (Tick(53), 3)]
        );
    }
}
