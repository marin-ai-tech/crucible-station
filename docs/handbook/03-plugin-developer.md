# 3. The plugin developer

Iris wants to understand how Station's rules work and to add behaviour of her own. In Station every game rule lives in
the host, so her work is in `host-source/`: the Rust crates, the Station adapters in the server app, the scenario
harness and the small native ABI. This chapter shows where things are, how to build the host and what the public
release does not yet let an outside developer do with a rebuilt host.

## On this page

- [3.1 Find your way in the host source](#s3-1)
- [3.2 Modules and `launch_station`](#s3-2)
- [3.3 Build the host](#s3-3)
- [3.4 Scenarios and evidence](#s3-4)
- [3.5 The native ABI, version 1](#s3-5)
- [3.6 Limits for outside developers](#s3-6)
- [Terms](#terms)
- [See also](#see-also)

<a id="s3-1"></a>
## 3.1 Find your way in the host source

*Iris · needs: the source asset, `sha256sum -c SHA256SUMS` run in `host-source/`*

| Path in `host-source/` | What is there |
| --- | --- |
| `backend/crates/` | The Rust crates, one per area: `crucible-access`, `crucible-power-grid`, `crucible-rounds` and others |
| `backend/apps/server/src/` | The `crucible-server` app, including the Station adapters in files and folders named `station_*` |
| `backend/apps/server/src/station_package_runtime.rs` | Loads the signed Station package, sets up the map per profile and launches the modules (`launch_station`) |
| `backend/apps/server/src/station_grand_shift.rs`, `station_grand_antagonists.rs` | The `shift` profile: which sites it puts together, its shuttle timer and its antagonist modes |
| `backend/apps/server/src/main.rs` | The server entry point, including the list of scenarios the host can run |
| `backend/apps/server/src/bin/plugin_tick_lab/` | The signed runner's host path, the Robust-compatible server and the scenario harness |
| `backend/apps/server/tests/station_cases/` | Scenario code that the harness includes |
| `backend/compat/robust/crucible-schema/schema/schema.client.json.gz` | The pinned client schema input |
| `tools/plugin-signed-callback-lab/host.c`, `tools/plugin-abi-lab/lab_abi.h` | The C loader and the ABI header, compiled by the server build script |
| `SOURCE-MANIFEST.json` | The reviewed source tree, the two variant closures and the license and SHA-256 of every file |

`backend/` is a generated Cargo workspace. Its members are exactly the crates that either host variant links.
`backend/extensions/ext-station/src/` holds only the modules that the host compiles in by path.

Some files in the export, such as the crew-seat agents (`agent_*.rs`, `station_agents.rs`), belong to a private build
feature. They are compiled out of both public hosts.

<a id="s3-2"></a>
## 3.2 Modules and `launch_station`

*Iris · needs: [3.1](#s3-1)*

The package declares 22 modules that the host must provide. Each maps to a crate:

| Area | Modules | Crate |
| --- | --- | --- |
| Access | `access` | `crucible-access` |
| Creatures | `ai` | `crucible-ai` |
| Combat | `combat` | `crucible-combat` |
| Speech and radio | `comms` | `crucible-comms` |
| Construction and fabrication | `crafting` | `crucible-crafting` |
| Devices | `device-controls`, `device-fire-alarm`, `device-gas-alarm`, `device-network`, `device-pressure-alarm`, `device-timer`, `device-wiring` | `crucible-device-network` |
| Atmosphere | `environment` | `crucible-environment` |
| Light | `light` | `crucible-light` |
| Power | `pacman-fuel`, `power-cell-slot`, `power-grid`, `station-door-wiring` | `crucible-power-grid` |
| Rounds | `rounds` | `crucible-rounds` |
| Status effects | `status` | `crucible-status` |
| Solutions and metabolism | `substances` | `crucible-substances` |
| Supply and shuttles | `transport` | `crucible-transport` |

`launch_station` in `station_package_runtime.rs` registers the modules and writes the host manifest's `require`
order. Power allocation comes before device delivery and input. The host also loads modules the package does not
declare: map, physics, replication, items, interaction, damage, vitals, roles, players and campaign.

Per-profile setup happens in the same file. Many systems install only when the active preset is `StationGrand` and
the prototype they need exists. The `shift` profile adds the systems that no other profile combines, in
`station_grand_shift.rs`. Read both files before you claim a system is active under a given profile.

To add a mechanic, Iris implements it in a crate or a `station_*` adapter, registers it in `launch_station`, and, if
it is a new package module, adds it to the builder's module list and to the installer's `--module` flags.

<a id="s3-3"></a>
## 3.3 Build the host

*Iris · needs: a C compiler, the Rust toolchain pinned in `backend/rust-toolchain.toml`*

From `host-source/backend`, as in the host `README.md`:

```sh
cd backend
cargo build --locked --release -p crucible-server --no-default-features \
  --features plugin-tick-lab
cp target/release/crucible-server ../crucible-server-standard
cargo build --locked --release -p crucible-server --no-default-features \
  --features plugin-tick-lab,campaign-testbed
cp target/release/crucible-server ../crucible-server-campaign
```

Cargo needs the crates.io index unless you provision the locked dependencies yourself; use `--offline` only after
that. Print the compatibility values of your build with `crucible-server --signed-station-compatibility`.

Your build has a different hash from the shipped executable. Byte-identical output needs the same source directory
and flags as the release build; see [4.3](04-release-maintainer.md#s4-3).

### Pitfalls

- `cargo test` is not supported on the export. Tests, benchmarks, examples and development dependencies were removed.
- The shipped host policy refuses your executable. See [3.6](#s3-6).

<a id="s3-4"></a>
## 3.4 Scenarios and evidence

*Iris · needs: [3.1](#s3-1)*

The scenario harness runs one acceptance scenario in isolation and writes evidence to a directory. The signed runner
exposes it as:

```sh
python3 -I tools/plugin-signed-callback-lab/runner.py \
  --crucible-tick-host --installed-store store \
  --station-case B-07 "$EVIDENCE_DIR" \
  ./crucible-server ./host-policy.json ./host-policy.sig
```

Scenario IDs such as `B-07` come from the [scenario reference](../reference/scenarios.md). The runner accepts only
the IDs of the accepted scenarios and the joint checks `shift` and `shift-modes`. With `--shift-sites`, a scenario on
the `StationGrand` preset runs among all sites of the shift, which shows conflicts between systems. The evidence
directory must already exist. A scenario run cannot be combined with
`--serve-grand`, `--station-profile`, `--profiles`, `--metrics-db` or `--rollback-witness`. Running a scenario from a
public download has not been tried for this release, so treat this command as a starting point.

To add a scenario, Iris adds it to the scenario list in `main.rs`, adds the case and its evidence writer under
`bin/plugin_tick_lab/` and `tests/station_cases/`, and runs it through the runner. That needs a rebuilt host, so the
limits in [3.6](#s3-6) apply.

<a id="s3-5"></a>
## 3.5 The native ABI, version 1

*Iris · needs: `plugin-source/tools/plugin-abi-lab/lab_abi.h`, `plugin-source/content/station-plugin/package/station.c`*

The header is marked as a proposed experiment with no stability or production guarantee.

| Constant | Value |
| --- | --- |
| `LAB_ABI_MAJOR` | 1 |
| `LAB_HOST_MINOR` | 2 |
| `LAB_PRESET_HOST_MINOR` | 3 |
| `LAB_CAP_TICK` | 1 |
| `LAB_CAP_ROUND_PRESET` | 2 |
| `LAB_MAX_ROUND_PRESET` | 4096 bytes |

`station.c` exports two symbols:

- `crucible_lab_entry` returns a descriptor with ABI major 1, minimum host minor 3 and the capabilities tick and round
  preset. Its tick callback writes its input plus one and returns −1 for a null output or the largest 64-bit input.
- `crucible_lab_round_preset` copies the preset document, embedded at build time, into the host's buffer.

The caller owns the output value. The library keeps no pointers, transfers no allocations, starts no threads, does not
re-enter the host and never sees host objects. The builder compiles it with `-nostdlib` into `payload/lib/station.so`.

ABI version 1 offers only these two callbacks. A new callback needs a new capability in the ABI and a change to the
host loader in `host.c`, and so a rebuilt host.

<a id="s3-6"></a>
## 3.6 Limits for outside developers

Iris can read, change and build everything in `host-source/`. She cannot yet run her host the way the release runs.

- **The host policy pins the shipped binary.** `host-policy.json` holds the SHA-256 of the shipped `crucible-server`.
  The signed runner refuses any other executable, including hers.
- **The host-policy signing tool is not public.** The operator guide says so directly. The helper scripts in
  `tools/plugin-host-policy-lab` and `tools/plugin-host-binding-lab` of a host distribution show how a policy is
  checked, not how one is signed.
- **The binding tool is not public.** The tool that binds a host to a package is held by the maintainer.
- **The shipped runner refuses a package signed with another key.** Its `trusted_fixture_anchor.json` pins the
  release package key fingerprint and the SHA-256 of the released `station.so`. A package Iris signs fails with
  `untrusted fixture key`; a changed native library fails with `unapproved synthetic fixture`. Data edits still need
  her own key: see [2.7](02-content-designer.md#s2-7).
- **What she can do instead.** Build host variants and print their compatibility values, build a development
  package with a disposable key, inspect and install it into her own store, and read the scenario harness. Running
  either through the shipped runner is not possible with the public tree. See
  [what you cannot reproduce](../extending/build-sign-install.md#what-you-cannot-reproduce-with-the-public-tree).
- **Game rules run in the host.** New behaviour always means a new host.
- **`station-server` is part of the host distributions only.** The source export does not contain it, and it starts
  only the executable next to it that the signed policy allows.
- **Fixed lists.** New profiles need changes in the runner's profile list and the host's profile type. New payload
  files need changes in the builder, the runner and the host.

## Terms

- [Host](../glossary.md#host) and [module](../glossary.md#module)
- [Host policy](../glossary.md#host-policy) and [bound package](../glossary.md#bound-package)
- [ABI](../glossary.md#abi) and [capability](../glossary.md#capability)
- [Shift](../glossary.md#shift) and [test bench](../glossary.md#test-bench)
- [Acceptance scenario](../glossary.md#acceptance-scenario) and [evidence directory](../glossary.md#evidence-directory)
- [Standard variant](../glossary.md#standard-variant) and [campaign variant](../glossary.md#campaign-variant)

## See also

- [Host modules](../extending/host-modules.md) — the require list and `launch_station` in detail.
- [Native ABI](../extending/native-abi.md) — the header, line by line.
- [Scenarios](../extending/scenarios.md) — the harness and evidence directories.
- [Modules](../reference/modules.md) — the 22 modules with one line each.
- [Host source README](../../host-source/README.md) — the build notes shipped with the host source.
