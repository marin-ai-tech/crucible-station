# Security

This page covers arrest and detention, security records, forensics, the armory, the mindshield implant, alert
levels and combat. Records, forensics and the armory are installed in the five StationGrand profiles. The brig
timer runs in `shift` and `brig`, the mindshield site in `mindshield`. Combat runs in every round through
the `combat` module.

## On this page

- [Brig](#brig)
- [Security records](#security-records)
- [Forensics](#forensics)
- [Armory](#armory)
- [Mindshield](#mindshield)
- [Alert levels](#alert-levels)
- [Combat](#combat)
- [Terms](#terms)
- [See also](#see-also)

## Brig

**What players do.** A Security Officer stuns a suspect with a baton, cuffs them, puts them in the west brig cell
and sets the brig timer. When the timer runs out, the cell door opens.

**Rules that matter.**

- `StationBatonStun` lasts 100 ticks and blocks moving, interacting, context menus, timed actions and attacks.
- `StationDetained` (cuffs) lasts 20000 ticks and blocks interacting, context menus, attacks and timed actions.
  The status itself does not list movement.
- The brig timer is a device with an arm port, a trigger port, an output and a release port. Officers use it within
  1.5.
- The officer switches combat mode with the `StationToggleCombat` action.

**Configuration.** `statusDefinition` `StationBatonStun` and `StationDetained` in
[`grand-prototypes.yml`](../../plugin-source/content/station-plugin/package/grand-prototypes.yml). The timer is the
`CrucibleGrandBrigTimer` entity prototype; timing comes from the `device-timer` module.

**Profiles.** `shift` and `brig`. The host binds the timer to a specific airlock and baton on the Grand map.

**Tested by.** H-46 (stun, cuff, brig timer, door opens on timer).

## Security records

**What players do.** Security sets a crew member's wanted status at the records terminal. Officers nearby see the
status as an icon on their HUD.

**Rules that matter.** The terminal works within 2.0. The HUD icon shows within 5.0. Records belong to the round
and do not carry over.

**Profiles.** StationGrand profiles. The host installs the terminal when the preset is `StationGrand` and the
terminal prototype exists.

**Tested by.** H-47.

## Forensics

**What players do.** The Detective collects traces from a scene into a sealed case and compares them with
voluntary reference samples on the trace analyzer.

**Rules that matter.** The site has a sealed case, a reference stand, a trace analyzer and a trace kit. Evidence
belongs to the round. The Detective works within 2.0.

**Profiles.** StationGrand profiles.

**Tested by.** H-48 (fingerprints and fibres).

## Armory

**What players do.** The Warden opens the armory gate and issues a pistol from the rack.

**Rules that matter.** The west armory gate uses the access rule `CrucibleGrandArmoryAndBrig`, which needs both
`Armory` and `Brig`. The pistol leaves the rack's `armory_issue` slot. The Warden works within 2.0.

**Configuration.** `accessRuleProfile` `CrucibleGrandArmoryAndBrig`.

**Profiles.** StationGrand profiles.

**Tested by.** H-49.

## Mindshield

**What players do.** A crew member receives a mindshield implant from the applicator. A revolutionary recruiter
then tries to convert that player with a flash, and the implant blocks it.

**Rules that matter.** The recruitment flash works within 2.0. The scenario uses the Chief Engineer and a Station
Engineer.

**Profiles.** `mindshield`. In a shift with a revolution, command and security are protected from the start.

**Tested by.** H-50.

## Alert levels

**What players do.** The Captain declares Red alert from the communications console, and the crew gets the
announcement "Red alert declared for the station."

**Rules that matter.**

- Only the Captain can declare it, and only while wearing an ID card with `Command` access.
- The console has two alert levels in 0.88.0: green and red. The context action is "Declare Red alert" and asks
  for confirmation. It works only while the level is green.

**Profiles.** The comms console is bound in every Grand profile except `revolution`, `revenant`, `wizard`, `dragon`
and `xenoborgs`. The scenario runs on `greenshift`; other profiles were not tested for this action.

**Tested by.** H-52.

## Combat

**What players do.** Players fight in melee, fire a pistol that tracks its chamber and magazine, and block shots
with a riot shield.

**Rules that matter.**

| Record | Key values |
| --- | --- |
| `combatShot` `StationMk58Shot` | One shot every 6 ticks, aim range 50, ammunition from the `gun_magazine` slot |
| `combatProjectile` `StationPistolBullet` | Speed 40, lives 300 ticks, 16 Piercing |
| `combatGuard` `StationRiotBlock` | 360 degree arc, shots only, reduces Piercing by 3 passive and raised |

The package defines 7 melee records (`combatMelee`). Restraints and hit status come from the same module.

**Profiles.** All profiles.

**Tested by.** No scenario of its own. H-46, H-49 and M-85 use combat.

## Terms

- [Profile](../glossary.md#profile) — a runner name for a playable round setup.
- [Prototype](../glossary.md#prototype) — a data record in the package.
- [Acceptance scenario](../glossary.md#acceptance-scenario) — a scripted server run with an ID such as H-46.

## See also

- [Mechanics map](README.md)
- [Comms](comms.md)
- [Antagonists and modes](antagonists-and-modes.md#revolution)
- [Crew and access](crew-and-access.md#doors-and-access)
