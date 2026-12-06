# Install the package into a fresh store

The installer copies a verified package into a private store and selects it. The runner later reads the selected
version from that store. This recipe creates the store and the data directories and installs `station-0.87.0.tar`
with the 22 required modules.

## On this page

- [Goal](#goal)
- [Before you start](#before-you-start)
- [Steps](#steps)
- [Check the result](#check-the-result)
- [What can go wrong](#what-can-go-wrong)
- [Terms](#terms)
- [See also](#see-also)

## Goal

The store holds `station--0.87.0--28ff6c4f85d51704a445bea0a42e71f36c03a6c00aa00e33c84bc5df0266e145` as the selected
version.

## Before you start

- You verified the download ([Verify a release download](verify-a-release.md)).
- You extracted one host distribution into a directory you own and run the commands from there.
- Python 3.12 and OpenSSL 3 are installed.
- `STATION_PACKAGE_PUBLIC_KEY` holds the absolute path of the verified `station-package.pub.pem`.

## Steps

1. Print the host's compatibility values and keep the schema value:

   ```bash
   ./crucible-server --signed-station-compatibility
   export STATION_SCHEMA_SHA256=8ad35d71c6d8478afb27264115fe96477103e4675e628f69601ae15ec358d8a0
   ```

   The JSON line must show the same `schema_sha256`.

2. Create private directories and install:

   ```bash
   archive="$HOME/station/downloads/station-0.87.0.tar"
   root="$HOME/station"
   mkdir -p -m 0700 "$root/store" "$root/data" "$root/checkpoints"
   modules=()
   for module in rounds light power-grid crafting substances comms access combat environment \
     station-door-wiring device-network device-timer device-controls device-wiring \
     device-pressure-alarm device-gas-alarm device-fire-alarm power-cell-slot pacman-fuel \
     transport status ai; do
     modules+=(--module "$module")
   done
   python3 -E -s -B tools/plugin-preflight/install_package.py install \
     --store "$root/store" --id station --core 0.2.0 --abi 1 --os linux --arch x86_64 \
     --schema-sha256 "$STATION_SCHEMA_SHA256" \
     "${modules[@]}" --trusted-key "$STATION_PACKAGE_PUBLIC_KEY" --archive "$archive"
   ```

## Check the result

- The installer prints `installed and selected: station--0.87.0--28ff6c4f…e145; no native code loaded`.
- `$HOME/station/store/state.json` names that identity as `active`.
- Running the same command again prints `already installed: …`.

## What can go wrong

| Message | Cause and fix |
| --- | --- |
| `REJECTED: store must be owned by the current user and private (0700)` | Create the store with `mkdir -m 0700` as the service account |
| `REJECTED: trusted key must not be writable by group or others` | `chmod go-w` the key file |
| `REJECTED: incompatible client schema` | Use the value the host prints |
| `REJECTED: duplicate or unavailable module` | Pass all 22 `--module` flags, each once |
| `REJECTED: signature or trusted key verification failed` | Wrong key or a changed archive. Verify the download again |
| `REJECTED: insufficient free space for staging and reserve` | Free space, or lower `--reserve-bytes` (default 512 MiB) |
| `REJECTED: store is busy` | A runner is using the store. Stop it, or use `stage` instead |
| `UNCERTAIN: …; inspect state before retrying` | The selection was written but not confirmed on disk. Read `state.json` before you retry |

## Terms

- [Store](../glossary.md#store) — the private directory with installed versions and the selection.
- [Installer](../glossary.md#installer) — `install_package.py`.
- [Module](../glossary.md#module) — a host component the package requires.

## See also

- [Run a session](run-a-session.md) — start the runner against this store.
- [Choose a host variant](choose-a-host-variant.md) — standard or campaign.
- [Runner and installer options](../reference/runner-cli.md) — all installer flags.
