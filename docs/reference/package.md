# Package reference

The Station package `station-0.88.1.tar` is one uncompressed USTAR archive. It holds a signed manifest, the
manifest's detached Ed25519 signature and twelve payload files. This page lists every member, every manifest
field and the compatibility values a host must match. Use it when you inspect a package, build your own or
compare two builds.

## On this page

- [Archive members](#archive-members) — the 14 entries and their sizes in 0.88.1.
- [Where each payload file comes from](#where-each-payload-file-comes-from) — the source path the builder reads.
- [Manifest fields](#manifest-fields) — what `manifest.json` records.
- [Compatibility values](#compatibility-values) — the values the installer and the host compare.
- [Installed identity](#installed-identity) — how the store names an installed version.
- [Build receipt](#build-receipt) — the record the builder writes next to the archive.
- [Terms](#terms)
- [See also](#see-also)

## Archive members

The archive has exactly 14 members. The builder writes them in this order: the manifest, the signature, then the
payload files sorted by path.

| Member | Size in 0.88.1 (bytes) | What it is |
| --- | --- | --- |
| `manifest.json` | 2,174 | Signed manifest (canonical JSON) |
| `manifest.ed25519` | 64 | Detached Ed25519 signature over the exact manifest bytes |
| `payload/admin/panel.json` | 631 | Station panel for the Crucible administrator (`admin.panel.v1`) |
| `payload/lib/station.so` | 17,960 in 0.87.0; depends on the compiler | Native library: the tick callback and the embedded round presets |
| `payload/maps/arena-layout.rs` | 20,775 | Arena layout for the `arena` profile, shipped as Rust source text |
| `payload/maps/classic.yml` | 15,557 | Classic map, one 16 by 16 grid |
| `payload/maps/grand-evacuation-shuttle.yml` | 4,593 | Evacuation shuttle |
| `payload/maps/grand-freight-carrier.yml` | 3,999 | Freight carrier |
| `payload/maps/grand-freight-trading-station.yml` | 4,478 | Trading station |
| `payload/maps/grand-salvage-derelict.yml` | 3,007 | Salvage derelict |
| `payload/maps/grand-xenoborg-mothership.yml` | 4,911 | Xenoborg mothership |
| `payload/maps/grand.yml` | 639,488 | Grand map, the main station |
| `payload/prototypes/classic.yml` | 141,269 | Prototype document used with the Classic map |
| `payload/prototypes/grand.yml` | 147,725 | Prototype document used with the Grand map and the arena |

The SHA-256 of the released archive is in `SHA256SUMS` next to the release assets. It is also recorded as
`bound_package_sha256` in the `host-build.json` of both host distributions.

## Where each payload file comes from

The builder `plugin-source/tools/station-release/build_plugin.py` has a fixed table, `INPUTS`, that maps each
payload path to one source path. It does not scan directories. Paths below are relative to `plugin-source/`.

| Payload path | Source path |
| --- | --- |
| `payload/admin/panel.json` | `content/station-plugin/package/admin-panel.json` |
| `payload/lib/station.so` | Compiled from `content/station-plugin/package/station.c`, `tools/plugin-abi-lab/lab_abi.h` and `content/station-plugin/package/grand-preset.yml` |
| `payload/maps/arena-layout.rs` | `backend/extensions/ext-station/src/deathmatch.rs` |
| `payload/maps/classic.yml` | `content/station/maps/classic.yml` |
| `payload/maps/grand.yml` | `content/station/maps/grand.yml` |
| `payload/maps/grand-*.yml` (five files) | `content/station/maps/` with the same file name |
| `payload/prototypes/classic.yml` | `content/station-plugin/package/classic-prototypes.yml` |
| `payload/prototypes/grand.yml` | `content/station-plugin/package/grand-prototypes.yml` |

The builder also reads `tools/station-release/build_plugin.py` and `tools/station-release/PLUGIN.md`. They are not in
the payload, but their SHA-256 values are part of the recorded build inputs.

## Manifest fields

`manifest.json` is canonical JSON: sorted keys, no spaces, one trailing newline. The inspector refuses a manifest
with any other set of top-level fields.

| Field | Value in 0.88.1 | Meaning |
| --- | --- | --- |
| `format` | `1` | Manifest format |
| `id` | `"station"` | Package ID. The runner refuses any other ID |
| `version` | `"0.88.1"` | Package version, `major.minor.patch` |
| `abi` | `1` | Native ABI major version |
| `core_min` | `"0.3.0"` | Lowest supported Crucible Core version |
| `core_max_exclusive` | `"0.4.0"` | First Core version that is not supported |
| `schema_sha256` | `"8ad35d71c6d8478afb27264115fe96477103e4675e628f69601ae15ec358d8a0"` | Client schema fingerprint |
| `os`, `arch` | `"linux"`, `"x86_64"` | Platform |
| `native_library` | `"payload/lib/station.so"` | Path of the library the host loads |
| `modules` | 22 names | Host modules the package requires (see [Modules](modules.md)) |
| `files` | 12 entries | One `{path, size, sha256}` object per payload file |

## Compatibility values

The installer and the inspector take these values on the command line and compare them with the manifest. Print
the values of a host with `./crucible-server --signed-station-compatibility`. It prints one JSON object with
`core_version`, `schema_sha256`, `abi`, `os` and `arch`.

| Check | Rule | Refusal text |
| --- | --- | --- |
| Core | `core_min` ≤ `--core` < `core_max_exclusive` | `incompatible core version` |
| ABI | manifest `abi` equals `--abi` | `incompatible ABI` |
| Platform | `os` and `arch` equal `--os` and `--arch` | `incompatible operating system or architecture` |
| Schema | `schema_sha256` equals `--schema-sha256` | `incompatible client schema` |
| Modules | every manifest module is in the `--module` list, no duplicates | `duplicate or unavailable module` |
| Signature | signature verifies with `--trusted-key` | `signature or trusted key verification failed` |
| Files | archive members match the signed file list | `archive does not match signed file list` |

The prebuilt hosts report Core `0.3.0`, ABI `1`, `linux`, `x86_64` and the schema value above. `station-server install`
passes these values for you.

## Installed identity

The installer names each installed version `<id>--<version>--<archive SHA-256>`, for example
`station--0.88.1--<sha256>`. Two archives with the same version but different bytes get different identities.
`station-server check` prints the active identity on the line `Package: …`, and the runner prints it on the line
`installed-package: …`.

## Build receipt

The builder writes `build-receipt.json` next to the archive. It is canonical JSON with these fields:

| Field | Meaning |
| --- | --- |
| `format`, `source_commit`, `version`, `core_min`, `core_max_exclusive`, `schema_sha256` | The values you passed to the builder |
| `inputs` | Every input path mapped to its SHA-256 |
| `mode` | `dev` or `release` |
| `source_basis` | `dev-input-snapshot`, `pinned-git-checkout` or `reviewed-source-archive` |
| `approval_sha256` | SHA-256 of the approval record, or `null` in development mode |
| `signing_key_spki_sha256` | SHA-256 of the signing key's DER public key |
| `archive_sha256`, `manifest_sha256` | Hashes of the archive and the manifest |
| `compiler`, `openssl` | First line of `cc --version` and the output of `openssl version` |

A release that is built from the plugin source export has `mode` `release` and `source_basis`
`reviewed-source-archive`, because the export has no Git metadata.

## Terms

- [Package](../glossary.md#package) — the signed archive the installer verifies.
- [Payload](../glossary.md#payload) — the files under `payload/` that the manifest lists.
- [Manifest](../glossary.md#manifest) — the signed list of identity, compatibility and file hashes.
- [Client schema fingerprint](../glossary.md#client-schema-fingerprint) — the SHA-256 that ties a host to its client protocol.

## See also

- [Build, sign and install](../extending/build-sign-install.md) — how the builder produces these files.
- [Inspect a package](../cookbook/inspect-a-package.md) — check a package without installing it.
- [Limits](limits.md) — size limits for every payload file.
- [Runner and installer options](runner-cli.md) — the flags that take the compatibility values.
