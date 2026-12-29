# Architecture

Station is split into a signed package and a host. The package carries data and a very small native library. The host
is the `crucible-server` executable, which checks the package, builds the world from the package data and runs every
game rule in its own modules. This page shows what sits on each side, how the signatures are checked before anything
loads, how data flows through a round, and why a change to behaviour means a change to the host.

## On this page

- [The two halves](#the-two-halves) — what the package holds and what the host holds.
- [Signed loading](#signed-loading) — the checks from download to a running round.
- [Data flow in a round](#data-flow-in-a-round) — from package files to clients and the console.
- [Where the game rules run](#where-the-game-rules-run) — the host, not the native library.
- [Host variants](#host-variants) — `standard` and `campaign`.
- [What this means for changes](#what-this-means-for-changes) — data, code and keys.
- [Terms](#terms)
- [See also](#see-also)

## The two halves

| | Package `station-0.88.1.tar` | Host distribution |
| --- | --- | --- |
| Form | Uncompressed USTAR archive: `manifest.json`, `manifest.ed25519` and 12 payload files | Directory with `station-server`, `crucible-server`, helper scripts, trust anchors and a signed host policy |
| Native code | `payload/lib/station.so`: a tick callback and the preset document | The whole simulation, compiled in Rust |
| Data | Two main maps, five supporting maps, the arena layout, two prototype documents, the admin panel | None of its own for Station; it reads the package |
| Signed by | The package key (fingerprint `e2ed517e4dbe8b35`) | The host policy key (fingerprint `ef25e973af010ff4`) signs `host-policy.json` |
| Source | `plugin-source/` | `host-source/` |

The manifest records the package ID `station`, the version, the ABI, the host compatibility, the 22 required modules
and the size and SHA-256 of every payload file. The signature covers the exact manifest bytes, so it also covers every
payload hash.

Each host distribution also has `host-build.json`. It records the variant, the Core version 0.3.0, the ABI, the client
schema value, the SHA-256 of the package the host was bound to and the SHA-256 of the host itself.

You work with the host through one command, `station-server`. It installs the package, checks the settings in
`server.toml`, runs the rounds one after another and stops the server. It does this with the installer and the runner
described below. [Host a server](host-a-server.md) explains how to use it.

## Signed loading

Every step below must pass before players can join.

```mermaid
flowchart TD
    dl[Release assets] -->|sha256sum and openssl| ok[Verified files]
    ok --> inst[Installer, called by station-server install]
    key[Package public key] --> inst
    inst -->|signature, modules, schema, payload hashes| store[Private package store]
    pol[host-policy.json and .sig] --> run[Signed runner, used by station-server run]
    anchors[Trust anchors in the host distribution] --> run
    store --> run
    run -->|policy pins the exact executable| host[crucible-server]
    host -->|loads and verifies the selected package| sim[Simulation with 22 modules]
    sim --> clients[Compatible game clients]
```

1. **You verify the download.** `SHA256SUMS` covers the four archives. The package key checks
   `manifest.ed25519` against `manifest.json`. The host policy key checks `host-policy.sig` against `host-policy.json`.
   [Verify a release download](cookbook/verify-a-release.md) has the commands.
2. **The installer checks the package.** `station-server install` runs `install_package.py` with the package key and
   the compatibility values of the distribution. The script checks the signature, the module list, the client schema
   value and every payload hash. Only then does it select the package in the store.
3. **The runner checks the host.** The signed host policy pins the SHA-256 of the exact `crucible-server` in the
   same distribution. Its identity is `crucible-loop-tick-lab-v1`. A different executable, including one you rebuilt,
   is refused.
4. **The trust anchors pin the release.** `trusted_test_anchor.json` and `trusted_fixture_anchor.json` in the host
   distribution pin the policy hash, the host hash, the client schema value and the key fingerprints. The matching
   `.pem` files are the two release public keys under historical names.
5. **The host verifies again at start.** Selecting a version in the store takes effect on a later start, where the
   loader verifies the package again before it loads the native library.

The store uses leases. The installer takes a shared lease while it prepares a package and an exclusive lease when it
changes the selection. The host holds a shared lease while it uses a package.

A signature tells you which signer approved the bytes. It does not isolate the code: the native library runs with the
privileges of the host. Install only packages whose signer you trust.

## Data flow in a round

```text
 package payload                      host (crucible-server)                       outside
 ---------------                      ----------------------                       -------
 lib/station.so  -- preset YAML -->   rounds module: presets, phases,
                 -- tick callback ->  evacuation, results
 maps/*.yml      ------------------>  map loader: Grand or Classic,
 maps/arena-layout.rs ------------->    supporting grids, arena          -->  game clients
 prototypes/*.yml ----------------->  prototypes: roles, access,             (Robust-compatible
                                        substances, recipes ...                 protocol)
 admin/panel.json ----------------->  panel descriptor             -->  Crucible administrator
                                      tick history (optional)      -->    console
                                      player profiles
                                      rollback witness (test bench only)
```

- The **preset document** comes from `grand-preset.yml`. The builder compiles it into `station.so`, and the host asks
  the library for it at start. It holds 21 presets. The other two presets, `StationArenaDeathmatch` and
  `StationGrandXenoborgs`, sit in the prototype documents. The ABI allows at most 4,096 bytes for the preset document;
  0.88.1 uses 4,057.
- The **profile** picks the preset, the map and the role slot set for a server. There are 18 profile names. The setting
  `game.mode` selects one, and `shift` is the default. In a shift the host puts the sites of every department on the
  Grand map and calls the evacuation shuttle before the round time runs out. See
  [rounds and profiles](mechanics/rounds-and-profiles.md).
- The **maps** use the Space Station 14 map format, version 7, in YAML. The host builds the arena for Deathmatch from
  the layout source that ships as `arena-layout.rs`.
- The **prototypes** define the records that the host modules use: 47 kinds in each of the two composed documents,
  one for Grand and one for Classic.
- The **admin panel** is text and typed fields only. The console renders it and fills the fields from host values,
  such as the round number, the round phase and the player count.
- The host serves players over a Robust-compatible protocol for a compatible client. The game uses UDP. The SS14
  launcher also needs TCP on the same port and a client archive.

## Where the game rules run

All Station game rules run in the host. The native library exports exactly two symbols:

- `crucible_lab_entry` returns a descriptor for ABI major version 1 that asks for two capabilities, the tick and the
  round preset. Its tick callback writes its input plus one and carries no game logic.
- `crucible_lab_round_preset` copies the preset document into a buffer that the host owns.

The ABI header `lab_abi.h` is marked as a proposed experiment with no stability or production guarantee. The caller
owns the output value. The library may not keep pointers, transfer allocations, start threads or re-enter the host.

Power, atmosphere, doors, medicine, cargo, combat, rounds and every other system are host modules. The package
declares which 22 modules it requires, and both public hosts compile all of them in. The host also loads further
modules of its own, such as the map, physics, replication, items, interaction, damage, vitals, roles and players.
See [host modules](extending/host-modules.md) and [modules](reference/modules.md).

## Host variants

| Variant | Cargo features | What it adds |
| --- | --- | --- |
| `standard` | `plugin-tick-lab` | The signed runner path, the Station package loader, the scenario harness and the Robust-compatible server |
| `campaign` | `plugin-tick-lab,campaign-testbed` | Everything in `standard`, plus a test campaign extension that carries a reserve between rounds |

Both variants accept the same `station-0.88.1.tar`. The campaign extension does not carry Station state between
rounds.

## What this means for changes

| You want to change | Where it lives | What you need |
| --- | --- | --- |
| Roles, access, slot limits, substances, recipes | Prototype documents | A rebuilt package signed with your own key |
| Preset fields such as evacuation time | `grand-preset.yml`, compiled into `station.so` | The same, within the 4,096-byte budget |
| The admin panel | `admin-panel.json` | The same, within the panel limits |
| A new mechanic, a new profile or a new payload file | Host source, runner and builder | A rebuilt host and a host policy signed for it; the signing tool is not public |

The release signing keys stay with the maintainer, so any package you build needs your own Ed25519 key. The shipped
runner refuses such a package: `trusted_fixture_anchor.json` pins the release package key fingerprint and the SHA-256
of the released `station.so`, so another key fails with `untrusted fixture key` and another library with
`unapproved synthetic fixture`. You can still build, inspect and install your package into your own store. A rebuilt
host needs a host policy signed for it, and the tools that sign host policies and bind a host to a package are not
public in 0.88.1. The [extending overview](extending/README.md) covers these limits in full.

## Terms

- [Package](glossary.md#package), [manifest](glossary.md#manifest) and [payload](glossary.md#payload)
- [Host](glossary.md#host), [host policy](glossary.md#host-policy) and [bound package](glossary.md#bound-package)
- [Station server command](glossary.md#station-server) and [runner](glossary.md#runner)
- [Trust anchor](glossary.md#trust-anchor) and [store](glossary.md#store)
- [ABI](glossary.md#abi) and [capability](glossary.md#capability)
- [Preset](glossary.md#preset), [profile](glossary.md#profile) and [module](glossary.md#module)
- [Standard variant](glossary.md#standard-variant) and [campaign variant](glossary.md#campaign-variant)

## See also

- [Host a server](host-a-server.md) — settings, network and everyday operation.
- [Native ABI](extending/native-abi.md) — the header and the two exported symbols.
- [Build, sign and install](extending/build-sign-install.md) — your own package from source.
- [Package reference](reference/package.md) — every payload file and compatibility value.
- [Package architecture](../plugin-source/docs/architecture.md) — the short architecture note shipped with the plugin source.
