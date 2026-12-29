# Cookbook

Each recipe here does one task with Station 0.88.1: a goal, what you need first, the exact commands, how to check the
result and what can go wrong. The recipes are grouped by the role that usually does the task. Every command comes
from the release's tools and guides. Where a recipe was not run as written, it says so at the top.

## On this page

- [How to read a recipe](#how-to-read-a-recipe)
- [Operator recipes](#operator-recipes)
- [Content designer recipes](#content-designer-recipes)
- [Plugin developer recipes](#plugin-developer-recipes)
- [Release maintainer recipes](#release-maintainer-recipes)
- [Not in the cookbook](#not-in-the-cookbook)
- [Terms](#terms)
- [See also](#see-also)

## How to read a recipe

- Run host-side commands from the extracted host directory, for example
  `crucible-station-host-standard-0.88.1-linux-x86_64/`.
- With the default settings, `station-server` keeps the package store in `store/` and the player data in `data/`
  inside that directory. The recipes use these paths. Files of the test bench go to a separate directory `bench/`.
- To run a server for players, use `station-server`. The runner with `--serve-grand` is a
  [test bench](../glossary.md#test-bench) and stops after 300 seconds; only the recipes that need it use it.
- Run builder commands from `plugin-source/`.
- `$HOME/station` is an example root. Use private directories owned by the account that runs the server.
- **Status** notes say what was not tried. A recipe that changes data builds and installs with your own key; the
  shipped runner does not serve such a package as shipped. See
  [Build, sign and install](../extending/build-sign-install.md#what-you-cannot-reproduce-with-the-public-tree).

## Operator recipes

| Recipe | Task | Status |
| --- | --- | --- |
| [Verify a release download](verify-a-release.md) | Check checksums, fingerprints, signatures and anchors | Commands from the release README |
| [Install the package](install-the-package.md) | Create the settings file and install the package into a store | Run on a development build, with the same release on both sides |
| [Run a session](run-a-session.md) | Start the shift, pick another mode, shorten lobby and round | From the `station-server` and runner sources |
| [Keep session data](keep-session-data.md) | Keep player profiles and tick history | From the `station-server` and runner sources |
| [Recover a round](recover-a-round.md) | Record a witness and restore a round | Run on a development build with two automated clients |
| [Update and roll back](update-and-roll-back.md) | Move to a new release and back to the old one | Run on a development build, with the same release on both sides |
| [Attach the admin console](attach-the-admin-console.md) | Run the Core administrator against the test bench | From the operator guide |
| [Choose a host variant](choose-a-host-variant.md) | Standard or campaign | From the changelog and `host-build.json` |
| [Inspect a package](inspect-a-package.md) | Check a package without installing it | From the inspector source |

## Content designer recipes

| Recipe | Task | Status |
| --- | --- | --- |
| [Change slot limits](change-slot-limits.md) | Raise the Greenshift player limit, add a role slot | Build path from sources; play not tried |
| [Change a role's kit or access](change-a-role-kit-or-access.md) | Change equipment or access tags | Build path from sources; play not tried |
| [Adjust evacuation timing](adjust-evacuation-timing.md) | Change `evacuationTicks` inside the 4 KiB budget | Build path from sources; play not tried |
| [Edit the admin panel](edit-the-admin-panel.md) | Reword the panel, add the package hash | Build path from sources; console display not tried |

## Plugin developer recipes

| Recipe | Task | Status |
| --- | --- | --- |
| [Rebuild the host](rebuild-the-host.md) | Build both variants and print compatibility values | Commands from the host README and the operator guide |
| [Run one scenario](run-one-scenario.md) | Run B-07 and read its evidence | Not tried from a public download |
| [Build a development package](build-a-development-package.md) | Build and sign with a disposable key | From the builder source and `PLUGIN.md` |

## Release maintainer recipes

| Recipe | Task | Status |
| --- | --- | --- |
| [Prepare an approval record](prepare-an-approval-record.md) | Write the rights record for a release build | From the builder source and `PLUGIN.md` |
| [Build a development package](build-a-development-package.md) | Produce the receipt the record is built from | From the builder source |
| [Verify a release download](verify-a-release.md) | Confirm published assets after a release | Commands from the release README |

## Not in the cookbook

These tasks are not recipes, because the public release does not support them or the facts are too thin:

- **Sign a host policy or bind a host to a package.** The tools are not public.
- **Add a profile, a map file or a scenario.** These need runner and host changes and a signed host policy. See
  [Extending Station](../extending/README.md).
- **Change game rules.** Rules run in the host.
- **Read round results from a file.** The test bench prints only whether the round finished
  (`signed-station-round-finished: summary` or `evacuation`); the details appear in the client. See
  [Run a session](run-a-session.md#the-test-bench).
- **Check that edited data loads, without running it.** Profile checks run only when the host starts, which needs a
  runner that accepts your package. The failure messages are listed in
  [Data and prototypes](../extending/data-and-prototypes.md#ids-the-host-requires).

## Terms

- [Profile](../glossary.md#profile) — a mode name for one preset on one map.
- [Store](../glossary.md#store) — the private directory with installed versions.
- [Approval record](../glossary.md#approval-record) — the rights record for a release build.

## See also

- [Host a server](../host-a-server.md) — settings, launcher, network and system service in one guide.
- [Worked examples](../examples/README.md) — several recipes combined into one run.
- [Handbook](../handbook/README.md) — the same tasks as role tracks.
- [Runner and installer options](../reference/runner-cli.md) — every flag in one place.
