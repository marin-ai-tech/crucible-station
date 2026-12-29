# Package reference

## Contents of the Station 0.88.0 package

`station-0.88.0.tar` is an uncompressed USTAR archive. It holds the signed manifest, its detached signature and the payload.

| Entry | Purpose |
| --- | --- |
| `manifest.json` and `manifest.ed25519` | Package ID `station` and version, ABI, host compatibility, module requirements, payload sizes and SHA-256 values, and the detached Ed25519 signature |
| `payload/lib/station.so` | Native entry points for tick callbacks and the round preset |
| `payload/admin/panel.json` | Declarative Station panel for the Crucible administrator (`admin.panel.v1`) |
| `payload/prototypes/{grand,classic}.yml` | Game data for the supplied profiles |
| `payload/maps/{grand,classic}.yml` | Main station layouts |
| `payload/maps/grand-evacuation-shuttle.yml`, `grand-freight-carrier.yml`, `grand-freight-trading-station.yml`, `grand-salvage-derelict.yml`, `grand-xenoborg-mothership.yml` | Evacuation shuttle, freight carrier, trading station, salvage derelict and xenoborg mothership layouts |
| `payload/maps/arena-layout.rs` | Arena layout |

## Compatibility values

| Field | Value |
| --- | --- |
| Package version | `0.88.0` |
| Crucible Core | `0.3.0` up to, but not including, `0.4.0` |
| Plugin ABI | `1` |
| Platform | Linux, x86_64 |
| Client schema SHA-256 | `8ad35d71c6d8478afb27264115fe96477103e4675e628f69601ae15ec358d8a0` |
| Signing key fingerprint (SHA-256 of the DER public key, first 16 hexadecimal characters) | `e2ed517e4dbe8b35` |

The package requires 22 host modules: access, ai, combat, comms, crafting, device-controls, device-fire-alarm, device-gas-alarm, device-network, device-pressure-alarm, device-timer, device-wiring, environment, light, pacman-fuel, power-cell-slot, power-grid, rounds, station-door-wiring, status, substances and transport.

The prebuilt hosts report Core version 0.3.0, ABI 1, Linux, x86_64 and the schema value above (print it with `crucible-server --signed-station-compatibility`). They were built from the revision recorded in each `host-build.json`. Use the administrator of the same Core line. Each host distribution also contains the `station-server` command, the `build-client-zip` command and an example settings file.

## Verified gameplay scope

The regression suite covers 74 server scenarios with 599 checked outcomes. These are regression counts. Several scenarios jointly exercise the same mechanic.

| Area | Examples |
| --- | --- |
| Crew and access | Lobby and role assignment, character equipment, ID credentials, access checks and station consoles |
| Engineering and environment | Power distribution, lighting, atmosphere and alarms, control wiring, tools and maintenance |
| Medical and chemistry | Treatment, gas-assisted cryotherapy, chemicals, patient recovery and cloning |
| Cargo and science | Freight routing, logistics machines, materials, fabrication, research and artifacts |
| Service and communication | Food, botany, bar, radio networks, PDAs and private messages |
| Rounds | The ordinary shift with six antagonist modes, single-purpose profiles, evacuation and round results |

Checks with stock clients cover network play, the end of a round and the return to the lobby. Other combinations of host, core and client are outside the checked scope.
