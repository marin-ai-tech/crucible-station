# Profiles and presets

The Station 0.87.0 package defines 23 round presets. The runner offers 17 profiles, and those profiles select 14
of the presets. The other 9 presets run only in acceptance scenarios. This page lists every preset with its
rules, slot set and map, which profile or scenario reaches it, and what the host installs for it. It also lists
the 10 slot sets and the 25 roles.

## On this page

- [Profiles and presets in brief](#profiles-and-presets-in-brief)
- [Preset fields](#preset-fields)
- [All 23 presets](#all-23-presets)
- [Profile to preset](#profile-to-preset)
- [Slot sets](#slot-sets)
- [Roles and departments](#roles-and-departments)
- [Presets that are not in 0.87.0](#presets-that-are-not-in-0870)
- [Terms](#terms)
- [See also](#see-also)

## Profiles and presets in brief

- A **preset** is a round definition in the package: hub, rules, evacuation countdown and slot set.
- A **profile** is a fixed runner name. You pass it with `--station-profile`. Each profile maps to one preset.
- Several profiles can share a preset. `mindshield`, `disposal`, `brig` and `guest-role` all use `StationGrand`
  and differ only in the feature the host switches on.
- You cannot add a profile with data. The list is fixed in the runner (`LISTENER_PROFILES`) and in the host
  (`SignedStationProfile`). See [Presets and profiles](../extending/presets-and-profiles.md).

## Preset fields

21 presets live in
[`grand-preset.yml`](../../plugin-source/content/station-plugin/package/grand-preset.yml), which the build compiles
into `station.so`. That file uses 4,057 of its 4,096 bytes. Two presets, `StationArenaDeathmatch` and
`StationGrandXenoborgs`, live in the prototype files instead (both
[`grand-prototypes.yml`](../../plugin-source/content/station-plugin/package/grand-prototypes.yml) and
[`classic-prototypes.yml`](../../plugin-source/content/station-plugin/package/classic-prototypes.yml)).

| Field | Meaning | Values in 0.87.0 |
| --- | --- | --- |
| `id` | Preset ID. The host must know it. | 23 IDs below |
| `hub` | Role hub | `station-roles` for every preset |
| `rules` | Rule prototypes the round runs, in order | Empty for most; see the table |
| `evacuationTicks` | Evacuation countdown | 1800; `StationDynamic` 900 |
| `mapRoles` | `{slotSet, fallback}` | Fallback `Passenger` everywhere |
| `ramping` | Schedule for repeated rule events | Only `StationGrandBreachRecovery` |

## All 23 presets

"StationGrand sites" are the systems the host installs when the preset is `StationGrand` and their prototypes
exist: resuscitation supplies, the crew monitor, cloning, the bar, hydroponics, the kitchen pantry route, the
armory, the construction yard, security records and forensics.

| # | Preset | Rules | Evac. ticks | Slot set (limit) | Map | Reached by | What the host installs |
| --- | --- | --- | --- | --- | --- | --- | --- |
| 1 | `StationGrandGreenshift` | none | 1800 | `StationSignedGreenshiftCrew` (3) | Grand | Profile `greenshift`; H-52, K-61, K-62 | Base station; console commands |
| 2 | `StationGrand` | none | 1800 | `StationSignedGrandMedicalCrew` (30) | Grand | Profiles `mindshield`, `disposal`, `brig`, `guest-role`; most scenarios | StationGrand sites, plus the profile's feature |
| 3 | `StationGrandEvacuation` | none | 1800 | `StationSignedGrandMedicalCrew` (30) | Grand, shuttle | Profile `evacuation`; L-69 | Evacuation shuttle |
| 4 | `StationZombie` | `StationZombieModeRule` | 1800 | `StationSignedGrandMedicalCrew` (30) | Grand, shuttle | Profile `zombie` | Zombie logic, shuttle |
| 5 | `StationGrandZombieOutbreak` | `StationGrandZombieOutbreakRule` | 1800 | `StationSignedGrandMedicalCrew` (30) | Grand, shuttle | Profile `outbreak`; L-68 | Zombie logic, shuttle |
| 6 | `StationGrandRevolution` | none | 1800 | `StationSignedGrandMedicalCrew` (30) | Grand | Profile `revolution`; L-67 | Revolution site |
| 7 | `StationGrandThief` | none | 1800 | `StationSignedGrandMedicalCrew` (30) | Grand | Profile `thief`; M-74 | Thief site |
| 8 | `StationGrandChangeling` | none | 1800 | `StationSignedGrandMedicalCrew` (30) | Grand | Profile `changeling`; M-73 | Changeling rule |
| 9 | `StationGrandRevenant` | none | 1800 | `StationSignedGrandMedicalCrew` (30) | Grand | Profile `revenant`; M-78 | Revenant site |
| 10 | `StationGrandWizard` | none | 1800 | `StationSignedGrandMedicalCrew` (30) | Grand | Profile `wizard`; M-75 | Wizard site |
| 11 | `StationGrandDragon` | none | 1800 | `StationSignedGrandMedicalCrew` (30) | Grand | Profile `dragon`; M-77 | Dragon site |
| 12 | `StationGrandSingularity` | none | 1800 | `StationSignedGrandEngineCrew` (2) | Grand | Scenario C-15 only | Contained engine |
| 13 | `StationGrandAme` | none | 1800 | `StationSignedCargoCrew` (3) | Grand | Scenario C-16 only | AME supply route and metered source |
| 14 | `StationGrandCargo` | none | 1800 | `StationSignedCargoCrew` (3) | Grand | Scenario G-40 only | Engineering supply route |
| 15 | `StationGrandSolar` | none | 1800 | `StationSignedGrandCrew` (2) | Grand | Scenario C-17 only | Solar site |
| 16 | `StationGrandPacman` | none | 1800 | `StationSignedGrandCrew` (2) | Grand | Scenario C-18 only | PACMAN backup site |
| 17 | `StationGrandExtended` | `StationGrandBreakerFlipRule` | 1800 | `StationSignedGrandExtendedCrew` (30) | Grand | Scenario C-19 only | Scheduled breaker |
| 18 | `StationGrandBreachRecovery` | `GrandBreachRecoveryMeteor`, ramping | 1800 | `StationSignedGrandCrew` (2) | Grand | Scenario D-21 only | Breach site |
| 19 | `StationGrandPlasmaLeak` | `StationGrandGasLeakRule` | 1800 | `StationSignedGrandCrew` (2) | Grand | Scenario D-22 only | Plasma response site |
| 20 | `StationGrandCargoFreight` | none | 1800 | `StationSignedCargoCrew` (3) | Grand, freight carrier, trading station | Scenario G-41 only | Freight dispatch |
| 21 | `StationDynamic` | `StationClassicBreachRule`, `StationDynamicCovertRule` | 900 | `StationEvacuationRoles` (no limit line) | Classic | Profile `dynamic`; L-70, M-84 | Dynamic director |
| 22 | `StationArenaDeathmatch` | none | 1800 | No `mapRoles`; the arena spawn uses `StationArenaDeathmatchRoles` (15) | Arena layout | Profile `arena`; M-85 | Arena and score rules |
| 23 | `StationGrandXenoborgs` | none | 1800 | `StationGrandXenoborgRoles` (30) | Grand, mothership | Profile `xenoborgs`; M-76 | Collector rules and mothership |

Notes:

- The breach ramping block is `firstAfterTicks` 120, `firstIntervalTicks` 600, `intervalStepTicks` 1,
  `minimumIntervalTicks` 600.
- Presets 6, 9, 10, 11 and 23 do not bind the communications console on the Grand map; the host installs the
  mode's own site instead. `thief` and `changeling` keep the console.
- Some systems on preset 2 (`StationGrand`), such as research, salvage and mail, are selected only by a
  scenario. See [Mechanics](../mechanics/README.md).

## Profile to preset

| Profile | Preset | Extra selection |
| --- | --- | --- |
| `greenshift` | `StationGrandGreenshift` | Default when no profile is given |
| `mindshield` | `StationGrand` | Mindshield site |
| `disposal` | `StationGrand` | Disposal route |
| `brig` | `StationGrand` | Brig timer |
| `guest-role` | `StationGrand` | Guest role offer |
| `evacuation` | `StationGrandEvacuation` | Needs the shuttle map |
| `zombie` | `StationZombie` | Needs the shuttle map |
| `outbreak` | `StationGrandZombieOutbreak` | Needs the shuttle map |
| `revolution` | `StationGrandRevolution` | |
| `dynamic` | `StationDynamic` | Classic map |
| `thief` | `StationGrandThief` | |
| `changeling` | `StationGrandChangeling` | |
| `revenant` | `StationGrandRevenant` | |
| `wizard` | `StationGrandWizard` | |
| `dragon` | `StationGrandDragon` | |
| `arena` | `StationArenaDeathmatch` | Arena layout |
| `xenoborgs` | `StationGrandXenoborgs` | Needs the mothership map |

The host checks each profile's required prototypes before the round. `greenshift`, `dynamic` and `changeling`
have no extra prototype check.

## Slot sets

| Slot set | Limit | Roles offered | Used by |
| --- | --- | --- | --- |
| `StationSignedGreenshiftCrew` | 3 | 16: the 14 core roles below, Atmospheric Technician, Passenger | `StationGrandGreenshift` |
| `StationSignedGrandMedicalCrew` | 30 | 23: all station roles except Station AI and Xenoborg Collector; 2 slots each for Station Engineer, Medical Doctor, Cargo Technician, Security Officer | `StationGrand` and 9 other presets |
| `StationGrandXenoborgRoles` | 30 | As above plus Xenoborg Collector (2) | `StationGrandXenoborgs` |
| `StationSignedGrandCrew` | 2 | The 14 core roles and Passenger | Solar, PACMAN, breach and plasma presets |
| `StationSignedGrandEngineCrew` | 2 | As `StationSignedGrandCrew`, with 2 Station Engineers | `StationGrandSingularity` |
| `StationSignedCargoCrew` | 3 | As `StationSignedGrandCrew` plus Quartermaster | AME, cargo and freight presets |
| `StationSignedGrandExtendedCrew` | 30 | As `StationSignedGrandCrew` | `StationGrandExtended` |
| `StationGrandSiliconRoles` | 2 | As `StationSignedGrandCrew` plus Station AI | Scenario B-11 only |
| `StationEvacuationRoles` | No limit line | Captain (1), Passenger | `StationDynamic` |
| `StationArenaDeathmatchRoles` | 15 | Passenger | `StationArenaDeathmatch` |

The 14 core roles, each with capacity 1, are Captain, Head of Personnel, Chief Engineer, Station Engineer, Chief
Medical Officer, Medical Doctor, Medical Intern, Paramedic, Chemist, Security Officer, Cargo Technician, Chef,
Bartender and Botanist. Passenger has no capacity line. Every slot set names `StationRoleObserver` as its observer.

## Roles and departments

| Department | Roles |
| --- | --- |
| Command | Captain |
| Engineering | Chief Engineer, Station Engineer, Atmospheric Technician, Technical Assistant |
| Medical | Chief Medical Officer, Medical Doctor, Medical Intern, Paramedic, Chemist |
| Science | Research Director |
| Cargo | Quartermaster, Cargo Technician, Salvage Specialist |
| Security | Security Officer, Warden, Detective |
| Service | Head of Personnel, Bartender, Chef, Botanist, Janitor |
| Civilian | Passenger |
| StationGrandSilicon | Station AI |
| StationGrandXenoborgs | Xenoborg Collector |

The Classic prototype file uses the same role IDs.

## Presets that are not in 0.87.0

StationClassic, StationExpanded, an early playtest preset, and the secret, survival, sandbox and meteor-trial modes
exist only in the private built-in Station. They are not in the package and no profile reaches them. "Classic"
ships only as the Classic map under `dynamic`.

## Terms

- [Preset](../glossary.md#preset) — a round definition in the package.
- [Profile](../glossary.md#profile) — a fixed runner name that selects a preset.
- [Slot set](../glossary.md#slot-set) — the roles a preset offers and the player limit.
- [Supporting grid](../glossary.md#supporting-grid) — a small map loaded next to the main map.

## See also

- [Rounds and profiles](../mechanics/rounds-and-profiles.md)
- [Presets and profiles](../extending/presets-and-profiles.md)
- [Limits](limits.md)
- [Scenario reference](scenarios.md)
