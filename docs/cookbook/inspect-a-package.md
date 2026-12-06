# Inspect a package without installing it

The inspector runs the same checks as the installer, but it loads no code and writes nothing. Use it on a package
you received, or on one you built, before you put it into a store.

## On this page

- [Goal](#goal)
- [Before you start](#before-you-start)
- [Steps](#steps)
- [Check the result](#check-the-result)
- [What can go wrong](#what-can-go-wrong)
- [Terms](#terms)
- [See also](#see-also)

## Goal

The inspector prints `PASS` for the archive against the host's compatibility values and the key you trust.

## Before you start

- An extracted host distribution. The inspector is `tools/plugin-preflight/inspect_package.py` inside it.
- The public key of the signer, not writable by group or others.

## Steps

1. Build the module flags:

   ```bash
   modules=()
   for module in rounds light power-grid crafting substances comms access combat environment \
     station-door-wiring device-network device-timer device-controls device-wiring \
     device-pressure-alarm device-gas-alarm device-fire-alarm power-cell-slot pacman-fuel \
     transport status ai; do
     modules+=(--module "$module")
   done
   ```

2. Run the inspector from the host directory:

   ```bash
   python3 -E -s -B tools/plugin-preflight/inspect_package.py "$HOME/station/downloads/station-0.87.0.tar" \
     --trusted-key "$STATION_PACKAGE_PUBLIC_KEY" \
     --core 0.2.0 --abi 1 --os linux --arch x86_64 \
     --schema-sha256 8ad35d71c6d8478afb27264115fe96477103e4675e628f69601ae15ec358d8a0 \
     "${modules[@]}"
   ```

3. To read the manifest itself, extract it:

   ```bash
   mkdir -p inspect && tar -xf "$HOME/station/downloads/station-0.87.0.tar" -C inspect manifest.json
   ```

## Check the result

- The inspector prints `PASS: signed package station 0.87.0 inspected; no code loaded or installed` and exits with 0.
- `inspect/manifest.json` lists 12 files and 22 modules.

## What can go wrong

| Message | Meaning |
| --- | --- |
| `REJECTED: signature or trusted key verification failed` | The key did not sign this manifest |
| `REJECTED: trusted key is not an Ed25519 public key` | Wrong key type |
| `REJECTED: incompatible core version` | The Core version is outside the package's range |
| `REJECTED: incompatible client schema` | Schema value differs from the host's |
| `REJECTED: duplicate or unavailable module` | A module the package needs is missing from your flags |
| `REJECTED: archive does not match signed file list` | The archive's members differ from the signed list |
| `REJECTED: extended tar headers or non-regular members are not supported` | Not a plain USTAR archive, for example repacked with another tool |

## Terms

- [Package](../glossary.md#package) — the signed archive.
- [Manifest](../glossary.md#manifest) — the signed list inside it.
- [Client schema fingerprint](../glossary.md#client-schema-fingerprint) — the schema value the host prints.

## See also

- [Package reference](../reference/package.md) — every manifest field.
- [Install the package](install-the-package.md) — the next step after `PASS`.
- [Build a development package](build-a-development-package.md) — inspect your own build.
