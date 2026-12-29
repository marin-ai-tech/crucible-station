# Host modules

Every Station game rule runs in host modules: Rust crates that the `crucible-server` executable links. The package
names 22 of them as requirements, and the host builds the Station runtime from those modules and a Station
extension. This page maps the modules to crates, shows how `launch_station` assembles the runtime, and says what it
takes to add a module or a mechanic.

## On this page

- [The 22 required modules](#the-22-required-modules)
- [Where the module list appears](#where-the-module-list-appears)
- [How `launch_station` builds the runtime](#how-launch_station-builds-the-runtime)
- [Profile-specific modules](#profile-specific-modules)
- [What a module looks like](#what-a-module-looks-like)
- [Adding a module or a mechanic](#adding-a-module-or-a-mechanic)
- [Terms](#terms)
- [See also](#see-also)

## The 22 required modules

Crate paths are under `host-source/backend/crates/`.

| Module | Crate (file) | Purpose |
| --- | --- | --- |
| `access` | `crucible-access` | Access checks, ID credentials, door transitions, access administration |
| `ai` | `crucible-ai` | Creature planning, factions and grid movement |
| `combat` | `crucible-combat` | Melee, shots, projectiles, guard, restraints, hit status |
| `comms` | `crucible-comms` | Speech, emotes, radio channels, announcements, powered relays |
| `crafting` | `crucible-crafting` | Construction graphs and fabrication orders |
| `device-controls` | `crucible-device-network` (`controls.rs`) | Buttons and levers that drive linked devices |
| `device-fire-alarm` | `crucible-device-network` (`fire_alarm.rs`) | Fire alarms and firelock signals |
| `device-gas-alarm` | `crucible-device-network` (`gas_alarm.rs`) | Gas alarm modes |
| `device-network` | `crucible-device-network` (`ecs_bridge.rs`) | Device addressing and signal delivery |
| `device-pressure-alarm` | `crucible-device-network` (`pressure_alarm.rs`) | Pressure alarms and firelock closing |
| `device-timer` | `crucible-device-network` (`timer.rs`) | Signal timers, such as the brig timer |
| `device-wiring` | `crucible-device-network` (`wiring.rs`) | Device link wiring |
| `environment` | `crucible-environment` | Atmosphere on the grid, gases, fire, pressure effects |
| `light` | `crucible-light` | Light sources and light levels |
| `pacman-fuel` | `crucible-power-grid` (`fuel.rs`) | Portable plasma generator fuel |
| `power-cell-slot` | `crucible-power-grid` (`cell_slot.rs`) | Power cell slots in devices |
| `power-grid` | `crucible-power-grid` (`runtime.rs`) | High, medium and low voltage networks, APCs, SMES, breakers, engines |
| `rounds` | `crucible-rounds` | Presets, hubs, rules, round phases, evacuation, results |
| `station-door-wiring` | `crucible-power-grid` (`door_wiring.rs`) | Airlock wire panels: cut, pulse, bolts, shock |
| `status` | `crucible-status` | Status effects and active actions |
| `substances` | `crucible-substances` | Solutions, reactions, metabolism |
| `transport` | `crucible-transport` | Supply routes, shuttles and telepads for cargo |

## Where the module list appears

The same 22 names appear in four places. They must agree.

| Place | File | Role |
| --- | --- | --- |
| Package manifest | `MODULES` in `plugin-source/tools/station-release/build_plugin.py` | What the package requires |
| Installer flags | `--module` flags you pass to `install_package.py` | What the host provides. Every manifest module must be in this list |
| Runner | the module list in `runner.py` | What the runner passes when it inspects the installed package |
| Host manifest | `[modules] require` in the Station extension manifest in `station_package_runtime.rs` | What the host loads, in order |

The host's `require` order matters. A comment in the manifest says: "Power allocation must precede device delivery
and player input in the same tick." The order is `power-grid`, `power-cell-slot`, `pacman-fuel`, `transport`,
`device-network`, `device-timer`, `rounds`, `light`, `crafting`, `substances`, `status`, `comms`, `access`,
`combat`, `environment`, `station-door-wiring`, `device-controls`, `device-wiring`, `device-pressure-alarm`,
`device-gas-alarm`, `device-fire-alarm`, `ai`.

## How `launch_station` builds the runtime

`launch_station` in `host-source/backend/apps/server/src/station_package_runtime.rs` builds the runtime from data the
package verifier has already admitted:

1. It adds the map, physics and replication modules, the rounds module with the selected preset ID, and the power,
   transport, device and comms modules. The device modules include `device-door-close`, which the package does
   not declare.
2. It adds the door wiring module with the names `station-door-wiring`, `stationDoorWireLayout`,
   `StationDoorWirePanel` and `StationAirlock`.
3. It adds the Station extension, `StationPresetFixture`, with the signed map and flags for the profile-specific
   modes (Dynamic, thief, changeling, revenant, wizard, dragon, arena, xenoborgs).
4. It loads the preset document as `signed-station-preset.yml` and the prototype document as
   `signed-grand-prototypes.yml`.
5. `ext_testbed::with_testbed_modules` adds access, damage, effects, interaction, items, light, vitals, status,
   substances, AI, environment, combat, crafting and roles.
6. After launch it checks that the selected preset was registered, then registers the replicated components for
   the round console, body appearance, powered doors, gun state, brig and security records.

The extension manifest also lists client-only components to ignore and components that are known but not
implemented on the server, such as `Airlock`, `Construction` and `Wires`. A map may carry them without an error.

## Profile-specific modules

`SignedStationProfile::registration` adds a feature registration (the `select` function of the feature's module)
for `shift`, `mindshield`, `disposal`, `brig` and `guest-role`. The other profiles add none.

The registration of `shift` is the largest. `select` in `station_grand_shift.rs` switches on bounties, salvage,
disposal, the brig, the guest role, mail, research, xenoarchaeology and the anomaly, adds the shuttle timer and
registers the antagonist modes. Its `install` then places the power, exhaust, butchery, PDA and chemistry sites.
`station_grand_antagonists.rs` chooses the antagonist mode while the round is prepared.

Many other systems install only when the active preset is `StationGrand` and the prototypes they need exist. The map
setup in `initialize_signed_map` in `station_package_runtime.rs` decides this per system. Read it before you claim
that a system is active under a profile.

## What a module looks like

A module implements the `CoreModule` trait: an ID, a list of dependencies, a `register` step and an optional
`validate` step that checks prototypes. This is the timer module from `crucible-device-network/src/timer.rs`,
shortened:

```rust
pub struct DeviceTimerModule;
impl CoreModule for DeviceTimerModule {
    fn id(&self) -> &'static str {
        "device-timer"
    }
    fn dependencies(&self) -> &'static [&'static str] {
        &["device-network"]
    }
    fn register(&self, ctx: &mut RegisterContext<'_>) {
        ctx.resource(TimerEnabled::default());
        ctx.component(ComponentSpec::<DeviceTimer>::new("DeviceTimer"));
        // ...
        ctx.system(TimerSystem);
    }
    // fn validate(&self, set: &PrototypeSet) -> Vec<String> { ... }
}
```

## Adding a module or a mechanic

The code path is open; the running path is closed.

1. Write the module in a crate under `host-source/backend/crates/` or in the server app.
2. Add it to `launch_station` and to the `require` list.
3. If the package must declare it, add the name to `MODULES` in the builder and to the runner's module list, and
   pass it as `--module` to the installer.
4. Build the host as described in [Rebuild the host](../cookbook/rebuild-the-host.md).

You can build such a host. You cannot run it through the signed runner, because the runner accepts only executables
listed in a signed host policy, and the tool that signs host policies is not part of the release. `cargo test`
does not work on the host export, so you also have no test suite to run.

## Terms

- [Module](../glossary.md#module) — a host component with an ID and dependencies.
- [Host](../glossary.md#host) — the `crucible-server` executable.
- [Manifest](../glossary.md#manifest) — the package's signed list, including the required modules.
- [Host policy](../glossary.md#host-policy) — the signed list of executables the runner accepts.

## See also

- [Modules reference](../reference/modules.md) — the 22 modules in one table.
- [Mechanics overview](../mechanics/README.md) — which mechanic uses which module.
- [Native ABI](native-abi.md) — the library side of the host.
- [Plugin developer handbook](../handbook/03-plugin-developer.md) — the developer track.
