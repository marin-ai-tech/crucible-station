# Cargo and salvage

This page covers supply orders, freight trade, bounties, salvage and mail. The supply route itself is a shared
host system from the `transport` module. In playable profiles only one route is on: the kitchen pantry order in
the StationGrand profiles. Every other cargo flow on this page is installed only by its acceptance scenario,
either through a scenario-only preset or through a selection that no runner profile makes.

## On this page

- [Supply orders](#supply-orders)
- [Department orders](#department-orders)
- [Freight trade](#freight-trade)
- [Bounties](#bounties)
- [Salvage](#salvage)
- [Mail](#mail)
- [Terms](#terms)
- [See also](#see-also)

## Supply orders

A `supplyOrder` prototype describes one order route from request to delivery. The package has three:

| Field | `StationGrand` (pantry) | `StationGrandCargo` | `StationGrandAme` |
| --- | --- | --- | --- |
| `department` | Kitchen | Engineering | Engineering |
| `requestRoles` | Chef | StationEngineer, ChiefEngineer | StationEngineer, ChiefEngineer |
| `approvalRole` | Quartermaster | Quartermaster | Quartermaster |
| Item delivered | Pantry packet | Wrench | AME cartridge |
| `budget` / `cost` | 100 / 40 | 100 / 40 | 100 / 40 |
| `transitTicks` / `retryTicks` | 90 / 300 | 90 / 300 | 90 / 300 |
| `range` | 1.75 | 1.75 | 1.75 |
| Used by | StationGrand profiles ([Kitchen](service.md#kitchen)) | G-40 | C-16 ([AME](engineering-and-power.md#ame)) |

Each route names a request console, an approval console, a loading telepad and a receiving telepad by map cell.
The host reads the route whose ID matches the active preset.

**Configuration.** `supplyOrder` in
[`grand-prototypes.yml`](../../plugin-source/content/station-plugin/package/grand-prototypes.yml). Cells refer to
the Grand map; if you move the consoles in the map, update the cells too.

## Department orders

**What players do.** An engineer orders a crate at the department console. The Quartermaster approves it, Cargo
sends it by telepad, and the engineer opens the access-locked crate.

**Rules that matter.** The `StationGrandCargo` route delivers a crate holding a Wrench to engineering. The
preset uses the `StationSignedCargoCrew` slot set (limit 3), which includes the Quartermaster.

**Profiles.** Scenario only. No runner profile selects `StationGrandCargo`.

**Tested by.** G-40.

## Freight trade

**What players do.** Cargo loads goods onto a dispatch pallet behind a freight hatch and sells them at a trading
station.

**Rules that matter.**

- The flow uses two supporting grids from the package: the freight carrier and the trading station.
- The freight hatch opens only for `Cargo` access.
- Steel sells for 7.

**Configuration.** The preset `StationGrandCargoFreight` (slot set `StationSignedCargoCrew`, limit 3) and the maps
`grand-freight-carrier.yml` and `grand-freight-trading-station.yml`.

**Profiles.** Scenario only.

**Tested by.** G-41.

## Bounties

**What players do.** Cargo prints a bounty manifest, packs the requested goods into a bounty crate, sends it from
the dispatch console and gets paid.

**Rules that matter.** The account starts at 100. The accepted contract pays 85. Dispatch uses the same carrier
and trading grids as freight.

**Profiles.** Scenario only. The bounty site runs on the `StationGrand` preset, but only the scenario selects it.

**Tested by.** G-42 (print, pack, send, pay).

## Salvage

**What players do.** A player pulls a wreck to the station with the salvage magnet, goes out in EVA,
mines ore with a pick, and smelts it into ingots.

**Rules that matter.**

- The wreck is the supporting grid `grand-salvage-derelict.yml`, a 2 by 2 deck.
- The recipe `GrandSalvageIngot` turns 2 `GrandSalvageOre` into one ingot in 18 ticks.
- EVA uses the `GrandSalvageEva` environment profile (same limits as the station profile, effect every 20 ticks).

**Profiles.** Scenario only. The salvage site runs on the `StationGrand` preset, but only the scenario selects it.

**Tested by.** G-43 (magnet, ore, smelting).

**Limits.** The salvage expedition board (G-45) is not in 0.87.0.

## Mail

**What players do.** A letter or parcel arrives at the mail teleporter. A courier picks it up and delivers it, and
only the addressee's ID card opens it.

**Rules that matter.** An inbound parcel takes 30 ticks to arrive. The courier works within 1.75 of the
teleporter.

**Profiles.** Scenario only.

**Tested by.** G-44 (mail teleporter, courier, ID-locked parcel).

## Terms

- [Supporting grid](../glossary.md#supporting-grid) — a small map loaded next to the main map, such as the freight carrier.
- [Slot set](../glossary.md#slot-set) — the roles a preset offers and the player limit.
- [Acceptance scenario](../glossary.md#acceptance-scenario) — a scripted server run with an ID such as G-40.

## See also

- [Mechanics map](README.md)
- [Service](service.md)
- [Engineering and power](engineering-and-power.md)
- [Maps](../extending/maps.md)
