# Acceptance scenarios

An acceptance scenario is a scripted server run that plays one mechanic through ordinary player input on the
installed package and records evidence. Station 0.88.1 accepts 74 scenarios in 13 areas, from arrival on the
station to antagonist modes. This page lists every scenario with its area, the preset it runs on and what it
covers, the 11 scenarios that are not in 0.88.1, how the 74 scenarios relate to the 599 checked outcomes, and the
joint checks that run many systems in one shift.

## On this page

- [How scenarios work](#how-scenarios-work)
- [Results for 0.88.1](#results-for-0881)
- [Running a scenario](#running-a-scenario)
- [Joint checks of the shift](#joint-checks-of-the-shift)
- [The 74 scenarios](#the-74-scenarios)
- [Scenarios not in 0.88.1](#scenarios-not-in-0881)
- [Terms](#terms)
- [See also](#see-also)

## How scenarios work

- Each scenario has an ID made of an area letter and a number, such as B-07. The numbers run from 1 to 85
  across all areas. The gaps are the open scenarios listed at the end of this page.
- A scenario loads the signed package, starts a round on one preset and drives seated players through the same
  input path a game client uses. Where a scenario needs props or an injury that the map does not have, it stages
  them and says so in its evidence.
- A scenario switches on only the systems it needs. The table shows the preset each scenario runs on. Most of these
  systems are also in the `shift` profile, all together; [The shift](profiles-and-presets.md#the-shift) lists them and
  the ones that are not there. A system that no profile reaches is one you can see only in its scenario.
- The title names the feature as Space Station 14 players know it. The accepted Crucible scenario is often a
  narrower authored slice: one site, one recipe, one cocktail. Read a title as "the accepted scenario covers a
  slice of this", not as full parity.

The harness is part of the public host source: the scenario list in `apps/server/src/main.rs`, the worker in
`apps/server/src/bin/plugin_tick_lab/`, and the scenario code that the host includes from
`apps/server/tests/station_cases/`. See [Scenarios](../extending/scenarios.md).

## Results for 0.88.1

- **74 of 74 scenarios passed** on the 0.88.1 build, on the build host.
- **599 checked outcomes.** Scenarios record checks. Each check has an identifier, an expected result and an
  observed result. Across the 74 scenarios there are 599 of them, and all 599 passed with no differences between
  expected and observed results (`plugin-source/docs/release.md`).
- These are regression counts. Several scenarios exercise the same mechanic, and one scenario can check several
  mechanics. The count is not a measure of how much of Space Station 14 Station covers.
- The per-scenario split of the 599 outcomes is not published.
- It is a recorded result, not a run you can repeat from this page.

## Running a scenario

Scenarios run on the [test bench](../glossary.md#test-bench), not through `station-server`. The shipped runner accepts
`--station-case CASE EVIDENCE_DIR`. `CASE` is one of the 74 IDs, the variant `L-69-blocked`, or one of the joint checks
`shift` and `shift-modes`, 77 values in all. `EVIDENCE_DIR` is an existing directory for the evidence files. Any other
value is refused with "unsupported installed Station case".

Running a scenario from a public download has not been tried. Treat it as unverified. See
[Command-line reference](runner-cli.md#the-runner) for the other flags.

## Joint checks of the shift

A scenario checks one system alone. Three more ways to run the bench check the systems together, in the round that the
`shift` profile gives to players:

- **`--shift-sites`** runs one scenario among all sites of the shift. It works for the scenarios on the `StationGrand`
  preset; for another preset the host refuses with `<preset> scenarios have no shift sites`. C-14, D-23, D-24 and H-50
  also run on `StationGrand`, but their sites are not in the shift, so do not use the flag with them. The other 46
  scenarios passed this way with 411 checks on a development build of 0.88.0.
- **`shift`** plays one round in which ten crew members work in seven departments, waits for the automatic shuttle and
  checks that the next round starts. It writes its observations to `shift.json`. Its time budget is 240 seconds.
- **`shift-modes`** plays one round for each of the six antagonist modes with 20 players. Its time budget is
  600 seconds.

Scripted players on the server take part in these checks. They are not counted among the 74 scenarios and the
599 outcomes, and they do not replace a session with live players.

## The 74 scenarios

Areas: A arrival and body, B doors and access, C power, D atmosphere, E medical and chemistry, F service, G cargo
and salvage, H security, I science and engineering, J janitorial and disposal, K comms, L rounds, M antagonists
and modes.

| ID | Title | Preset | Mechanic page |
| --- | --- | --- | --- |
| A-01 | Spawn by job with kit and ID | `StationGrand` | [Lobby, jobs and spawn](../mechanics/crew-and-access.md#lobby-jobs-and-spawn) |
| A-02 | Pick up, store in backpack, wear | `StationGrand` | [Inventory and items](../mechanics/crew-and-access.md#inventory-and-items) |
| A-03 | Pull a crate or body, buckle to a chair or bed | `StationGrand` | [Pulling and buckling](../mechanics/crew-and-access.md#pulling-and-buckling) |
| A-04 | Hunger, vending and food | `StationGrand` | [Hunger and food](../mechanics/crew-and-access.md#hunger-and-food) |
| A-05 | EVA out and back alive | `StationGrand` | [Breathing, vacuum and cold](../mechanics/atmosphere-and-hazards.md#breathing-vacuum-and-cold) |
| A-06 | Vacuum and cold damage, alerts, critical state | `StationGrand` | [Breathing, vacuum and cold](../mechanics/atmosphere-and-hazards.md#breathing-vacuum-and-cold) |
| B-07 | Department doors only | `StationGrand` | [Doors and access](../mechanics/crew-and-access.md#doors-and-access) |
| B-08 | Head of Personnel changes access at the ID console | `StationGrand` | [ID console](../mechanics/crew-and-access.md#id-console) |
| B-09 | Crowbar an unpowered airlock | `StationGrand` | [Unpowered airlocks](../mechanics/crew-and-access.md#unpowered-airlocks) |
| B-10 | Open panel, cut and pulse wires, bolts, shock | `StationGrand` | [Airlock wiring](../mechanics/crew-and-access.md#airlock-wiring) |
| B-11 | Station AI bolts or opens a door remotely | `StationGrand` | [Station AI door control](../mechanics/crew-and-access.md#station-ai-door-control) |
| B-12 | Firelocks close on fire or pressure alarm | `StationGrand` | [Fire and firelocks](../mechanics/atmosphere-and-hazards.md#fire-and-firelocks) |
| C-13 | Repair an APC | `StationGrand` | [Power grid and APCs](../mechanics/engineering-and-power.md#power-grid-and-apcs) |
| C-14 | Lay HV and MV cable, new substation | `StationGrand` | [Cable laying](../mechanics/engineering-and-power.md#cable-laying) |
| C-15 | Contained engine output to SMES | `StationGrandSingularity` | [Contained engine](../mechanics/engineering-and-power.md#contained-engine) |
| C-16 | AME fuel and start | `StationGrandAme` | [AME](../mechanics/engineering-and-power.md#ame) |
| C-17 | Solar panels with tracker charge SMES | `StationGrandSolar` | [Solar array](../mechanics/engineering-and-power.md#solar-array) |
| C-18 | PACMAN on plasma powers a section | `StationGrandPacman` | [PACMAN backup](../mechanics/engineering-and-power.md#pacman-backup) |
| C-19 | Breaker flip event and restore | `StationGrandExtended` | [Breaker flip event](../mechanics/engineering-and-power.md#breaker-flip-event) |
| C-20 | Power monitor shows load and a faulty network | `StationGrand` | [Power monitor](../mechanics/engineering-and-power.md#power-monitor) |
| D-21 | Breach repair and refill | `StationGrandBreachRecovery` | [Breach recovery](../mechanics/atmosphere-and-hazards.md#breach-recovery) |
| D-22 | Plasma leak, alarm, scrub, vent | `StationGrandPlasmaLeak` | [Plasma leak](../mechanics/atmosphere-and-hazards.md#plasma-leak) |
| D-23 | Fire: extinguisher, firelocks, burns | `StationGrand` | [Fire and firelocks](../mechanics/atmosphere-and-hazards.md#fire-and-firelocks) |
| D-24 | Mix gas with filter, mixer and pump into a canister | `StationGrand` | [Gas pipeline](../mechanics/atmosphere-and-hazards.md#gas-pipeline) |
| D-25 | Alarm Panic mode empties a section | `StationGrand` | [Panic exhaust](../mechanics/atmosphere-and-hazards.md#panic-exhaust) |
| D-26 | Window bursts from a pressure difference | `StationGrand` | [Pressure windows](../mechanics/atmosphere-and-hazards.md#pressure-windows) |
| E-27 | Analyzer scan and brute or burn kit | `StationGrand` | [Diagnosis and wound care](../mechanics/medical-and-chemistry.md#diagnosis-and-wound-care) |
| E-28 | Chemist makes medicine, medic injects | `StationGrand` | [Chemistry](../mechanics/medical-and-chemistry.md#chemistry) |
| E-29 | Critical patient, epinephrine, defibrillation, return to body | `StationGrand` | [Resuscitation](../mechanics/medical-and-chemistry.md#resuscitation) |
| E-30 | Cryo with Cryoxadone | `StationGrand` | [Cryogenics](../mechanics/medical-and-chemistry.md#cryogenics) |
| E-31 | Bleeding, tourniquet or gauze, blood or saline | `StationGrand` | [Bleeding](../mechanics/medical-and-chemistry.md#bleeding) |
| E-32 | Cloning | `StationGrand` | [Cloning](../mechanics/medical-and-chemistry.md#cloning) |
| E-33 | Crew monitor, paramedic retrieval | `StationGrand` | [Crew monitor](../mechanics/medical-and-chemistry.md#crew-monitor) |
| E-34 | Dylovene for toxin, Hyronalin for radiation | `StationGrand` | [Toxins and radiation](../mechanics/medical-and-chemistry.md#toxins-and-radiation) |
| F-35 | Hydroponics: plant to seeds | `StationGrand` | [Hydroponics](../mechanics/service.md#hydroponics) |
| F-36 | Microwave recipe from botany and cargo | `StationGrand` | [Kitchen](../mechanics/service.md#kitchen) |
| F-37 | Butcher on a meat spike | `StationGrand` | [Butchery](../mechanics/service.md#butchery) |
| F-38 | Bar cocktail, intoxication | `StationGrand` | [Bar](../mechanics/service.md#bar) |
| F-39 | Plant mutation | `StationGrand` | [Hydroponics](../mechanics/service.md#hydroponics) |
| G-40 | Department order, Quartermaster approval, delivery, access-locked crate | `StationGrandCargo` | [Department orders](../mechanics/cargo-and-salvage.md#department-orders) |
| G-41 | Sell at the trading station | `StationGrandCargoFreight` | [Freight trade](../mechanics/cargo-and-salvage.md#freight-trade) |
| G-42 | Bounty print, pack, send, pay | `StationGrand` | [Bounties](../mechanics/cargo-and-salvage.md#bounties) |
| G-43 | Salvage magnet, ore, smelting | `StationGrand` | [Salvage](../mechanics/cargo-and-salvage.md#salvage) |
| G-44 | Mail teleporter, courier, ID-locked parcel | `StationGrand` | [Mail](../mechanics/cargo-and-salvage.md#mail) |
| H-46 | Stun, cuff, brig timer, door opens on timer | `StationGrand` | [Brig](../mechanics/security.md#brig) |
| H-47 | Wanted status in records, HUD icon | `StationGrand` | [Security records](../mechanics/security.md#security-records) |
| H-48 | Forensics: fingerprints and fibres | `StationGrand` | [Forensics](../mechanics/security.md#forensics) |
| H-49 | Warden issues an armory weapon | `StationGrand` | [Armory](../mechanics/security.md#armory) |
| H-50 | Mindshield blocks a revolutionary flash | `StationGrand` | [Mindshield](../mechanics/security.md#mindshield) |
| H-52 | Red alert from the comms console | `StationGrandGreenshift` | [Alert levels](../mechanics/security.md#alert-levels) |
| I-53 | Research unlocks a lathe recipe | `StationGrand` | [Research](../mechanics/science.md#research) |
| I-54 | Xenoarchaeology artifact trigger and analysis | `StationGrand` | [Xenoarchaeology](../mechanics/science.md#xenoarchaeology) |
| I-55 | Anomaly containment | `StationGrand` | [Anomaly](../mechanics/science.md#anomaly) |
| I-57 | Build a wall, window and airlock with access electronics | `StationGrand` | [Construction yard](../mechanics/engineering-and-power.md#construction-yard) |
| I-58 | Device linking: button to door | `StationGrand` | [Device linking](../mechanics/engineering-and-power.md#device-linking) |
| J-59 | Mop a spill, slipping until cleaned | `StationGrand` | [Janitorial](../mechanics/service.md#janitorial) |
| J-60 | Disposal unit and pipes for trash and a body | `StationGrand` | [Disposal](../mechanics/service.md#disposal) |
| K-61 | Department radio only with a key, silent if telecom is unpowered | `StationGrandGreenshift` | [Department radio](../mechanics/comms.md#department-radio) |
| K-62 | Captain announcement and evacuation call | `StationGrandGreenshift` | [Announcements and evacuation call](../mechanics/comms.md#announcements-and-evacuation-call) |
| K-64 | PDA messaging and cartridge | `StationGrand` | [PDA](../mechanics/comms.md#pda) |
| L-67 | Revolution with both outcomes | `StationGrandRevolution` | [Revolution](../mechanics/antagonists-and-modes.md#revolution) |
| L-68 | Zombie outbreak, survivors evacuate | `StationGrandZombieOutbreak` | [Zombie](../mechanics/antagonists-and-modes.md#zombie) |
| L-69 | Evacuation shuttle arrives, docks, leaves, results screen | `StationGrandEvacuation` | [Evacuation shuttle](../mechanics/rounds-and-profiles.md#evacuation-shuttle) |
| L-70 | Random event resolved by the crew | `StationDynamic` | [Random events](../mechanics/rounds-and-profiles.md#random-events) |
| L-71 | Ghost takes a guest role (emergency response) | `StationGrand` | [Guest role](../mechanics/rounds-and-profiles.md#guest-role) |
| L-72 | Late join as Passenger or into a free slot | `StationGrand` | [Late join](../mechanics/crew-and-access.md#late-join) |
| M-73 | Changeling absorbs, shapeshifts, buys an ability | `StationGrandChangeling` | [Changeling](../mechanics/antagonists-and-modes.md#changeling) |
| M-74 | Thief steals a collection item or pet | `StationGrandThief` | [Thief](../mechanics/antagonists-and-modes.md#thief) |
| M-75 | Wizard shop, attack spell, polymorph | `StationGrandWizard` | [Wizard](../mechanics/antagonists-and-modes.md#wizard) |
| M-76 | Xenoborgs collect brains into the core, both outcomes | `StationGrandXenoborgs` | [Xenoborgs](../mechanics/antagonists-and-modes.md#xenoborgs) |
| M-77 | Space dragon rifts and carp | `StationGrandDragon` | [Space dragon](../mechanics/antagonists-and-modes.md#space-dragon) |
| M-78 | Revenant essence and damage | `StationGrandRevenant` | [Revenant](../mechanics/antagonists-and-modes.md#revenant) |
| M-84 | Dynamic mode runs antagonist rules by budget | `StationDynamic` | [Dynamic](../mechanics/antagonists-and-modes.md#dynamic) |
| M-85 | Deathmatch arena score, respawn, end by score | `StationArenaDeathmatch` | [Deathmatch](../mechanics/antagonists-and-modes.md#deathmatch) |

Counts per area: A 6, B 6, C 8, D 6, E 8, F 5, G 5, H 6, I 5, J 2, K 3, L 6, M 8.

The runner also accepts `L-69-blocked`. It is a variant of L-69 in which an obstacle blocks the shuttle's route.
It is not counted among the 74.

No scenario runs the `StationZombie` preset of the `zombie` profile directly; L-68 runs the outbreak preset, which
shares the zombie logic.

<a id="scenarios-not-in-0870"></a>
## Scenarios not in 0.88.1

These 11 scenarios are open. They are not part of the package, and the shipped runner refuses their IDs. The
release does not state a reason for each. Some have partial code in the private built-in Station only.

| ID | Title |
| --- | --- |
| G-45 | Salvage expedition board |
| H-51 | Bomb defusal |
| I-56 | Cyborg assembly |
| K-63 | Ion storm laws |
| L-65 | Traitor uplink |
| L-66 | Nuclear operatives |
| M-79 | Ninja |
| M-80 | Paradox clone |
| M-81 | Sleeper agents |
| M-82 | Lone operative |
| M-83 | Derelict borg guest role |

## Terms

- [Acceptance scenario](../glossary.md#acceptance-scenario) — a scripted server run with an ID such as B-07.
- [Evidence directory](../glossary.md#evidence-directory) — the directory a scenario run writes its evidence to.
- [Preset](../glossary.md#preset) — the round definition a scenario runs on.
- [Runner](../glossary.md#runner) — the shipped script that verifies and starts the host.
- [Test bench](../glossary.md#test-bench) — the runner started directly.
- [Shift](../glossary.md#shift) — the profile with every department in one round.

## See also

- [Mechanics map](../mechanics/README.md)
- [Scenarios](../extending/scenarios.md)
- [Profiles and presets reference](profiles-and-presets.md)
- [Command-line reference](runner-cli.md)
