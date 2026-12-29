# Scenarios

Station 0.88.1 has 74 server scenarios. Each scenario starts the installed package in the host, drives
the world through a fixed script without network clients, checks the outcomes and writes evidence files. The
harness is part of the public host source, and the shipped runner can start one scenario at a time. This page
explains how the harness works, what the evidence looks like and what adding a scenario takes.

## On this page

- [What a scenario is](#what-a-scenario-is)
- [Running one scenario](#running-one-scenario)
- [Running in the shift](#running-in-the-shift)
- [Evidence files](#evidence-files)
- [Which preset a scenario uses](#which-preset-a-scenario-uses)
- [Where the harness lives](#where-the-harness-lives)
- [Adding a scenario](#adding-a-scenario)
- [Terms](#terms)
- [See also](#see-also)

## What a scenario is

A scenario is one scripted check of a player-visible mechanic, such as "HoP changes access at the ID console"
(B-08). Its ID has a letter for the area and a number, for example `B-08`. In public text we say "scenario"; the
code says "case".

- 74 scenario IDs are accepted in 0.88.1, from A-01 to M-85. The full list is in
  [Scenarios reference](../reference/scenarios.md).
- The runner also accepts `L-69-blocked`, a variant of L-69 with the same preset.
- It also accepts two joint checks, `shift` and `shift-modes`, which are not scenarios of one mechanic.
- All 74 scenarios passed on the 0.88.1 build, with 599 checked outcomes.

Many scenario titles name a full feature. The accepted scenario often covers a narrower authored slice: one fixture
site, one recipe or one cocktail. Read a scenario as "the accepted scenario covers …", not as full parity with
another game.

## Running one scenario

The runner option is `--station-case CASE EVIDENCE_DIR`. It needs the tick host, an installed store and an existing,
empty evidence directory:

```bash
mkdir -m 0700 evidence-b07
python3 -I tools/plugin-signed-callback-lab/runner.py \
  --crucible-tick-host --installed-store store \
  --station-case B-07 evidence-b07 \
  ./crucible-server ./host-policy.json ./host-policy.sig
```

You cannot combine `--station-case` with `--serve-grand`, `--profiles`, `--metrics-db` or the duration options.

Each scenario has a fixed time budget in the runner, from 15 seconds (the default) up to 240 seconds (L-68). The joint
check `shift` has 240 seconds and `shift-modes` 600.

On success the runner prints `signed-station-case-observed: B-07` and exits with 0. On failure it prints
`synthetic callback refused: installed Station did not complete B-07`, followed by host diagnostics if there are
any.

**Status:** the commands were run from an unpacked host archive of a development build of 0.88.0. See [Run one scenario](../cookbook/run-one-scenario.md).

## Running in the shift

A scenario normally switches on only its own systems. Add `--shift-sites` to run it among all sites of the `shift`
profile. This finds conflicts that a lone scenario cannot show, for example two sites on the same cell:

```bash
mkdir -m 0700 evidence-b07-shift
python3 -I tools/plugin-signed-callback-lab/runner.py \
  --crucible-tick-host --installed-store store \
  --station-case B-07 evidence-b07-shift --shift-sites \
  ./crucible-server ./host-policy.json ./host-policy.sig
```

The flag needs a scenario on the `StationGrand` preset. For another preset the host prints
`<preset> scenarios have no shift sites`. C-14, D-23, D-24 and H-50 use sites that are not in the shift, so the flag is
not for them.

The joint checks have no flag. `--station-case shift DIR` plays one round in seven departments up to the next lobby
and writes `shift.json`. `--station-case shift-modes DIR` plays one round for each antagonist mode. See
[Joint checks of the shift](../reference/scenarios.md#joint-checks-of-the-shift).

## Evidence files

Most scenarios write three files with "create new" semantics, so the directory must not already hold them:

| File | Content |
| --- | --- |
| `config.json` | One JSON object: scenario ID, preset, map SHA-256, map version and entity count, grid, tick rate, seed, round and the participants |
| `actions.jsonl` | One JSON object per action: `case`, `operation`, `tick`, `round`, `parameters` |
| `observations.jsonl` | One JSON object per check: `case`, `id`, `expected`, `actual`, `tick`, `actor`, `target`, `round`, `details` |

A scenario fails at the first check where `actual` differs from `expected`. Some scenarios use their own evidence
writer (files named `*_evidence.rs` or a directory next to the scenario file) and write other file names.

## Which preset a scenario uses

Most scenarios run `StationGrand` on the Grand map. These use another preset:

| Scenarios | Preset |
| --- | --- |
| C-15, C-16, C-17, C-18 | `StationGrandSingularity`, `StationGrandAme`, `StationGrandSolar`, `StationGrandPacman` |
| C-19 | `StationGrandExtended` |
| D-21, D-22 | `StationGrandBreachRecovery`, `StationGrandPlasmaLeak` |
| G-40, G-41 | `StationGrandCargo`, `StationGrandCargoFreight` |
| H-52, K-61, K-62 | `StationGrandGreenshift` |
| L-67, L-68 | `StationGrandRevolution`, `StationGrandZombieOutbreak` |
| L-69, L-69-blocked | `StationGrandEvacuation` |
| L-70, M-84 | `StationDynamic` on the Classic map |
| M-73, M-74, M-75, M-76, M-77, M-78 | changeling, thief, wizard, xenoborgs, dragon and revenant presets |
| M-85 | `StationArenaDeathmatch` on the arena layout |

No scenario runs `StationZombie`. The preset a scenario runs is set by the host (`plugin_tick_lab/linux.rs`); the
runner prints its own label, which for most scenarios is `StationGrand`. Nine presets are reachable only through
scenarios. See [Presets and profiles](presets-and-profiles.md#presets-you-can-reach-only-in-scenarios).

## Where the harness lives

Paths are under `host-source/backend/apps/server/`.

| Part | Path |
| --- | --- |
| Command dispatch: scenario ID to `StationCase` | `src/main.rs` (`--signed-station-case`) |
| The `StationCase` enum and the scenario runner | `src/bin/plugin_tick_lab/linux.rs` |
| One file per scenario, included with `#[path]` | `tests/station_cases/*.rs` |
| Shared fixtures | `tests/station_cases/grand_*_fixture.rs`, `map_witness.rs` |

The files under `tests/station_cases/` are compiled into `crucible-server` through `#[path]`. They are not Cargo
tests, so they are present in the host export even though `cargo test` is not supported there.

Some scenarios pin data. B-07, for example, compares the Grand map SHA-256 with a constant. A data change can make a
scenario fail even if the mechanic still works.

## Adding a scenario

1. Write the scenario file under `tests/station_cases/` and include it in `linux.rs`.
2. Add a `StationCase` variant and dispatch it in `linux.rs`.
3. Map the ID in `src/main.rs`.
4. Add the ID to the runner's list of supported scenarios, and to its time budget and preset tables if needed.
5. Rebuild the host.

You can build that host, but you cannot run it through the signed runner: the runner needs a host policy signed for
your executable, and the host policy signer is not public.

## Terms

- [Acceptance scenario](../glossary.md#acceptance-scenario) — one scripted, checked mechanic.
- [Evidence directory](../glossary.md#evidence-directory) — the directory a scenario writes its records into.
- [Preset](../glossary.md#preset) — the round definition a scenario runs.
- [Runner](../glossary.md#runner) — the script that starts the host for a scenario.

## See also

- [Scenarios reference](../reference/scenarios.md) — all 74 IDs and the 11 not included.
- [Run one scenario](../cookbook/run-one-scenario.md) — the recipe, marked as not tried.
- [Mechanics overview](../mechanics/README.md) — which scenario covers which mechanic.
- [Host modules](host-modules.md) — the code the scenarios exercise.
