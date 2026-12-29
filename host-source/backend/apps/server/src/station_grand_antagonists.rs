//! The antagonist mode of one ordinary shift.
//!
//! The mode is chosen when the map of the round is prepared. The round keeps the preset of the
//! shift, so the departments and the shuttle work as usual; the mode rules ask `active_mode`.

use std::str::FromStr;
use std::time::Duration;

use crucible_ecs::{EntityUid, System, SystemInit, Tick, World};
use crucible_ext::RegisterContext;
use crucible_loop::{
    ObjectiveOutcome, RoundEndPolicy, RoundPreparation, RoundRestartCleanup, RoundStarted, SimRng,
    TickPhase, TimerRoundEnd,
};
use crucible_map::Vector2i;
use crucible_roles::AdmissionContext;
use crucible_rounds::{
    active_preset, evacuation_snapshot, record_objective, register_completion,
    register_objective_provider,
};

use super::{
    station_classic_dynamic, station_grand_changeling, station_grand_dragon,
    station_grand_revenant, station_grand_revolution, station_grand_thief, station_grand_zombie,
};

/// The exhaust and the construction yard own the cells that these modes use alone.
const THIEF_CELLS: [Vector2i; 2] = [Vector2i::new(40, 19), Vector2i::new(28, 33)];
const REVOLUTION_CELLS: [Vector2i; 3] = [
    Vector2i::new(32, 19),
    Vector2i::new(30, 19),
    Vector2i::new(31, 19),
];

/// The outbreak begins after a sixth of the shift, but not later than in five minutes.
const OUTBREAK_SHARE: u32 = 6;
const OUTBREAK_LATEST: u32 = 5 * 60 * 30;
/// Ticks between attempts when too few people are on the station.
const OUTBREAK_RETRY: u32 = 30;

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub(crate) enum Mode {
    Thief,
    Changeling,
    Revolution,
    Zombie,
    Revenant,
    Dragon,
}

impl Mode {
    pub(crate) const ALL: [Self; 6] = [
        Self::Thief,
        Self::Changeling,
        Self::Revolution,
        Self::Zombie,
        Self::Revenant,
        Self::Dragon,
    ];

    pub(crate) fn name(self) -> &'static str {
        match self {
            Self::Thief => "thief",
            Self::Changeling => "changeling",
            Self::Revolution => "revolution",
            Self::Zombie => "zombie",
            Self::Revenant => "revenant",
            Self::Dragon => "dragon",
        }
    }

    fn preset(self) -> &'static str {
        match self {
            Self::Thief => station_grand_thief::PRESET,
            Self::Changeling => station_grand_changeling::PRESET,
            Self::Revolution => station_grand_revolution::PRESET,
            Self::Zombie => station_grand_zombie::MODE,
            Self::Revenant => station_grand_revenant::PRESET,
            Self::Dragon => station_grand_dragon::PRESET,
        }
    }

    /// The smallest crew that gets this mode in an ordinary shift.
    pub(crate) fn least_crew(self) -> usize {
        match self {
            Self::Thief => 5,
            Self::Changeling | Self::Revenant => 8,
            Self::Revolution | Self::Dragon => 10,
            Self::Zombie => 15,
        }
    }

    /// Whether the mode starts only with a player who volunteered in the lobby.
    pub(crate) fn needs_volunteer(self) -> bool {
        matches!(self, Self::Thief | Self::Changeling | Self::Revolution)
    }
}

/// The server setting: which modes a shift may have. Without it every shift is calm.
#[derive(Clone, Copy, Debug, Default, Eq, PartialEq)]
pub(crate) enum Antagonists {
    #[default]
    None,
    Random,
    Only(Mode),
}

impl FromStr for Antagonists {
    type Err = &'static str;

    fn from_str(value: &str) -> Result<Self, Self::Err> {
        match value {
            "none" => Ok(Self::None),
            "random" => Ok(Self::Random),
            name => Mode::ALL
                .into_iter()
                .find(|mode| mode.name() == name)
                .map(Self::Only)
                .ok_or("unknown antagonist mode"),
        }
    }
}

