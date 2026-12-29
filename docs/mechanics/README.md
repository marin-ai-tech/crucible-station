# Mechanics

Station 0.88.1 runs its game rules in the host, not in the package. The package selects a round preset and
supplies maps and prototype data; the host then installs the systems that preset needs. This section lists what
players can do, under which profile each system is switched on, and which acceptance scenario checks it.
The ordinary game is the `shift` profile; the other profiles are single-purpose rounds for tests and
experiments. Read this section before you promise a feature to players: some systems exist in the host source but only
switch on in a scenario run.

## On this page

- [How to read availability](#how-to-read-availability)
- [Mechanics map](#mechanics-map)
- [What is not in 0.88.1](#what-is-not-in-0881)
- [Pages in this section](#pages-in-this-section)
- [Terms](#terms)
- [See also](#see-also)

## How to read availability

Every round runs one preset. The profile picks it: `game.mode` in `server.toml`, or `--station-profile` on the test
bench. The host
reads the active preset in `initialize_signed_map` in
[`station_package_runtime.rs`](../../host-source/backend/apps/server/src/station_package_runtime.rs) and installs
systems from it. Some systems also need a prototype to exist in the package data, and some need a selection
that only a profile or a scenario makes.

The tables in this section use these labels:

| Label | Meaning |
| --- | --- |
| `shift` | On in the ordinary shift, the default mode of the server. |
| All Grand profiles | On in every profile that loads the Grand map: the 16 profiles other than `dynamic` (Classic map) and `arena` (arena layout). Systems that the host registers for every round are listed here too. |
| StationGrand profiles | On in `shift`, `mindshield`, `disposal`, `brig` and `guest-role`. These five profiles run the `StationGrand` preset. |
| Named profile | On only in the profile named, for example `revolution` or `arena`. |
| Scenario only | The host source contains the system, but only the acceptance scenario harness switches it on (`--station-case`). No playable profile reaches it. |
| Private only | Exists only in the private built-in Station. Not in the public host source or the package. |

Times in the data are in server ticks. The host loop runs at a default of 30 ticks per second
(`DEFAULT_TICK_RATE` in `crucible-loop`), so 30 ticks is one second at that default.

Scenario titles describe the full feature as players know it from Space Station 14. The accepted Crucible
scenario is often a narrower authored slice: one site, one recipe or one item. The pages say "the accepted
scenario covers ..." for that reason. They do not claim parity with Space Station 14.

## Mechanics map

Scenario IDs link to the [scenario reference](../reference/scenarios.md). Profiles are runner names; see
[Rounds and profiles](rounds-and-profiles.md).

### Crew and access

| Mechanic | What players do | Available in | Tested by | Page |
| --- | --- | --- | --- | --- |
| Lobby, jobs and spawn | Pick a job, spawn with a kit and an ID card | All Grand profiles; `dynamic` and `arena` use their own role lists | A-01 | [Crew and access](crew-and-access.md#lobby-jobs-and-spawn) |
| Late join | Join a running round as Passenger or into a free slot | All Grand profiles | L-72 | [Crew and access](crew-and-access.md#late-join) |
| Inventory and items | Pick up, store in a backpack, wear | All profiles | A-02 | [Crew and access](crew-and-access.md#inventory-and-items) |
| Pulling and buckling | Pull a crate or body, buckle to a chair or bed | Core rules in all profiles; the scenario stages its own crate and chair | A-03 | [Crew and access](crew-and-access.md#pulling-and-buckling) |
| Hunger and food | Get hungry, eat | Body needs in all profiles; the scenario stages the kitchen | A-04 | [Crew and access](crew-and-access.md#hunger-and-food) |
| Doors and access | Department doors open only with the right ID | All Grand profiles | B-07 | [Crew and access](crew-and-access.md#doors-and-access) |
| ID console | Head of Personnel changes a card's access | All Grand profiles | B-08 | [Crew and access](crew-and-access.md#id-console) |
| Unpowered airlocks | Pry an unpowered airlock with a crowbar | All Grand profiles | B-09 | [Crew and access](crew-and-access.md#unpowered-airlocks) |
| Airlock wiring | Open a panel, cut and pulse wires, bolts, shocks | Scenario only (test panel and tools) | B-10 | [Crew and access](crew-and-access.md#airlock-wiring) |
| Station AI door control | The station AI bolts or opens a door remotely | Scenario only | B-11 | [Crew and access](crew-and-access.md#station-ai-door-control) |

### Engineering and power

| Mechanic | What players do | Available in | Tested by | Page |
| --- | --- | --- | --- | --- |
| Power grid and APCs | Repair an APC and bring power back | All Grand profiles | C-13 | [Engineering and power](engineering-and-power.md#power-grid-and-apcs) |
| Cable laying | Lay HV and MV cable, mount a substation | All Grand profiles | C-14 | [Engineering and power](engineering-and-power.md#cable-laying) |
| Power monitor | Read load and a faulty network | All Grand profiles | C-20 | [Engineering and power](engineering-and-power.md#power-monitor) |
| Contained engine | Start the singularity-style engine, charge SMES | `shift` | C-15 | [Engineering and power](engineering-and-power.md#contained-engine) |
| AME | Order fuel, load it, start the source | Scenario only | C-16 | [Engineering and power](engineering-and-power.md#ame) |
| Solar array | Track the sun, charge SMES | `shift` | C-17 | [Engineering and power](engineering-and-power.md#solar-array) |
| PACMAN backup | Run a portable plasma generator for a branch | `shift` | C-18 | [Engineering and power](engineering-and-power.md#pacman-backup) |
| Breaker flip event | A breaker trips, engineers restore power | Scenario only | C-19 | [Engineering and power](engineering-and-power.md#breaker-flip-event) |
| Lighting | Lights follow power | All profiles | Within C-13 and others | [Engineering and power](engineering-and-power.md#lighting) |
| Construction yard | Build a wall, window and airlock | StationGrand profiles | I-57 | [Engineering and power](engineering-and-power.md#construction-yard) |
| Device linking | Link a button to a door | Scenario only | I-58 | [Engineering and power](engineering-and-power.md#device-linking) |

### Atmosphere and hazards

| Mechanic | What players do | Available in | Tested by | Page |
| --- | --- | --- | --- | --- |
| Breathing, vacuum and cold | Go out in EVA, take vacuum and cold damage | All profiles (environment module) | A-05, A-06 | [Atmosphere and hazards](atmosphere-and-hazards.md#breathing-vacuum-and-cold) |
| Breach recovery | Repair a breach and refill a room | Scenario only | D-21 | [Atmosphere and hazards](atmosphere-and-hazards.md#breach-recovery) |
| Plasma leak | Detect, alarm, scrub and vent plasma | Scenario only | D-22 | [Atmosphere and hazards](atmosphere-and-hazards.md#plasma-leak) |
| Fire and firelocks | Fight a fire, firelocks close, burns | Scenario only (opt-in site) | D-23, B-12 | [Atmosphere and hazards](atmosphere-and-hazards.md#fire-and-firelocks) |
| Gas pipeline | Filter, mix and pump gas into a canister | Scenario only | D-24 | [Atmosphere and hazards](atmosphere-and-hazards.md#gas-pipeline) |
| Panic exhaust | An alarm in Panic mode empties a section | `shift` | D-25 | [Atmosphere and hazards](atmosphere-and-hazards.md#panic-exhaust) |
| Pressure windows | A window bursts from a pressure difference | Scenario only (opt-in site) | D-26 | [Atmosphere and hazards](atmosphere-and-hazards.md#pressure-windows) |

### Medical and chemistry

| Mechanic | What players do | Available in | Tested by | Page |
| --- | --- | --- | --- | --- |
| Diagnosis and wound care | Scan with an analyzer, treat brute and burn | Analyzer and treatment in all profiles | E-27 | [Medical and chemistry](medical-and-chemistry.md#diagnosis-and-wound-care) |
| Chemistry | Make a medicine, inject a patient | `shift` | E-28 | [Medical and chemistry](medical-and-chemistry.md#chemistry) |
| Resuscitation | Epinephrine, defibrillation, return to the body | StationGrand profiles | E-29 | [Medical and chemistry](medical-and-chemistry.md#resuscitation) |
| Cryogenics | Treat in a cryo chamber with Cryoxadone | Scenario only | E-30 | [Medical and chemistry](medical-and-chemistry.md#cryogenics) |
| Bleeding | Stop bleeding, replace blood | Scenario stages the blood profile | E-31 | [Medical and chemistry](medical-and-chemistry.md#bleeding) |
| Cloning | Scan, grow and release a clone | StationGrand profiles | E-32 | [Medical and chemistry](medical-and-chemistry.md#cloning) |
| Crew monitor | Watch crew status, retrieve a patient | StationGrand profiles | E-33 | [Medical and chemistry](medical-and-chemistry.md#crew-monitor) |
| Toxins and radiation | Dylovene for toxin, Hyronalin for radiation | Scenario only | E-34 | [Medical and chemistry](medical-and-chemistry.md#toxins-and-radiation) |

### Service

| Mechanic | What players do | Available in | Tested by | Page |
| --- | --- | --- | --- | --- |
| Hydroponics | Plant, grow, harvest, extract seeds, mutate | StationGrand profiles | F-35, F-39 | [Service](service.md#hydroponics) |
| Kitchen | Cook a microwave meal from botany and cargo | StationGrand profiles | F-36 | [Service](service.md#kitchen) |
| Butchery | Process a carcass on a hook | `shift` | F-37 | [Service](service.md#butchery) |
| Bar | Mix a cocktail, get intoxicated | StationGrand profiles | F-38 | [Service](service.md#bar) |
| Janitorial | Mop a spill, slip until it is clean | All Grand profiles | J-59 | [Service](service.md#janitorial) |
| Disposal | Send trash and a body through disposal pipes | `shift`, `disposal` | J-60 | [Service](service.md#disposal) |

### Cargo and salvage

| Mechanic | What players do | Available in | Tested by | Page |
| --- | --- | --- | --- | --- |
| Department orders | Order, Quartermaster approves, delivery | Scenario only; the pantry route is on in StationGrand profiles | G-40 | [Cargo and salvage](cargo-and-salvage.md#department-orders) |
| Freight trade | Sell at the trading station | Scenario only | G-41 | [Cargo and salvage](cargo-and-salvage.md#freight-trade) |
| Bounties | Print, pack, send and get paid | `shift` | G-42 | [Cargo and salvage](cargo-and-salvage.md#bounties) |
| Salvage | Pull a wreck with the magnet, mine, smelt | `shift` | G-43 | [Cargo and salvage](cargo-and-salvage.md#salvage) |
| Mail | Receive and deliver an ID-locked parcel | `shift` | G-44 | [Cargo and salvage](cargo-and-salvage.md#mail) |

### Security

| Mechanic | What players do | Available in | Tested by | Page |
| --- | --- | --- | --- | --- |
| Brig | Stun, cuff, brig timer, release | `shift`, `brig` | H-46 | [Security](security.md#brig) |
| Security records | Set wanted status, see it on the HUD | StationGrand profiles | H-47 | [Security](security.md#security-records) |
| Forensics | Collect and compare traces | StationGrand profiles | H-48 | [Security](security.md#forensics) |
| Armory | Warden issues a weapon | StationGrand profiles | H-49 | [Security](security.md#armory) |
| Mindshield | An implant blocks conversion | `mindshield` | H-50 | [Security](security.md#mindshield) |
| Alert levels | Declare Red alert from the comms console | Grand profiles with the console | H-52 | [Security](security.md#alert-levels) |
| Combat | Melee, a pistol with a magazine, riot block | All profiles (combat module) | Within H-46, H-49, M-85 | [Security](security.md#combat) |

### Science

| Mechanic | What players do | Available in | Tested by | Page |
| --- | --- | --- | --- | --- |
| Research | Research unlocks a lathe recipe | `shift` | I-53 | [Science](science.md#research) |
| Xenoarchaeology | Trigger and analyse an artifact | `shift` | I-54 | [Science](science.md#xenoarchaeology) |
| Anomaly | Contain an anomaly | `shift` | I-55 | [Science](science.md#anomaly) |

### Comms

| Mechanic | What players do | Available in | Tested by | Page |
| --- | --- | --- | --- | --- |
| Speech | Say, whisper, emote | All profiles | Within K-61 | [Comms](comms.md#speech) |
| Department radio | Talk on a channel with the right key | All Grand profiles | K-61 | [Comms](comms.md#department-radio) |
| Announcements and evacuation call | Captain announces and calls the shuttle | `shift`, `greenshift`, `evacuation`, `zombie`, `outbreak` | K-62 | [Comms](comms.md#announcements-and-evacuation-call) |
| PDA | Send messages, own a cartridge | `shift` | K-64 | [Comms](comms.md#pda) |

### Rounds and profiles

| Mechanic | What players do | Available in | Tested by | Page |
| --- | --- | --- | --- | --- |
| Evacuation shuttle | Shuttle arrives, docks, leaves; results screen | `shift`, `evacuation`, `zombie`, `outbreak` | L-69 | [Rounds and profiles](rounds-and-profiles.md#evacuation-shuttle) |
| Random events | An event happens and the crew resolves it | `dynamic` (Classic map) | L-70 | [Rounds and profiles](rounds-and-profiles.md#random-events) |
| Guest role | A ghost takes an emergency response role | `shift`, `guest-role` | L-71 | [Rounds and profiles](rounds-and-profiles.md#guest-role) |
| Observer | Watch a round without a body | Profiles whose slot set names an observer | Not tested on its own | [Rounds and profiles](rounds-and-profiles.md#observer) |

### Antagonists and modes

| Mechanic | What players do | Available in | Tested by | Page |
| --- | --- | --- | --- | --- |
| Revolution | Head revolutionaries convert crew; both outcomes | `shift`, `revolution` | L-67 | [Antagonists and modes](antagonists-and-modes.md#revolution) |
| Zombie | Infection spreads, survivors evacuate | `shift`, `zombie`, `outbreak` | L-68 | [Antagonists and modes](antagonists-and-modes.md#zombie) |
| Changeling | Absorb, take an identity, evolve an ability | `shift`, `changeling` | M-73 | [Antagonists and modes](antagonists-and-modes.md#changeling) |
| Thief | Steal a collection item | `shift`, `thief` | M-74 | [Antagonists and modes](antagonists-and-modes.md#thief) |
| Wizard | Shop, attack spell, polymorph | `wizard` | M-75 | [Antagonists and modes](antagonists-and-modes.md#wizard) |
| Xenoborgs | Collect brains into a core; both outcomes | `xenoborgs` | M-76 | [Antagonists and modes](antagonists-and-modes.md#xenoborgs) |
| Space dragon | Rifts and carp | `shift`, `dragon` | M-77 | [Antagonists and modes](antagonists-and-modes.md#space-dragon) |
| Revenant | Essence and damage | `shift`, `revenant` | M-78 | [Antagonists and modes](antagonists-and-modes.md#revenant) |
| Dynamic | A director buys rules from a budget | `dynamic` | M-84 | [Antagonists and modes](antagonists-and-modes.md#dynamic) |
| Deathmatch | Score, respawn, end by score | `arena` | M-85 | [Antagonists and modes](antagonists-and-modes.md#deathmatch) |

## What is not in 0.88.1

- **Eleven scenarios are open.** They include traitor uplinks, nuclear operatives, ion storm laws and bomb
  defusal. See [the scenario reference](../reference/scenarios.md#scenarios-not-in-0881).
- **Private only.** AI-driven crew seats, and the presets StationClassic, StationExpanded and the secret,
  survival and sandbox modes, exist only in the private built-in Station. The public host source contains some
  of their files, but the public build switches them off.
- **Campaign carry-over.** The campaign host variant adds a test campaign extension. It does not carry Station
  state between rounds.

## Pages in this section

- [Crew and access](crew-and-access.md)
- [Engineering and power](engineering-and-power.md)
- [Atmosphere and hazards](atmosphere-and-hazards.md)
- [Medical and chemistry](medical-and-chemistry.md)
- [Service](service.md)
- [Cargo and salvage](cargo-and-salvage.md)
- [Security](security.md)
- [Science](science.md)
- [Comms](comms.md)
- [Rounds and profiles](rounds-and-profiles.md)
- [Antagonists and modes](antagonists-and-modes.md)

## Terms

- [Profile](../glossary.md#profile) — a runner name for a playable round setup, such as `greenshift`.
- [Preset](../glossary.md#preset) — the round definition a profile selects: rules, slot set, evacuation time.
- [Acceptance scenario](../glossary.md#acceptance-scenario) — a scripted server run with an ID such as B-07.
- [Grand](../glossary.md#grand) and [Classic](../glossary.md#classic) — the two main maps in the package.
- [Module](../glossary.md#module) — a host system the package declares it needs.

## See also

- [Profiles and presets reference](../reference/profiles-and-presets.md)
- [Scenario reference](../reference/scenarios.md)
- [Module reference](../reference/modules.md)
- [Architecture](../03-architecture.md)
