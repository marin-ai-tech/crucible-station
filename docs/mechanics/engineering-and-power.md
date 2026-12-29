# Engineering and power

This page covers the power grid, the generators that feed it, lighting, construction and device links. The grid
itself runs in every round: the package declares the `power-grid`, `power-cell-slot` and `pacman-fuel` modules,
and the host applies power to doors, machines and lights. The contained engine, the solar array and the
backup generator are part of the ordinary shift. The AME and the breaker event belong to presets of their own, which
are reachable only through the acceptance scenario harness.

## On this page

- [Power grid and APCs](#power-grid-and-apcs)
- [Cable laying](#cable-laying)
- [Power monitor](#power-monitor)
- [Contained engine](#contained-engine)
- [AME](#ame)
- [Solar array](#solar-array)
- [PACMAN backup](#pacman-backup)
- [Breaker flip event](#breaker-flip-event)
- [Lighting](#lighting)
- [Construction yard](#construction-yard)
- [Fabrication](#fabrication)
- [Device linking](#device-linking)
- [Terms](#terms)
- [See also](#see-also)

## Power grid and APCs

**What players do.** Engineers find a damaged APC, repair it and bring power back to the rooms it feeds.

**Rules that matter.** The grid has high, medium and low voltage networks with APCs, SMES units and breakers
(`crucible-power-grid`). Each tick, power allocation runs before device signals and player input. The host
manifest orders its module list for that reason.

**Configuration.** Grid equipment is placed in the map
([`grand.yml`](../../plugin-source/content/station/maps/grand.yml)) and defined by entity prototypes. There is no
separate preset knob for the base grid.

**Profiles.** All profiles.

**Tested by.** C-13 repairs an APC and returns power to the standard Grand consumers.

## Cable laying

**What players do.** Engineers lay HV and MV cable on prepared sites and mount a new substation.

**Rules that matter.** The `StationGridConstruction` graph defines three steps. The player must stay within
range and must not move more than the movement limit while a step runs.

| Step | From | To | Material | Duration | Range |
| --- | --- | --- | --- | --- | --- |
| `lay-hv` | HV site | HV cable | 1 `StationHvCable` | 35 ticks | 1.5 |
| `lay-mv` | MV site | MV cable | 1 `StationMvCable` | 35 ticks | 1.5 |
| `mount-substation` | Substation site | Substation | 1 `StationSubstationKit` | 60 ticks | 1.5 |

All three steps use a movement limit of 0.3 and need the result to be anchored.

**Configuration.** `constructionGraph` `StationGridConstruction` in
[`grand-prototypes.yml`](../../plugin-source/content/station-plugin/package/grand-prototypes.yml).

**Profiles.** All Grand profiles. The scenario builds a new HV to MV branch with ordinary input.

**Tested by.** C-14.

## Power monitor

**What players do.** An engineer reads load and a faulty network from the power monitor.

**Rules that matter.** The host registers the read action `station-read-power-monitor` for the roles
`StationEngineer` and `ChiefEngineer`, within a range of 2.0.

**Profiles.** All Grand profiles.

**Tested by.** C-20.

## Contained engine

**What players do.** Engineers start a contained engine: an accelerator and two emitters drive a chamber, two
collectors feed an SMES, and a reserve lamp shows the stored power.

**Rules that matter.** The `containedEngineLayout` `StationGrandSingularity` places each part on a fixed cell of
the Grand engineering deck. The engine burns `Plasma` as fuel and uses `Nitrogen` as coolant.

**Configuration.** `containedEngineLayout` (part prototypes, cells, `fuelGas`, `coolantGas`) and the preset
`StationGrandSingularity`, which uses the `StationSignedGrandEngineCrew` slot set (limit 2).

**Profiles.** `shift`, with a copy of the layout named `StationGrand`. The preset `StationGrandSingularity` is used only
by the scenario.

**Tested by.** C-15.

## AME

**What players do.** An engineer orders an AME fuel cartridge, Cargo approves and delivers it, and the engineer
loads it and starts the source to light a service lamp.

**Rules that matter.**

- The order follows the `StationGrandAme` supply order: Station Engineer or Chief Engineer requests,
  Quartermaster approves, a telepad delivers.
- The department budget is 100 and the order costs 40. Transit takes 90 ticks, and `retryTicks` is 300.
  Consoles work within 1.75.
- The `meteredSourceSite` `StationGrandAme` places the AME control, a service outlet and a service lamp.

**Configuration.** `supplyOrder` `StationGrandAme`, `meteredSourceSite` `StationGrandAme`, and the preset
`StationGrandAme` (slot set `StationSignedCargoCrew`, limit 3).

**Profiles.** Scenario only.

**Tested by.** C-16.

## Solar array

**What players do.** Engineers set the solar tracker so two panels follow the sun and charge an SMES that
lights a lamp.

**Rules that matter.** The `solarPowerSite` `StationGrandSolar` places two panels, a console, a tracker, an SMES,
an occluder, a lamp and the HV and MV lines between them. An SMES does not charge on the same tick it
discharges.

**Configuration.** `solarPowerSite` (equipment list with cells) and the preset `StationGrandSolar` (slot set
`StationSignedGrandCrew`, limit 2).

**Profiles.** `shift`. The preset `StationGrandSolar` is used only by the scenario.

**Tested by.** C-17, including an isolation step on the array's new HV cable.

## PACMAN backup

**What players do.** Engineers wrench a portable plasma generator into its HV socket and feed it plasma sheets to
power a named branch.

**Rules that matter.**

- The `pacman-fuel` module handles generator fuel. The host accepts two portable source prototypes, a plasma
  and a uranium generator, and needs a `Wrench` within 1.5 to connect one.
- The `backupPowerSite` `StationGrandPacman` places the branch APC, its lamp, backup relays, the socket, the
  plasma generator, a screwdriver, a wrench and a plasma sheet.

**Configuration.** `backupPowerSite` and the preset `StationGrandPacman` (slot set `StationSignedGrandCrew`,
limit 2).

**Profiles.** `shift`, with a copy of the site named `StationGrand`. The preset `StationGrandPacman` is used only by the
scenario.

**Tested by.** C-18.

## Breaker flip event

**What players do.** A breaker trips and part of the station goes dark. Engineers find it and restore power.

**Rules that matter.** The host binds the event `station-grand-basic-breaker-flip` to the rule
`StationGrandBreakerFlipRule`. It trips the relay `APCBasic`. The host's breaker policy sets a minimum of 15
participants.

**Configuration.** The preset `StationGrandExtended` lists the rule. It uses the `StationSignedGrandExtendedCrew`
slot set (limit 30).

**Profiles.** Scenario only.

**Tested by.** C-19.

## Lighting

**What players do.** Lights go out when their network loses power and come back with it.

**Rules that matter.** The host applies each load's power state to doors, machine windows and lights in the same
handler. Light sources and levels come from the `light` module.

**Profiles.** All profiles.

**Tested by.** No scenario of its own. C-13, C-17 and C-18 use lamps as power witnesses.

## Construction yard

**What players do.** Engineers finish a wall, a window and an airlock from frames in the engineering assembly
yard. A rapid construction tool builds and removes a wall in one quick step.

**Rules that matter.** The `StationGrandConstructionYard` graph:

| Step | From | To | Material or tool | Duration |
| --- | --- | --- | --- | --- |
| `wall` | Wall frame | Wall | 1 Steel | 26 ticks |
| `window` | Window frame | Pressure window | 1 `GrandYardGlass` | 26 ticks |
| `airlock` | Airlock frame | Airlock | 1 `GrandYardEngineeringBoard` | 30 ticks |
| `rapid-build` | Rapid pad | Rapid wall | Tool quality `CrucibleRapidConstruction` | 12 ticks |
| `rapid-remove` | Rapid wall | Rapid pad | Tool quality `CrucibleRapidConstruction` | 12 ticks |

Range is 2.0 and the movement limit is 0.3. The package also has a plain `StationGirder` graph: 2 Steel turn a
girder into a wall in 60 ticks, and a screwing tool takes it back.

**Profiles.** StationGrand profiles. The host installs the yard when the preset is `StationGrand` and the frame
prototype exists. It skips the yard when the pressure-window site or the PDA site is selected, because they share
the same cells.

**Tested by.** I-57.

## Fabrication

**What players do.** Players fabricate items at a lathe from materials.

**Rules that matter.** The package has five crafting recipes. Two are general: `Screwdriver` (200 Steel, 50
Plastic, 60 ticks) and `XenoborgServiceWrench` (200 Steel, 30 ticks). The others belong to research, salvage
and the kitchen. The package also defines 10 crafting materials and 7 tool qualities.

**Configuration.** `craftingRecipe`, `craftingMaterial`, `toolQuality`.

**Tested by.** No scenario of its own. I-53 and G-43 use recipes.

## Device linking

**What players do.** An engineer links a button to a door with a linking tool, then the button opens the door.

**Rules that matter.** The device modules route signals between ports: `device-network` addresses and delivers,
`device-controls` handles buttons and levers, `device-wiring` stores links, and `device-timer` delays signals.

**Profiles.** Scenario only. The scenario adds the door's signal input.

**Tested by.** I-58.

## Terms

- [Preset](../glossary.md#preset) — the round definition a profile or scenario selects.
- [Module](../glossary.md#module) — a host system the package declares it needs.
- [Acceptance scenario](../glossary.md#acceptance-scenario) — a scripted server run with an ID such as C-13.

## See also

- [Mechanics map](README.md)
- [Atmosphere and hazards](atmosphere-and-hazards.md)
- [Module reference](../reference/modules.md)
- [Profiles and presets reference](../reference/profiles-and-presets.md)
