# 1. The operator

Nora runs the Lantern Hall Station server. She verifies each release, installs the signed package, starts rounds with
the right profile, keeps player data between sessions, recovers a round after a restart and moves the server to a new
package without losing the old one. She uses only the prebuilt hosts and the signed package, so she needs no
compiler.

## On this page

- [1.1 Prepare the server](#s1-1)
- [1.2 Verify and install](#s1-2)
- [1.3 Run a round and choose a profile](#s1-3)
- [1.4 Player profiles and tick history](#s1-4)
- [1.5 Recover a round with a rollback witness](#s1-5)
- [1.6 Update and roll back](#s1-6)
- [1.7 Use the admin console](#s1-7)
- [1.8 What the operator cannot change](#s1-8)
- [Terms](#terms)
- [See also](#see-also)

```mermaid
flowchart LR
    V[Verify assets] --> I[Install into store]
    I --> R[Run a profile]
    R --> W[Witness and checkpoints]
    W --> U[Stage an update]
    U -->|refused| B[Roll back]
    U -->|ready| R
```

<a id="s1-1"></a>
## 1.1 Prepare the server

*Nora · needs: a Linux x86-64 host with glibc 2.35 or newer, Python 3.12, OpenSSL 3 with Ed25519*

Nora creates a service account and an operator-owned directory for the host distribution. She keeps the store, the
player profiles, the tick history and the checkpoints in writable storage owned by that account. The store and its
owner are trusted, so the store directory must be private (mode 0700).

She chooses a host variant:

| Variant | Use it when |
| --- | --- |
| `standard` | You run Station rounds. This is the usual choice. |
| `campaign` | You also want the Testbed campaign extension. It does not carry Station state between rounds. |

Both variants accept the same package.

### You are done when

- The service account owns a private directory for the store, the data and the checkpoints.
- You know which host variant you run.

<a id="s1-2"></a>
## 1.2 Verify and install

*Nora · needs: [1.1](#s1-1), the five release assets*

1. Nora verifies the checksums, the two signatures, the key fingerprints and the trust anchors, exactly as in the
   [quickstart](../02-quickstart.md#1-download-and-verify). The package key fingerprint starts with
   `e2ed517e4dbe8b35` and the host policy key fingerprint with `ef25e973af010ff4`.
2. She extracts the host distribution into the operator-owned directory and prints its compatibility values:

   ```sh
   ./crucible-server --signed-station-compatibility
   ```

3. She installs the package with the command from the [quickstart](../02-quickstart.md#3-install-the-package), with
   all 22 modules, the verified package key in `--trusted-key` and the schema value the host printed.

### You are done when

- The installer finished without a `REJECTED` or `UNCERTAIN` message.
- The store holds the selected `station` package.

### Pitfalls

- The two `.pem` files in the host distribution have the words "test" and "fixture" in their names. They are the
  release trust anchors anyway. Compare them with `keys/` before you rely on them.
- The runner reads the four trust files (`trusted_test_anchor.json`, `trusted_test_public.pem`,
  `trusted_fixture_anchor.json`, `trusted_fixture_public.pem`) only if the server account owns them and their mode
  is `0600`. The archive stores them as `0644`. Restrict them as in the
  [quickstart](../02-quickstart.md#2-check-the-trust-anchors), or the runner stops with `unsafe or oversized file`.
- The installer exits with `REJECTED` when a check fails and with `UNCERTAIN` when it cannot tell whether a change to
  the store completed. After `UNCERTAIN`, read the store state before you retry.

<a id="s1-3"></a>
## 1.3 Run a round and choose a profile

*Nora · needs: [1.2](#s1-2)*

Nora starts the signed runner from the host directory. The profile name selects the preset, the map and the slot set.

```bash
python3 -I tools/plugin-signed-callback-lab/runner.py \
  --crucible-tick-host --serve-grand --station-profile greenshift \
  --installed-store "$HOME/station/store" \
  --profiles "$HOME/station/data/profiles.sqlite" \
  --metrics-db "$HOME/station/data/ticks.sqlite" \
  ./crucible-server ./host-policy.json ./host-policy.sig
```

The runner accepts exactly these 17 profile names. Without `--station-profile` it uses `greenshift`.

| Profile | What the round is | Map |
| --- | --- | --- |
| `greenshift` | The default crew round, at most 3 crew slots at a time | Grand |
| `mindshield`, `disposal`, `brig`, `guest-role` | The full `StationGrand` round with up to 30 crew slots; each also turns on its own feature | Grand |
| `evacuation` | The evacuation round with its shuttle | Grand and the shuttle |
| `zombie`, `outbreak` | Zombie mode and the zombie outbreak event | Grand and the shuttle |
| `revolution` | Revolution | Grand |
| `thief`, `changeling`, `revenant`, `wizard`, `dragon` | One antagonist each | Grand |
| `xenoborgs` | Xenoborgs with their mothership | Grand and the mothership |
| `dynamic` | Dynamic mode with incident and covert rules | Classic |
| `arena` | Deathmatch, up to 15 players | Arena layout |

For a demo, Nora shortens the lobby and the round with `--lobby-duration SECONDS` and `--round-duration SECONDS`.

When the runner prints a line that starts with `signed-station-listening:`, the listener is up on the loopback address
of the host. Nora gives the players a network path to it. She stops the server with `quit` on standard input. From
the runner source: the runner also stops the listener after 300 seconds, or at once when standard input closes, so a
session lasts at most five minutes.

![The Round End Summary window titled "Station Evacuation": the captain evacuated and the passenger stayed on the station, in a room with a comms console.](../assets/station-rounds-playtest.png)

*Early Crucible Station playtest on a small test map, shown in the Space Station 14 client. Game art and interface ©
Space Station 14 contributors and the original authors listed in the client's resource metadata (including tgstation,
vgstation13 and CEV-Eris contributors), licensed CC BY-SA 3.0. This screenshot is licensed CC BY-SA 3.0.*

*Captured in November 2026 on an early test map, not on the Grand map and not with the 0.87.0 package. See
[image credits](../IMAGE-CREDITS.md).*

### You are done when

- The runner printed `signed-station-listening:` and two clients joined.
- The players picked roles in the lobby and the round started.

### Pitfalls

- Nine presets in the package, such as the engine and cargo presets, are not profiles. They run only in the scenario
  harness. See [profiles and presets](../reference/profiles-and-presets.md).
- The player limit comes from the slot set of the profile, not from a runner flag.

<a id="s1-4"></a>
## 1.4 Player profiles and tick history

*Nora · needs: [1.3](#s1-3)*

- `--profiles` names a SQLite file with player profiles. Keep the same file between sessions so that players keep
  their profiles. Despite the name, it has nothing to do with runner profiles such as `greenshift`.
- `--metrics-db` names a SQLite file with the tick history. The admin console reads it for status.

Both files belong in writable storage owned by the service account.

<a id="s1-5"></a>
## 1.5 Recover a round with a rollback witness

*Nora · needs: [1.3](#s1-3)*

A rollback witness lets a round survive a stop of the host.

1. Nora starts the runner with `--rollback-witness "$HOME/station/checkpoints/round.json"`. She uses a fresh witness
   path for each session.
2. She lets an active round complete at least one tick before she shuts down with `quit`. The runner records the
   authoritative observations of the round when it stops.
3. To restore, she starts the matching host and package against the preserved state. Recovery needs the same host,
   the same package and the preserved state; the restore refuses a round whose map hash differs.
4. She checks that both clients regain their roles and bodies and can send new input.

The host distribution also has `tools/plugin-preflight/checkpoint_store.py`. Its `capture` command stores a checkpoint
and its `prepare` command makes a writable copy of one for a `candidate` or a `restore`. The runner option
`--replay-admissions` replays accepted admissions before the listener opens; its help text calls it a lab feature.
Check `--help` of each script for the exact flags before you use them.

<a id="s1-6"></a>
## 1.6 Update and roll back

*Nora · needs: [1.2](#s1-2), [1.5](#s1-5)*

The installer has three commands: `stage`, `install` and `rollback`. `stage` and `install` need `--archive`;
`rollback` must not have it. All three need the same store, key, ID and compatibility flags as the install in
[1.2](#s1-2).

1. **Stage.** While the current server runs, Nora stages the signed candidate with `stage`. The installer stages
   packages without loading their native code.
2. **Stop.** At the maintenance window she stops gracefully with `quit`. She keeps the selected package identity, the
   round witness and the closed profile database.
3. **Prepare.** She gives the candidate its own writable copy of the checkpoint and of the player profiles.
4. **Select and start.** She selects the verified candidate and confirms readiness with the selected Core and package
   hashes.
5. **If startup is refused,** she stops that process, restores the exact previous selection (the installer's
   `rollback` command is for this) and prepares a fresh restore copy from the preserved checkpoint. She starts the previous host and package against that
   state and checks that both clients regain their roles and bodies.

A new selection takes effect on the next start. The loader verifies the package again at that start.

<a id="s1-7"></a>
## 1.7 Use the admin console

*Nora · needs: a Crucible Core 0.2.x administrator release, [1.2](#s1-2)*

The Crucible administrator binds to loopback and starts a preconfigured executable with fixed arguments. Nora
connects from her workstation through an SSH tunnel. She configures the `station` slot in `plugins.json` as the Core
administrator guide describes: the store, the incoming archive directory, the package public key, the module
allowlist and the compatibility fields printed by the host. The store and the incoming directory must be private and
owned by the service account.

With `host`, `core` and `state` set to the host directory, the unpacked Core release and the state directory, she
runs the console against the signed runner:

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

The **Plugins** section shows the selected version, the package the host reports and the verified Station panel. The
panel shows the package version, a fixed line of text about profiles, the round number, the round phase and the player count. The profiles line is broader than 0.87.0: it mentions engineering profiles, but no runner profile selects an engineering preset. See [Admin panel](../extending/admin-panel.md#the-shipped-panel). To switch
packages, Nora selects a prepared package while the host is stopped and uses **Start engine** to apply it at launch.

<a id="s1-8"></a>
## 1.8 What the operator cannot change

- **The host executable.** The signed host policy pins the shipped `crucible-server`. A different executable, including
  one you rebuilt, is refused.
- **The profile list.** The runner accepts only the 17 names above. A new profile needs a changed runner and host.
- **The platform.** Linux x86-64 and Crucible Core 0.2.0 up to, but not including, 0.3.0 only.
- **Isolation.** The native library runs with the privileges of the host. Install only packages whose signer you trust.

## Terms

- [Host distribution](../glossary.md#host-distribution) and [host policy](../glossary.md#host-policy)
- [Installer](../glossary.md#installer) and [store](../glossary.md#store)
- [Runner](../glossary.md#runner), [profile](../glossary.md#profile) and [slot set](../glossary.md#slot-set)
- [Player profile database](../glossary.md#player-profile-database) and [tick history](../glossary.md#tick-history)
- [Rollback witness](../glossary.md#rollback-witness)
- [Admin panel](../glossary.md#admin-panel) and [administrator console](../glossary.md#administrator-console)

## See also

- [Quickstart](../02-quickstart.md) — the first install, step by step.
- [Rounds and profiles](../mechanics/rounds-and-profiles.md) — what each profile turns on.
- [A first field session](../examples/first-field-session.md) — a full session with recovery.
- [Runner and installer options](../reference/runner-cli.md) — every flag.
- [Operator guide](../../plugin-source/docs/operator-guide.md) — the guide shipped with the plugin source.
