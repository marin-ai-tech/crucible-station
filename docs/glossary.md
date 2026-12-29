# Glossary

Use this alphabetical list when a Station term is unfamiliar. Each entry gives a short meaning and a page where you can
read more. Two pairs are easy to mix up: a **profile** is the mode name you give the server, and a **preset** is the
round definition it selects. A **scenario** is an acceptance check, and a **case ID** such as `B-07` names one scenario.

## On this page

- [A to C](#a-to-c)
- [D to H](#d-to-h)
- [I to P](#i-to-p)
- [R to Z](#r-to-z)
- [Terms](#terms)
- [See also](#see-also)

## A to C

<a id="abi"></a>
- **ABI:** The binary interface between the host and the native library, version 1 in this release. It is marked as a
  proposed experiment with no stability guarantee.
  See [native ABI](extending/native-abi.md).

<a id="acceptance-scenario"></a>
- **Acceptance scenario:** A server regression check that runs one authored situation and checks its outcomes. 74
  scenarios with 599 checked outcomes passed on the 0.88.0 build.
  See [scenarios](reference/scenarios.md).

<a id="admin-panel"></a>
- **Admin panel:** The `payload/admin/panel.json` file in schema `admin.panel.v1`. It declares text and typed fields
  that the administrator console renders.
  See [admin panel](extending/admin-panel.md).

<a id="administrator-console"></a>
- **Administrator console:** The Crucible administrator (`crucible-admin`) from a Crucible Core 0.3.x release. It
  starts the test bench, manages the package store and shows the Station panel.
  See [the operator](handbook/01-operator.md#s1-7).

<a id="antagonist-mode"></a>
- **Antagonist mode:** The threat of one shift, such as `thief` or `revolution`. The server picks it when the round is
  prepared; the setting `game.antagonists` limits the choice. A calm shift has none.
  See [profiles and presets](reference/profiles-and-presets.md#antagonist-modes-in-the-shift).

<a id="approval-record"></a>
- **Approval record:** The JSON rights approval that a release build of the package needs. It names every input with
  its SHA-256, license and evidence, and the reviewer.
  See [the release maintainer](handbook/04-release-maintainer.md#s4-2).

<a id="arena-layout"></a>
- **Arena layout:** The Deathmatch arena, shipped as source text in `payload/maps/arena-layout.rs`. The host builds the
  arena from it.
  See [antagonists and modes](mechanics/antagonists-and-modes.md).

<a id="bound-package"></a>
- **Bound package:** The package whose SHA-256 a host distribution records in `host-build.json`. The binding tool is
  not public.
  See [architecture](03-architecture.md#the-two-halves).

<a id="campaign-variant"></a>
- **Campaign variant:** The host built with `plugin-tick-lab,campaign-testbed`. It adds a test campaign extension and
  does not carry Station state between rounds.
  See [architecture](03-architecture.md#host-variants).

<a id="capability"></a>
- **Capability:** A feature of the ABI that a native library asks the host for. Station asks for two: the tick and the
  round preset.
  See [native ABI](extending/native-abi.md).

<a id="case-id"></a>
- **Case ID:** The short ID of one acceptance scenario, such as `B-07`. The letter names the area.
  See [scenarios](reference/scenarios.md).

<a id="classic"></a>
- **Classic:** The compact Station map, one 16×16 grid with 118 entities. Only the `dynamic` profile uses it.
  See [maps](extending/maps.md).

<a id="client-archive"></a>
- **Client archive:** The file `client.zip` that the SS14 launcher needs to join. The release does not contain it;
  `build-client-zip` in a host distribution makes it from the official client source.
  See [host a server](host-a-server.md).

<a id="client-schema-fingerprint"></a>
- **Client schema fingerprint:** The SHA-256 of the pinned client schema that host and package must agree on, printed
  by `crucible-server --signed-station-compatibility`.
  See [package reference](reference/package.md).

<a id="composed-prototypes"></a>
- **Composed prototypes:** One of the two prototype documents in the package, one for Grand and one for Classic. Each
  uses 47 prototype kinds.
  See [data and prototypes](extending/data-and-prototypes.md).

<a id="core-range"></a>
- **Core range:** The Crucible Core versions a package declares it works with. For 0.88.0 it is 0.3.0 up to, but not
  including, 0.4.0.
  See [package reference](reference/package.md).

<a id="crucible-core"></a>
- **Crucible Core:** The Crucible server project that Station plugs into. Its administrator console and plugin
  checks ship with Core releases.
  See [what Crucible Station is](01-what-is-station.md).

## D to H

<a id="department"></a>
- **Department:** A group of roles, such as Command, Security or Medical. The Grand prototypes define 10.
  See [crew and access](mechanics/crew-and-access.md).

<a id="development-mode"></a>
- **Development mode:** A package build with `--dev` instead of an approval record, for isolated checks with a
  disposable key. Its receipt has mode `dev`.
  See [build, sign and install](extending/build-sign-install.md).

<a id="evidence-directory"></a>
- **Evidence directory:** The directory where a scenario run writes what it observed. You pass it after the case ID
  in `--station-case`.
  See [scenarios](extending/scenarios.md).

<a id="field-prerelease"></a>
- **Field prerelease:** The release status of Station 0.88.0: published for field use, with the native ABI still under
  review.
  See [the release maintainer](handbook/04-release-maintainer.md).

<a id="grand"></a>
- **Grand:** The main Station map: 3,459 entities in nine sectors. Sixteen of the 18 profiles use it.
  See [maps](extending/maps.md).

<a id="greenshift"></a>
- **Greenshift:** A small calm profile and the default of the test bench. It runs the `StationGrandGreenshift` preset
  on Grand with at most three crew slots occupied at a time.
  See [rounds and profiles](mechanics/rounds-and-profiles.md).

<a id="host"></a>
- **Host:** The `crucible-server` executable. It verifies and loads the package and runs all Station game rules.
  See [architecture](03-architecture.md).

<a id="host-distribution"></a>
- **Host distribution:** A prebuilt host directory with `station-server`, `crucible-server`, helper scripts, trust
  anchors, a signed host policy, `host-build.json` and its own `SHA256SUMS`.
  See [quickstart](02-quickstart.md).

<a id="host-policy"></a>
- **Host policy:** The signed `host-policy.json` that pins the SHA-256 of the exact host executable. The runner refuses
  any other executable. The tool that signs host policies is not public.
  See [architecture](03-architecture.md#signed-loading).

## I to P

<a id="installer"></a>
- **Installer:** `tools/plugin-preflight/install_package.py` in a host distribution. Its `stage`, `install` and
  `rollback` commands check packages and change the store. `station-server install` calls it with the right values.
  See [install the package](cookbook/install-the-package.md#the-installer-script).

<a id="key-fingerprint"></a>
- **Key fingerprint:** The first 16 hexadecimal characters of the SHA-256 of a DER public key. The package key is
  `e2ed517e4dbe8b35` and the host policy key is `ef25e973af010ff4`.
  See [verify a release download](cookbook/verify-a-release.md).

<a id="manifest"></a>
- **Manifest:** `manifest.json` in the package. It records the ID, version, compatibility, modules and the size and
  SHA-256 of every payload file. `manifest.ed25519` signs it.
  See [package reference](reference/package.md).

<a id="module"></a>
- **Module:** A host component that runs one area of the game, such as `power-grid` or `rounds`. The package requires
  22 of them.
  See [modules](reference/modules.md).

<a id="package"></a>
- **Package:** The signed archive `station-0.88.0.tar`: manifest, signature and 12 payload files.
  See [package reference](reference/package.md).

<a id="payload"></a>
- **Payload:** The files under `payload/` in the package: the native library, the maps, the prototypes and the admin
  panel. The set is fixed.
  See [package reference](reference/package.md).

<a id="player-profile-database"></a>
- **Player profile database:** The SQLite file `profiles.sqlite` in the data directory of the server. It keeps player
  profiles between sessions and is not related to profiles such as `greenshift`.
  See [the operator](handbook/01-operator.md#s1-4).

<a id="preset"></a>
- **Preset:** A round definition: hub, rules, evacuation time and slot set. The package has 23; 21 sit in the preset
  document inside `station.so`.
  See [profiles and presets](reference/profiles-and-presets.md).

<a id="profile"></a>
- **Profile:** One of the 18 mode names that the setting `game.mode` and the runner option `--station-profile` accept.
  A profile selects a preset, a map and a slot set.
  See [rounds and profiles](mechanics/rounds-and-profiles.md).

<a id="prototype"></a>
- **Prototype:** A data record with a kind and an ID, such as a role, an access tag or a substance. The host modules
  read prototypes.
  See [data and prototypes](extending/data-and-prototypes.md).

## R to Z

<a id="robust-compatible-protocol"></a>
- **Robust-compatible protocol:** The network protocol the host uses to serve players. It belongs to the protocol
  family of Space Station 14 clients.
  See [architecture](03-architecture.md#data-flow-in-a-round).

<a id="role"></a>
- **Role:** A job a player takes, such as Captain or Station Engineer. The prototypes define 25.
  See [crew and access](mechanics/crew-and-access.md).

<a id="rollback-witness"></a>
- **Rollback witness:** A file named by the runner option `--rollback-witness`. The host records the state of an active
  round there when it stops, so the round can be restored. Only the test bench has this option.
  See [the operator](handbook/01-operator.md#s1-5).

<a id="round"></a>
- **Round:** One session of play, from the lobby to the results. Its rules come from the preset.
  See [rounds and profiles](mechanics/rounds-and-profiles.md).

<a id="runner"></a>
- **Runner:** `tools/plugin-signed-callback-lab/runner.py` in a host distribution. It checks the host policy and starts
  the host with the installed package. `station-server` uses it; started directly, it is the test bench.
  See [runner and installer options](reference/runner-cli.md).

<a id="scenario-harness"></a>
- **Scenario harness:** The host code that runs one acceptance scenario and writes evidence. The runner reaches it with
  `--station-case`.
  See [scenarios](extending/scenarios.md).

<a id="server-settings"></a>
- **Server settings:** The file `server.toml` next to `station-server`: the name, the address, the mode, the round
  length and the directories. `server.example.toml` is the template.
  See [host a server](host-a-server.md).

<a id="shift"></a>
- **Shift:** The default profile of `station-server`, named `shift`. One round has the sites of all departments, up to
  30 crew slots, the evacuation shuttle and, in some rounds, an antagonist mode.
  See [rounds and profiles](mechanics/rounds-and-profiles.md).

<a id="slot-set"></a>
- **Slot set:** A `roleSlotSet` prototype that lists the roles a round offers, with a capacity each and a `limit` on
  occupied slots.
  See [the content designer](handbook/02-content-designer.md#s2-3).

<a id="standard-variant"></a>
- **Standard variant:** The host built with the `plugin-tick-lab` feature. It is the usual host for Station rounds.
  See [architecture](03-architecture.md#host-variants).

<a id="station-server"></a>
- **Station server command:** The program `station-server` in a host distribution. Its commands `install`, `check`,
  `run` and `stop` are the everyday way to run a server.
  See [host a server](host-a-server.md).

<a id="store"></a>
- **Store:** The private directory where the installer keeps verified packages and the current selection.
  See [the operator](handbook/01-operator.md#s1-2).

<a id="supporting-grid"></a>
- **Supporting grid:** One of the five small maps next to Grand: evacuation shuttle, freight carrier, trading station,
  salvage derelict and xenoborg mothership. Each is limited to 64 KiB.
  See [maps](extending/maps.md).

<a id="test-bench"></a>
- **Test bench:** The runner started directly, with `--serve-grand` for a listener that stops after 300 seconds or with
  `--station-case` for one scenario. It is for checks, not for players.
  See [run a session](cookbook/run-a-session.md#the-test-bench).

<a id="tick"></a>
- **Tick:** One step of the host simulation. The native library provides a tick callback through the ABI.
  See [architecture](03-architecture.md#where-the-game-rules-run).

<a id="tick-history"></a>
- **Tick history:** The SQLite file `ticks.sqlite` with the tick timings of the host, for status and review. It is off
  by default; the setting `log.tick_history` or the runner option `--metrics-db` turns it on.
  See [the operator](handbook/01-operator.md#s1-4).

<a id="trust-anchor"></a>
- **Trust anchor:** A public key and pin file inside a host distribution. `trusted_test_public.pem` is the host policy
  key and `trusted_fixture_public.pem` the package key, despite their names.
  See [verify a release download](cookbook/verify-a-release.md).

## Terms

This page is the glossary. Other pages link to its entries by anchor, for example `glossary.md#profile`.

## See also

- [Documentation index](README.md) — all pages by section.
- [What Crucible Station is](01-what-is-station.md) — the terms in context.
- [Architecture](03-architecture.md) — how package, host and trust fit together.
