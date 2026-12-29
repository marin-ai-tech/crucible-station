# What Crucible Station is

Crucible Station is a round-based station simulation for the Crucible server. A crew of players takes jobs on a
space station and works through access control, power, atmosphere, medicine, cargo, security and other systems
until the evacuation shuttle takes them home. Station 0.88.0 is a complete game server: a signed plugin package, two
prebuilt Linux hosts that can load it, a command that runs the server, and the reviewed source. This page gives the
scope in numbers, says what Station is not, and lists what is public and what is not. If you want to know how the game
plays, read [The game](game/README.md) first.

## On this page

- [Station in one paragraph](#station-in-one-paragraph) — the parts and how they fit.
- [Scope in numbers](#scope-in-numbers) — maps, profiles, presets, modules and scenarios.
- [What a player sees](#what-a-player-sees) — a round from the lobby to the results.
- [What Station is not](#what-station-is-not) — the limits of this release.
- [What is public and what is not](#what-is-public-and-what-is-not) — what you can download and what stays private.
- [Terms](#terms)
- [See also](#see-also)

## Station in one paragraph

An operator installs the signed Station package into a store on a Linux host. The package carries data: two main
station maps, five small supporting maps, an arena layout, two prototype documents, a short preset document and a
panel for the Crucible administrator console. It also carries a very small native library. The host checks the
signatures, loads the data and runs the game rules itself, in its own modules. The `station-server` command installs the
package and keeps the server running, one round after another. Players connect with the official Space Station 14
launcher. The release does not include a client; a script in the host directory builds the client archive that the
launcher needs from the official Space Station 14 repository.

## Scope in numbers

| What | Count in 0.88.0 |
| --- | --- |
| Main station maps | 2: Grand (3,459 entities) and Classic (118 entities) |
| Supporting maps | 5: evacuation shuttle, freight carrier, trading station, salvage derelict, xenoborg mothership |
| Arena layout | 1, for the Deathmatch profile |
| Profiles you can start | 18; `shift` is the ordinary game |
| Antagonist modes in the shift | 6, chosen at random, by name or not at all |
| Round presets in the package | 23: 14 selected by profiles, 9 that run only in the scenario harness |
| Host modules the package requires | 22 |
| Prototype kinds | 47 in each of the two prototype documents |
| Roles (jobs) | 25 |
| Departments | 10 |
| Radio channels | 7 |
| Accepted scenarios | 74, with 599 checked outcomes; the runner also accepts the `L-69-blocked` variant, 75 IDs in all |

Grand is the main station. Its layout is split into nine sectors: command, security, engineering, medical, science,
cargo, service, civilian and silicon. Sixteen of the 18 profiles use the Grand map. The `dynamic` profile is the only
one that uses the compact Classic map, and `arena` uses the arena layout.

The 74 accepted scenarios are server regression checks. Several of them describe a full feature in the title, while
the accepted scenario covers a narrower slice, such as one site, one recipe or one cocktail. Read them as "the
accepted scenario covers this", not as full parity with any other game. The [scenario reference](reference/scenarios.md)
lists all of them and the ones not included in this release.

The ordinary shift was also run with 30 automated network players on the build host, a machine with four processor
cores. No connection was lost, the average tick took 5 to 6 ms of the 33 ms available, and the server used about 65 MB
of memory. Around 100 ticks were skipped while each round was prepared. That is one run under those conditions, not a
promise for other machines.

## What a player sees

A player joins the lobby, picks a job and spawns on the station with a uniform, a headset and an ID card. The job
decides which doors open, which radio channels work and which objectives the character has. The character window shows
the role and its objectives.

![A character window for a Passenger with the objective "Emergency inspection", over a corridor with an airlock, a chair, a wrench and an extinguisher cabinet.](assets/station-roles-briefing-playtest.png)

*Early Crucible Station playtest on a small test map, shown in the Space Station 14 client. Game art and interface ©
Space Station 14 contributors and the original authors listed in the client's resource metadata (including tgstation,
vgstation13 and CEV-Eris contributors), licensed CC BY-SA 3.0. This screenshot is licensed CC BY-SA 3.0.*

*Captured in November 2026 on an early test map, not on the Grand map and not with the 0.88.0 package. See
[image credits](IMAGE-CREDITS.md).*

During the round the crew keeps the station running: power, air, medicine, food, cargo and security. The server may add
an antagonist mode, such as a thief, a revolution or a zombie outbreak. The round ends with the evacuation shuttle or
with the mode's own end, and the client shows the results. Then the next lobby opens.
The [mechanics overview](mechanics/README.md) lists each system and the profiles that turn it on.

## What Station is not

- **Not a game client.** The release has no client and no client assets. Players use the official launcher, or another
  compatible client. The host serves players over a Robust-compatible network protocol, the protocol family of
  Space Station 14 clients.
- **Not a sandbox for untrusted code.** The native library runs with the privileges of the host. A signature shows who
  approved the package bytes. It does not isolate the code.
- **Not a scripting plugin.** All Station game rules run in the host. The native library only answers a tick callback
  and returns the preset document. New behaviour needs a rebuilt host.
- **Not a stable interface.** The native ABI is version 1 and is marked as a proposed experiment with no stability
  guarantee. It is still under review.
- **Not multi-platform.** The package and the hosts are for Linux x86-64 and Crucible Core 0.3.0 up to, but not
  including, 0.4.0.
- **Not a campaign.** The `campaign` host variant adds a test campaign extension. It does not carry Station state from
  one round to the next.
- **Not open to rebuilt hosts.** The signed host policy pins the exact shipped `crucible-server` executable. A host you
  build yourself is refused by that policy, and the tool that signs host policies is not public.
- **Not open to re-signed packages.** The shipped runner pins the release package key and the released `station.so`
  in `trusted_fixture_anchor.json`. A package you sign with your own key installs into your own store, but the
  runner refuses to serve it. See [Extending Station](extending/README.md#what-you-cannot-do-with-the-public-tree).

## What is public and what is not

| Public in 0.88.0 | Not public |
| --- | --- |
| The signed package `station-0.88.0.tar` | The package and host policy signing keys |
| The `standard` and `campaign` host distributions | The tool that signs host policies |
| The plugin source export in `plugin-source/` | The tool that binds a host to a package |
| The host source export in `host-source/` | The generator of the Grand map |
| The two public keys in `keys/` | The game client |
| The operator guide, package reference and release procedure | The rights approval records |

Some features of the project's internal build are not part of this release. They include language-model crew seats,
further presets and eleven scenarios that are still open. Source files for the crew seats appear in the host export,
but they are compiled out of both public hosts.

The code is available under `MIT OR Apache-2.0`. The two prototype documents contain selected Space Station 14 records
that stay under the MIT license. See the [third-party notices](../THIRD_PARTY_NOTICES.md).

## Terms

- [Package](glossary.md#package), [payload](glossary.md#payload) and [manifest](glossary.md#manifest)
- [Host](glossary.md#host) and [host policy](glossary.md#host-policy)
- [Profile](glossary.md#profile) and [preset](glossary.md#preset)
- [Grand](glossary.md#grand), [Classic](glossary.md#classic) and [supporting grid](glossary.md#supporting-grid)
- [Module](glossary.md#module)
- [Acceptance scenario](glossary.md#acceptance-scenario)

## See also

- [The game](game/README.md) — the same station from a player's point of view.
- [Quickstart](02-quickstart.md) — run your first round.
- [Host a server](host-a-server.md) — open the game to others.
- [Architecture](03-architecture.md) — how the package and the host fit together.
- [Rounds and profiles](mechanics/rounds-and-profiles.md) — the 18 profiles in detail.
- [Package reference](reference/package.md) — every file in the package.
