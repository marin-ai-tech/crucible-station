# Atmosphere and hazards

This page covers breathing, pressure, breaches, fire and gas handling. The `environment` module simulates gases,
pressure and temperature on the map grid in every round, so a body can suffocate, freeze or burn anywhere. The
authored hazard sites are different. Each one is a small, fixed set of cells on the Grand engineering deck, and
only the panic exhaust is part of the ordinary shift. The other sites are installed by the acceptance scenario
harness: no playable profile turns on a breach, a plasma leak or a fire in 0.88.0.

## On this page

- [Breathing, vacuum and cold](#breathing-vacuum-and-cold)
- [Breach recovery](#breach-recovery)
- [Plasma leak](#plasma-leak)
- [Fire and firelocks](#fire-and-firelocks)
- [Gas pipeline](#gas-pipeline)
- [Panic exhaust](#panic-exhaust)
- [Pressure windows](#pressure-windows)
- [Terms](#terms)
- [See also](#see-also)

## Breathing, vacuum and cold

**What players do.** Players breathe station air. Outside the hull or in a vented room they take damage from low
pressure, cold and lack of oxygen, see alerts, and can fall into a critical state.

**Rules that matter.** An `environmentProfile` sets the limits a body tolerates. The host uses
`StationSurvivalProbeProfile` for exposure alerts:

| Field | Value |
| --- | --- |
| `breathSubstance` | Oxygen |
| `minBreathFraction` | 0.19 |
| `minBreathPressure` | 14.0 |
| `minPressure` | 50.0 |
| `minTemperature` / `maxTemperature` | 260.0 / 325.0 |
| `effectInterval` | 10 ticks |
| Damage per interval | Asphyxiation 1.0 without breath, Blunt 1.5 at low pressure, Cold 1.0, Heat 0.4 |

Breathing again recovers 1.0 Asphyxiation per interval. The package defines 4 environment profiles in the Grand
file and 7 environment substances.

**Configuration.** `environmentProfile` and `environmentSubstance` in
[`grand-prototypes.yml`](../../plugin-source/content/station-plugin/package/grand-prototypes.yml).

**Profiles.** All profiles.

**Tested by.** A-05 goes out onto the Grand deck in vacuum and returns under the same session. A-06 crosses an
opt-in vacuum boundary that the scenario controls; no pressure profile is active by default in that run.

## Breach recovery

**What players do.** Meteors breach a room. The crew seals the hole and refills the room with air.

**Rules that matter.**

- The preset `StationGrandBreachRecovery` runs the rule `GrandBreachRecoveryMeteor` with a ramping schedule.
- The first meteor comes after 120 ticks. Later meteors follow every 600 ticks (`firstIntervalTicks` 600,
  `intervalStepTicks` 1, `minimumIntervalTicks` 600).
- The `pressureBreachSite` names the room cell, a buffer, the supply, the glass, the feeder and its turns, and
  the launch cell.

**Configuration.** The `ramping` block of the preset in
[`grand-preset.yml`](../../plugin-source/content/station-plugin/package/grand-preset.yml) and the
`pressureBreachSite` prototype. The preset uses the `StationSignedGrandCrew` slot set (limit 2).

**Profiles.** Scenario only.

**Tested by.** D-21.

## Plasma leak

**What players do.** Plasma leaks into a room. A gas alarm detects it, and the crew scrubs the room and vents the
waste.

**Rules that matter.** The preset `StationGrandPlasmaLeak` runs the rule `StationGrandGasLeakRule`. The
`plasmaResponseSite` names the room, feed, waste, clean, alarm, witness and tool cells. Gas alarms come from the
`device-gas-alarm` module; scrubbers and vents use the host's scrubber and vent controls.

**Configuration.** `plasmaResponseSite` and the preset (slot set `StationSignedGrandCrew`, limit 2).

**Profiles.** Scenario only.

**Tested by.** D-22.

## Fire and firelocks

**What players do.** A fire starts in a chamber. Firelocks close, a player takes burns, and another player puts
the fire out with a hand extinguisher.

**Rules that matter.**

- Fire is a gas reaction. `GrandFireFixtureCombustion` turns `GrandFireAlpha` and `GrandFireBeta` into
  `GrandFireResidue` at a `minTemperature` of 285, one batch per step, with `heatPerBatch` 120000.
- Heat exposure uses the `GrandFireExposure` profile: Heat 1.0 every 2 ticks above a `maxTemperature` of 325.
- Firelocks close on fire and pressure alarms (`device-fire-alarm`, `device-pressure-alarm`). The extinguisher
  works only on targets the player can see.

**Configuration.** `fireResponseSite`, `environmentReaction`, the `GrandFire*` substances and the
`GrandFireExposure` profile.

**Profiles.** Scenario only. The fire site is an opt-in site that the scenario installs.

**Tested by.** D-23 (fire, firelock, burns, extinguisher) and B-12 (a pressure difference closes one opt-in
firelock).

## Gas pipeline

**What players do.** A player runs gas through a filter, a mixer and a pump into a portable
canister.

**Rules that matter.** The `gasPipelineSite` places a filter, feeder, receiver, mixer, power socket and canister.
The pipeline has its own power feed. The host registers controls for `StationGasMixer` and `StationGasPump`.

**Configuration.** `gasPipelineSite`.

**Profiles.** Scenario only.

**Tested by.** D-24.

## Panic exhaust

**What players do.** A player sets an air alarm to Panic mode, and the section's air is pumped out to an exhaust
reservoir.

**Rules that matter.** The `panicExhaustSite` places the room, feed, exhaust, reservoir and witness cells. The
host binds the return vent `StationReturnVent` to the alarm `StationPanicAlarm`. The exhaust circuit has a
pressure cap of 101.3 kPa (`CAP_MILLI_KPA` in `station_exhaust.rs`).

**Configuration.** `panicExhaustSite`.

**Profiles.** `shift`.

**Tested by.** D-25.

## Pressure windows

**What players do.** A large pressure difference bursts a window. Players feel the pull, then repair the pane
with pressure glass.

**Rules that matter.** The host registers the `StationPressureWindow` component and a repair policy: the pane
`CrucibleStationPressureWindow` is repaired with `CrucibleStationPressureGlass` through player input.

**Profiles.** Scenario only. The interior pressure-window site is opt-in.

**Tested by.** D-26 (break, movement, material interruption and repair).

## Terms

- [Preset](../glossary.md#preset) — the round definition a profile or scenario selects.
- [Prototype](../glossary.md#prototype) — a data record in the package.
- [Acceptance scenario](../glossary.md#acceptance-scenario) — a scripted server run with an ID such as D-21.

## See also

- [Mechanics map](README.md)
- [Engineering and power](engineering-and-power.md)
- [Medical and chemistry](medical-and-chemistry.md)
- [Profiles and presets reference](../reference/profiles-and-presets.md)
