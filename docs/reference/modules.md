# Modules

The Station 0.88.0 package declares 22 host modules. A module is a game system compiled into the host, such as
the power grid or radio. The package manifest lists the modules the package needs, the installer checks them
with one `--module` flag each, and the host's Station extension requires them at start. Both public host
variants, standard and campaign, contain all 22. This page lists each module, the crate that holds it, and the
mechanics that use it.

## On this page

- [How modules are declared](#how-modules-are-declared)
- [The 22 package modules](#the-22-package-modules)
- [Host modules the package does not declare](#host-modules-the-package-does-not-declare)
- [Terms](#terms)
- [See also](#see-also)

## How modules are declared

- The builder lists the modules in `MODULES` in `tools/station-release/build_plugin.py`, in alphabetical order.
  The list goes into the package manifest.
- The installer must receive the same 22 names as `--module` flags. `station-server install` passes them for you.
- The host's Station extension requires them in its manifest in a fixed order. Power allocation comes before
  device delivery and player input, so `power-grid` is first. See `launch_station` in
  [`station_package_runtime.rs`](../../host-source/backend/apps/server/src/station_package_runtime.rs).

The package carries no game code of its own. Its native library only answers the host's tick callback and returns
the preset document. Every rule on the [mechanics pages](../mechanics/README.md) runs in these modules and in the
Station code of the host.

## The 22 package modules

| Module | Crate | Purpose | Mechanics that use it |
| --- | --- | --- | --- |
| `access` | [`crucible-access`](../../host-source/backend/crates/crucible-access/) | Access checks, ID credentials, door transitions, access administration | [Doors, ID console](../mechanics/crew-and-access.md#doors-and-access), [armory](../mechanics/security.md#armory) |
| `ai` | [`crucible-ai`](../../host-source/backend/crates/crucible-ai/) | Server-side creature planning, factions and grid movement | [Space dragon carp](../mechanics/antagonists-and-modes.md#space-dragon) |
| `combat` | [`crucible-combat`](../../host-source/backend/crates/crucible-combat/) | Melee, shots, projectiles, guard and block, restraints, hit status | [Combat](../mechanics/security.md#combat), [brig](../mechanics/security.md#brig), [Deathmatch](../mechanics/antagonists-and-modes.md#deathmatch) |
| `comms` | [`crucible-comms`](../../host-source/backend/crates/crucible-comms/) | Speech, emotes, radio channels, announcements, powered relays | [Comms](../mechanics/comms.md) |
| `crafting` | [`crucible-crafting`](../../host-source/backend/crates/crucible-crafting/) | Construction graphs and fabrication orders | [Cable laying](../mechanics/engineering-and-power.md#cable-laying), [construction yard](../mechanics/engineering-and-power.md#construction-yard), [research](../mechanics/science.md#research), [salvage](../mechanics/cargo-and-salvage.md#salvage) |
| `device-controls` | [`crucible-device-network`](../../host-source/backend/crates/crucible-device-network/) | Buttons and levers that drive linked devices | [Device linking](../mechanics/engineering-and-power.md#device-linking) |
| `device-fire-alarm` | `crucible-device-network` (`fire_alarm.rs`) | Fire alarm and firelock signals | [Fire and firelocks](../mechanics/atmosphere-and-hazards.md#fire-and-firelocks) |
| `device-gas-alarm` | `crucible-device-network` (`gas_alarm.rs`) | Gas alarm modes, including Panic | [Plasma leak](../mechanics/atmosphere-and-hazards.md#plasma-leak), [panic exhaust](../mechanics/atmosphere-and-hazards.md#panic-exhaust) |
| `device-network` | `crucible-device-network` | Device addressing and signal delivery | [Device linking](../mechanics/engineering-and-power.md#device-linking), [brig timer](../mechanics/security.md#brig) |
| `device-pressure-alarm` | `crucible-device-network` (`pressure_alarm.rs`) | Pressure alarm and firelock closing | [Firelocks](../mechanics/atmosphere-and-hazards.md#fire-and-firelocks) (B-12) |
| `device-timer` | `crucible-device-network` (`timer.rs`) | Signal timers | [Brig timer](../mechanics/security.md#brig) |
| `device-wiring` | `crucible-device-network` (`wiring.rs`) | Device link wiring | [Device linking](../mechanics/engineering-and-power.md#device-linking) |
| `environment` | [`crucible-environment`](../../host-source/backend/crates/crucible-environment/) | Atmosphere on the map grid, gases, fire, pressure effects | [Atmosphere and hazards](../mechanics/atmosphere-and-hazards.md) |
| `light` | [`crucible-light`](../../host-source/backend/crates/crucible-light/) | Server light sources and light levels | [Lighting](../mechanics/engineering-and-power.md#lighting) |
| `pacman-fuel` | [`crucible-power-grid`](../../host-source/backend/crates/crucible-power-grid/) (`fuel.rs`) | Portable plasma generator fuel | [PACMAN backup](../mechanics/engineering-and-power.md#pacman-backup) |
| `power-cell-slot` | `crucible-power-grid` (`cell_slot.rs`) | Power cell slots in devices and APCs | [Power grid](../mechanics/engineering-and-power.md#power-grid-and-apcs), [AME](../mechanics/engineering-and-power.md#ame) |
| `power-grid` | `crucible-power-grid` (`runtime.rs`) | HV, MV and LV networks, APCs, SMES, breakers, engines | [Engineering and power](../mechanics/engineering-and-power.md), [radio relay](../mechanics/comms.md#department-radio) |
| `rounds` | [`crucible-rounds`](../../host-source/backend/crates/crucible-rounds/) | Presets, hubs, rules, round phases, evacuation, results, the comms console | [Rounds and profiles](../mechanics/rounds-and-profiles.md), [alert levels](../mechanics/security.md#alert-levels) |
| `station-door-wiring` | `crucible-power-grid` (`door_wiring.rs`) | Airlock wire panels: bolts and shocks | [Airlock wiring](../mechanics/crew-and-access.md#airlock-wiring) |
| `status` | [`crucible-status`](../../host-source/backend/crates/crucible-status/) | Server-owned status effects and active actions | [Brig](../mechanics/security.md#brig), [bar](../mechanics/service.md#bar), [janitorial](../mechanics/service.md#janitorial) |
| `substances` | [`crucible-substances`](../../host-source/backend/crates/crucible-substances/) | Solutions, reactions, metabolism | [Chemistry](../mechanics/medical-and-chemistry.md#chemistry), [bar](../mechanics/service.md#bar) |
| `transport` | [`crucible-transport`](../../host-source/backend/crates/crucible-transport/) | Supply routes, shuttles and telepads for cargo | [Cargo and salvage](../mechanics/cargo-and-salvage.md), [kitchen](../mechanics/service.md#kitchen), [AME](../mechanics/engineering-and-power.md#ame) |

## Host modules the package does not declare

`launch_station` in `station_package_runtime.rs` also loads ten modules that the package does not list:

- `map`, `physics` and `replication`.
- `items`, `interaction`, `damage`, `effects`, `vitals` and `roles`.
- `device-door-close`, which the fire and pressure alarm modules need to close firelocks.

The installer checks only the 22 declared modules. The other ten are fixed in the host code; a package cannot add
or remove them.

The campaign host variant adds a test campaign extension. It does not add Station state that carries over
between rounds.

## Terms

- [Module](../glossary.md#module) — a host system the package declares it needs.
- [Manifest](../glossary.md#manifest) — the signed list of a package's files and requirements.
- [Installer](../glossary.md#installer) — the tool that checks a package and puts it into a store.
- [Host](../glossary.md#host) — the server program that runs the game rules.

## See also

- [Host modules](../extending/host-modules.md)
- [Mechanics map](../mechanics/README.md)
- [Package reference](package.md)
- [Architecture](../03-architecture.md)
