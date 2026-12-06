# Keep player profiles and tick history

The runner can keep two SQLite files across sessions: player profiles and tick history. Without them, the host keeps
profiles in memory only and records no tick history. This recipe sets both files and shows how the administrator
console finds the tick history.

## On this page

- [Goal](#goal)
- [Before you start](#before-you-start)
- [Steps](#steps)
- [Check the result](#check-the-result)
- [What can go wrong](#what-can-go-wrong)
- [Terms](#terms)
- [See also](#see-also)

## Goal

Player profiles survive a restart, and tick history for each session is written to one file you can review.

## Before you start

- Station is installed and you can start a session ([Run a session](run-a-session.md)).
- A private, writable data directory, for example `$HOME/station/data` with mode `0700`, owned by the account that
  runs the server.

## Steps

1. Pass both files when you start the runner:

   ```bash
   python3 -I tools/plugin-signed-callback-lab/runner.py \
     --crucible-tick-host --serve-grand --station-profile greenshift \
     --installed-store "$HOME/station/store" \
     --profiles "$HOME/station/data/profiles.sqlite" \
     --metrics-db "$HOME/station/data/ticks.sqlite" \
     ./crucible-server ./host-policy.json ./host-policy.sig
   ```

2. Use the same `--profiles` path in every session that should share player profiles.

3. If the runner starts under the Crucible administrator, you can leave out `--metrics-db`. The runner then uses the
   path in the environment variable `CRUCIBLE_METRICS_DB`, if it is set. Give the console the same file with its
   own `--metrics-db` option.

## Check the result

- Both files exist after the first session.
- After a restart with the same `--profiles` path, the host opens the same file instead of an empty in-memory
  database. What a returning player sees depends on the client; this page does not claim more.
- The administrator console reads tick status from the metrics file you give it.

## What can go wrong

- **`profiles, lobby duration, round duration and metrics require the signed Station listener`.** You used
  `--profiles` or `--metrics-db` without `--serve-grand`, for example with `--station-case`.
- **Profiles are lost.** Without `--profiles`, the host uses an in-memory database.
- **A candidate release changes the profile database.** During an update, give the candidate its own writable copy
  of the profiles and keep the closed original for rollback ([Update and roll back](update-and-roll-back.md)).

## Terms

- [Runner](../glossary.md#runner) — the script that starts the host.
- [Round](../glossary.md#round) — one game from lobby to results.

## See also

- [Attach the admin console](attach-the-admin-console.md) — read the tick history in the console.
- [Recover a round](recover-a-round.md) — what else to keep for recovery.
- [Runner and installer options](../reference/runner-cli.md) — all runner flags.
