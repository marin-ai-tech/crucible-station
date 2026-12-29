# Run a session, pick a mode, shorten the round

The `station-server run` command checks the host policy, loads the selected package and runs rounds one after
another until you stop it. This recipe starts the ordinary shift, picks another mode such as `revolution`, `wizard`
or `arena`, and shortens the lobby and the round for a demo. The last part covers the test bench, which stops after
300 seconds.

## On this page

- [Goal](#goal)
- [Before you start](#before-you-start)
- [Steps](#steps)
- [Check the result](#check-the-result)
- [The test bench](#the-test-bench) — the runner with a 300-second limit.
- [What can go wrong](#what-can-go-wrong)
- [Terms](#terms)
- [See also](#see-also)

## Goal

Compatible clients join a round of the mode you chose, the next round starts by itself, and the server stops cleanly.

## Before you start

- The package is installed and `server.toml` exists ([Install the package](install-the-package.md)).
- You have compatible game clients. The release does not include a client.
- You run the commands from the extracted host directory.

## Steps

1. Start the server:

   ```bash
   ./station-server run
   ```

2. Wait for the line `Station is ready: Crucible Station, mode shift, 127.0.0.1:1212 (UDP)`. With the default
   settings only this machine can connect. To let other machines in, set `server.address` as described in
   [Host a server](../host-a-server.md).

3. Connect the clients and pick jobs in the lobby. The shift offers up to 30 crew slots. After the results the
   server opens a new lobby by itself.

4. To stop the server, type `quit` and press Enter, or press Ctrl+C. From another terminal, use:

   ```bash
   ./station-server stop
   ```

5. To run another mode, change one line in `server.toml` and start the server again:

   ```toml
   [game]
   mode = "revolution"
   ```

   The 18 names are `greenshift`, `shift`, `mindshield`, `disposal`, `brig`, `guest-role`, `evacuation`, `zombie`,
   `outbreak`, `revolution`, `dynamic`, `thief`, `changeling`, `revenant`, `wizard`, `dragon`, `arena` and
   `xenoborgs`. `dynamic` runs on the Classic map and `arena` on the arena layout; all others run on Grand.

6. For a short demo, shorten the lobby and the round. Both values are whole seconds:

   ```toml
   [game]
   lobby_seconds = 30
   round_seconds = 600
   ```

   In the `shift` mode the shuttle is called three minutes before the round time runs out. Keep `round_seconds` well
   above 180, or the crew gets no time to work.

7. To choose the threat in a shift, set `antagonists` to `random`, `none` or one mode name. See
   [Profiles and presets](../reference/profiles-and-presets.md#antagonist-modes-in-the-shift).

## Check the result

- `run` prints the ready line and, after a stop, `Stopping the server` and `Station stopped`. It exits with 0.
- The server log goes to standard error. In the `shift` mode it records the choice for each round:
  `the shift mode is chosen`.
- The clients show the round results, then the lobby of the next round.

## The test bench

The runner that `station-server` uses can also be started directly with `--serve-grand`. This is a test bench, not a
server for players: it listens on loopback on a free port and stops the listener after 300 seconds. Use it for the
[recovery witness](recover-a-round.md), for [scenarios](run-one-scenario.md) and for the
[administrator console](attach-the-admin-console.md).

```bash
mkdir -p -m 0700 bench
python3 -I tools/plugin-signed-callback-lab/runner.py \
  --crucible-tick-host --serve-grand --station-profile greenshift \
  --installed-store store --profiles bench/profiles.sqlite \
  --lobby-duration 30 --round-duration 200 \
  ./crucible-server ./host-policy.json ./host-policy.sig
```

Wait for `signed-station-listening: 127.0.0.1:<port>`. Lobby and round together must fit into 300 seconds if you
want to see the results. Without `--station-profile` the bench runs `greenshift`, not `shift`. After `quit` it
prints lines such as:

```text
signed-preset-registered: StationGrandGreenshift
installed-package: station--0.88.0--<sha256>
signed-station-profile: greenshift
signed-station-live-callback-ok
signed-station-listener-stopped
```

If the round reached its end before you stopped, you also see `signed-station-round-finished: summary` or
`signed-station-round-finished: evacuation`.

## What can go wrong

For `station-server`:

| Message or symptom | Cause and fix |
| --- | --- |
| `station-server: no settings file at …` | Copy `server.example.toml` to `server.toml` |
| `station-server: no Station package in …` | Run `./station-server install <package>` first |
| `station-server: game.mode must be one of: …` | The name is not one of the 18 modes |
| `station-server: a server already uses …` | Another server runs with the same `data` directory. Stop it, or set another `files.data` |
| `station-server: unsafe or oversized file` | A trust file is not mode `0600` or not owned by you. The archive stores the right modes; copying the files another way can lose them. Unpack the archive again |
| `station-server: the server stopped by itself; see the log above` | The host ended. The reason is in the log on standard error |
| `The SS14 launcher cannot join: files.client_zip is not set` | Not an error. The launcher needs a client archive; see [Host a server](../host-a-server.md) |
| More players than slots | Each mode's slot set has a limit: 30 for `shift` and most modes, 3 for `greenshift`, 15 for `arena` |

For the test bench:

| Message or symptom | Cause and fix |
| --- | --- |
| `argument --station-profile: invalid choice` | The name is not one of the 18 profiles |
| `synthetic callback refused: select a known Station profile with --serve-grand` | `--station-profile` without `--serve-grand` |
| `synthetic callback refused: serving Station requires a policy-bound host and an installed package` | Add `--crucible-tick-host` and `--installed-store` |
| `synthetic callback refused: no installed Station fixture` | The store has no selected Station version. Install first |
| `synthetic callback refused: expected quit on the verifier console` | You typed something other than `quit` |
| The session ends by itself after five minutes | The bench always stops after 300 seconds. Use `station-server` to play |
| The session ends at once | Standard input was closed, for example with `< /dev/null`. Keep it open |

## Terms

- [Station server command](../glossary.md#station-server) — `station-server`, the everyday way to run a server.
- [Shift](../glossary.md#shift) — the default mode: every department and the shuttle in one round.
- [Profile](../glossary.md#profile) — a mode name that selects a preset and a map.
- [Test bench](../glossary.md#test-bench) — the runner started directly, with a time limit.

## See also

- [Host a server](../host-a-server.md) — all settings, the launcher, the network and a system service.
- [Modes](../game/modes.md) — what each mode plays like.
- [Keep session data](keep-session-data.md) — the profile and tick-history files.
- [A first field session](../examples/first-field-session.md) — this recipe as a complete walkthrough.
- [Command-line reference](../reference/runner-cli.md) — every command and flag.
