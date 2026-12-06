//! Simple policy for local scenarios. Decisions go through the common action registry.

use std::collections::BTreeMap;

use crucible_ecs::Tick;
use serde_json::json;

use crate::observation::Observation;
use crate::registry::ActionRequest;

pub struct ScriptedPolicy {
    variation: u64,
    turn: u32,
    next_tick: u32,
}

impl ScriptedPolicy {
    pub fn new(seed: u64, seat: usize) -> Self {
        Self::new_at(seed, seat, Tick(0))
    }

    /// Start the deterministic schedule relative to this round's first tick.
    pub fn new_at(seed: u64, seat: usize, start: Tick) -> Self {
        let variation = seed.wrapping_add(seat as u64);
        Self {
            variation,
            turn: 0,
            next_tick: start.0.saturating_add((variation % 5) as u32),
        }
    }

    /// Whether [`Self::choose`] will pick an action at tick `tick`. Before that tick the choice changes nothing
    /// and needs no observation.
    pub fn is_due(&self, tick: Tick) -> bool {
        tick.0 >= self.next_tick
    }

    /// The runner calls it only when an observation is available and the controller is free.
    pub fn choose(&mut self, observation: &Observation) -> Option<ActionRequest> {
        let tick = observation.tick.0;
        if tick < self.next_tick {
            return None;
        }
        let turn = self.turn;
        self.turn += 1;
        self.next_tick = tick.saturating_add(12 + (self.variation % 3) as u32);
        if turn % 3 == 2
            && self.variation.is_multiple_of(4)
            && let Some([x, y]) = observation.self_position()
        {
            let x = x.floor() as i32;
            let y = y.floor() as i32;
            let directions = [(1, 0), (0, 1), (-1, 0), (0, -1)];
            let first = ((self.variation.wrapping_add(u64::from(turn))) % 4) as usize;
            for (dx, dy) in directions.into_iter().cycle().skip(first).take(4) {
                let destination = (x + dx, y + dy);
                if observation.tiles.contains_key(&destination) {
                    return Some(ActionRequest {
                        name: "core.move_to".to_owned(),
                        arguments: BTreeMap::from([(
                            "position".to_owned(),
                            json!([
                                f64::from(destination.0) + 0.5,
                                f64::from(destination.1) + 0.5
                            ]),
                        )]),
                    });
                }
            }
        }
        if turn % 3 == 1 {
            Some(ActionRequest {
                name: "core.say".to_owned(),
                arguments: BTreeMap::from([("text".to_owned(), json!("Link check."))]),
            })
        } else {
            Some(ActionRequest {
                name: "core.wait".to_owned(),
                arguments: BTreeMap::from([("ticks".to_owned(), json!(3))]),
            })
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn scripted_first_due_tick_is_relative_to_round_start() {
        let early = ScriptedPolicy::new_at(7, 0, Tick(1));
        let late = ScriptedPolicy::new_at(7, 0, Tick(100));
        for offset in 0..6 {
            assert_eq!(
                early.is_due(Tick(1 + offset)),
                late.is_due(Tick(100 + offset))
            );
        }
    }
}
