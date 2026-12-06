# Science

This page covers research, xenoarchaeology and anomaly containment. All three exist in the public host source
as small, original Grand sites with their own items. All three run on the `StationGrand` preset, but only their
acceptance scenarios select them. No runner profile turns on a science site in 0.87.0.

## On this page

- [Research](#research)
- [Xenoarchaeology](#xenoarchaeology)
- [Anomaly](#anomaly)
- [Terms](#terms)
- [See also](#see-also)

## Research

**What players do.** A player spends research points at the calibration workbench to unlock a technology. A
new recipe then appears at the lathe, and the player fabricates it.

**Rules that matter.**

- The technology is `CrucibleSurfaceCalibration`. It costs 2 points, and the site starts with a budget of 2.
- It unlocks the recipe `CrucibleCalibrationTile`: 100 Steel, 30 ticks. The recipe names the technology in its
  `unlockPolicy` field.

**Configuration.** `craftingRecipe` `CrucibleCalibrationTile` in
[`grand-prototypes.yml`](../../plugin-source/content/station-plugin/package/grand-prototypes.yml). The budget and
cost are constants in the host source, not package data.

**Profiles.** Scenario only.

**Tested by.** I-53.

## Xenoarchaeology

**What players do.** A player triggers a resonance plate artifact with a pulse probe and analyses it at a powered
analysis station.

**Rules that matter.** The artifact needs 12 ticks to settle after activation. The analysis station has its own
power feeder. The player works within 2.0. The analysis reports a fixed result for this one artifact.

**Profiles.** Scenario only.

**Tested by.** I-54 (artifact trigger and analysis).

## Anomaly

**What players do.** Players keep an anomaly, the phase knot, contained in a vessel with an active emitter and a
powered generator. If containment fails, the knot escapes and a supercritical alert goes out.

**Rules that matter.**

- The site samples the anomaly every 10 ticks.
- Load starts at 3. At 15 the anomaly is critical and escapes.
- Physical containment (the vessel) and powered containment (emitter and generator) are separate.

**Profiles.** Scenario only.

**Tested by.** I-55 (anomaly containment).

## Terms

- [Preset](../glossary.md#preset) — the round definition a profile or scenario selects.
- [Acceptance scenario](../glossary.md#acceptance-scenario) — a scripted server run with an ID such as I-53.
- [Host](../glossary.md#host) — the server program that runs the game rules.

## See also

- [Mechanics map](README.md)
- [Engineering and power](engineering-and-power.md#fabrication)
- [Scenario reference](../reference/scenarios.md)
