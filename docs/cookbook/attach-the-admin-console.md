# Attach the administrator console

The Crucible administrator from a Core 0.3.x release can start the Station runner, show which package version is
selected and display the Station panel. It binds to loopback, so you reach it through an SSH tunnel. This recipe
writes the plugin slot configuration and starts the console against the [test bench](run-a-session.md#the-test-bench).

A session started this way stops after 300 seconds, like every listener of the bench. The console stops its server by
writing `quit` to its standard input, and `station-server` reads typed commands only from a terminal. So
`station-server` cannot be the managed server of the console in 0.88.1. For players, run `station-server` on its own;
use the console to look at the package, the panel and short sessions.

## On this page

- [Goal](#goal)
- [Before you start](#before-you-start)
- [Steps](#steps)
- [Check the result](#check-the-result)
- [What can go wrong](#what-can-go-wrong)
- [Terms](#terms)
- [See also](#see-also)

## Goal

The console's **Plugins** section shows the selected Station version, the package the host reports and the verified
Station panel, and **Start engine** starts a session.

## Before you start

- An unpacked Crucible Core 0.3.0 release. Its `crucible-admin` and
  `tools/plugin-preflight/admin_controller.py` come from Core, not from this repository.
- Station installed in the store `$state/store`, owned by the service account. Use the
  [installer script](install-the-package.md#the-installer-script) with `--store "$state/store"`.
- A private incoming archive directory, separate from the store.
- Shell variables with absolute paths: `host` (the extracted host directory), `core` (the unpacked Core release) and
  `state` (the private state directory).

## Steps

1. Write `$state/plugins.json` with one `station` slot. The Core administrator guide is the reference for this
   file. Its checks require `format` 1 and these slot fields: `id`, `store`, `inbox`, `trusted_key`, `core`, `abi`,
   `os`, `arch`, `schema_sha256`, `modules`, and optionally `reserve_bytes`. Paths must be absolute, and `store` and
   `inbox` must differ.

   ```json
   {
     "format": 1,
     "plugins": [
       {
         "id": "station",
         "store": "/srv/station/state/store",
         "inbox": "/srv/station/state/incoming",
         "trusted_key": "/srv/station/keys/station-package.pub.pem",
         "core": "0.3.0",
         "abi": 1,
         "os": "linux",
         "arch": "x86_64",
         "schema_sha256": "8ad35d71c6d8478afb27264115fe96477103e4675e628f69601ae15ec358d8a0",
         "modules": ["rounds", "light", "power-grid", "crafting", "substances", "comms", "access",
           "combat", "environment", "station-door-wiring", "device-network", "device-timer",
           "device-controls", "device-wiring", "device-pressure-alarm", "device-gas-alarm",
           "device-fire-alarm", "power-cell-slot", "pacman-fuel", "transport", "status", "ai"]
       }
     ]
   }
   ```

   Replace the example paths with your own.

2. Start the console with the runner as its managed server:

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

3. From your workstation, open an SSH tunnel to the console's loopback port and open the console.

4. In **Plugins**, select a prepared package while the host is stopped. Use **Start engine** to apply the selection
   at launch.

## Check the result

- **Plugins** shows the selected identity `station--0.88.1--<sha256>` as verified.
- The Station panel shows the title "Station" and five fields: Package version, Profiles, Round, Phase and Players.
  The Profiles field is a fixed text, not a list of the 18 profiles. It also names engineering profiles; no separate
  engineering profile exists, the engineering sites are part of the `shift` profile.
- After **Start engine**, Round, Phase and Players show values the host reports.

## What can go wrong

- **"The signed package contains an invalid admin panel."** The panel breaks a schema rule. The package itself is
  still verified. See [Admin panel](../extending/admin-panel.md).
- **The configuration is refused.** A slot field is missing or extra, a path is relative, or `store` equals `inbox`.
- **The session ends after five minutes.** This is the limit of the bench, not a fault of the console.
- **The selection does not change while the host runs.** Select only while the host is stopped. The selection
  takes effect on the next start.
- **The panel is missing.** The console showed the version as unverified, or the package has no panel.

## Terms

- [Admin panel](../glossary.md#admin-panel) — the declarative panel in the package.
- [Store](../glossary.md#store) — the directory with installed versions.
- [Runner](../glossary.md#runner) — the script the console starts.

## See also

- [Keep session data](keep-session-data.md) — the tick history the console reads.
- [Operator handbook](../handbook/01-operator.md) — console use in daily operation.
- [`operator-guide.md`](../../plugin-source/docs/operator-guide.md) — the shipped guide this recipe follows.
