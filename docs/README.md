# Crucible Station documentation

Start here if you want to run Crucible Station 0.87.0, change its data or work on the host that runs it.
The quickstart gets a round running. The handbook follows a small team through each role. The mechanics,
extending and reference pages explain one part each, and the trust pages say what the signatures cover and
where the current limits are.

| Roles and objectives | End of round | Crafting |
| --- | --- | --- |
| [![A character window for a Passenger with the objective "Emergency inspection".](assets/station-roles-briefing-playtest.png)](assets/station-roles-briefing-playtest.png) | [![The Round End Summary window for a station evacuation.](assets/station-rounds-playtest.png)](assets/station-rounds-playtest.png) | [![The autolathe window with a screwdriver recipe and the build queue.](assets/station-crafting-playtest.png)](assets/station-crafting-playtest.png) |

*Early playtests on a small test map, shown in the Space Station 14 client. Game art and interface under
CC BY-SA 3.0; see [image credits](IMAGE-CREDITS.md).*

## 🚀 Start here

These pages help you understand Station and run your first round.

- [What Crucible Station is](01-what-is-station.md) — scope in numbers, what it is not, what is public.
- [Quickstart](02-quickstart.md) — verify the download, install the package, run Greenshift and connect clients.
- [Architecture](03-architecture.md) — the package, the host, signed loading and where the game rules run.
- [Glossary](glossary.md) — check a term while you read.

## 🧭 Handbook

The handbook follows a four-person team. Each chapter is one role's track.

- [Handbook overview](handbook/README.md) — the team, the chapters and the tracks by role.
- [1. The operator](handbook/01-operator.md) — install, profiles, recovery, update and rollback, admin console.
- [2. The content designer](handbook/02-content-designer.md) — prototypes, presets, slot sets, maps and the panel.
- [3. The plugin developer](handbook/03-plugin-developer.md) — host source, modules, scenarios and the native ABI.
- [4. The release maintainer](handbook/04-release-maintainer.md) — build, rights approval, signing and publication.

## ⚙️ Mechanics

What players see and do, which code runs it and which profiles turn it on.

- [Mechanics overview](mechanics/README.md) — the map of mechanics by department.
- [Crew and access](mechanics/crew-and-access.md) — lobby, jobs, inventory, doors, ID console, wiring.
- [Engineering and power](mechanics/engineering-and-power.md) — power grid, cables, engines and lighting.
- [Atmosphere and hazards](mechanics/atmosphere-and-hazards.md) — pressure, breaches, fire, gas alarms.
- [Medical and chemistry](mechanics/medical-and-chemistry.md) — treatment, cryo, cloning, chemistry, toxins.
- [Service](mechanics/service.md) — hydroponics, kitchen, bar, janitor and disposal.
- [Cargo and salvage](mechanics/cargo-and-salvage.md) — orders, trade, bounties, freight, salvage, mail.
- [Security](mechanics/security.md) — brig, records, forensics, armory, mindshield, alert levels.
- [Science](mechanics/science.md) — research, artifacts and anomalies.
- [Comms](mechanics/comms.md) — radio channels, announcements and PDAs.
- [Rounds and profiles](mechanics/rounds-and-profiles.md) — the 17 profiles, presets, evacuation and results.
- [Antagonists and modes](mechanics/antagonists-and-modes.md) — revolution, zombie, wizard, Dynamic, Deathmatch and more.

## 🧩 Extending

What you can change with data, what needs code, and what the signatures allow.

- [Extending overview](extending/README.md) — data versus code, and the trust constraints.
- [Data and prototypes](extending/data-and-prototypes.md) — the 47 prototype kinds and the IDs the host requires.
- [Presets and profiles](extending/presets-and-profiles.md) — preset fields, the 4 KiB budget, new profiles.
- [Maps](extending/maps.md) — map files, size limits and hashes.
- [Admin panel](extending/admin-panel.md) — the `admin.panel.v1` schema and its limits.
- [Native ABI](extending/native-abi.md) — `lab_abi.h` version 1, `station.c` and capabilities.
- [Host modules](extending/host-modules.md) — modules, the manifest require list and `launch_station`.
- [Scenarios](extending/scenarios.md) — the scenario harness and evidence directories.
- [Build, sign and install](extending/build-sign-install.md) — the builder, development mode and your own key.

## 🍳 Cookbook

Short recipes for one task each.

- [Cookbook](cookbook/README.md) — the recipe index by role.
- Operate: [verify a release](cookbook/verify-a-release.md), [install the package](cookbook/install-the-package.md),
  [run a session](cookbook/run-a-session.md), [keep session data](cookbook/keep-session-data.md),
  [recover a round](cookbook/recover-a-round.md), [update and roll back](cookbook/update-and-roll-back.md),
  [attach the admin console](cookbook/attach-the-admin-console.md),
  [choose a host variant](cookbook/choose-a-host-variant.md), [inspect a package](cookbook/inspect-a-package.md).
- Change data: [slot limits](cookbook/change-slot-limits.md),
  [a role's kit or access](cookbook/change-a-role-kit-or-access.md),
  [evacuation timing](cookbook/adjust-evacuation-timing.md), [the admin panel](cookbook/edit-the-admin-panel.md).
- Build and release: [rebuild the host](cookbook/rebuild-the-host.md),
  [run one scenario](cookbook/run-one-scenario.md),
  [build a development package](cookbook/build-a-development-package.md),
  [prepare an approval record](cookbook/prepare-an-approval-record.md).

## 💡 Worked examples

Complete runs that combine several recipes.

- [Worked examples](examples/README.md) — the list of examples.
- [A first field session](examples/first-field-session.md) — a two-client Greenshift session with recovery.
- [Custom Greenshift limits](examples/custom-greenshift-limits.md) — a data change, a development build and an install.

## 📖 Reference and glossary

Tables to look things up in.

- [Package](reference/package.md) — payload files, manifest fields and compatibility values.
- [Profiles and presets](reference/profiles-and-presets.md) — all 23 presets and the 17 profiles.
- [Modules](reference/modules.md) — the 22 package modules.
- [Scenarios](reference/scenarios.md) — the 74 accepted scenario IDs and the ones not included.
- [Runner and installer options](reference/runner-cli.md) — flags of the runner and the installer.
- [Limits](reference/limits.md) — sizes, budgets and fixed lists.
- [Glossary](glossary.md) — terms from A to Z.

## 🛡️ Trust and limits

What a signature proves, what it does not, and what you cannot do with the public files alone.

- [Architecture: signed loading](03-architecture.md#signed-loading) — how the package and the host are checked.
- [Extending: trust constraints](extending/README.md#the-trust-constraints) — why the shipped runner serves only the release package and the shipped host.
- [Limits](reference/limits.md) — size budgets, fixed file sets and platform limits.
- [Operator guide](../plugin-source/docs/operator-guide.md) — the guide shipped with the plugin source.
- [Public keys](../keys/) — the package key and the host policy key.
- [Third-party notices](../THIRD_PARTY_NOTICES.md) — licenses of the code and data.
- [Image credits](IMAGE-CREDITS.md) — licenses of the screenshots in these pages.

The native Station library runs with the privileges of the host. A signature shows which signer approved the package
bytes; it does not isolate the code. Install only packages whose signer you trust.
