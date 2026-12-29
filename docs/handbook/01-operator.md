# 1. The operator

Nora runs the Lantern Hall Station server. She verifies each release, installs the signed package, runs shifts for the
players, keeps their profiles between sessions and moves the server to a new release without losing the old one. When
she needs to study a round, she records and restores it on the test bench. She uses only the prebuilt hosts and the
signed package, so she needs no compiler.

## On this page

- [1.1 Prepare the server](#s1-1)
- [1.2 Verify and install](#s1-2)
- [1.3 Run the server and choose a mode](#s1-3)
- [1.4 Player profiles and tick history](#s1-4)
- [1.5 Recover a round with a rollback witness](#s1-5)
- [1.6 Update and roll back](#s1-6)
- [1.7 Use the admin console](#s1-7)
- [1.8 What the operator cannot change](#s1-8)
- [Terms](#terms)
- [See also](#see-also)

```mermaid
flowchart LR
    V[Verify assets] --> I[station-server install]
    I --> C[station-server check]
    C --> R[station-server run]
    R --> U[New release in its own directory]
    U -->|refused| B[Start the old directory again]
    U -->|ready| R
```

<a id="s1-1"></a>
## 1.1 Prepare the server

*Nora · needs: a Linux x86-64 host with glibc 2.35 or newer, Python 3.12, OpenSSL 3 with Ed25519*

Nora creates a service account and a directory for host distributions that this account owns. Each release gets its
own directory there. By default the package store, the player profiles and the settings live inside it:

| Path in the host directory | What it is |
| --- | --- |
| `station-server` | The command that installs, checks, runs and stops the server |
| `server.toml` | Her settings, copied from `server.example.toml` |
| `store/` | Installed packages and the selection, mode `0700` |
| `data/` | Player profiles, the tick history if it is on, and the lock file, mode `0700` |

She chooses a host variant:

| Variant | Use it when |
| --- | --- |
| `standard` | You run Station rounds. This is the usual choice. |
| `campaign` | You also want the Testbed campaign extension. It does not carry Station state between rounds. |

Both variants accept the same package.

### You are done when

- The service account owns a directory for the host distributions.
- You know which host variant you run.

<a id="s1-2"></a>
## 1.2 Verify and install

*Nora · needs: [1.1](#s1-1), the five release assets*

1. Nora verifies the checksums, the signatures, the key fingerprints and the trust anchors as in
   [Verify a release download](../cookbook/verify-a-release.md). The package key fingerprint starts with
   `e2ed517e4dbe8b35` and the host policy key fingerprint with `ef25e973af010ff4`.
2. She extracts the host distribution into her directory. The archive keeps the file modes that the server needs.
3. She creates the settings, installs the package and checks the result:

   ```bash
   cp server.example.toml server.toml
   ./station-server install "$HOME/station/downloads/station-0.88.0.tar"
   ./station-server check
   ```

### You are done when

- `install` printed `installed and selected: station--0.88.0--<sha256>; no native code loaded`.
- `check` ended with `The server can start`.

### Pitfalls

- The two `.pem` files in the host distribution have the words "test" and "fixture" in their names. They are the
  release trust anchors anyway. Compare them with `keys/` before you rely on them.
- The server reads its four trust files only if the server account owns them and their mode is `0600`. Unpack the
  archive as that account. If you copy the files in a way that loses the modes, the server stops with
  `unsafe or oversized file`.
- After `state changed but durability could not be confirmed`, read `store/state.json` before you retry.

<a id="s1-3"></a>
## 1.3 Run the server and choose a mode

*Nora · needs: [1.2](#s1-2)*

Nora starts the server from the host directory:

```bash
./station-server run
```

It prints `Station is ready: …` and runs rounds one after another: lobby, round, results, next lobby. There is no
time limit. She stops it with `quit`, with Ctrl+C or from another terminal with `./station-server stop`.

The setting `game.mode` in `server.toml` selects the preset, the map and the slot set. The default is `shift`.

| Mode | What the round is | Map |
| --- | --- | --- |
| `shift` | The ordinary game: the sites of every department in one round, up to 30 crew slots, the evacuation shuttle and, in some rounds, an antagonist | Grand with the shuttle, the freight grids and the derelict |
| `greenshift` | A small crew round, at most 3 crew slots at a time | Grand |
| `mindshield`, `disposal`, `brig`, `guest-role` | A `StationGrand` round with up to 30 crew slots; each turns on one extra feature | Grand |
| `evacuation` | The evacuation round with its shuttle | Grand and the shuttle |
| `zombie`, `outbreak` | Zombie mode and the zombie outbreak event | Grand and the shuttle |
| `revolution` | Revolution | Grand |
| `thief`, `changeling`, `revenant`, `wizard`, `dragon` | One antagonist each | Grand |
| `xenoborgs` | Xenoborgs with their mothership | Grand and the mothership |
| `dynamic` | Dynamic mode with incident and covert rules | Classic |
| `arena` | Deathmatch, up to 15 players | Arena layout |

In the `shift` mode `game.antagonists` decides about the threat: `random` (the default) picks a calm shift or a mode
that fits the number of ready players, `none` keeps every shift calm, and a mode name asks for that mode in every
round. The log line `the shift mode is chosen` tells Nora which one it was; the players are not told. The modes and
their minimum crews are in [Profiles and presets](../reference/profiles-and-presets.md#antagonist-modes-in-the-shift).

The length of the lobby and of the round are `game.lobby_seconds` and `game.round_seconds`. In a shift the shuttle is
called three minutes before the round time runs out, unless the captain calls it earlier.

By default the server listens on `127.0.0.1:1212`, so only programs on the same machine can join. Opening it to
players, the client archive for the SS14 launcher and a system service are covered in
[Host a server](../host-a-server.md). Read there about accounts first: the server does not check them, so anyone who
can reach it can join under any name.

![The Round End Summary window titled "Station Evacuation": the captain evacuated and the passenger stayed on the station, in a room with a comms console.](../assets/station-rounds-playtest.png)

*Early Crucible Station playtest on a small test map, shown in the Space Station 14 client. Game art and interface ©
Space Station 14 contributors and the original authors listed in the client's resource metadata (including tgstation,
vgstation13 and CEV-Eris contributors), licensed CC BY-SA 3.0. This screenshot is licensed CC BY-SA 3.0.*

*Captured in November 2026 on an early test map, not on the Grand map and not with the 0.88.0 package. See
[image credits](../IMAGE-CREDITS.md).*

### You are done when

- The server printed `Station is ready:` and a client joined.
- The players picked roles in the lobby, the round started, and after the results a new lobby opened.

### Pitfalls

- Nine presets in the package, such as the engine and cargo presets, are not modes. They run only in the scenario
  harness. The shift has its own engine, solar and generator sites. See
  [profiles and presets](../reference/profiles-and-presets.md).
- The number of crew slots comes from the slot set of the mode. `server.max_players` limits connections, not slots.
- The runner that starts with `--serve-grand` is a [test bench](../glossary.md#test-bench). It stops after 300
  seconds. Do not use it for players.

<a id="s1-4"></a>
## 1.4 Player profiles and tick history

*Nora · needs: [1.3](#s1-3)*

- `data/profiles.sqlite` holds the player profiles. The server creates and keeps it. Despite the name, it has nothing
  to do with runner profiles such as `greenshift`.
- `data/ticks.sqlite` holds the tick history. The server writes it only with `tick_history = true` in the `[log]`
  section.

Two servers cannot share one data directory. Nora stops the server before she copies `data/` for a backup. The recipe
is [Keep session data](../cookbook/keep-session-data.md).

<a id="s1-5"></a>
## 1.5 Recover a round with a rollback witness

*Nora · needs: [1.2](#s1-2)*

A rollback witness is a record of a round from which the host can rebuild it after a stop. Only the test bench can
write and replay one. `station-server` keeps player profiles over a restart, but not the round: after a restart it
opens a new lobby.

1. Nora starts the runner with `--serve-grand` and `--rollback-witness bench/round-1.json`. She uses a fresh witness
   path for each session. The bench stops 300 seconds after its listener opened.
2. She lets an active round complete at least one tick before she shuts down with `quit`. The host records the
   authoritative observations of the round when it stops.
3. To restore, she starts the same host, package and profile with `--replay-admissions` and the witness. The replay
   refuses a round whose state, map hash or seed differs.
4. She checks that the clients regain their roles and bodies and can send new input.

The host distribution also has `tools/plugin-preflight/checkpoint_store.py`. Its `capture` command stores a checkpoint
and its `prepare` command makes a writable copy of one for a `candidate` or a `restore`. The exact commands are in
[Recover a round](../cookbook/recover-a-round.md).

<a id="s1-6"></a>
## 1.6 Update and roll back

*Nora · needs: [1.2](#s1-2), [1.4](#s1-4)*

Each release has hosts that accept only its own package, so Nora updates the whole host directory:

1. **Prepare.** While the old server runs, she unpacks the new distribution next to it, copies `server.toml` there,
   runs `./station-server install` with the new package and then `./station-server check`.
2. **Stop.** At the maintenance window she runs `./station-server stop` in the old directory.
3. **Copy the data.** The new server gets its own copy of `data/`. The old one stays untouched.
4. **Start.** She runs `./station-server run` in the new directory and waits for `Station is ready:`.
5. **If the new version is refused,** she stops it and starts the old directory again. Its package, settings and
   profiles are as they were.

A round never moves to another release. The commands are in
[Update and roll back](../cookbook/update-and-roll-back.md), together with the installer's own `stage`, `install` and
`rollback` commands for several versions in one store.

<a id="s1-7"></a>
## 1.7 Use the admin console

*Nora · needs: a Crucible Core 0.3.x administrator release, [1.2](#s1-2)*

The Crucible administrator binds to loopback and starts a preconfigured executable with fixed arguments. Nora
connects from her workstation through an SSH tunnel. She configures the `station` slot in `plugins.json` as the Core
administrator guide describes: the store, the incoming archive directory, the package public key, the module
allowlist and the compatibility fields printed by the host. The store and the incoming directory must be private and
owned by the service account.

With `host`, `core` and `state` set to the host directory, the unpacked Core release and the state directory, she
runs the console against the test bench:

```bash
crucible-admin --server /usr/bin/python3 --workdir "$host" \
  --metrics-db "$state/ticks.sqlite" --log "$state/station.log" \
  --plugins-config "$state/plugins.json" \
  --plugin-controller "$core/tools/plugin-preflight/admin_controller.py" -- \
  -I "$host/tools/plugin-signed-callback-lab/runner.py" --crucible-tick-host --serve-grand \
  --station-profile greenshift --installed-store "$state/store" \
  --profiles "$state/profiles.sqlite" \
  "$host/crucible-server" "$host/host-policy.json" "$host/host-policy.sig"
```

A server started this way is a bench session and stops after 300 seconds. The console stops its server by writing
`quit` to standard input. `station-server` reads typed commands only from a terminal, so it is not a server for the
console to manage; Nora runs it on its own.

The **Plugins** section shows the selected version, the package the host reports and the verified Station panel. The
panel shows the package version, a fixed line of text about profiles, the round number, the round phase and the
player count. The profiles line is a fixed text and does not list all 18 profiles. See
[Admin panel](../extending/admin-panel.md#the-shipped-panel). To switch packages, Nora selects a prepared package
while the host is stopped and uses **Start engine** to apply it at launch.

<a id="s1-8"></a>
## 1.8 What the operator cannot change

- **The host executable.** The signed host policy pins the shipped `crucible-server`. A different executable, including
  one you rebuilt, is refused.
- **The mode list.** The server accepts only the 18 names above. A new one needs a changed runner and host.
- **The platform.** Linux x86-64 and Crucible Core 0.3.0 up to, but not including, 0.4.0 only.
- **Isolation.** The native library runs with the privileges of the host. Install only packages whose signer you trust.

## Terms

- [Host distribution](../glossary.md#host-distribution) and [host policy](../glossary.md#host-policy)
- [Station server command](../glossary.md#station-server) and [store](../glossary.md#store)
- [Shift](../glossary.md#shift), [profile](../glossary.md#profile) and [slot set](../glossary.md#slot-set)
- [Player profile database](../glossary.md#player-profile-database) and [tick history](../glossary.md#tick-history)
- [Test bench](../glossary.md#test-bench) and [rollback witness](../glossary.md#rollback-witness)
- [Admin panel](../glossary.md#admin-panel) and [administrator console](../glossary.md#administrator-console)

## See also

- [Quickstart](../02-quickstart.md) — the first install, step by step.
- [Host a server](../host-a-server.md) — settings, network, launcher and system service.
- [Modes](../game/modes.md) — what each mode means for the players.
- [Rounds and profiles](../mechanics/rounds-and-profiles.md) — what each profile turns on.
- [A first field session](../examples/first-field-session.md) — a full session with recovery.
- [Command-line reference](../reference/runner-cli.md) — every command and flag.
