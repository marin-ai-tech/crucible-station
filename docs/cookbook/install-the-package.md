# Install the package into a fresh store

The `station-server install` command checks the signed package, copies it into a private store and selects it. The
server later reads the selected version from that store. This recipe creates the settings file and installs
`station-0.88.1.tar`. A second part shows the installer script behind the command, for your own keys and stores.

## On this page

- [Goal](#goal)
- [Before you start](#before-you-start)
- [Steps](#steps)
- [Check the result](#check-the-result)
- [The installer script](#the-installer-script) — for another key, `stage` and `rollback`.
- [What can go wrong](#what-can-go-wrong)
- [Terms](#terms)
- [See also](#see-also)

## Goal

The store holds `station--0.88.1--<sha256>` as the selected version. `<sha256>` is the SHA-256 of
`station-0.88.1.tar`, the same value as in the release's `SHA256SUMS`.

## Before you start

- You verified the download ([Verify a release download](verify-a-release.md)).
- You extracted one host distribution into a directory you own and run the commands from there. The archive keeps
  the right file modes, so there is nothing to change after unpacking.
- Python 3.12 and OpenSSL 3 are installed.

## Steps

1. Create the settings file from the example:

   ```bash
   cp server.example.toml server.toml
   ```

   Every command of `station-server` reads this file. With the default settings the store is the directory `store/`
   next to it.

2. Install the package:

   ```bash
   ./station-server install "$HOME/station/downloads/station-0.88.1.tar"
   ```

   The command creates the store with mode `0700`. It takes the public key, the Core version and the client schema
   value from the host distribution, so you do not pass them.

3. Check the settings, the host and the package without starting the server:

   ```bash
   ./station-server check
   ```

## Check the result

- `install` prints `installed and selected: station--0.88.1--<sha256>; no native code loaded`.
- `store/state.json` names that identity as `active`.
- `check` prints the package, the mode and the address, and ends with `The server can start`.
- Running `install` again with the same archive prints `already installed: …`.

## The installer script

`station-server install` calls `tools/plugin-preflight/install_package.py` with the values of the distribution. Use
the script directly when you need another key, another store, or the `stage` and `rollback` commands.

```bash
export STATION_PACKAGE_PUBLIC_KEY=/absolute/path/to/keys/station-package.pub.pem
export STATION_SCHEMA_SHA256=8ad35d71c6d8478afb27264115fe96477103e4675e628f69601ae15ec358d8a0
modules=()
for module in rounds light power-grid crafting substances comms access combat environment \
  station-door-wiring device-network device-timer device-controls device-wiring \
  device-pressure-alarm device-gas-alarm device-fire-alarm power-cell-slot pacman-fuel \
  transport status ai; do
  modules+=(--module "$module")
done
mkdir -p -m 0700 store
python3 -E -s -B tools/plugin-preflight/install_package.py install \
  --store store --id station --core 0.3.0 --abi 1 --os linux --arch x86_64 \
  --schema-sha256 "$STATION_SCHEMA_SHA256" \
  "${modules[@]}" --trusted-key "$STATION_PACKAGE_PUBLIC_KEY" \
  --archive "$HOME/station/downloads/station-0.88.1.tar"
```

The schema value must be the one that `./crucible-server --signed-station-compatibility` prints. The result is the
same as with `station-server install`.

## What can go wrong

`station-server` prints `station-server: <reason>`. The installer script prints `REJECTED: <reason>` with the same
reasons.

| Reason | Cause and fix |
| --- | --- |
| `no settings file at …; copy server.example.toml to server.toml` | Do step 1 first |
| `store must be owned by the current user and private (0700)` | The store directory existed with other rights. Use `chmod 0700` on it as its owner |
| `signature or trusted key verification failed` | Wrong key or a changed archive. Verify the download again |
| `incompatible core version` | The package is for another Core. Use the host and the package of one release |
| `insufficient free space for staging and reserve` | Free space. `station-server` keeps 128 MiB in reserve, the script 512 MiB (`--reserve-bytes`) |
| `store is busy` | A server is using the store. Stop it first |
| `unsafe or oversized file` | You copied the distribution without its file modes. See [Run a session](run-a-session.md#what-can-go-wrong) |
| `state changed but durability could not be confirmed` | The selection was written but not confirmed on disk. Read `state.json` before you retry. The script reports this as `UNCERTAIN` |
| `trusted key must not be writable by group or others` (script) | Use `chmod go-w` on the key file |
| `incompatible client schema` (script) | Use the value the host prints |
| `duplicate or unavailable module` (script) | Pass all 22 `--module` flags, each once |

## Terms

- [Store](../glossary.md#store) — the private directory with installed versions and the selection.
- [Installer](../glossary.md#installer) — `install_package.py`, also behind `station-server install`.
- [Module](../glossary.md#module) — a host component the package requires.

## See also

- [Run a session](run-a-session.md) — start the server with this store.
- [Host a server](../host-a-server.md) — every setting in `server.toml`.
- [Choose a host variant](choose-a-host-variant.md) — standard or campaign.
- [Command-line reference](../reference/runner-cli.md) — all commands and installer flags.
