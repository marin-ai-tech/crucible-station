# Rounds and profiles

A round in Station 0.88.0 starts in the lobby, runs one preset on one map, and ends with a results screen. The
operator chooses the preset indirectly, by naming one of 18 fixed profiles in the server settings. This page explains
that choice, what each profile turns on, and the round-level mechanics: evacuation, random events, guest roles,
late join and observers.

## On this page

- [Choosing a profile](#choosing-a-profile)
- [The 18 profiles](#the-18-profiles)
- [Round flow](#round-flow)
- [Evacuation shuttle](#evacuation-shuttle)
- [Round results](#round-results)
- [Random events](#random-events)
- [Guest role](#guest-role)
- [Late join](#late-join)
- [Observer](#observer)
- [Recovery after a restart](#recovery-after-a-restart)
- [Terms](#terms)
- [See also](#see-also)

## Choosing a profile

Set `game.mode` in `server.toml` and start `./station-server run`. The default is `shift`, the ordinary game. The test
bench takes the same names with `runner.py --serve-grand --station-profile <name>` and uses `greenshift` without one.
Any other name is refused: the runner accepts exactly the 18 names in its `LISTENER_PROFILES` table, and the host
accepts the same list. See the [command-line reference](../reference/runner-cli.md).

Before the round starts, the host checks that the package holds every prototype the profile needs. If one is
missing, startup fails with "selected Station profile requires signed prototype" and the prototype ID. Profiles
that use the evacuation shuttle also fail if the shuttle map is missing.

A profile and a preset are different things. The profile is the runner name. The preset is the round definition
in the package. Five profiles share the `StationGrand` preset. `shift` switches on all sites that fit together on
one map; the other four switch on one of them.

## The 18 profiles

| Profile | Preset | Map | Slot set (limit) | What it adds |
| --- | --- | --- | --- | --- |
| `shift` (server default) | `StationGrand` | Grand and shuttle | `StationSignedGrandMedicalCrew` (30) | All sites of the ordinary shift, the shuttle and the antagonist modes |
| `greenshift` (bench default) | `StationGrandGreenshift` | Grand | `StationSignedGreenshiftCrew` (3) | Base station, console commands |
| `mindshield` | `StationGrand` | Grand | `StationSignedGrandMedicalCrew` (30) | StationGrand sites plus the mindshield site |
| `disposal` | `StationGrand` | Grand | `StationSignedGrandMedicalCrew` (30) | StationGrand sites plus the disposal route |
| `brig` | `StationGrand` | Grand | `StationSignedGrandMedicalCrew` (30) | StationGrand sites plus the brig timer |
| `guest-role` | `StationGrand` | Grand | `StationSignedGrandMedicalCrew` (30) | StationGrand sites plus the guest role offer |
| `evacuation` | `StationGrandEvacuation` | Grand and shuttle | `StationSignedGrandMedicalCrew` (30) | Evacuation shuttle |
| `zombie` | `StationZombie` | Grand and shuttle | `StationSignedGrandMedicalCrew` (30) | Zombie mode, shuttle |
| `outbreak` | `StationGrandZombieOutbreak` | Grand and shuttle | `StationSignedGrandMedicalCrew` (30) | Zombie event, shuttle |
| `revolution` | `StationGrandRevolution` | Grand | `StationSignedGrandMedicalCrew` (30) | Revolution |
| `dynamic` | `StationDynamic` | Classic | `StationEvacuationRoles` (no limit line) | Dynamic director |
| `thief` | `StationGrandThief` | Grand | `StationSignedGrandMedicalCrew` (30) | Thief |
| `changeling` | `StationGrandChangeling` | Grand | `StationSignedGrandMedicalCrew` (30) | Changeling |
| `revenant` | `StationGrandRevenant` | Grand | `StationSignedGrandMedicalCrew` (30) | Revenant |
| `wizard` | `StationGrandWizard` | Grand | `StationSignedGrandMedicalCrew` (30) | Wizard |
| `dragon` | `StationGrandDragon` | Grand | `StationSignedGrandMedicalCrew` (30) | Space dragon |
| `arena` | `StationArenaDeathmatch` | Arena layout | `StationArenaDeathmatchRoles` (15) | Deathmatch |
| `xenoborgs` | `StationGrandXenoborgs` | Grand and mothership | `StationGrandXenoborgRoles` (30) | Xenoborgs |

"StationGrand sites" means the systems the host installs for the `StationGrand` preset: resuscitation supplies,
the crew monitor, cloning, the bar, hydroponics, the kitchen route, the armory, the construction yard, security
records and forensics. `shift` adds the solar array, the contained engine, the backup generator, the panic exhaust,
chemistry, bounties and the freight carrier, salvage, mail, research, the artifact, the anomaly, the brig timer,
butchery, disposal, PDAs and the guest role. See [Mechanics](README.md) for each.

The package defines 23 presets. The 18 profiles reach 14 of them. The other 9 run only in acceptance scenarios.
See [Profiles and presets](../reference/profiles-and-presets.md).

## Round flow

1. **Lobby.** Players connect and choose a job. `game.lobby_seconds` sets the lobby length.
2. **Preparation.** The host loads the map and the supporting grids the preset needs, then installs the systems
   for the preset. A failure here cancels the round before roles are assigned.
3. **Round.** Players spawn by job. `game.round_seconds` sets the round length. In the shift the
   shuttle is called so that it leaves when this time runs out.
4. **End.** The round ends by evacuation, by a mode's own end condition (for example the Deathmatch score
   limit), or when the round time runs out. The host records the results and sends them to every client. After
   15 seconds the next lobby opens.

A new round starts clean. It gets its own preset, slots and timers, and late requests from the previous round
change nothing.

## Evacuation shuttle

**What players do.** The Captain calls the shuttle from the communications console. The shuttle arrives, docks
at the station's gangway, waits, and leaves. Players in the evacuation zone at the deadline count as evacuated.
The results screen follows.

**Rules that matter.**

- The countdown is the preset's `evacuationTicks`: 5400 ticks for `StationGrand`, 900 for `StationDynamic`
  and 1800 for every other package preset. At the host's default rate of 30 ticks per second these are three minutes,
  half a minute and one minute.
- In the shift the shuttle is called automatically when the rest of the round time equals the countdown. An earlier
  call from the console keeps its own deadline.
- The shuttle is the supporting grid `grand-evacuation-shuttle.yml`: a 5 by 5 deck around a 3 by 3 cabin. Its
  flight takes 150 ticks. It leaves the dock 180 ticks before the deadline.
- On the deadline tick the host records one result per participant from their position. A called shuttle cannot
  be recalled in these profiles.

**Configuration.** `evacuationTicks` in
[`grand-preset.yml`](../../plugin-source/content/station-plugin/package/grand-preset.yml); the gangway prototype
`CrucibleGrandEvacuationGangway`, which the profile check requires.

**Profiles.** `shift`, `evacuation`, `zombie` and `outbreak`.

**Tested by.** L-69. The runner also accepts `L-69-blocked`, a variant in which an obstacle blocks the shuttle's
route; it is not one of the 74 counted scenarios.

## Round results

**What players see.** At the end of the round each client shows the results: how the round ended, each
player's outcome, and any objectives.

**Rules that matter.** The host fixes the results once, on the server. Modes can add their own outcomes, for
example the hidden role's goal in `dynamic`.

**Tested by.** L-69 and the mode scenarios L-67, L-68, M-76 and M-85.

## Random events

**What players do.** An authored incident happens during the round and the crew responds to it from their spawn
points.

**Rules that matter.** In 0.88.0 the only random event that a playable profile runs is the Classic breach
incident, chosen by the Dynamic director. See [Dynamic](antagonists-and-modes.md#dynamic).

**Profiles.** `dynamic`, on the Classic map.

**Tested by.** L-70, on the `StationDynamic` preset.

## Guest role

**What players do.** An observer accepts an emergency response offer and enters the round as an "Emergency
response volunteer".

**Rules that matter.** The guest offer uses its own prototype, `CrucibleGrandReliefVolunteer`. The host installs
the offer site only when the profile selects it.

**Profiles.** `shift` and `guest-role`.

**Tested by.** L-71.

## Late join

A player who connects after the round starts joins as Passenger or into a free slot of the preset's slot set.
L-72 tests it on the `StationGrand` preset. See [Crew and access](crew-and-access.md#late-join).

## Observer

**What players do.** A player can watch the round without a body. The observer can toggle ghosts, lighting and
field of view on their own client.

**Rules that matter.** A slot set that names an `observer` adds an observer spawn point. Every slot set in the
package names `StationRoleObserver`, which uses the body `MobObserver`.

**Configuration.** `roleObserver` and the `observer` field of `roleSlotSet`.

**Profiles.** Grand profiles. `dynamic` and `arena` load their maps through their own paths.

**Tested by.** No scenario of its own.

## Recovery after a restart

The runner can record a rollback witness and replay admissions after a cold restart, so that clients regain their
roles and bodies. This is an operator procedure, not a game mechanic. See the
[operator handbook](../handbook/01-operator.md).

## Terms

- [Profile](../glossary.md#profile) — a runner name for a playable round setup.
- [Preset](../glossary.md#preset) — the round definition a profile selects.
- [Slot set](../glossary.md#slot-set) — the roles a preset offers and the player limit.
- [Supporting grid](../glossary.md#supporting-grid) — a small map loaded next to the main map.
- [Round](../glossary.md#round) — one game from lobby to results.

## See also

- [Profiles and presets reference](../reference/profiles-and-presets.md)
- [Antagonists and modes](antagonists-and-modes.md)
- [Runner CLI](../reference/runner-cli.md)
- [Presets and profiles](../extending/presets-and-profiles.md)
