# Update to a new release and roll back

A Station release is a pair: a package and the hosts that are bound to it. So an update means a new host directory
next to the old one. The old directory stays complete, and going back means starting it again. This recipe also
explains the `stage`, `install` and `rollback` commands of the installer script, which work inside one store.

## On this page

- [Goal](#goal)
- [Before you start](#before-you-start)
- [Steps](#steps)
- [Check the result](#check-the-result)
- [Several versions in one store](#several-versions-in-one-store) — `stage`, `install` and `rollback`.
- [What can go wrong](#what-can-go-wrong)
- [Terms](#terms)
- [See also](#see-also)

## Goal

The new release runs with a copy of your data, or the old release runs again with the data it had.

## Before you start

- The new release is downloaded and verified ([Verify a release download](verify-a-release.md)).
- Two shell variables with absolute paths: `old` is the directory of the running host, `new` will be the directory
  of the new one.
- `CANDIDATE` holds the absolute path of the new `station-<version>.tar`.

## Steps

1. Unpack the new host distribution next to the old one. The old server can keep running.

2. Copy your settings, install the package and check it:

   ```bash
   cp "$old/server.toml" "$new/server.toml"
   cd "$new"
   ./station-server install "$CANDIDATE"
   ./station-server check
   ```

   Look at the `[files]` section first. Relative paths now start from the new directory, which is what you want for
   `store` and `data`. If you used absolute paths, change them so that the two releases do not share these
   directories. The archive in `client_zip` must exist at its path.

3. At the maintenance window, stop the old server and give the new one a copy of the data:

   ```bash
   cd "$old" && ./station-server stop
   mkdir -m 0700 "$new/data" && cp -a "$old/data/." "$new/data/"
   ```

   If `mkdir` says that the directory exists, it holds the data of an earlier attempt. Move it away first, or the new
   server would start with those old profiles.

4. Start the new server:

   ```bash
   cd "$new" && ./station-server run
   ```

5. If the new version is refused or misbehaves, stop it and start the old one. Its store and data are unchanged:

   ```bash
   cd "$new" && ./station-server stop
   cd "$old" && ./station-server run
   ```

   Changes that players made to their profiles on the new version stay in `$new/data`.

A distribution of 0.87.0 has no `station-server` command. Stop that server with `quit` in its runner, create
`$new/data` with mode `0700` and copy your profile file to `$new/data/profiles.sqlite`. Whether 0.88.0 reads every
0.87.0 profile file has not been checked, so keep the original.

## Check the result

- `./station-server check` in the new directory prints the new package identity and `The server can start`.
- `run` prints `Station is ready: …`, and players can join.
- The old directory still passes `./station-server check` while no server runs from it.

## Several versions in one store

The installer script can hold up to 16 versions in one store and switch between them. The shipped host accepts only
the package it was built for, so this does not replace the update above. It is useful for packages that you sign
yourself and for the administrator console, which works with one store.

Collect the common flags once, with `modules` built as in
[Install the package](install-the-package.md#the-installer-script) and `KEY` set to the public key file:

```bash
flags=(--id station --core 0.3.0 --abi 1 --os linux --arch x86_64
  --schema-sha256 "$STATION_SCHEMA_SHA256" "${modules[@]}" --trusted-key "$KEY")
python3 -E -s -B tools/plugin-preflight/install_package.py stage \
  --store store "${flags[@]}" --archive "$CANDIDATE"
python3 -E -s -B tools/plugin-preflight/install_package.py install \
  --store store "${flags[@]}" --archive "$CANDIDATE"
python3 -E -s -B tools/plugin-preflight/install_package.py rollback \
  --store store "${flags[@]}"
```

| Command | What it does | Expected output |
| --- | --- | --- |
| `stage` | Copies the version, also while a server runs | `staged: station--<version>--<sha256>; selection unchanged` |
| `install` | Selects it. No server may run | `installed and selected: station--<version>--<sha256>; no native code loaded` |
| `rollback` | Goes back to the version before. No server may run | `rolled back to: station--<previous version>--<sha256>; no native code loaded` |

`state.json` in the store shows the selection in `active` and the one before in `previous`. A new selection takes
effect at the next start.

## What can go wrong

| Message | Cause and fix |
| --- | --- |
| `station-server: files.client_zip does not exist: …` | The new directory has no client archive. Copy it, or build it with the new `./build-client-zip` |
| `unapproved synthetic fixture` or `incompatible core version` | The package and the host are from different releases |
| `station-server: the server is not running` | `stop` found no server for these settings. Check that you are in the right directory |
| `REJECTED: store is busy` | `install` or `rollback` while a server uses the store. Stop it first |
| `REJECTED: no previous version to restore` | Nothing was selected before |
| `REJECTED: plugin version limit reached; remove an old version first` | The store already holds 16 versions |
| `UNCERTAIN: …; inspect state before retrying` (exit 2) | The selection was written but not confirmed on disk. Read `state.json` and decide before you retry |
| A round does not continue after the update | A round never moves to another release. A [recovery witness](recover-a-round.md) needs the same host, package and map |

The shipped runner accepts only the release package key and the released `station.so`. A candidate signed with
another key installs, but the shipped runner refuses it. See [Build, sign and
install](../extending/build-sign-install.md#what-you-cannot-reproduce-with-the-public-tree).

## Terms

- [Host distribution](../glossary.md#host-distribution) — the unpacked directory with the host and its tools.
- [Bound package](../glossary.md#bound-package) — the one package a distribution was built for.
- [Store](../glossary.md#store) — the directory with the installed versions and the selection.
- [Installer](../glossary.md#installer) — `install_package.py`.

## See also

- [Host a server](../host-a-server.md) — updates for a server that runs as a system service.
- [Operator handbook](../handbook/01-operator.md#s1-6) — the update procedure in context.
- [Command-line reference](../reference/runner-cli.md) — the installer commands.
