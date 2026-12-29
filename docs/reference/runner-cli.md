# Command-line reference

This page lists the commands and options of the tools you use to install, run, recover and build Station. All tools
except the package builder are inside each host distribution: `station-server` and `build-client-zip` at the top, the
others under `tools/`. The package builder is in `plugin-source/tools/station-release/`. Every option here is copied
from the tool's argument parser in the 0.88.1 release.

## On this page

- [The Station server command](#the-station-server-command) — `./station-server`, for everyday operation.
- [Settings](#settings) — the keys in `server.toml`.
- [The client archive command](#the-client-archive-command) — `./build-client-zip`.
- [The runner](#the-runner) — `tools/plugin-signed-callback-lab/runner.py`, the test bench.
- [The installer](#the-installer) — `tools/plugin-preflight/install_package.py`.
- [The inspector](#the-inspector) — `tools/plugin-preflight/inspect_package.py`.
- [The checkpoint tool](#the-checkpoint-tool) — `tools/plugin-preflight/checkpoint_store.py`.
- [The package builder](#the-package-builder) — `tools/station-release/build_plugin.py`.
- [The host executable](#the-host-executable) — what `crucible-server` takes directly.
- [Exit codes and message prefixes](#exit-codes-and-message-prefixes)
- [Terms](#terms)
- [See also](#see-also)

## The Station server command

```bash
./station-server [--config FILE] COMMAND
```

`--config FILE` goes before the command. Without it, the command reads `server.toml` next to itself. Every command
needs a settings file.

| Command | What it does |
| --- | --- |
| `install PACKAGE` | Checks a signed package with the key and the values of this distribution, copies it into the store and selects it. Creates the store if needed |
| `check` | Checks the settings, the host and the selected package without opening the port |
| `run` | Runs the server until it is stopped. Rounds follow each other; there is no time limit |
| `stop` | Stops the server that uses the same data directory and waits up to 40 seconds for it |

`run` stops cleanly after `quit`, `stop` or `exit` typed in its terminal, after Ctrl+C, and after the signals
SIGTERM, SIGINT and SIGHUP. It reads typed commands only when standard input is a terminal. The log goes to standard
error. These lines go to standard output:

| Line | When |
| --- | --- |
| `Station is ready: <name>, mode <mode>, <address>:<port> (UDP)` | Players can join |
| `The SS14 launcher cannot join: files.client_zip is not set` | There is no client archive. Other compatible clients can join |
| `SS14 launcher address: ss14://<server address>:<port> (TCP and UDP)` | A client archive is set |
| `Only this machine can connect; set server.address to open the server` | The address is a loopback address |
| `Stopping the server`, `Station stopped` | A clean stop |

## Settings

All keys are optional. Unknown sections and keys are refused. Relative paths start from the directory of the settings
file. [Host a server](../host-a-server.md) explains how to choose the values.

| Key | Default | Allowed |
| --- | --- | --- |
| `server.name` | `Crucible Station` | One line, at most 100 characters |
| `server.description` | `Space Station 14 on Crucible Core.` | One line, at most 1,000 characters |
| `server.address` | `127.0.0.1` | An IPv4 or IPv6 address |
| `server.port` | `1212` | 1 to 65535 |
| `server.max_players` | `30` | 1 to 256 |
| `server.max_connections_per_address` | `8` | 1 to 256 |
| `server.new_connections_per_minute` | `3` | 1 to 256, for each address |
| `game.mode` | `shift` | One of the 18 profile names |
| `game.antagonists` | `random` | `random`, `none`, `thief`, `changeling`, `revolution`, `zombie`, `revenant`, `dragon`. Only the `shift` mode uses it |
| `game.lobby_seconds` | `120` | 5 to 3,600 |
| `game.round_seconds` | `3600` | 60 to 86,400 |
| `game.seed` | not set | 0 to 2^63 − 1. Without it, every start draws a new seed |
| `files.store` | `store` | A directory |
| `files.data` | `data` | A directory |
| `files.client_zip` | empty | An existing file, or empty |
| `log.level` | `info` | `error`, `warn`, `info`, `debug` |
| `log.tick_history` | `false` | `true` or `false` |

## The client archive command

```bash
./build-client-zip [--work DIR] [--output FILE] [--repository URL]
```

The release contains no client files. This command downloads the pinned Space Station 14 revision from its official
repository and packages the client archive that the SS14 launcher needs. It needs Git, the .NET 10 SDK and at least
4 GB of free space.

| Option | Value | Default |
| --- | --- | --- |
| `--work` | Directory for the source and the build | `client-source` |
| `--output` | The archive to write | `client.zip` |
| `--repository` | Another copy of the official repository | The official repository |

## The runner

The runner is the program behind `station-server`. Started directly, it is a test bench: it runs one short listener
session or one scenario. Run it from the extracted host directory with `python3 -I`:

```bash
python3 -I tools/plugin-signed-callback-lab/runner.py [options] HOST HOST_POLICY HOST_SIGNATURE
```

The three positional arguments are `./crucible-server`, `./host-policy.json` and `./host-policy.sig`.

| Option | Value | What it does |
| --- | --- | --- |
| `--crucible-tick-host` | none | Treat the host as the Crucible tick host. Required with `--serve-grand` and `--station-case` |
| `--installed-store` | path | The store that holds the selected Station version. Required with `--serve-grand` and `--station-case` |
| `--serve-grand` | none | Open a listener on loopback for at most 300 seconds |
| `--station-profile` | profile name | One of the 18 profiles. Default `greenshift`. Only with `--serve-grand` |
| `--metrics-db` | path | SQLite file for tick history. Only with `--serve-grand` |
| `--profiles` | path | SQLite file for player profiles. Only with `--serve-grand` |
| `--lobby-duration` | seconds (integer) | Lobby length. Only with `--serve-grand` |
| `--round-duration` | seconds (integer) | Round length. Only with `--serve-grand` |
| `--rollback-witness` | path | Write a round recovery witness to this new file when the listener stops. Only with `--serve-grand` |
| `--replay-admissions` | path | Replay a witness before the listener opens. The file must exist. Only with `--serve-grand` |
| `--station-case` | `CASE EVIDENCE_DIR` | Run one acceptance scenario instead of the listener. The directory must exist |
| `--shift-sites` | none | Run the scenario among all sites of the shift. Only with `--station-case`, and only for scenarios on the `StationGrand` preset |

The 18 profile names are `greenshift`, `shift`, `mindshield`, `disposal`, `brig`, `guest-role`, `evacuation`,
`zombie`, `outbreak`, `revolution`, `dynamic`, `thief`, `changeling`, `revenant`, `wizard`, `dragon`, `arena` and
`xenoborgs`. The preset behind each one is in [Profiles and presets](profiles-and-presets.md). The bench has no
option for antagonists, so its `shift` rounds are always calm.

Rules the runner enforces before it starts the host. They also apply to `station-server`:

- The four trust files under `tools/plugin-host-policy-lab/` and `tools/plugin-signed-callback-lab/` must be owned
  by the account that runs the server and have mode `0600`; otherwise it stops with `unsafe or oversized file`. The
  release archives store them with that mode.
- The selected package must be signed with the release package key and carry the released `station.so`, as pinned
  in `trusted_fixture_anchor.json`. Otherwise it stops with `untrusted fixture key` or
  `unapproved synthetic fixture`.
- If no tick history file is set and the environment variable `CRUCIBLE_METRICS_DB` is set, the runner uses it.
- If `CRUCIBLE_PLUGIN_STATUS_FILE` is set to an absolute path, the runner passes it and the active package identity
  to the host. The Crucible administrator uses this to show which package the host reports.

Rules for the options of the bench:

- `--serve-grand` and `--station-case` cannot be used together.
- `--metrics-db`, `--profiles`, `--lobby-duration`, `--round-duration`, `--rollback-witness` and
  `--replay-admissions` need `--serve-grand`.

What the runner prints while serving:

| Line | When |
| --- | --- |
| `signed-station-listening: 127.0.0.1:<port>` | The listener is open. It binds to loopback on a free port |
| `signed-preset-registered: <preset>` | After shutdown: the preset the host registered |
| `signed-station-round-finished: summary` or `evacuation` | After shutdown, if the round reached its end |
| `installed-package: <identity>` | The active installed version |
| `signed-station-profile: <profile>` | The profile you served |
| `signed-station-live-callback-ok`, `signed-station-listener-stopped` | A clean stop |

Type `quit` and press Enter on standard input for a normal shutdown. The runner waits at most 300 seconds
(`SERVER_WINDOW`) for `quit`; when that time runs out, it stops the listener itself. End of input on standard input
also counts as a stop.

## The installer

```bash
python3 -E -s -B tools/plugin-preflight/install_package.py COMMAND [options]
```

`COMMAND` is `stage`, `install` or `rollback`. For the release package, `station-server install` runs `install` with
the right values.

| Option | Value | What it does |
| --- | --- | --- |
| `--store` | path | Store directory. It must be owned by you with mode `0700` |
| `--archive` | path | Package archive. Required for `stage` and `install`, not allowed for `rollback` |
| `--trusted-key` | path | Ed25519 public key that signed the package. Must not be writable by group or others |
| `--id` | `station` | Package ID |
| `--core` | version | Core version of the host, for example `0.3.0` |
| `--abi` | integer | `1` |
| `--os`, `--arch` | text | `linux`, `x86_64` |
| `--schema-sha256` | 64 hex | Value from `crucible-server --signed-station-compatibility` |
| `--module` | name, repeatable | One flag per module the host provides; pass all 22 |
| `--reserve-bytes` | integer | Free space to keep in reserve. Default 536,870,912 (512 MiB); `station-server` uses 128 MiB |

| Command | What it does | Success message |
| --- | --- | --- |
| `stage` | Verifies and copies a version into the store. Does not change the selection. Works while a server runs | `staged: <identity>; selection unchanged` |
| `install` | Verifies, copies and selects a version. The previous selection becomes `previous` | `installed and selected: <identity>; no native code loaded` |
| `rollback` | Swaps the selected and the previous version | `rolled back to: <identity>; no native code loaded` |

`install` and `rollback` need the store's exclusive lock. While a server uses the store, they stop with
`store is busy`. Running `install` again with an archive that is already staged selects that version.

## The inspector

```bash
python3 -E -s -B tools/plugin-preflight/inspect_package.py ARCHIVE --trusted-key KEY \
  --core 0.3.0 --abi 1 --os linux --arch x86_64 --schema-sha256 HEX --module NAME ...
```

The options have the same meaning as for the installer. The inspector checks the signature, compatibility,
modules and every payload hash. It loads no code and installs nothing. On success it prints
`PASS: signed package station <version> inspected; no code loaded or installed`.

## The checkpoint tool

```bash
python3 -E -s -B tools/plugin-preflight/checkpoint_store.py capture|prepare [options]
```

Common options for both commands:

| Option | Value |
| --- | --- |
| `--store` | The store directory |
| `--package` | Installed identity, for example `station--0.88.1--<sha256>` |
| `--core-revision` | 40-character Core revision (`core_revision` in `host-build.json`) |
| `--host-sha256` | Host executable SHA-256 (`host_sha256` in `host-build.json`) |
| `--map-sha256` | SHA-256 of the loaded map |
| `--reserve-bytes` | Free space to keep in reserve. Default 512 MiB |

| Command | Extra options | What it does |
| --- | --- | --- |
| `capture` | `--state-file PATH --round N --tick N` | Copies a state file into `checkpoints/<id>/` in the store, bound to the active package. The package must be the active one |
| `prepare` | `--checkpoint ID --purpose candidate\|restore` | Makes a private copy under `attempts/<name>/` in the store and prints a launch record with the path in `state` |

`prepare --purpose restore` needs the same package, Core revision and host hash as the checkpoint.
`prepare --purpose candidate` needs a checkpoint of the active release and a different package. Both need the
same map hash. Both commands print one JSON record on success.

## The package builder

```bash
python3 -B tools/station-release/build_plugin.py (--dev | --approval FILE) [options]
```

| Option | Value | Default |
| --- | --- | --- |
| `--dev` | none: build for isolated checks, no approval record | |
| `--approval` | path to the rights approval record (release mode) | |
| `--version` | `major.minor.patch` | `0.88.1` |
| `--core-min` | version | `0.3.0` |
| `--core-max-exclusive` | version | `0.4.0` |
| `--schema-sha256` | 64 lowercase hex, required | |
| `--source-commit` | 40 lowercase hex, required | |
| `--signing-key` | path to an Ed25519 private key, required | |
| `--cc` | C compiler | `cc` |
| `--output` | path of a new directory outside the source tree, required | |

You must pass exactly one of `--dev` and `--approval`. Errors start with `Station build:` or
`Station build command failed:`.

## The host executable

`crucible-server --signed-station-compatibility` prints the compatibility values as one JSON object and exits. Do
not start the host in any other way for Station: `station-server` and the runner start it with the arguments it needs
after they have checked the host policy.

## Exit codes and message prefixes

| Tool | Success | Refused | Uncertain |
| --- | --- | --- | --- |
| `station-server` | exit 0 | exit 1, `station-server: <reason>` on standard error | exit 1, `station-server: state changed but durability could not be confirmed` |
| `build-client-zip` | exit 0 | exit 1, `build-client-zip: <reason>` | |
| Runner | exit 0 | exit 1, `synthetic callback refused: <reason>` on standard error | |
| Installer | exit 0 | exit 1, `REJECTED: <reason>` | exit 2, `UNCERTAIN: <reason>; inspect state before retrying` |
| Inspector | exit 0, `PASS: …` | exit 1, `REJECTED: <reason>` | |
| Checkpoint tool | exit 0, JSON record | exit 1, `REJECTED: <reason>` | exit 2, `UNCERTAIN: <reason>` |

Wrong command-line arguments stop every tool with exit 2 and a usage text.

"Uncertain" means a change was written but its durability could not be confirmed. Read the store state before you
retry.

## Terms

- [Station server command](../glossary.md#station-server) — the everyday way to install, check, run and stop.
- [Runner](../glossary.md#runner) — the script that checks the host policy and starts the host.
- [Test bench](../glossary.md#test-bench) — the runner started directly, with a time limit.
- [Installer](../glossary.md#installer) — the script that verifies and selects a package version in a store.
- [Store](../glossary.md#store) — the private directory that holds installed versions and the selection.
- [Profile](../glossary.md#profile) — a mode name that selects a preset and a map.
- [Rollback witness](../glossary.md#rollback-witness) — the file that records a round at shutdown for a later replay.

## See also

- [Host a server](../host-a-server.md) — the settings in use.
- [Run a session](../cookbook/run-a-session.md) — `station-server` and the bench as a recipe.
- [Update and roll back](../cookbook/update-and-roll-back.md) — a new release step by step.
- [Recover a round](../cookbook/recover-a-round.md) — the witness and checkpoint options together.
- [Limits](limits.md) — the size limits behind these tools.
