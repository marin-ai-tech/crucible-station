# Make a round recoverable and restore it

A round recovery witness records the state of an active round when the server stops: players, roles, bodies,
inventories, doors, admissions and inputs. On the next start, the host can replay the admissions from that witness
and check that it reaches the same state. This recipe records a witness, restores from it and, optionally, pairs it
with the installed package in the store.

Only the [test bench](run-a-session.md#the-test-bench) can record and replay a witness, and it stops 300 seconds after
its listener opened. `station-server` has no such option: it keeps player profiles over a restart, but not the round.

## On this page

- [Goal](#goal)
- [Before you start](#before-you-start)
- [Steps](#steps)
- [Check the result](#check-the-result)
- [What can go wrong](#what-can-go-wrong)
- [Terms](#terms)
- [See also](#see-also)

## Goal

After a stop and a cold start, both clients regain their roles and bodies and can act again.

**Status:** run on a development build of 0.88.0 with two automated clients: the round was recorded, replayed in a
cold start, both clients came back into it, and the checkpoint was captured. The commands were those of
[A first field session](../examples/first-field-session.md), which add a tick history and a shorter lobby.

## Before you start

- The package is installed ([Install the package](install-the-package.md)), and you run the commands from the
  extracted host directory.
- A private directory for the files of the bench: `mkdir -p -m 0700 bench`. Do not use the `data/` directory of your
  server.
- The same host, the same package and the same profile for the restore. The witness records the preset, the tick
  rate, the seed and the map hash, and the replay refuses any difference.

## Steps

1. Start the session with a fresh witness path. The host creates the file only when the listener stops, and it
   refuses a path that already exists.

   ```bash
   python3 -I tools/plugin-signed-callback-lab/runner.py \
     --crucible-tick-host --serve-grand --station-profile greenshift \
     --installed-store store --profiles bench/profiles.sqlite \
     --rollback-witness bench/round-1.json \
     ./crucible-server ./host-policy.json ./host-policy.sig
   ```

2. Let the round start and run for at least one tick, then type `quit`. The host writes the witness with mode
   `0600`. It is a JSON object with `format`, `round`, `tick`, `tick_rate`, `seed`, `preset`, `map_sha256`, `maps`,
   `entity_count`, `players`, `doors`, `admissions` and `inputs`.

3. Keep the closed profile database and the witness together. Do not start another session against them.

4. For a cold restore, start the runner with the witness as the replay input:

   ```bash
   python3 -I tools/plugin-signed-callback-lab/runner.py \
     --crucible-tick-host --serve-grand --station-profile greenshift \
     --installed-store store --profiles bench/profiles.sqlite \
     --replay-admissions bench/round-1.json \
     ./crucible-server ./host-policy.json ./host-policy.sig
   ```

   The runner allows 120 seconds for the replay before the listener must be ready.

5. Reconnect both clients. Check that they have their roles and bodies and can issue new input.

6. Optional: bind a state file to the installed package with the checkpoint tool, so that a later restore can prove
   it uses the same package, Core build and map. Take `--core-revision` and `--host-sha256` from the
   distribution's `host-build.json` (`core_revision`, `host_sha256`), `--package` from the runner's
   `installed-package:` line, and `--round`, `--tick` and `--map-sha256` from the witness:

   ```bash
   python3 -E -s -B tools/plugin-preflight/checkpoint_store.py capture \
     --store store --package "$PACKAGE" \
     --core-revision "$CORE_REVISION" --host-sha256 "$HOST_SHA256" --map-sha256 "$MAP_SHA256" \
     --state-file bench/round-1.json --round "$ROUND" --tick "$TICK"
   ```

   It prints a JSON record with the checkpoint ID in `checkpoint`. Later, `prepare --checkpoint <id> --purpose
   restore` with the same common options makes a private copy under the store's `attempts/` directory and prints its
   path in `state`. Which state file the field procedure captured is not published; the witness is the only round
   state file the runner writes.

## Check the result

- The restored session reaches `signed-station-listening: …`. A failed replay stops the runner with an error
  instead.
- Both clients regain their roles and bodies.

## What can go wrong

| Message | Cause |
| --- | --- |
| `round recovery witness requires a completed tick in an active round` | You stopped in the lobby or before the first tick |
| `open round recovery witness: …` | The witness path already exists. Use a fresh path per session |
| `admission replay does not match this Station profile` | Different profile, or a witness from tick 0 |
| `admission replay does not match the configured simulation clock` | Different tick rate or seed, for example a different host |
| `admission replay differs in witness field <name>` | The replayed state differs from the witness, for example after a data change |
| `round recovery witness exceeds its size limit` | The witness is over 32 MiB |
| `a rollback witness requires the signed Station listener` | `--rollback-witness` without `--serve-grand` |
| `selected map does not match the checkpoint` (checkpoint tool) | The map hash differs from the one in the checkpoint |
| `restore must use the same package and core build as the checkpoint` (checkpoint tool) | Another package, Core revision or host |

## Terms

- [Rollback witness](../glossary.md#rollback-witness) — the file that records a round at shutdown.
- [Test bench](../glossary.md#test-bench) — the runner started directly, with a time limit.
- [Store](../glossary.md#store) — the directory that also holds checkpoints and restore copies.
- [Round](../glossary.md#round) — one game from lobby to results.

## See also

- [Update and roll back](update-and-roll-back.md) — move between releases and keep the player profiles.
- [A first field session](../examples/first-field-session.md) — recovery as part of a full session.
- [Command-line reference](../reference/runner-cli.md#the-checkpoint-tool) — the checkpoint tool's options.
