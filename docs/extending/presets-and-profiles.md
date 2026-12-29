# Presets and profiles

A preset defines a round: which roles are offered, which rules run and when evacuation happens. A profile is the
mode name you give the server to start one preset on one map. You can edit presets as data, inside a 4 KiB budget
that is almost full. You cannot add a profile with data, because the profile list is fixed in the runner and the
host. This page covers both.

## On this page

- [Where presets live](#where-presets-live)
- [Preset fields](#preset-fields)
- [The 4 KiB budget](#the-4-kib-budget) — and how much is left.
- [Profiles are fixed](#profiles-are-fixed)
- [Presets you can reach only in scenarios](#presets-you-can-reach-only-in-scenarios)
- [Safe preset changes](#safe-preset-changes)
- [Terms](#terms)
- [See also](#see-also)

## Where presets live

The package has 23 presets.

| Where | Presets | Budget |
| --- | --- | --- |
| `plugin-source/content/station-plugin/package/grand-preset.yml`, compiled into `payload/lib/station.so` | 21 | 4,096 bytes for the whole file |
| The two prototype documents | 2: `StationArenaDeathmatch`, `StationGrandXenoborgs` | The prototype document limit (512 KiB) |

The builder turns `grand-preset.yml` into a C byte array (`station_presets.inc`) and compiles it into `station.so`.
At start, the host calls `crucible_lab_round_preset` to copy the document out of the library. See
[Native ABI](native-abi.md).

## Preset fields

This is one preset from `grand-preset.yml`:

```yaml
- type: roundPreset
  id: StationGrandBreachRecovery
  hub: station-roles
  evacuationTicks: 1800
  rules: [GrandBreachRecoveryMeteor]
  ramping:
    firstAfterTicks: 120
    firstIntervalTicks: 600
    intervalStepTicks: 1
    minimumIntervalTicks: 600
  mapRoles: {slotSet: StationSignedGrandCrew, fallback: Passenger}
```

| Field | Meaning | Values in 0.88.1 |
| --- | --- | --- |
| `id` | Preset ID. The host and runner refer to it by name | 23 fixed IDs |
| `hub` | The round hub | `station-roles` in every preset |
| `rules` | Rule IDs the round runs | Empty for most; for example `StationZombieModeRule`, `StationGrandBreakerFlipRule` |
| `evacuationTicks` | Ticks until evacuation, 30 in a second | `1800`; `5400` in `StationGrand`; `900` in `StationDynamic` |
| `ramping` | Event schedule for presets with recurring events | Only in `StationGrandBreachRecovery` |
| `mapRoles.slotSet` | The `roleSlotSet` that offers roles and sets the player limit | For example `StationSignedGreenshiftCrew` |
| `mapRoles.fallback` | The role a player gets when no slot fits | `Passenger` in every preset |

Rule IDs refer to rules in the host. A rule ID the host does not know does not add behaviour.

## The 4 KiB budget

`lab_abi.h` sets `LAB_MAX_ROUND_PRESET` to 4,096 bytes. `station.c` checks it at compile time:

```c
_Static_assert(sizeof(PRESETS) <= LAB_MAX_ROUND_PRESET, "Station presets exceed the ABI buffer");
```

`grand-preset.yml` is 4,057 bytes in 0.88.1. **You have 39 bytes left.** A build that goes over fails at the
compile step with the message above.

Ways to make room:

- The file has one comment line inside the `StationGrandExtended` preset,
  `# An author-owned opt-in mode using the same Station map and role system.`, and a blank line before it. Removing
  both frees 75 bytes.
- Changing a value to a shorter one frees bytes, for example `1800` to `900` frees one.
- Keep line endings as LF. A CRLF checkout adds one byte per line (153 lines) and breaks the budget.

## Profiles are fixed

There are exactly 18 profile names (`LISTENER_PROFILES` in `tools/plugin-signed-callback-lab/runner.py`). The setting
`game.mode` of `station-server` and the bench option `--station-profile` accept the same names.
The host has the same list (`SignedStationProfile` in
`host-source/backend/apps/server/src/station_package_runtime.rs`). Each profile names one preset; several also
register their own host module, and some pick the Classic map or the arena layout.

| Profile | Preset | Map |
| --- | --- | --- |
| `shift` (default of `station-server`) | `StationGrand` | Grand, the evacuation shuttle, the freight grids and the salvage derelict |
| `greenshift` (default of the test bench) | `StationGrandGreenshift` | Grand |
| `mindshield`, `disposal`, `brig`, `guest-role` | `StationGrand` | Grand |
| `evacuation` | `StationGrandEvacuation` | Grand and the evacuation shuttle |
| `zombie` | `StationZombie` | Grand and the evacuation shuttle |
| `outbreak` | `StationGrandZombieOutbreak` | Grand and the evacuation shuttle |
| `revolution` | `StationGrandRevolution` | Grand |
| `dynamic` | `StationDynamic` | Classic |
| `thief`, `changeling`, `revenant`, `wizard`, `dragon` | `StationGrandThief`, `StationGrandChangeling`, `StationGrandRevenant`, `StationGrandWizard`, `StationGrandDragon` | Grand |
| `arena` | `StationArenaDeathmatch` | Arena layout |
| `xenoborgs` | `StationGrandXenoborgs` | Grand and the mothership |

The `shift` profile is `StationGrand` with more switched on: the host puts the sites of all departments on the map,
calls the shuttle `evacuationTicks` before the round time runs out and may add an antagonist mode. This is host code,
not preset data. [Profiles and presets](../reference/profiles-and-presets.md#the-shift) lists what it contains.

A new preset ID is therefore not playable. To make it playable you must add it to the runner and to the host, add
any preset-specific setup in the host, rebuild the host and sign a host policy for it. The host policy signer is not
public, so this is not possible with the public tree alone.

## Presets you can reach only in scenarios

Nine presets are in the package but behind no profile. The scenario harness starts them. The systems of C-15, C-17 and
C-18 are also in the `shift` profile, which has its own sites for them on the `StationGrand` preset:

| Preset | Scenario |
| --- | --- |
| `StationGrandSingularity` | C-15 |
| `StationGrandAme` | C-16 |
| `StationGrandSolar` | C-17 |
| `StationGrandPacman` | C-18 |
| `StationGrandExtended` | C-19 |
| `StationGrandBreachRecovery` | D-21 |
| `StationGrandPlasmaLeak` | D-22 |
| `StationGrandCargo` | G-40 |
| `StationGrandCargoFreight` | G-41 |

## Safe preset changes

- Change `evacuationTicks`, the slot set name in `mapRoles` (to another existing slot set), or the `ramping`
  numbers. Keep every `id`.
- A change to `StationGrand` reaches five profiles: `shift`, `mindshield`, `disposal`, `brig` and `guest-role`.
- Do not remove a preset. The host checks that the selected preset was registered and stops with
  `signed package did not register <preset>` if it was not.
- Measure the file after every edit: `wc -c content/station-plugin/package/grand-preset.yml` must print 4096 or
  less.
- A preset change changes `station.so`. The shipped runner pins the released `station.so`, so a package with
  changed presets cannot run on the shipped host as is. See
  [Build, sign and install](build-sign-install.md#what-you-cannot-reproduce-with-the-public-tree).

## Terms

- [Preset](../glossary.md#preset) — a round definition.
- [Profile](../glossary.md#profile) — a mode name for one preset on one map.
- [Shift](../glossary.md#shift) — the default profile of `station-server`.
- [Slot set](../glossary.md#slot-set) — the roles a preset offers and its player limit.
- [Capability](../glossary.md#capability) — a feature bit a native library declares, such as the round preset.

## See also

- [Profiles and presets reference](../reference/profiles-and-presets.md) — all 23 presets in one table.
- [Adjust evacuation timing](../cookbook/adjust-evacuation-timing.md) — a recipe that edits a preset.
- [Rounds and profiles](../mechanics/rounds-and-profiles.md) — what each profile plays like.
- [Scenarios](scenarios.md) — how the harness starts the scenario-only presets.
