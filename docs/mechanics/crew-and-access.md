# Crew and access

This page covers how a player becomes a crew member and moves through the station: the lobby and job choice,
the body and its inventory, doors, ID cards and airlock wiring. Most of it runs in every Grand profile because
the host loads the access, interaction and roles systems for every round. Two parts, airlock wiring and station
AI door control, are switched on only in scenario runs.

## On this page

- [Lobby, jobs and spawn](#lobby-jobs-and-spawn)
- [Late join](#late-join)
- [Inventory and items](#inventory-and-items)
- [Pulling and buckling](#pulling-and-buckling)
- [Hunger and food](#hunger-and-food)
- [Doors and access](#doors-and-access)
- [ID console](#id-console)
- [Unpowered airlocks](#unpowered-airlocks)
- [Airlock wiring](#airlock-wiring)
- [Station AI door control](#station-ai-door-control)
- [Terms](#terms)
- [See also](#see-also)

## Lobby, jobs and spawn

**What players do.** Players wait in the lobby, choose a job and spawn at that job's spawn point on the map.
They arrive with a body, a starting kit and an ID card for their role.

**Rules that matter.**

- The preset names a slot set and a fallback role in `mapRoles`. When a role is full or not offered, the player
  gets the fallback role. Every package preset uses `Passenger` as the fallback.
- A slot set lists roles with a `capacity` each and an overall `limit`. The limit is the most playable slots
  that can be filled at once. Passenger has no capacity line, so only the limit bounds it.
- The `greenshift` slot set (`StationSignedGreenshiftCrew`) has a limit of **3** players and offers 16 roles.
  The StationGrand slot set (`StationSignedGrandMedicalCrew`) has a limit of **30** and offers 23 roles, with
  two slots each for Station Engineer, Medical Doctor, Cargo Technician and Security Officer.
- The package defines 25 roles in 10 departments. See the role list in
  [Profiles and presets](../reference/profiles-and-presets.md#slot-sets).

**Configuration.** All in
[`grand-prototypes.yml`](../../plugin-source/content/station-plugin/package/grand-prototypes.yml):

| Prototype kind | Fields you change | Effect |
| --- | --- | --- |
| `role` | `department`, `body`, `equipment` (slot to item), `equipmentContents` | What a role spawns with |
| `roleSlotSet` | `limit`, `slots` (`role`, `capacity`), `observer` | Which roles a preset offers and how many |
| `inventoryTemplate` | `slots` (`id`, `category`) | The body's hand and worn slots |
| `roundPreset` | `mapRoles: {slotSet, fallback}` | Which slot set a preset uses |

The slot set of a playable preset lives in
[`grand-preset.yml`](../../plugin-source/content/station-plugin/package/grand-preset.yml). Mind the 4,096-byte
budget of that file; see [Limits](../reference/limits.md).

**Profiles.** All Grand profiles. `dynamic` uses `StationEvacuationRoles` on the Classic map (Captain and
Passenger). `arena` spawns every player as Passenger through its own spawn policy.

**Tested by.** A-01 runs ordinary role admission on the Grand map under the `StationGrand` preset.

**Limits.** You cannot add a new profile with data alone. See
[Presets and profiles](../extending/presets-and-profiles.md).

## Late join

**What players do.** A player who connects after the round starts joins as a Passenger or into a free slot.

**Rules that matter.** The same slot set and fallback apply. A late player enters the running round, not the
first spawn batch.

**Profiles.** All Grand profiles.

**Tested by.** L-72 admits a player into an already running `StationGrand` round.

## Inventory and items

**What players do.** Players pick items up, hold them in either hand, wear clothing and store items in a backpack.

**Rules that matter.**

- The `StationHumanoid` template has two hands (`right`, `left`) and 15 worn slots, among them `id`, `ears`,
  `back`, `belt` and two pockets.
- The standard backpack holds a 6 by 3 storage grid. Each item has a `width` and `height` in that grid.
- Item `categories` decide where an item fits: `Handheld`, `Wearable` and the other slot categories (9 in the
  package).

**Configuration.** `inventoryTemplate`, `slotCategory` and the `Item` and `StorageContainer` components of
entity prototypes.

**Profiles.** All profiles.

**Tested by.** A-02 carries one issued headset through pickup, storage and wearing.

## Pulling and buckling

**What players do.** Players pull a crate or a body and buckle someone to a chair or bed.

**Rules that matter.** Pulling and buckling are core interaction rules. The Grand map does not place the crate
and chair used in the scenario; the scenario stages them in the medical bay.

**Profiles.** The rules run in all profiles. The staged crate and chair appear only in the scenario.

**Tested by.** A-03.

## Hunger and food

**What players do.** Players get hungry and thirsty over the round and eat or drink to recover.

**Rules that matter.** The `StationSurvivalNeeds` metabolism profile tracks two needs, Satiety and Thirst. Each
starts at 7.0, caps at 10.0 and changes at a rate of -1.0. The thresholds are:

| Need | 0 | 3 | 6 |
| --- | --- | --- | --- |
| Satiety | Empty | Hungry | Sated |
| Thirst | Parched | Thirsty | Okay |

**Configuration.** `metabolismProfile` (needs, thresholds, digestion stage) and the `StationMealPortion`
substance.

**Profiles.** The host registers body needs for every round. The A-04 kitchen site and the test Chef's needs
are switched on only by the scenario.

**Tested by.** A-04: the Chef develops hunger, picks up food and eats.

## Doors and access

**What players do.** Department doors open only for crew whose ID card carries the right access.

**Rules that matter.**

- A door's `CredentialReader` lists allowed sets of access tags, for example `[[Cargo]]`. A door opens when at
  least one set is fully matched by the tags on the cards the player holds or wears.
- An ID card carries its tags in an `AccessCredential` component, for example `[Common, Cargo]` on the cargo
  card.
- The server decides every door transition. A refused door keeps its state and collision.
- The package defines 31 access tags, from `Common` and `Maintenance` to `Armory` and `Chapel`. An
  `accessRuleProfile` can name a combined rule; the package has one, `CrucibleGrandArmoryAndBrig`.

**Configuration.** `accessTag`, `accessRuleProfile`, and the `CredentialReader` and `AccessCredential`
components in entity prototypes.

**Profiles.** All Grand profiles.

**Tested by.** B-07 checks both department readers through ordinary player input.

## ID console

**What players do.** The Head of Personnel puts a card into the credential administration console and changes
its access.

**Rules that matter.**

- The console reads the operator's own card. It accepts `HeadOfPersonnel` or `Captain` access.
- The console can grant only the tags in its `delegable` list: Common, Engineering, Maintenance, Medical,
  Chemistry, Security, Brig, Cargo, Service and Janitor.

**Configuration.** The `AccessAdminConsole` (`delegable`) and `CredentialReader` (`allowed`) components of
`StationAccessAdminConsole`.

**Profiles.** All Grand profiles.

**Tested by.** B-08.

## Unpowered airlocks

**What players do.** When an airlock loses power, a player can force it open with a crowbar.

**Rules that matter.** Doors follow the power state of their network. The scenario cuts power with a controlled
APC outage and then pries the door through normal input.

**Profiles.** All Grand profiles.

**Tested by.** B-09.

## Airlock wiring

**What players do.** A player opens an airlock's panel with a screwdriver, then cuts or pulses wires to bolt the
door. A powered panel can shock the player.

**Rules that matter.**

- The `station-door-wiring` module reads `stationDoorWireLayout` prototypes. The package has one layout,
  `CrucibleSingleBoltWire`, with a single wire whose effect is `bolts`. The host supports only the `bolts`
  effect in 0.87.0.
- The scenario adds its own panel, a test cutter and a test pulser to one mapped airlock. The ordinary Grand
  airlocks do not carry that panel.

**Profiles.** Scenario only for the full cut, pulse and shock flow.

**Tested by.** B-10: opening without a shock, a cut that changes bolts and shocks, and a pulse.

## Station AI door control

**What players do.** A player in the Station AI role bolts or opens an airlock remotely through a powered camera.

**Rules that matter.** The Station AI role exists only in the `StationGrandSiliconRoles` slot set (limit 2).
No playable preset uses that slot set. The scenario switches it on and installs the camera and door link.

**Profiles.** Scenario only.

**Tested by.** B-11.

## Terms

- [Slot set](../glossary.md#slot-set) — the roles a preset offers and the player limit.
- [Prototype](../glossary.md#prototype) — a data record in the package, such as a role or an access tag.
- [Acceptance scenario](../glossary.md#acceptance-scenario) — a scripted server run with an ID such as B-07.
- [Grand](../glossary.md#grand) — the main station map.

## See also

- [Mechanics map](README.md)
- [Rounds and profiles](rounds-and-profiles.md)
- [Profiles and presets reference](../reference/profiles-and-presets.md)
- [Data and prototypes](../extending/data-and-prototypes.md)
