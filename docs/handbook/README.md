# The Station handbook

Read this handbook from start to finish, or open the chapter for your role. It follows Lantern Hall, a small
fictional team that runs a Crucible Station 0.88.1 server for its players, changes the station's data and works on
the host. Each chapter is one person's track through the same release.

## On this page

- [The team](#the-team) — meet the people in the examples.
- [Chapters](#chapters) — choose a chapter.
- [Tracks by role](#tracks-by-role) — find the sections for your work.
- [Before you start](#before-you-start) — what every role needs.
- [What an outside team can and cannot do](#what-an-outside-team-can-and-cannot-do) — the current limits.
- [Terms](#terms)
- [See also](#see-also)

## The team

These four people carry the work through the chapters. Their roles stay the same in every example.

| Person | Role | Main work |
| --- | --- | --- |
| Nora | Operator | Verifies and installs the release, runs the server, recovers rounds, updates the server, uses the admin console |
| Leo | Content designer | Changes prototypes, presets, slot sets, maps and the admin panel, within the budgets |
| Iris | Plugin developer | Reads and builds the host source, adds modules and scenarios, works with the native ABI |
| Owen | Release maintainer | Builds and signs packages, prepares the rights approval, assembles and publishes releases |

Lantern Hall is not the Station maintainer. It uses the public release like any outside team, so its chapters show
the real limits. Owen's chapter describes the maintainer's procedure as the maintainer documents it. Lantern Hall can
follow it with its own keys for its own builds, but it cannot sign official Station releases.

## Chapters

- [1. The operator](01-operator.md) — Nora. Install, run, modes, recovery, update and rollback, admin console.
- [2. The content designer](02-content-designer.md) — Leo. Prototypes, presets, slot sets, maps and the panel.
- [3. The plugin developer](03-plugin-developer.md) — Iris. Host source, modules, scenarios and the native ABI.
- [4. The release maintainer](04-release-maintainer.md) — Owen. Build, rights approval, signing and publication.

## Tracks by role

Start with [What Crucible Station is](../01-what-is-station.md) and [Architecture](../03-architecture.md), then use
the sections for your role.

### Operator (Nora)

- [Chapter 1](01-operator.md), all sections
- [2.1 What is data in Station](02-content-designer.md#s2-1)
- [4.4 Acceptance of the signed bytes](04-release-maintainer.md#s4-4)

### Content designer (Leo)

- [Chapter 2](02-content-designer.md), all sections
- [1.3 Run the server and choose a mode](01-operator.md#s1-3)
- [3.6 Limits for outside developers](03-plugin-developer.md#s3-6)
- [4.2 Build the package with a rights approval](04-release-maintainer.md#s4-2)

### Plugin developer (Iris)

- [Chapter 3](03-plugin-developer.md), all sections
- [2.1 What is data in Station](02-content-designer.md#s2-1)
- [2.4 Presets and the 4 KiB budget](02-content-designer.md#s2-4)
- [4.3 Build the hosts reproducibly](04-release-maintainer.md#s4-3)

### Release maintainer (Owen)

- [Chapter 4](04-release-maintainer.md), all sections
- [1.2 Verify and install](01-operator.md#s1-2)
- [1.6 Update and roll back](01-operator.md#s1-6)
- [3.3 Build the host](03-plugin-developer.md#s3-3)

## Before you start

- A Linux x86-64 machine with glibc 2.35 or newer, Python 3.12 and OpenSSL 3 with Ed25519 support.
- The five assets of the release, verified as in the [quickstart](../02-quickstart.md).
- For the operator: compatible game clients, obtained separately, and for the console a Crucible Core 0.3.x
  administrator release.
- For the content designer and the plugin developer: a C11 compiler for the package build, and the Rust toolchain
  pinned in `host-source/backend/rust-toolchain.toml` for a host build.
- For anyone who builds a package: an Ed25519 key of your own, kept outside the source tree.

## What an outside team can and cannot do

| You can | You cannot, with the public files alone |
| --- | --- |
| Verify, install and run the signed package on the shipped hosts | Sign a package with the release key: the maintainer holds it |
| Read and build the plugin source and the host source | Run a rebuilt host through the signed runner: the shipped host policy pins the shipped executable |
| Edit prototypes, presets, maps and the panel, and build a package signed with your own key | Sign a host policy for your own host: that tool is not public |
| Add modules, mechanics and scenarios in the host source | Bind a host to a package: that tool is not public either |
| Inspect a package with `inspect_package.py` | Run `cargo test` on the host export: tests are removed from it |

Two consequences follow. Game rules run in the host, so new behaviour always means a new host. And any changed data
means a package signed with your own key, which the shipped runner refuses: its `trusted_fixture_anchor.json` pins
the release package key and the released `station.so`. See
[what you cannot reproduce with the public tree](../extending/build-sign-install.md#what-you-cannot-reproduce-with-the-public-tree).

## Terms

The [glossary](../glossary.md) defines package, host, host policy, profile, preset and the other terms used here.

## See also

- [Quickstart](../02-quickstart.md) — run your first round before you read a chapter.
- [Host a server](../host-a-server.md) — the complete guide to running a server for players.
- [Extending overview](../extending/README.md) — the same limits, change by change.
- [Cookbook](../cookbook/README.md) — short recipes for each role.
