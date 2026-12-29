# A first field session

This example runs a complete session with the released files: verify the download, install the package, play a shift
on the ordinary server, then record a round on the test bench and restore it in a cold start. Each part links the
recipe with the details.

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

- **Run:** all commands on this page were run on the build host, from an unpacked archive of a development build of
  0.88.0. Two automated clients took the place of the players; the witness was replayed and both came back.
- **Not run:** the same session with people and the official client.

## What you need

- A Linux x86-64 machine with glibc 2.35 or newer, Python 3.12 and OpenSSL 3.
- The five release assets in `$HOME/station/downloads`.
- Two compatible game clients on the same machine, or a network path to it. The game uses UDP, so an ordinary SSH
  tunnel does not carry it.
- About half an hour.

## 1. Verify

Follow [Verify a release download](../cookbook/verify-a-release.md) in `$HOME/station/downloads`. All checksums
must print `OK`, all signatures `Signature Verified Successfully`, and `cmp` nothing. Then extract the standard host
into a directory you own and change into it:

```bash
cd "$HOME/station/downloads"
tar -xzf crucible-station-host-standard-0.3.0-linux-x86_64.tar.gz -C "$HOME/station"
cd "$HOME/station/crucible-station-host-standard-0.88.1-linux-x86_64"
```

All later commands run from this directory.

## 2. Install

```bash
cp server.example.toml server.toml
./station-server install "$HOME/station/downloads/station-0.88.1.tar"
./station-server check
```

Expect `installed and selected: station--0.88.1--<sha256>; no native code loaded` and, from `check`,
`The server can start`. Details: [Install the package](../cookbook/install-the-package.md).

## 3. Play a round

For a first look, shorten the lobby and the round in `server.toml`:

```toml
[game]
lobby_seconds = 30
round_seconds = 600
```

Start the server:

```bash
./station-server run
```

Wait for `Station is ready: Crucible Station, mode shift, 127.0.0.1:1212 (UDP)`. Connect both clients to that
address and pick jobs in the lobby. Every department is open in the shift; [How to play](../game/how-to-play.md) has
the first steps. The shuttle is called three minutes before the round time runs out. After the results the server
opens the next lobby by itself.

Type `quit` and press Enter to stop. The server prints `Station stopped`. Remove the two shortened values before you
invite players.

## 4. Stop with a witness

Round recovery is a function of the [test bench](../glossary.md#test-bench), not of `station-server`. The bench stops
by itself 300 seconds after its listener opened, so keep this part short.

```bash
mkdir -p -m 0700 bench
python3 -I tools/plugin-signed-callback-lab/runner.py \
  --crucible-tick-host --serve-grand --station-profile greenshift \
  --installed-store store \
  --profiles bench/profiles.sqlite --metrics-db bench/ticks.sqlite \
  --lobby-duration 30 --rollback-witness bench/session-1.json \
  ./crucible-server ./host-policy.json ./host-policy.sig
```

Wait for `signed-station-listening: 127.0.0.1:<port>` and connect both clients to that port. Greenshift has three
player slots. Play until the round is running and both players have acted.

Type `quit` and press Enter while the round is active. The host writes `bench/session-1.json` and the runner prints
its closing lines, ending with `signed-station-listener-stopped`. Leave `bench/profiles.sqlite` and the witness
untouched from now on.

If you stopped in the lobby, the host refuses to write the witness:
`round recovery witness requires a completed tick in an active round`.

## 5. Restore in a cold start

Start the same host, package and profile with the witness as the replay input:

```bash
python3 -I tools/plugin-signed-callback-lab/runner.py \
  --crucible-tick-host --serve-grand --station-profile greenshift \
  --installed-store store \
  --profiles bench/profiles.sqlite --metrics-db bench/ticks.sqlite \
  --lobby-duration 30 --replay-admissions bench/session-1.json \
  ./crucible-server ./host-policy.json ./host-policy.sig
```

The host replays the recorded admissions and inputs and compares the result with the witness before it opens the
listener. Reconnect both clients. Check that each has the same role and body as before and can act again. Type
`quit` to finish. Details and failure messages: [Recover a round](../cookbook/recover-a-round.md).

## What you have at the end

Paths are relative to the host directory.

| File | What it is |
| --- | --- |
| `server.toml` | Your server settings |
| `store/state.json` | The selected package identity |
| `data/profiles.sqlite` | Player profiles of the ordinary server |
| `bench/profiles.sqlite`, `bench/ticks.sqlite` | Player profiles and tick history of the two bench runs |
| `bench/session-1.json` | The witness of the first bench run |

## Terms

- [Station server command](../glossary.md#station-server) — `station-server`, which installs and runs the server.
- [Shift](../glossary.md#shift) — the default mode with every department.
- [Test bench](../glossary.md#test-bench) — the runner started directly, with a time limit.
- [Rollback witness](../glossary.md#rollback-witness) — the round record written on stop.

## See also

- [Quickstart](../02-quickstart.md) — the same start without recovery.
- [Host a server](../host-a-server.md) — open the server to players and keep it running.
- [Operator handbook](../handbook/01-operator.md) — daily operation around a session.
- [Update and roll back](../cookbook/update-and-roll-back.md) — the next thing an operator practises.
