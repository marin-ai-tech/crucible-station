# Extending Station

Station splits into a signed package that carries data and a host that runs every game rule. What you can change
therefore depends on where the change lives: data changes need a new package, behaviour changes need a new host, and
both need trust that you set up yourself. This section explains each part you can touch, what the public tree lets
you do with it, and where the release stops you.

## On this page

- [Data or code](#data-or-code) — which kind of change needs what.
- [The trust constraints](#the-trust-constraints) — what the shipped signatures accept.
- [What you can do with the public tree](#what-you-can-do-with-the-public-tree)
- [What you cannot do with the public tree](#what-you-cannot-do-with-the-public-tree)
- [Pages in this section](#pages-in-this-section)
- [Terms](#terms)
- [See also](#see-also)

## Data or code

| You want to change | It lives in | You need |
| --- | --- | --- |
| Roles, kits, access, slot limits, substances, recipes, radio channels | Prototype documents | A new package |
| Round presets: slot set, evacuation time, rules list, event ramping | `grand-preset.yml`, compiled into `station.so` | A new package, within the 4 KiB budget |
| Map layout | Map files | A new package |
| The administrator panel | `admin-panel.json` | A new package |
| A new profile name | Runner and host | A new runner and a new host |
| A new payload file | Builder, runner and host | A new builder, runner and host |
| A new game mechanic or rule | Host modules | A new host |
| A new native callback | ABI header, host loader and host | A new ABI version and a new host |
| A new acceptance scenario | Host source | A new host |

Data changes must stay inside the 47 prototype kinds the host already understands. A new kind does nothing unless a
host module reads it.

## The trust constraints

Every part of a release is pinned to the next one:

1. The installer accepts a package only if it verifies with the key you pass as `--trusted-key`.
2. The signed host policy (`host-policy.json` and `host-policy.sig`) lists the SHA-256 of the one
   `crucible-server` executable it allows. The runner refuses any other executable.
3. The runner reads `tools/plugin-signed-callback-lab/trusted_fixture_anchor.json` in the host distribution. It
   pins the package key fingerprint, the SHA-256 of `payload/lib/station.so`, the host SHA-256, the Core version and
   the client schema. The runner refuses a package signed by another key with `untrusted fixture key`, and a
   different native library with `unapproved synthetic fixture`.
4. `host-build.json` records the package SHA-256 the host was bound to.

So any byte you change breaks at least one pin. Sign your own package with your own Ed25519 key. Do not reuse the
release key, and do not ask a host to trust bytes it was not signed for.

## What you can do with the public tree

- Read and change every data file in `plugin-source/`.
- Build a package with the public builder and sign it with your own key, in development mode or with your own
  rights approval record.
- Inspect and install that package into your own store with your own key. The installer script does not consult the
  runner's anchors; `station-server install` does, so it accepts only the release key.
- Show its panel in the Crucible administrator, if you configure the slot with your own key.
- Build both host variants from `host-source/` and print their compatibility values.
- Read the host modules, the profile logic and the scenario harness.

## What you cannot do with the public tree

- **Run a rebuilt host through the signed runner.** The runner needs a host policy signed for your executable. The
  tool that signs host policies is not part of the release.
- **Run your own package on the shipped host without changing its anchors.** The shipped runner pins the release
  key and the released `station.so`. Replacing the anchor files in your own copy of a distribution is possible in
  principle, but nobody has tried it with 0.88.0. Treat it as untested.
- **Add a profile, a payload file or a scenario with data alone.** These lists are fixed in code.
- **Change game rules with data alone.** Rules run in the host.

## Pages in this section

- [Data and prototypes](data-and-prototypes.md) — the 47 prototype kinds and the IDs the host requires.
- [Presets and profiles](presets-and-profiles.md) — preset fields, the 4 KiB budget and why profiles are fixed.
- [Maps](maps.md) — map files, size limits, the strict loader and pinned hashes.
- [Admin panel](admin-panel.md) — the `admin.panel.v1` schema and its limits.
- [Native ABI](native-abi.md) — `lab_abi.h` version 1, `station.c` and capabilities.
- [Host modules](host-modules.md) — the 22 modules, the `require` list and `launch_station`.
- [Scenarios](scenarios.md) — the scenario harness and its evidence files.
- [Build, sign and install](build-sign-install.md) — the builder, the approval record and your own key.

## Terms

- [Package](../glossary.md#package) — the signed archive with data and the native library.
- [Host](../glossary.md#host) — the `crucible-server` executable that runs the game rules.
- [Host policy](../glossary.md#host-policy) — the signed list of host executables the runner accepts.
- [Trust anchor](../glossary.md#trust-anchor) — a pinned public key or hash file in a host distribution.

## See also

- [Architecture](../03-architecture.md) — how the package, the host and the signatures fit together.
- [Content designer handbook](../handbook/02-content-designer.md) — the data track step by step.
- [Plugin developer handbook](../handbook/03-plugin-developer.md) — the code track step by step.
- [Limits](../reference/limits.md) — every size and count limit.
