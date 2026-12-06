# Runner and installer options

This page lists the command-line options of the tools you use to install, run, recover and build Station. The
runner, installer, inspector and checkpoint tool ship inside each host distribution under `tools/`. The package
builder ships in `plugin-source/tools/station-release/`. Every option here is copied from the tool's argument
parser in the 0.87.0 release.

## On this page

- [The runner](#the-runner) — `tools/plugin-signed-callback-lab/runner.py`.
- [The installer](#the-installer) — `tools/plugin-preflight/install_package.py`.
- [The inspector](#the-inspector) — `tools/plugin-preflight/inspect_package.py`.
- [The checkpoint tool](#the-checkpoint-tool) — `tools/plugin-preflight/checkpoint_store.py`.
- [The package builder](#the-package-builder) — `tools/station-release/build_plugin.py`.
- [The host executable](#the-host-executable) — what `crucible-server` takes directly.
- [Exit codes and message prefixes](#exit-codes-and-message-prefixes)
- [Terms](#terms)
- [See also](#see-also)

## The runner

Run the runner from the extracted host directory with `python3 -I`:

```bash
python3 -I tools/plugin-signed-callback-lab/runner.py [options] HOST HOST_POLICY HOST_SIGNATURE
```

The three positional arguments are `./crucible-server`, `./host-policy.json` and `./host-policy.sig`.

| Option | Value | What it does |
| --- | --- | --- |
| `--crucible-tick-host` | none | Treat the host as the Crucible tick host. Required with `--serve-grand` and `--station-case` |
| `--installed-store` | path | The store that holds the selected Station version. Required with `--serve-grand` and `--station-case` |
| `--serve-grand` | none | Open the player listener for the selected package |
| `--station-profile` | profile name | One of the 17 profiles. Default `greenshift`. Only with `--serve-grand` |
| `--metrics-db` | path | SQLite file for tick history. Only with `--serve-grand` |
| `--profiles` | path | SQLite file for player profiles. Only with `--serve-grand` |
| `--lobby-duration` | seconds (integer) | Lobby length. Only with `--serve-grand` |
| `--round-duration` | seconds (integer) | Round length. Only with `--serve-grand` |
| `--rollback-witness` | path | Write a round recovery witness to this new file when the listener stops. Only with `--serve-grand` |
| `--replay-admissions` | path | Replay a witness before the listener opens. The file must exist. Only with `--serve-grand` |
| `--station-case` | `CASE EVIDENCE_DIR` | Run one acceptance scenario instead of the listener. The directory must exist |

The 17 profile names are `greenshift`, `mindshield`, `disposal`, `brig`, `guest-role`, `evacuation`, `zombie`,
`outbreak`, `revolution`, `dynamic`, `thief`, `changeling`, `revenant`, `wizard`, `dragon`, `arena` and
`xenoborgs`. The preset behind each one is in [Profiles and presets](profiles-and-presets.md).

Rules the runner enforces before it starts the host:

- `--serve-grand` and `--station-case` cannot be used together.
- `--metrics-db`, `--profiles`, `--lobby-duration`, `--round-duration`, `--rollback-witness` and
  `--replay-admissions` need `--serve-grand`.
- The four trust files under `tools/plugin-host-policy-lab/` and `tools/plugin-signed-callback-lab/` must be owned
  by the account that runs the runner and have mode `0600`; otherwise it stops with `unsafe or oversized file`.
- The selected package must be signed with the release package key and carry the released `station.so`, as pinned
  in `trusted_fixture_anchor.json`. Otherwise it stops with `untrusted fixture key` or
  `unapproved synthetic fixture`.
- If you do not pass `--metrics-db` and the environment variable `CRUCIBLE_METRICS_DB` is set, the runner uses it.
- If `CRUCIBLE_PLUGIN_STATUS_FILE` is set to an absolute path, the runner passes it and the active package identity
  to the host. The Crucible administrator uses this to show which package the host reports.

What the runner prints while serving:

| Line | When |
| --- | --- |
| `signed-station-listening: 127.0.0.1:<port>` | The listener is open. It binds to loopback on a free port |
| `signed-preset-registered: <preset>` | After shutdown: the preset the host registered |
| `signed-station-round-finished: summary` or `evacuation` | After shutdown, if the round reached its end |
| `installed-package: <identity>` | The active installed version |
| `signed-station-profile: <profile>` | The profile you served |
| `signed-station-live-callback-ok`, `signed-station-listener-stopped` | A clean stop |

Type `quit` and press Enter on standard input for a normal shutdown. From the runner source: it waits at most
300 seconds (`SERVER_WINDOW`) for `quit`; when that time runs out, it stops the listener itself. End of input on
standard input also counts as a stop. This was read from the source, not measured in a session.

## The installer

```bash
python3 -E -s -B tools/plugin-preflight/install_package.py COMMAND [options]
```

`COMMAND` is `stage`, `install` or `rollback`.

| Option | Value | What it does |
| --- | --- | --- |
| `--store` | path | Store directory. It must be owned by you with mode `0700` |
| `--archive` | path | Package archive. Required for `stage` and `install`, not allowed for `rollback` |
| `--trusted-key` | path | Ed25519 public key that signed the package. Must not be writable by group or others |
| `--id` | `station` | Package ID |
| `--core` | version | Core version of the host, for example `0.2.0` |
| `--abi` | integer | `1` |
| `--os`, `--arch` | text | `linux`, `x86_64` |
| `--schema-sha256` | 64 hex | Value from `crucible-server --signed-station-compatibility` |
| `--module` | name, repeatable | One flag per module the host provides; pass all 22 |
| `--reserve-bytes` | integer | Free space to keep in reserve. Default 536,870,912 (512 MiB) |

| Command | What it does | Success message |
| --- | --- | --- |
| `stage` | Verifies and copies a version into the store. Does not change the selection. Works while a server runs | `staged: <identity>; selection unchanged` |
| `install` | Verifies, copies and selects a version. The previous selection becomes `previous` | `installed and selected: <identity>; no native code loaded` |
| `rollback` | Swaps the selected and the previous version | `rolled back to: <identity>; no native code loaded` |

`install` and `rollback` need the store's exclusive lock. While a runner uses the store, they stop with
`store is busy`. Running `install` again with an archive that is already staged selects that version.

## The inspector

```bash
python3 -E -s -B tools/plugin-preflight/inspect_package.py ARCHIVE --trusted-key KEY \
  --core 0.2.0 --abi 1 --os linux --arch x86_64 --schema-sha256 HEX --module NAME ...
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
| `--package` | Installed identity, for example `station--0.87.0--<sha256>` |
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
| `--version` | `major.minor.patch` | `0.87.0` |
| `--core-min` | version | `0.2.0` |
| `--core-max-exclusive` | version | `0.3.0` |
| `--schema-sha256` | 64 lowercase hex, required | |
| `--source-commit` | 40 lowercase hex, required | |
| `--signing-key` | path to an Ed25519 private key, required | |
| `--cc` | C compiler | `cc` |
| `--output` | path of a new directory outside the source tree, required | |

You must pass exactly one of `--dev` and `--approval`. Errors start with `Station build:` or
`Station build command failed:`.

## The host executable

`crucible-server --signed-station-compatibility` prints the compatibility values as one JSON object and exits. Do
not start the host in any other way for Station: the runner starts it with the arguments it needs after it has
checked the host policy.

## Exit codes and message prefixes

| Tool | Success | Refused | Uncertain |
| --- | --- | --- | --- |
| Runner | exit 0 | exit 1, `synthetic callback refused: <reason>` on standard error | |
| Installer | exit 0 | exit 1, `REJECTED: <reason>` | exit 2, `UNCERTAIN: <reason>; inspect state before retrying` |
| Inspector | exit 0, `PASS: …` | exit 1, `REJECTED: <reason>` | |
| Checkpoint tool | exit 0, JSON record | exit 1, `REJECTED: <reason>` | exit 2, `UNCERTAIN: <reason>` |

`UNCERTAIN` means a change was written but its durability could not be confirmed. Read the store state before
you retry.

## Terms

- [Runner](../glossary.md#runner) — the script that checks the host policy and starts the host.
- [Installer](../glossary.md#installer) — the script that verifies and selects a package version in a store.
- [Store](../glossary.md#store) — the private directory that holds installed versions and the selection.
- [Profile](../glossary.md#profile) — a runner name that selects a preset and a map.
- [Rollback witness](../glossary.md#rollback-witness) — the file that records a round at shutdown for a later replay.

## See also

- [Run a session](../cookbook/run-a-session.md) — the runner in use.
- [Update and roll back](../cookbook/update-and-roll-back.md) — the installer commands in order.
- [Recover a round](../cookbook/recover-a-round.md) — the witness and checkpoint options together.
- [Limits](limits.md) — the size limits behind these tools.
