# A first field session

This example runs a complete field session with the released files: verify the download, install the package, run
a Greenshift round with two clients, stop it with a recovery witness and restore the round in a cold start. It
follows the shipped operator guide step by step and links the recipe for each part.

## On this page

- [Status](#status)
- [What you need](#what-you-need)
- [1. Verify](#1-verify)
- [2. Install](#2-install)
- [3. Play a round](#3-play-a-round)
- [4. Stop with a witness](#4-stop-with-a-witness)
- [5. Restore in a cold start](#5-restore-in-a-cold-start)
- [What you have at the end](#what-you-have-at-the-end)
- [Terms](#terms)
- [See also](#see-also)

## Status

- **Validated for the release:** the acceptance of the signed 0.87.0 bytes ran a round with two stock clients to its
  end, and a cold rollback after which both clients regained their roles and bodies.
- **Walkthrough:** the command sequence on this page is built from the operator guide and the tools' sources. It was
  not re-run as written for this page, and no output from such a run is shown.

## What you need

- A Linux x86-64 machine with glibc 2.35 or newer, Python 3.12 and OpenSSL 3.
- The five release assets in `$HOME/station/downloads`.
- Two compatible game clients and a network path to the server's loopback port, for example SSH tunnels.
- About half an hour.

## 1. Verify

Follow [Verify a release download](../cookbook/verify-a-release.md) in `$HOME/station/downloads`. All checksums
must print `OK`, all signatures `Signature Verified Successfully`, and `cmp` nothing. Then extract the standard host
into a directory you own and change into it. The `chmod` gives the four trust files the mode `0600` that the runner
requires:

```bash
cd "$HOME/station/downloads"
tar -xzf crucible-station-host-standard-0.2.0-linux-x86_64.tar.gz
cd crucible-station-host-standard-0.87.0-linux-x86_64
chmod 0600 tools/plugin-host-policy-lab/trusted_test_* tools/plugin-signed-callback-lab/trusted_fixture_*
export STATION_PACKAGE_PUBLIC_KEY="$HOME/station/downloads/crucible-station-0.87.0-source/keys/station-package.pub.pem"
```

## 2. Install

```bash
./crucible-server --signed-station-compatibility
export STATION_SCHEMA_SHA256=8ad35d71c6d8478afb27264115fe96477103e4675e628f69601ae15ec358d8a0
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

Expect `installed and selected: station--0.87.0--28ff6c4f…e145; no native code loaded`. Details:
[Install the package](../cookbook/install-the-package.md).

## 3. Play a round

Start the runner with a fresh witness path:

```bash
python3 -I tools/plugin-signed-callback-lab/runner.py \
  --crucible-tick-host --serve-grand --station-profile greenshift \
  --installed-store "$HOME/station/store" \
  --profiles "$HOME/station/data/profiles.sqlite" \
  --metrics-db "$HOME/station/data/ticks.sqlite" \
  --rollback-witness "$HOME/station/checkpoints/session-1.json" \
  ./crucible-server ./host-policy.json ./host-policy.sig
```

Wait for `signed-station-listening: 127.0.0.1:<port>`. Connect both clients through your tunnels, join the map and
pick roles. Greenshift has three player slots. Play until the round is running and both players have acted.

From the runner source: the runner stops the listener on its own 300 seconds after it opened if you have not typed
`quit`. Keep the session within that window.

## 4. Stop with a witness

Type `quit` and press Enter while the round is active. The host writes
`$HOME/station/checkpoints/session-1.json` and the runner prints its closing lines, ending with
`signed-station-listener-stopped`. Leave `profiles.sqlite` and the witness untouched from now on.

If you stopped in the lobby, the host refuses to write the witness:
`round recovery witness requires a completed tick in an active round`.

## 5. Restore in a cold start

Start the same host, package and profile with the witness as the replay input:

```bash
python3 -I tools/plugin-signed-callback-lab/runner.py \
  --crucible-tick-host --serve-grand --station-profile greenshift \
  --installed-store "$HOME/station/store" \
  --profiles "$HOME/station/data/profiles.sqlite" \
  --metrics-db "$HOME/station/data/ticks.sqlite" \
  --replay-admissions "$HOME/station/checkpoints/session-1.json" \
  ./crucible-server ./host-policy.json ./host-policy.sig
```

The host replays the recorded admissions and inputs and compares the result with the witness before it opens the
listener. Reconnect both clients. Check that each has the same role and body as before and can act again. Type
`quit` to finish. Details and failure messages: [Recover a round](../cookbook/recover-a-round.md).

## What you have at the end

| File | What it is |
| --- | --- |
| `$HOME/station/store/state.json` | The selected package identity |
| `$HOME/station/data/profiles.sqlite` | Player profiles from both runs |
| `$HOME/station/data/ticks.sqlite` | Tick history for the administrator console |
| `$HOME/station/checkpoints/session-1.json` | The witness of the first run |

## Terms

- [Rollback witness](../glossary.md#rollback-witness) — the round record written on stop.
- [Store](../glossary.md#store) — the directory with the selected package.
- [Greenshift](../glossary.md#greenshift) — the default profile.
- [Runner](../glossary.md#runner) — the script that starts the host.

## See also

- [Quickstart](../02-quickstart.md) — the same start without recovery.
- [Operator handbook](../handbook/01-operator.md) — daily operation around a session.
- [Update and roll back](../cookbook/update-and-roll-back.md) — the next thing an operator practises.
