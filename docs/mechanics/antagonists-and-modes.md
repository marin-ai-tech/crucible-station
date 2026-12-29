# Antagonists and modes

Station 0.88.1 ships ten round modes beyond the plain shift. Each has its own profile and preset, and six of them can
also appear in the ordinary shift; see [In the ordinary shift](#in-the-ordinary-shift). Each
mode is an original, authored slice on the Grand map, the Classic map or the arena: a fixed site, a short
briefing, and a clear win or loss for each side. None is a full copy of the Space Station 14 game mode with the
same name. The quoted briefings and goals below are the text the host shows players.

## On this page

- [In the ordinary shift](#in-the-ordinary-shift)
- [Revolution](#revolution)
- [Zombie](#zombie)
- [Changeling](#changeling)
- [Thief](#thief)
- [Wizard](#wizard)
- [Xenoborgs](#xenoborgs)
- [Space dragon](#space-dragon)
- [Revenant](#revenant)
- [Dynamic](#dynamic)
- [Deathmatch](#deathmatch)
- [Not in 0.88.1](#not-in-0881)
- [Terms](#terms)
- [See also](#see-also)

## In the ordinary shift

The `shift` profile picks at most one mode for each round. `game.antagonists` decides how: `random` (default), `none`,
or the name of one mode. The choice is made when the round starts, from the number of ready players.

| Mode | Ready players needed | Needs consent |
| --- | --- | --- |
| `thief` | 5 | yes |
| `changeling` | 8 | yes |
| `revenant` | 8 | observer offer |
| `dragon` | 10 | observer offer |
| `revolution` | 10 | yes |
| `zombie` | 15 | no |

With too few players the round stays calm, and the crew is not told which mode was picked. Every one of these rounds
can end with the shuttle. A revolution also ends when one side wins, and an outbreak when everyone has turned.
[Antagonist modes](../game/modes.md) describes them for players. Wizard, Xenoborgs, Dynamic and Deathmatch
are available only as profiles of their own.

## Revolution

**What players do.** Revolutionary leaders recruit crew with a flash. Their goal is "Neutralize the station
command." The crew's goal is "Defeat every revolutionary leader."

**Rules that matter.** The recruitment tool has no charge limit. A mindshield implant blocks recruitment; see
[Mindshield](security.md#mindshield). In the `revolution` profile the
host installs the revolution site instead of the communications console; in the shift both exist.

**Profiles.** `shift` and `revolution` (preset `StationGrandRevolution`).

**Tested by.** L-67 runs two separate rounds from the same preset, map and seed, one for each outcome.

## Zombie

**What players do.** An outbreak starts and the station is told: "An outbreak has been confirmed. Avoid contact
and evacuate with uninfected crew." A bitten player incubates, then turns and is told to enter combat mode and
bite with an empty hand. Survivors evacuate on the shuttle.

**Rules that matter.**

- Incubation lasts 90 ticks.
- The medical analyzer shows a clinical status: clear, incubating or turned.
- A turned player cannot operate the communications console.
- The round ends by evacuation, so the shuttle map is required.

**Profiles.** `shift`, `zombie` (preset `StationZombie`, rule `StationZombieModeRule`), and `outbreak` (preset
`StationGrandZombieOutbreak`, rule `StationGrandZombieOutbreakRule`). All use the same zombie logic and the
shuttle.

**Tested by.** L-68, on the `outbreak` preset. No scenario runs the `StationZombie` preset.

## Changeling

**What players do.** The changeling uses an empty hand on a dead crew member to absorb a sample. From their own
context menu they take on the sampled identity, change back, and evolve a new ability. The goal is "Absorb a crew
member, assume the sampled identity and evolve an ability."

**Rules that matter.**

| Action | Cost |
| --- | --- |
| Assume sampled identity | 2 chemicals |
| Restore original identity | None listed |
| Evolve regenerative surge | 2 evolution points |
| Use regenerative surge | 3 chemicals |

The changeling holds at most 6 chemicals and works within 1.5.

**Profiles.** `shift` and `changeling`. The profile also registers the lobby consent step used by Dynamic.

**Tested by.** M-73.

## Thief

**What players do.** The thief drops an extraction beacon on a corridor floor, takes the station's original
founding medal from its display, and sends it out through the beacon. The goal is "Recover the station's
original founding medal through your extraction beacon."

**Rules that matter.** The medal is `CrucibleStationHistoryMedal` and the beacon `CrucibleThiefExtractionBeacon`.
The thief works within 1.5.

**Profiles.** `shift` and `thief`. The profile also registers the lobby consent step used by Dynamic.

**Tested by.** M-74. The scenario title also names a pet; the accepted run covers the collection item.

## Wizard

**What players do.** The wizard starts in a lair with five WizCoin, learns two spells, and flies a shuttle to the
station. The goal is "Reach Grand and survive the shift." One spell is an arc attack; the other turns a target
into a moth. The crew wins by defeating the wizard.

**Profile.** `wizard`. The profile also registers the lobby consent step used by Dynamic.

**Tested by.** M-75 (shop, attack spell, polymorph).

## Xenoborgs

**What players do.** Up to two Xenoborg Collectors work from a mothership docked by a gangway. Their goal is
"Deliver three original crew brains to the mothership core." The crew's goal is "Destroy the mothership core."

**Rules that matter.**

- The mothership is the supporting grid `grand-xenoborg-mothership.yml`, a 7 by 5 ship with an eastern gangway.
- The Xenoborg Collector role has its own body, slots and the `XenoborgServiceWrench` recipe (200 Steel, 30
  ticks).
- Collector movement, extraction, shuttle use and brain deposits all come from player input. The result freezes
  once the quota of three brains is met.

**Profile.** `xenoborgs` (slot set `StationGrandXenoborgRoles`, limit 30, with 2 collector slots).

**Tested by.** M-76, both outcomes. The scenario stages the crew bodies itself.

## Space dragon

**What players do.** A player takes the space dragon offer. The dragon must "Open the two carp rifts in
Arrivals", then "Keep a carp rift open or survive the crew's response." The crew must "Defeat the dragon and seal
any rift it opens."

**Rules that matter.** Carp are hostile AI creatures in the `StationAiHostile` faction. Their task
`StationCarpHunt` approaches a target to 1.2, deals 7 Slash on contact, then waits 30 ticks.

**Configuration.** `aiFaction` and `aiTask` in
[`grand-prototypes.yml`](../../plugin-source/content/station-plugin/package/grand-prototypes.yml).

**Profiles.** `shift` and `dragon`.

**Tested by.** M-77 (rifts and carp).

## Revenant

**What players do.** A player takes the revenant offer. The briefing says to siphon living crew to collect
essence, buy and select a rite at an Arrivals control, and use the same control to go back to siphoning. The
crew wins by destroying the revenant with Holy damage, for example with a consecrated staff.

**Profiles.** `shift` and `revenant`.

**Tested by.** M-78 (essence and damage).

## Dynamic

**What players do.** On the Classic map, a director picks round rules from a budget. One possible rule is a
breach incident the crew must handle. The other is a covert hidden role: one player, who agreed in the lobby,
must deliver a brown briefcase to the west end of the common corridor. The hidden role is revealed only in the
round results.

**Rules that matter.**

| Setting | Value |
| --- | --- |
| Budget | 5 |
| Cadence | 1800 ticks |
| `StationClassicBreachRule` cost | 2 |
| `StationDynamicCovertRule` cost | 3 |
| Evacuation countdown | 900 ticks |

A player's lobby consent applies only to the next round and replaces an earlier choice.

**Configuration.** The rules list of `StationDynamic` in
[`grand-preset.yml`](../../plugin-source/content/station-plugin/package/grand-preset.yml). The budget, cadence and
costs are host constants.

**Profile.** `dynamic`, the only profile on the Classic map. It uses the `StationEvacuationRoles` slot set
(Captain and Passenger).

**Tested by.** M-84 (director runs rules by budget) and L-70 (an event resolved by the crew).

## Deathmatch

**What players do.** Up to 15 players spawn as Passengers in the arena "Crucible Ring" and fight. A killed player
respawns. The first player to reach the score limit ends the round.

**Rules that matter.**

| Setting | Value |
| --- | --- |
| Arena size | 19 by 15 tiles |
| Score limit | 3 |
| Respawn delay | 30 ticks |
| Spawn protection | 10 ticks |
| End reason | "Deathmatch score limit reached" |

The arena is built from code. The package ships that code as `payload/maps/arena-layout.rs`.

**Profile.** `arena` (slot set `StationArenaDeathmatchRoles`, limit 15, Passenger only).

**Tested by.** M-85 (score, respawn, end by score).

## Not in 0.88.1

These modes have open scenarios and are not part of the package: traitor uplink (L-65), nuclear operatives
(L-66), ninja (M-79), paradox clone (M-80), sleeper agents (M-81), lone operative (M-82) and the derelict borg
guest role (M-83). Some have partial code in the private built-in Station only.

## Terms

- [Profile](../glossary.md#profile) — a runner name for a playable round setup.
- [Preset](../glossary.md#preset) — the round definition a profile selects.
- [Supporting grid](../glossary.md#supporting-grid) — a small map loaded next to the main map, such as the mothership.
- [Classic](../glossary.md#classic) — the compact original map used by `dynamic`.

## See also

- [Rounds and profiles](rounds-and-profiles.md)
- [Security](security.md)
- [Scenario reference](../reference/scenarios.md)
- [Profiles and presets reference](../reference/profiles-and-presets.md)
