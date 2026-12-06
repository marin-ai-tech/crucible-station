# Cookbook

Each recipe here does one task with Station 0.87.0: a goal, what you need first, the exact commands, how to check the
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
  `crucible-station-host-standard-0.87.0-linux-x86_64/`.
- Run builder commands from `plugin-source/`.
- `$HOME/station` is an example root. Use private directories owned by the account that runs the server.
- **Status** notes say what was not tried. A recipe that changes data builds and installs with your own key; the
  shipped runner does not serve such a package as shipped. See
  [Build, sign and install](../extending/build-sign-install.md#what-you-cannot-reproduce-with-the-public-tree).

## Operator recipes

| Recipe | Task | Status |
| --- | --- | --- |
| [Verify a release download](verify-a-release.md) | Check checksums, fingerprints, signatures and anchors | Commands from the release README |
| [Install the package](install-the-package.md) | Create a store and install with 22 modules | Commands from the operator guide |
| [Run a session](run-a-session.md) | Start Greenshift, pick another profile, shorten lobby and round | Commands from the operator guide and the runner |
| [Keep session data](keep-session-data.md) | Keep player profiles and tick history | Commands from the operator guide |
| [Recover a round](recover-a-round.md) | Record a witness and restore a round | Sequence assembled from sources, not run as written |
| [Update and roll back](update-and-roll-back.md) | Stage, select and roll back a version | From the installer source and the operator guide |
| [Attach the admin console](attach-the-admin-console.md) | Run the Core administrator against Station | From the operator guide |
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
- **Read round results from a file.** The runner prints only whether the round finished
  (`signed-station-round-finished: summary` or `evacuation`); the details appear in the client. See
  [Run a session](run-a-session.md#check-the-result).
- **Check that edited data loads, without running it.** Profile checks run only when the host starts, which needs a
  runner that accepts your package. The failure messages are listed in
  [Data and prototypes](../extending/data-and-prototypes.md#ids-the-host-requires).

## Terms

- [Profile](../glossary.md#profile) — a runner name for one preset on one map.
- [Store](../glossary.md#store) — the private directory with installed versions.
- [Approval record](../glossary.md#approval-record) — the rights record for a release build.

## See also

- [Worked examples](../examples/README.md) — several recipes combined into one run.
- [Handbook](../handbook/README.md) — the same tasks as role tracks.
- [Runner and installer options](../reference/runner-cli.md) — every flag in one place.