/// The mode of the round in preparation or in progress. `None` is a calm shift.
struct Chosen(Option<Mode>);

struct OutbreakAt(Tick);

pub(crate) fn mode(world: &World) -> Option<Mode> {
    world.resource::<Chosen>()?.0
}

/// The preset whose antagonist rules apply to this round.
pub(crate) fn active_mode(world: &World) -> Option<&str> {
    mode(world)
        .map(Mode::preset)
        .or_else(|| active_preset(world))
}

pub(crate) fn least_crew(world: &World, own: usize) -> usize {
    mode(world).map_or(own, Mode::least_crew)
}

/// The shift ends with the shuttle, so a mode may not claim the only completion rule of the round.
pub(crate) fn end_round_by(
    world: &mut World,
    round: u32,
    check: fn(&World) -> Option<&'static str>,
) -> Result<(), &'static str> {
    if mode(world).is_some() {
        return Ok(());
    }
    register_completion(world, round, check)
}

pub(crate) fn thief_cells(world: &World) -> Option<[Vector2i; 2]> {
    mode(world).map(|_| THIEF_CELLS)
}

pub(crate) fn revolution_cells(world: &World) -> Option<[Vector2i; 3]> {
    mode(world).map(|_| REVOLUTION_CELLS)
}

/// A shift has one leader: the first volunteer whose job is not protected from recruitment.
pub(crate) fn leads_revolution(
    world: &World,
    context: &AdmissionContext,
    job: &str,
    leaders: usize,
) -> bool {
    if mode(world).is_none() {
        return job == "StationEngineer";
    }
    leaders == 0
        && !super::station_grand_mindshield::is_protected_job(job)
        && station_classic_dynamic::consented_connection(world, &context.user, context.round)
            == Some(context.connection)
        && station_classic_dynamic::hidden_role_permitted(world, &context.user)
}

/// Whether the lobby should ask for volunteers.
pub(crate) fn volunteers_wanted(world: &World) -> bool {
    if !super::station_grand_shift::enabled(world) {
        return true;
    }
    match world.resource::<Antagonists>() {
        None | Some(Antagonists::None) => false,
        Some(Antagonists::Random) => true,
        Some(Antagonists::Only(mode)) => mode.needs_volunteer(),
    }
}

/// Modes that this crew can play.
fn possible(setting: Antagonists, crew: usize, volunteer: bool) -> Vec<Mode> {
    Mode::ALL
        .into_iter()
        .filter(|&mode| match setting {
            Antagonists::None => false,
            Antagonists::Random => true,
            Antagonists::Only(only) => mode == only,
        })
        .filter(|mode| crew >= mode.least_crew() && (volunteer || !mode.needs_volunteer()))
        .collect()
}

/// A calm shift is one of the equal random choices. A mode set by the server owner has no rival.
fn pick(setting: Antagonists, modes: &[Mode], seed: u64, round: u32) -> Option<Mode> {
    if matches!(setting, Antagonists::Only(_)) {
        return modes.first().copied();
    }
    // SplitMix64: neighbouring rounds of one seed get unrelated numbers.
    let mut value = seed.wrapping_add(u64::from(round).wrapping_mul(0x9e37_79b9_7f4a_7c15));
    value = (value ^ (value >> 30)).wrapping_mul(0xbf58_476d_1ce4_e5b9);
    value = (value ^ (value >> 27)).wrapping_mul(0x94d0_49bb_1331_11eb);
    value ^= value >> 31;
    let index = (value % (modes.len() as u64 + 1)) as usize;
    index.checked_sub(1).map(|index| modes[index])
}

