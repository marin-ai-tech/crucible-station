# Adjust evacuation timing for a preset

Each preset sets `evacuationTicks`. Most presets use 1800; `StationGrand` uses 5400 and `StationDynamic` 900. Presets
live in a document compiled into `station.so` with a 4,096-byte budget, of which 39 bytes are free. This recipe changes
the Greenshift evacuation time and keeps the file inside the budget.

## On this page

- [Goal](#goal)
- [Before you start](#before-you-start)
- [Steps](#steps)
- [Check the result](#check-the-result)
- [What can go wrong](#what-can-go-wrong)
- [Terms](#terms)
- [See also](#see-also)

## Goal

A package in which `StationGrandGreenshift` has a different `evacuationTicks` and the preset file is at most 4,096
bytes.

**Status:** the edit and the build follow the sources. Running the result needs a runner that accepts your key and
your `station.so`; the shipped runner does not. Not tried.

## Before you start

- The `plugin-source/` tree and a disposable signing key.
- The value is in ticks. Its length in seconds depends on the host's tick rate, which the witness and scenario
  evidence record as `tick_rate`. At 30 ticks in a second, 1800 is one minute and 5400 is three minutes.
- Line endings must stay LF. Check with `file content/station-plugin/package/grand-preset.yml`; it must not report
  CRLF.

## Steps

1. Check the current size:

   ```bash
   wc -c content/station-plugin/package/grand-preset.yml
   ```

   0.88.1 prints `4057`.

2. In `content/station-plugin/package/grand-preset.yml`, change the Greenshift preset:

   ```yaml
   - type: roundPreset
     id: StationGrandGreenshift
     hub: station-roles
     rules: []
     evacuationTicks: 1800
     mapRoles: {slotSet: StationSignedGreenshiftCrew, fallback: Passenger}
   ```

   For example, set `evacuationTicks: 2400`. Same length, no change in size.

3. If you need more room, remove the comment line inside `StationGrandExtended` and the blank line before it. That
   frees 75 bytes.

4. Check the size again. It must be 4096 or less.

5. Build a development package with a new version.

## Check the result

- `wc -c` prints 4096 or less.
- The build succeeds. The compile step checks the budget with `_Static_assert`.
- `payload/lib/station.so` in your archive differs from the released one, because the presets are compiled into it.

## What can go wrong

- **`Station presets exceed the ABI buffer`.** The file is over 4,096 bytes. Shorten it.
- **The preset no longer registers.** Keep `id`, `hub` and the field names. The host stops with
  `signed package did not register <preset>` if the selected preset is missing.
- **`unapproved synthetic fixture` from the shipped runner.** It pins the released `station.so`. Any preset change
  changes the library.
- **Evacuation timing for `arena` or `xenoborgs`.** Their presets live in the prototype documents, not in
  `grand-preset.yml`. Edit them there; they do not use the 4 KiB budget.
- **Evacuation timing for the shift.** The `shift` profile uses `StationGrand`. The value there also says how long
  before the end of the round time the shuttle is called, and `mindshield`, `disposal`, `brig` and `guest-role` use the
  same preset.

## Terms

- [Preset](../glossary.md#preset) — a round definition.
- [Capability](../glossary.md#capability) — the round preset capability of the native library.
- [Round](../glossary.md#round) — one game from lobby to results.

## See also

- [Presets and profiles](../extending/presets-and-profiles.md) — the budget and the preset fields.
- [Native ABI](../extending/native-abi.md) — how the presets reach the host.
- [Rounds and profiles](../mechanics/rounds-and-profiles.md) — evacuation in a round.
