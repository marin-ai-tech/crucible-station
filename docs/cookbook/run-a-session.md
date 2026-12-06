# Run a session, pick a profile, shorten the round

The runner checks the host policy, loads the selected package and opens a listener for players. This recipe starts
a Greenshift session, shows how to pick another profile such as `revolution`, `zombie`, `wizard` or `arena`, and how
to shorten the lobby and the round for a demo.

## On this page

- [Goal](#goal)
- [Before you start](#before-you-start)
- [Steps](#steps)
- [Check the result](#check-the-result)
- [What can go wrong](#what-can-go-wrong)
- [Terms](#terms)
- [See also](#see-also)

## Goal

Two compatible clients join a round of the profile you chose, and the runner stops cleanly on `quit`.

## Before you start

- Station is installed in `$HOME/station/store` ([Install the package](install-the-package.md)).
- You have two compatible game clients. The release does not include a client.
- You run the commands from the extracted host directory.

## Steps

1. Start a Greenshift session:

   ```bash
   python3 -I tools/plugin-signed-callback-lab/runner.py \
     --crucible-tick-host --serve-grand --station-profile greenshift \
     --installed-store "$HOME/station/store" \
     --profiles "$HOME/station/data/profiles.sqlite" \
     --metrics-db "$HOME/station/data/ticks.sqlite" \
     ./crucible-server ./host-policy.json ./host-policy.sig
   ```

2. Wait for the line `signed-station-listening: 127.0.0.1:<port>`. The listener binds to loopback only. Give the
   clients a path to that port, for example an SSH tunnel, as you agreed for your network.

3. Connect both clients, join the map and pick roles. Greenshift offers 3 player slots.

4. To end the session, type `quit` and press Enter in the runner's terminal.

5. To run another profile, change `--station-profile`. For example:

   ```bash
   python3 -I tools/plugin-signed-callback-lab/runner.py \
     --crucible-tick-host --serve-grand --station-profile revolution \
     --installed-store "$HOME/station/store" \
     --profiles "$HOME/station/data/profiles.sqlite" \
     ./crucible-server ./host-policy.json ./host-policy.sig
   ```

   The 17 names are `greenshift`, `mindshield`, `disposal`, `brig`, `guest-role`, `evacuation`, `zombie`,
   `outbreak`, `revolution`, `dynamic`, `thief`, `changeling`, `revenant`, `wizard`, `dragon`, `arena` and
   `xenoborgs`. `dynamic` runs on the Classic map and `arena` on the arena layout; all others run on Grand.

6. For a short demo, add the lobby and round lengths in seconds, for example `--lobby-duration 30` and
   `--round-duration 300`. Both take whole seconds. The listener stops after 300 seconds in any case (see
   below), so lobby and round together must fit in that window for the round to finish.

## Check the result

After `quit`, the runner prints lines such as:

```text
signed-preset-registered: StationGrandGreenshift
installed-package: station--0.87.0--28ff6c4f…e145
signed-station-profile: greenshift
signed-station-live-callback-ok
signed-station-listener-stopped
```

If the round reached its end before you stopped, you also see `signed-station-round-finished: summary` or
`signed-station-round-finished: evacuation`. The clients show the round results.

## What can go wrong

| Message or symptom | Cause and fix |
| --- | --- |
| `argument --station-profile: invalid choice` | The name is not one of the 17 profiles; argparse stops before the runner starts |
| `synthetic callback refused: select a known Station profile with --serve-grand` | `--station-profile` without `--serve-grand` |
| `synthetic callback refused: serving Station requires a policy-bound host and an installed package` | Add `--crucible-tick-host` and `--installed-store` |
| `synthetic callback refused: no installed Station fixture` | The store has no selected Station version. Install first |
| `synthetic callback refused: unsafe or oversized file` | A trust file in the distribution is not mode `0600` or not owned by you. See [Quickstart step 2](../02-quickstart.md#2-check-the-trust-anchors) |
| `synthetic callback refused: expected quit on the verifier console` | You typed something other than `quit` |
| The session ends by itself after about five minutes | From the runner source: without `quit`, it stops the listener after 300 seconds. Not measured |
| The session ends at once | Standard input was closed, for example when started with `< /dev/null`. Keep standard input open |
| More players than slots | Each profile's slot set has a limit: 3 for `greenshift`, 30 for the StationGrand profiles, 15 for `arena` |

## Terms

- [Profile](../glossary.md#profile) — a runner name that selects a preset and a map.
- [Runner](../glossary.md#runner) — the script that starts the host.
- [Greenshift](../glossary.md#greenshift) — the default profile, a calm round on Grand.

## See also

- [Keep session data](keep-session-data.md) — the profile and tick-history files.
- [Rounds and profiles](../mechanics/rounds-and-profiles.md) — what each profile plays like.
- [A first field session](../examples/first-field-session.md) — this recipe as a complete walkthrough.
- [Runner and installer options](../reference/runner-cli.md) — every runner flag.