/// Chooses the mode before the map of the round is set up.
pub(crate) fn choose(world: &mut World, preparation: &RoundPreparation) {
    world.remove_resource::<Chosen>();
    if !super::station_grand_shift::enabled(world) {
        return;
    }
    let setting = world.resource::<Antagonists>().copied().unwrap_or_default();
    let volunteers = preparation
        .players
        .iter()
        .filter(|user| {
            station_classic_dynamic::consented_connection(world, user, preparation.round).is_some()
        })
        .count();
    let crew = preparation.players.len();
    let modes = possible(setting, crew, volunteers > 0);
    let seed = world.resource::<SimRng>().map_or(0, SimRng::seed);
    let mode = pick(setting, &modes, seed, preparation.round);
    tracing::info!(
        target: "ext_station",
        round = preparation.round,
        crew,
        volunteers,
        mode = mode.map_or("calm", Mode::name),
        "the shift mode is chosen"
    );
    world.insert_resource(Chosen(mode));
}

/// Sets up the mode sites. A mode that cannot be set up leaves a calm shift.
pub(super) fn install(world: &mut World, map: EntityUid, grid: EntityUid, round: u32) {
    let Some(mode) = mode(world) else {
        return;
    };
    let installed = match mode {
        Mode::Thief => station_grand_thief::install(world, map, grid, round),
        Mode::Changeling => station_grand_changeling::install(world, map, grid, round),
        Mode::Revolution => station_grand_revolution::install(world, grid, round),
        Mode::Revenant => station_grand_revenant::install(world, grid, round),
        Mode::Dragon => station_grand_dragon::install(world, grid, round),
        // The outbreak site comes with the shuttle, because the infected may not leave.
        Mode::Zombie => register_objective_provider(
            world,
            round,
            station_grand_zombie::SURVIVAL,
            station_grand_zombie::Survival,
        )
        .map_err(str::to_owned),
    };
    if let Err(error) = installed {
        tracing::error!(target: "ext_station", %error, round, mode = mode.name(), "the shift stays calm");
        world.insert_resource(Chosen(None));
    }
}

/// What the results of the shift say about its mode. The thief records its own result.
fn results(world: &World, mode: Mode) -> Vec<ObjectiveOutcome> {
    match mode {
        Mode::Thief => Vec::new(),
        Mode::Changeling => station_grand_changeling::shift_results(world),
        Mode::Revolution => station_grand_revolution::shift_results(world),
        Mode::Zombie => station_grand_zombie::shift_results(world),
        Mode::Revenant => station_grand_revenant::shift_results(world),
        Mode::Dragon => station_grand_dragon::shift_results(world),
    }
}

/// The shuttle results list only the outcomes recorded on the tick of its departure.
fn record_results(world: &mut World) {
    let Some(mode) = mode(world) else {
        return;
    };
    let Some(round) = evacuation_snapshot(world)
        .filter(|snapshot| snapshot.tick == world.current_tick())
        .map(|snapshot| snapshot.round)
    else {
        return;
    };
    for outcome in results(world, mode) {
        let key = outcome.objective.clone();
        if let Err(error) = record_objective(world, round, &key, outcome) {
            tracing::warn!(target: "ext_station", round, %error, "could not record the mode result");
        }
    }
}

fn start_outbreak(world: &mut World) {
    let now = world.current_tick();
    if world
        .resource::<OutbreakAt>()
        .is_none_or(|start| now < start.0)
    {
        return;
    }
    world.remove_resource::<OutbreakAt>();
    if !station_grand_zombie::begin(world) {
        world.insert_resource(OutbreakAt(Tick(now.0.saturating_add(OUTBREAK_RETRY))));
    }
}

/// A side that has won ends the shift without waiting for the shuttle.
fn victory(world: &World) -> Option<&'static str> {
    match mode(world)? {
        Mode::Revolution => station_grand_revolution::victory(world),
        Mode::Zombie => station_grand_zombie::everyone_turned(world)
            .then_some("Nobody on the station is free of the infection"),
        Mode::Thief | Mode::Changeling | Mode::Revenant | Mode::Dragon => None,
    }
}

pub(crate) struct ShiftEnd {
    pub(crate) duration: Option<Duration>,
}

