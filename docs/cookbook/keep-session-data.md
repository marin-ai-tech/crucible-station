# Keep player profiles and tick history

`station-server` keeps player profiles in one SQLite file across restarts. It can also record the tick history in a
second file. This recipe shows where both files are, how to turn on the tick history and how to back the files up.

## On this page

- [Goal](#goal)
- [Before you start](#before-you-start)
- [Steps](#steps)
- [Check the result](#check-the-result)
- [What can go wrong](#what-can-go-wrong)
- [Terms](#terms)
- [See also](#see-also)

## Goal

Player profiles survive a restart and an update, and the tick history is in one file that you can review.

## Before you start

- The server runs with `station-server` ([Run a session](run-a-session.md)).
- You know the data directory. By default it is `data/` next to `server.toml`; `files.data` can name another place.

## Steps

1. Leave the player profiles as they are. The server always keeps them in `data/profiles.sqlite`. It creates the
   directory with mode `0700` at the first start.

2. To record the tick history, set this in `server.toml` and start the server again:

   ```toml
   [log]
   tick_history = true
   ```

   The history goes to `data/ticks.sqlite`. It is off by default.

3. To back the files up, stop the server first and copy the whole directory:

   ```bash
   ./station-server stop
   cp -a data "data-backup-$(date +%F)"
   ```

4. On the [test bench](run-a-session.md#the-test-bench), name the files yourself with `--profiles PATH` and
   `--metrics-db PATH`. Without `--profiles` the bench keeps profiles in memory only. Do not point it at the `data/`
   files of your server.

5. If the runner starts under the Crucible administrator, you can leave out `--metrics-db`. The runner then uses the
   path in the environment variable `CRUCIBLE_METRICS_DB`, which the console sets from its own `--metrics-db` option.

## Check the result

- `data/profiles.sqlite` exists after the first start, and `data/ticks.sqlite` after a start with `tick_history`.
- After a restart the server opens the same profile file. What a returning player sees depends on the client; this
  page does not claim more.

## What can go wrong

- **`a server already uses …`.** Two servers cannot share one data directory. Give each its own `files.data`.
- **`… belongs to another account`.** Another account owns the data directory. Run the server as its owner.
- **`profiles, lobby duration, round duration and metrics require the signed Station listener`.** On the bench you
  used `--profiles` or `--metrics-db` without `--serve-grand`, for example with `--station-case`.
- **A new release changes the profile database.** During an update, give the new version its own copy of the data
  directory and keep the old one ([Update and roll back](update-and-roll-back.md)).

## Terms

- [Player profile database](../glossary.md#player-profile-database) — the file with player profiles.
- [Tick history](../glossary.md#tick-history) — the file with the server's tick timings.
- [Round](../glossary.md#round) — one game from lobby to results.

## See also

- [Host a server](../host-a-server.md) — all settings in `server.toml`.
- [Attach the admin console](attach-the-admin-console.md) — read the tick history in the console.
- [Recover a round](recover-a-round.md) — what else to keep for recovery.
- [Command-line reference](../reference/runner-cli.md) — all runner flags.
