# Limits

Station 0.88.1 checks sizes, counts and fixed lists at every step: when you build a package, when you install it,
when the runner loads it and when the host reads it. This page collects those limits in one table per stage, with
the current use where it matters. Use it before you change data, so that a build or a start does not fail on a
limit you did not know about.

## On this page

- [Budgets you are most likely to hit](#budgets-you-are-most-likely-to-hit)
- [Build limits](#build-limits) — the package builder.
- [Install and inspection limits](#install-and-inspection-limits) — the inspector and the installer.
- [Load limits](#load-limits) — the runner and the host loader.
- [Server limits](#server-limits) — `station-server` and the test bench.
- [Fixed lists](#fixed-lists) — what you cannot extend with data.
- [Panel limits](#panel-limits) — the administrator panel.
- [Platform and trust limits](#platform-and-trust-limits)
- [Terms](#terms)
- [See also](#see-also)

## Budgets you are most likely to hit

| Budget | Limit | Used in 0.88.1 | Left |
| --- | --- | --- | --- |
| Preset document compiled into `station.so` | 4,096 bytes (`LAB_MAX_ROUND_PRESET`) | 4,057 bytes | 39 bytes |
| Map, prototypes and supporting grids, sealed into one bundle for the host | 1,572,872 bytes (1,536 KiB + 8) | 808,234 bytes for the Grand bundle | 764,638 bytes |
| Grand map | 1 MiB (`MAX_GRAND_MAP`) | 639,488 bytes | 409,088 bytes |
| Prototype document | 512 KiB (`MAX_GRAND_PROTOTYPES`) | 147,725 (Grand), 141,269 (Classic) | about 376 KB |
| Each supporting grid | 64 KiB (`MAX_SUPPORTING_GRID`) | 3,007 to 4,911 bytes | about 60 KB each |

The bundle figure is the sum of the Grand map, the Grand prototypes, the five supporting grids and their small
headers (8 + 5 + 5 × 4 bytes), computed from the file sizes. The bundle limit is lower than the sum of the
per-file limits, so it is the one that binds first when everything grows.

## Build limits

These come from `plugin-source/tools/station-release/build_plugin.py`.

| Limit | Value |
| --- | --- |
| Each build input | A regular file, not a symbolic link, at most 16 MiB |
| Text in build inputs | No Cyrillic characters (the builder itself is exempt) |
| Versions (`--version`, `--core-min`, `--core-max-exclusive`) | `major.minor.patch`, at most 32 characters each, no leading zeros |
| Core range | `--core-min` must be lower than `--core-max-exclusive` |
| `--schema-sha256` | 64 lowercase hexadecimal characters. In release mode it may not be one repeated character |
| `--source-commit` | 40 lowercase hexadecimal characters |
| Signing key | Ed25519 only; the signature must be 64 bytes |
| Output | A new directory that does not exist yet, outside the source tree |
| External commands | Each compiler or OpenSSL call has 45 seconds |

## Install and inspection limits

These come from `tools/plugin-preflight/inspect_package.py` and `install_package.py` in a host distribution.

| Limit | Value |
| --- | --- |
| Archive | At most 512 MiB, uncompressed USTAR only, no extended headers, regular members only |
| Payload total | At most 256 MiB |
| One payload file | At most 64 MiB |
| Manifest | At most 128 KiB |
| Members | Fewer than 10,000, no duplicates |
| Trusted key file | At most 4,096 bytes, Ed25519, not writable by group or others |
| Payload paths | Start with `payload/`; letters, digits, `_`, `.`, `/`, `-`; at most 208 characters |
| Package ID | Lowercase, starts with a letter, at most 64 characters |
| Versions held in a store | `stage` refuses when the store already holds 16 versions: `plugin version limit reached; remove an old version first` |
| Store directory | Owned by you, mode `0700` |
| Free space | The installer keeps `--reserve-bytes` free (default 512 MiB); `station-server install` uses 128 MiB |

## Load limits

These come from `tools/plugin-signed-callback-lab/runner.py` and `host.c`.

| Limit | Value |
| --- | --- |
| Installed archive | At most 16 MiB, mode `0400`, owned by you |
| Host executable | At most 96 MiB when serving or running a scenario |
| Main map (`grand.yml`, `classic.yml` or `arena-layout.rs`) | 1 byte to 1 MiB |
| Prototype document | 1 byte to 512 KiB |
| Each supporting grid | 1 byte to 64 KiB |
| Sealed bundle (map, prototypes, grids) | At most 1,536 KiB + 8 bytes |
| Preset document returned by the library | 1 to 4,096 bytes |
| Trust anchor files | Mode `0600`, owned by you, one link, at most 4,096 bytes for the anchor JSON |
| Recovery witness | At most 32 MiB; written only after at least one completed tick of an active round |
| Host diagnostics shown on failure | At most 8,192 bytes |


The host also refuses a map that uses an entity prototype the prototype document does not define. The runner then
reports `Grand map rejected by the strict loader` with the number of diagnostics and missing entity prototypes.

## Server limits

These come from `station-server` and the runner. The allowed range of every setting is in the
[command-line reference](runner-cli.md#settings).

| Limit | Value |
| --- | --- |
| Settings file | At most 64 KiB; unknown sections and keys are refused |
| Connected players | `server.max_players`, 30 by default, at most 256. The crew slots are a separate limit, see below |
| Lobby and round | 5 to 3,600 seconds and 60 to 86,400 seconds |
| Run time of `station-server` | No limit; it runs until you stop it |
| Servers for each data directory | One |
| Test bench listener without `quit` | The runner stops it after 300 seconds (`SERVER_WINDOW`) |
| Scenario run time | 15 to 240 seconds depending on the scenario, fixed in the runner; 600 seconds for `shift-modes` |

## Fixed lists

| List | Fixed where | Count |
| --- | --- | --- |
| Payload files | Builder `INPUTS` and runner constants | 12 |
| Profiles | Runner `LISTENER_PROFILES` and host `SignedStationProfile` | 18 |
| Antagonist modes of the shift | Host `station_grand_antagonists.rs` | 6 |
| Scenario IDs | Runner list and host `--signed-station-case` dispatch | 74 scenarios, the `L-69-blocked` variant and the joint checks `shift` and `shift-modes` |
| Required modules | Builder `MODULES`, installer `--module` flags and host manifest `require` | 22 |
| Native entry points | `lab_abi.h` version 1 | 2 (`crucible_lab_entry`, `crucible_lab_round_preset`) |

Changing any of these lists needs a change to the builder, the runner or the host. See
[Extending Station](../extending/README.md).

## Panel limits

The Crucible Core administrator checks the panel. It ships with Crucible Core, not with this repository.

| Limit | Value |
| --- | --- |
| Panel file | At most 8 KiB |
| Top-level keys | Exactly `schema`, `title`, `description`, `fields` |
| `schema` | `admin.panel.v1` |
| `title` | 1 to 96 printable characters |
| `description` | 1 to 240 printable characters |
| `fields` | At most 8 |
| Field `label` | 1 to 60 printable characters |
| Literal `value` | 1 to 128 printable characters |
| Field `source` | `literal`, `package.version`, `package.sha256`, `host.round_phase`, `host.round_number`, `host.player_count` |

## Platform and trust limits

- Linux x86-64 with glibc 2.35 or newer; Python 3.12; OpenSSL 3 with Ed25519.
- Crucible Core 0.3.0 up to, but not including, 0.4.0.
- The native library runs with the host's privileges. A signature does not isolate it.
- The shipped host policy accepts only the shipped `crucible-server` executables.
- The shipped runner accepts only the release package key and the released `station.so`. See
  [Build, sign and install](../extending/build-sign-install.md#what-you-cannot-reproduce-with-the-public-tree).
- The number of crew slots in a round is the `limit` of the slot set the preset uses: 30 for `shift` and the other
  StationGrand profiles, 3 for `greenshift`, 15 for `arena`.
- `cargo test` does not work on the host source export, because its tests and development dependencies are
  removed.

## Terms

- [Preset](../glossary.md#preset) — a round definition in the preset document or a prototype file.
- [Supporting grid](../glossary.md#supporting-grid) — a small map loaded next to the main map.
- [Slot set](../glossary.md#slot-set) — the list of roles and the player limit of a preset.
- [Trust anchor](../glossary.md#trust-anchor) — a public key file the tools pin.

## See also

- [Package reference](package.md) — the files these limits apply to.
- [Presets and profiles](../extending/presets-and-profiles.md) — how to work inside the 39-byte budget.
- [Maps](../extending/maps.md) — map sizes and the strict loader.
- [Admin panel](../extending/admin-panel.md) — the panel schema in detail.