impl RoundEndPolicy for ShiftEnd {
    fn check(&mut self, world: &World, round_elapsed: Duration) -> Option<String> {
        victory(world).map(str::to_owned).or_else(|| {
            TimerRoundEnd {
                duration: self.duration,
            }
            .check(world, round_elapsed)
        })
    }
}

struct ModeLifecycle;

impl System for ModeLifecycle {
    fn initialize(&mut self, init: &mut SystemInit<'_>) {
        init.subscribe_broadcast::<RoundStarted, _>(|world, _| {
            if mode(world) == Some(Mode::Zombie) {
                let wait = super::station_grand_shift::ticks_to_shuttle_call(world)
                    .map_or(OUTBREAK_LATEST, |ticks| ticks / OUTBREAK_SHARE)
                    .min(OUTBREAK_LATEST);
                let at = Tick(world.current_tick().0.saturating_add(wait));
                world.insert_resource(OutbreakAt(at));
            }
        });
        init.subscribe_broadcast::<RoundRestartCleanup, _>(|world, _| {
            world.remove_resource::<Chosen>();
            world.remove_resource::<OutbreakAt>();
        });
    }
}

/// Registers the rules of every mode, because the choice is made anew for every round.
pub(super) fn register(ctx: &mut RegisterContext<'_>) {
    station_classic_dynamic::register_consent(ctx);
    station_grand_thief::register(ctx);
    station_grand_changeling::register(ctx);
    station_grand_revenant::register(ctx);
    station_grand_dragon::register(ctx);
    ctx.system(ModeLifecycle).tick_phase(
        TickPhase::PostPhysics,
        "station.grand_antagonists",
        |world, _| {
            start_outbreak(world);
            record_results(world);
        },
    );
}

pub(super) fn missing_prototype(prototypes: &crucible_proto::PrototypeSet) -> Option<&'static str> {
    station_grand_thief::missing_prototype(prototypes)
        .or_else(|| station_grand_revolution::missing_prototype(prototypes))
        .or_else(|| station_grand_zombie::missing_prototype(prototypes))
        .or_else(|| station_grand_revenant::missing_prototype(prototypes))
        .or_else(|| station_grand_dragon::missing_prototype(prototypes))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn settings_name_every_mode() {
        assert_eq!("none".parse(), Ok(Antagonists::None));
        assert_eq!("random".parse(), Ok(Antagonists::Random));
        for mode in Mode::ALL {
            assert_eq!(mode.name().parse(), Ok(Antagonists::Only(mode)));
        }
        assert!("wizard".parse::<Antagonists>().is_err());
    }

    #[test]
    fn a_small_or_unwilling_crew_limits_the_choice() {
        let random = Antagonists::Random;
        assert!(possible(Antagonists::None, 30, true).is_empty());
        assert!(possible(random, 4, true).is_empty());
        assert_eq!(possible(random, 5, true), [Mode::Thief]);
        assert!(possible(random, 5, false).is_empty());
        assert_eq!(
            possible(random, 30, false),
            [Mode::Zombie, Mode::Revenant, Mode::Dragon]
        );
        assert_eq!(possible(random, 30, true), Mode::ALL);
        assert!(possible(Antagonists::Only(Mode::Zombie), 14, true).is_empty());
    }

    #[test]
    fn every_mode_and_the_calm_shift_come_up_about_equally() {
        let rounds = 7_000;
        for seed in [0, 1, 42, u64::MAX] {
            let picks: Vec<_> = (1..=rounds)
                .map(|round| pick(Antagonists::Random, &Mode::ALL, seed, round))
                .collect();
            for wanted in Mode::ALL.map(Some).into_iter().chain([None]) {
                let count = picks.iter().filter(|&&mode| mode == wanted).count();
                assert!((850..1150).contains(&count), "{wanted:?}: {count}");
            }
        }
        assert_eq!(pick(Antagonists::Random, &[], 7, 1), None);
        let only = Antagonists::Only(Mode::Dragon);
        assert_eq!(pick(only, &[Mode::Dragon], 7, 1), Some(Mode::Dragon));
        assert_eq!(pick(only, &[], 7, 1), None);
    }
}
