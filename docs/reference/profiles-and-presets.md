# Profiles and presets

The Station 0.88.1 package defines 23 round presets. The server offers 18 profiles, and those profiles select 14
of the presets. The other 9 presets run only in acceptance scenarios. This page lists every preset with its
rules, slot set and map, which profile or scenario reaches it, and what the host installs for it. It also lists
what the `shift` profile contains, the 10 slot sets and the 25 roles.

## On this page

- [Profiles and presets in brief](#profiles-and-presets-in-brief)
- [Preset fields](#preset-fields)
- [All 23 presets](#all-23-presets)
- [Profile to preset](#profile-to-preset)
- [The shift](#the-shift)
- [Antagonist modes in the shift](#antagonist-modes-in-the-shift)
- [Slot sets](#slot-sets)
- [Roles and departments](#roles-and-departments)
- [Presets that are not in 0.88.1](#presets-that-are-not-in-0881)
- [Terms](#terms)
- [See also](#see-also)

## Profiles and presets in brief

- A **preset** is a round definition in the package: hub, rules, evacuation countdown and slot set.
- A **profile** is a fixed mode name. You set it as `game.mode` in `server.toml`, or pass it to the test bench with
  `--station-profile`. Each profile maps to one preset.
- Several profiles can share a preset. `shift`, `mindshield`, `disposal`, `brig` and `guest-role` all use
  `StationGrand` and differ only in what the host switches on.
- You cannot add a profile with data. The list is fixed in the runner (`LISTENER_PROFILES`) and in the host
  (`SignedStationProfile`). See [Presets and profiles](../extending/presets-and-profiles.md).

## Preset fields

21 presets live in
[`grand-preset.yml`](../../plugin-source/content/station-plugin/package/grand-preset.yml), which the build compiles
into `station.so`. That file uses 4,057 of its 4,096 bytes. Two presets, `StationArenaDeathmatch` and
`StationGrandXenoborgs`, live in the prototype files instead (both
[`grand-prototypes.yml`](../../plugin-source/content/station-plugin/package/grand-prototypes.yml) and
[`classic-prototypes.yml`](../../plugin-source/content/station-plugin/package/classic-prototypes.yml)).

| Field | Meaning | Values in 0.88.1 |
| --- | --- | --- |
| `id` | Preset ID. The host must know it. | 23 IDs below |
| `hub` | Role hub | `station-roles` for every preset |
| `rules` | Rule prototypes the round runs, in order | Empty for most; see the table |
| `evacuationTicks` | Evacuation countdown, at 30 ticks in a second | 1800; `StationGrand` 5400 (three minutes); `StationDynamic` 900 |
| `mapRoles` | `{slotSet, fallback}` | Fallback `Passenger` everywhere |
| `ramping` | Schedule for repeated rule events | Only `StationGrandBreachRecovery` |

## All 23 presets

"StationGrand sites" are the systems the host installs when the preset is `StationGrand` and their prototypes
exist: resuscitation supplies, the crew monitor, cloning, the bar, hydroponics, the kitchen pantry route, the
armory, the construction yard, security records and forensics.

| # | Preset | Rules | Evac. ticks | Slot set (limit) | Map | Reached by | What the host installs |
| --- | --- | --- | --- | --- | --- | --- | --- |
| 1 | `StationGrandGreenshift` | none | 1800 | `StationSignedGreenshiftCrew` (3) | Grand | Profile `greenshift`; H-52, K-61, K-62 | Base station; console commands |
| 2 | `StationGrand` | none | 5400 | `StationSignedGrandMedicalCrew` (30) | Grand; `shift` also loads the shuttle, the freight grids and the derelict | Profiles `shift`, `mindshield`, `disposal`, `brig`, `guest-role`; most scenarios | StationGrand sites, plus the profile's features |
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
- Some systems on preset 2 (`StationGrand`), such as research, salvage and mail, are switched on by the `shift` profile
  or by their scenario, not by the preset alone. See [Mechanics](../mechanics/README.md).
- "Scenario C-15 only" and the like speak about the preset. The shift has its own contained engine, solar and PACMAN
  sites and does not use the presets 12, 15 and 16 for them.

## Profile to preset

| Profile | Preset | Extra selection |
| --- | --- | --- |
| `shift` | `StationGrand` | The sites of every department, the shuttle and the antagonist mode. Default of `station-server`. Needs the shuttle map |
| `greenshift` | `StationGrandGreenshift` | Default of the test bench |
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

## The shift

The `shift` profile puts the sites of every department into one round on the Grand map:

| Area | What is there |
| --- | --- |
| Engineering | Solar array, contained engine, PACMAN backup, construction yard |
| Atmospherics | Panic exhaust |
| Medical | Resuscitation supplies, cloning, crew monitor, chemistry laboratory |
| Science | Research, xenoarchaeology, anomaly |
| Cargo | Bounties with the freight carrier, salvage, mail |
| Security | Armory, brig timer, security records, forensics |
| Service | Kitchen with its order route, butchery, hydroponics, bar, janitorial, disposal |
| Whole station | PDAs, communications console, guest role, evacuation shuttle |

The shuttle is called `evacuationTicks` before the round time runs out, that is three minutes. The captain can call it
earlier from the communications console.

Some systems are not in the shift:

- The AME, the gas pipeline, the plasma leak, the fire response site and the radiation clinic. Their sites need the
  same cells or the same supply office as a site that is there.
- The mindshield implant site and the new cable branch. In a revolution shift the command and security jobs are
  protected without implants.
- Station AI and cyborgs, which need another slot set, and the cryogenic capsule, which has no place on the Grand map.

## Antagonist modes in the shift

When a round of the `shift` profile is prepared, the server may add one antagonist mode. The round keeps the
`StationGrand` preset, its sites and its shuttle. The setting `game.antagonists` controls the choice:

| Value | What happens |
| --- | --- |
| `random` | The server makes an equal choice between a calm shift and every mode that fits the crew. This is the default |
| `none` | Every shift is calm |
| A mode name | Every shift has that mode, if it fits the crew. Otherwise the shift is calm |

| Mode | Ready players at least | Needs a volunteer |
| --- | --- | --- |
| `thief` | 5 | Yes |
| `changeling` | 8 | Yes |
| `revenant` | 8 | No; an observer takes the role |
| `revolution` | 10 | Yes; the first volunteer whose job is not protected leads it |
| `dragon` | 10 | No; an observer takes the role |
| `zombie` | 15 | No |

A player volunteers in the lobby with the console command `roleconsent true`. In a `zombie` shift the outbreak begins
after a sixth of the round time, but at most five minutes into the round.

The server log names the chosen mode; the players are not told. The test bench has no such setting, so its shifts are
calm. Wizard, xenoborgs, dynamic and Deathmatch stay separate profiles. The modes in the shift are covered by the
server-side check [`shift-modes`](scenarios.md#joint-checks-of-the-shift); they have not been tried with live players.

## Slot sets

| Slot set | Limit | Roles offered | Used by |
| --- | --- | --- | --- |
| `StationSignedGreenshiftCrew` | 3 | 16: the 14 core roles below, Atmospheric Technician, Passenger | `StationGrandGreenshift` |
| `StationSignedGrandMedicalCrew` | 30 | 23: all station roles except Station AI and Xenoborg Collector; 2 slots each for Station Engineer, Medical Doctor, Cargo Technician, Security Officer | `StationGrand`, so also the shift, and 9 other presets |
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

## Presets that are not in 0.88.1

StationClassic, StationExpanded, an early playtest preset, and the secret, survival, sandbox and meteor-trial modes
exist only in the private built-in Station. They are not in the package and no profile reaches them. "Classic"
ships only as the Classic map under `dynamic`.

## Terms

- [Preset](../glossary.md#preset) — a round definition in the package.
- [Profile](../glossary.md#profile) — a fixed mode name that selects a preset.
- [Shift](../glossary.md#shift) — the default profile of `station-server`.
- [Antagonist mode](../glossary.md#antagonist-mode) — the threat of one shift.
- [Slot set](../glossary.md#slot-set) — the roles a preset offers and the player limit.
- [Supporting grid](../glossary.md#supporting-grid) — a small map loaded next to the main map.

## See also

- [Modes](../game/modes.md) — the same modes, written for players.
- [Rounds and profiles](../mechanics/rounds-and-profiles.md)
- [Presets and profiles](../extending/presets-and-profiles.md)
- [Limits](limits.md)
- [Scenario reference](scenarios.md)
