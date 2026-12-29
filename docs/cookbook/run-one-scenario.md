# Run one acceptance scenario and read its evidence

The shipped runner can start one of the 74 acceptance scenarios against the installed package. The scenario runs in
the host without clients and writes its actions and checks into an evidence directory. This recipe runs B-07,
"department doors only", alone and then among all sites of the shift.

## On this page

- [Goal](#goal)
- [Before you start](#before-you-start)
- [Steps](#steps)
- [Check the result](#check-the-result)
- [What can go wrong](#what-can-go-wrong)
- [Terms](#terms)
- [See also](#see-also)

## Goal

The runner prints `signed-station-case-observed: B-07`, and the evidence directory holds the checked outcomes.

**Status:** both runs below were done from an unpacked host archive of a development build of 0.88.0, on the build
host. All 74 scenarios passed there too.

## Before you start

- The released package installed into a store with the released key ([Install the
  package](install-the-package.md)).
- About 2.5 minutes for B-07. The time budgets of the other scenarios are between 15 and 240 seconds.

## Steps

1. Create an empty evidence directory:

   ```bash
   mkdir -m 0700 evidence-b07
   ```

2. Run the scenario from the host directory:

   ```bash
   python3 -I tools/plugin-signed-callback-lab/runner.py \
     --crucible-tick-host --installed-store store \
     --station-case B-07 evidence-b07 \
     ./crucible-server ./host-policy.json ./host-policy.sig
   ```

   B-07 has a time budget of 140 seconds in the runner.

3. Read the evidence:

   ```bash
   cat evidence-b07/config.json
   cat evidence-b07/observations.jsonl
   ```

4. Optional: run the same scenario inside the shift, where the sites of all departments are in the round. Use a new
   evidence directory and add `--shift-sites`:

   ```bash
   mkdir -m 0700 evidence-b07-shift
   python3 -I tools/plugin-signed-callback-lab/runner.py \
     --crucible-tick-host --installed-store store \
     --station-case B-07 evidence-b07-shift --shift-sites \
     ./crucible-server ./host-policy.json ./host-policy.sig
   ```

   The flag works for scenarios on the `StationGrand` preset. The
   [scenarios reference](../reference/scenarios.md#joint-checks-of-the-shift) names the four that do not fit and two
   joint checks, `shift` and `shift-modes`.

## Check the result

- The runner exits with 0 and prints `signed-preset-registered: StationGrand` and
  `signed-station-case-observed: B-07`. The preset line is the runner's own label. For H-52, K-61 and K-62 it
  also prints `StationGrand`, although the host runs those three on `StationGrandGreenshift`.
- `config.json` names the preset and the map SHA-256 (`13716db0325912c226a030196c92383a4cc4f824a0d453a7a3c5fc64bec1bb1c`
  for the released Grand map).
- Every line in `observations.jsonl` has `expected` equal to `actual`.

## What can go wrong

| Message | Cause |
| --- | --- |
| `unsupported installed Station case` | The ID is not one of the accepted IDs. IDs are case-sensitive, for example `B-07` |
| `installed Station did not complete B-07` | The scenario failed or ran out of time. Host diagnostics follow if there are any |
| `run either the Station listener or an isolated canonical case` | You also passed `--serve-grand` |
| `shift sites apply to an installed Station case` | `--shift-sites` without `--station-case` |
| `<preset> scenarios have no shift sites` | The scenario runs on another preset than `StationGrand` |
| `profiles, lobby duration, round duration and metrics require the signed Station listener` | You passed `--profiles`, `--metrics-db` or a duration |
| A Python error about the evidence path | The directory does not exist; create it first |
| A failure about an existing file | The directory already holds evidence. Use a new, empty directory |

Scenarios can pin data. B-07 compares the Grand map hash with a fixed value, so it fails on a changed map.

## Terms

- [Acceptance scenario](../glossary.md#acceptance-scenario) — one scripted, checked mechanic.
- [Evidence directory](../glossary.md#evidence-directory) — where a scenario writes its records.

## See also

- [Scenarios](../extending/scenarios.md) — the harness and the evidence files.
- [Scenarios reference](../reference/scenarios.md) — all scenario IDs.
- [Crew and access mechanics](../mechanics/crew-and-access.md) — what B-07 covers.
