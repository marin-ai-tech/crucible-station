# Medical and chemistry

This page covers injuries, diagnosis, treatment, revival, cloning and medicine. Damage, the analyzer and item
treatment run in every round. The medical bay equipment for resuscitation, cloning and the crew monitor is
installed in the five StationGrand profiles. Chemistry is part of the ordinary shift. Cryogenics and the exposure clinic
are installed only by their acceptance scenarios.

## On this page

- [Damage model](#damage-model)
- [Diagnosis and wound care](#diagnosis-and-wound-care)
- [Chemistry](#chemistry)
- [Resuscitation](#resuscitation)
- [Cryogenics](#cryogenics)
- [Bleeding](#bleeding)
- [Cloning](#cloning)
- [Crew monitor](#crew-monitor)
- [Toxins and radiation](#toxins-and-radiation)
- [Terms](#terms)
- [See also](#see-also)

## Damage model

**Rules that matter.** The package defines 13 damage types: Blunt, Piercing, Slash, Cellular, Holy, Poison,
Asphyxiation, Heat, Cold, Shock, Radiation, Caustic and Bloodloss. It groups them in 4 damage groups and has 2
damage modifier sets. The server owns every damage change.

**Configuration.** `damageType`, `damageGroup` and `damageModifierSet` in
[`grand-prototypes.yml`](../../plugin-source/content/station-plugin/package/grand-prototypes.yml).

## Diagnosis and wound care

**What players do.** A medic scans a patient with a held medical analyzer, reads the result privately, and treats
brute and burn damage with a kit.

**Rules that matter.**

- The analyzer shows read-only diagnostics to the player who holds it. In zombie profiles it also reports a
  clinical status: clear, incubating or turned.
- Item treatment is on whenever a round preset is active, and it needs real player input.

**Profiles.** The analyzer and treatment run in all profiles. The scenario places its own supplies.

**Tested by.** E-27, on the `StationGrand` preset.

## Chemistry

**What players do.** A chemist dispenses and formulates a medicine, packs it into a metered syringe, and a medic
injects a patient with it.

**Rules that matter.**

- The medicine is `StationMedicalSolution`. The reaction takes 100 `StationMedicalBase` and 100
  `StationMedicalReagent` and makes 200 of the solution.
- The patient absorbs it through the `GrandMedicationMetabolism` profile: capacity 200, one digestion step every
  4 ticks with a portion of 200.
- Without real player input, the request cannot spend a dose.

**Configuration.** `substance`, `substanceReaction` and `metabolismProfile`. The package defines 18 substances
and 2 reactions.

**Profiles.** `shift`.

**Tested by.** E-28: two ordinary Grand roles make and give one metered dose.

## Resuscitation

**What players do.** A patient falls into a critical state. A medic gives epinephrine, uses a defibrillator, and
the player returns to the original body and assignment.

**Rules that matter.** The host places the epinephrine dose (`CrucibleEpinephrineDose`) and the field
defibrillator (`CrucibleFieldDefibrillator`) in the medical bay when the preset is `StationGrand` and either
prototype exists.

**Profiles.** StationGrand profiles.

**Tested by.** E-29.

## Cryogenics

**What players do.** A medic places a patient in a cryo chamber with Cryoxadone, and the patient heals under
stasis.

**Rules that matter.** The chamber has coolant, stasis and metered treatment. The scenario supplies the chamber's
placement in the medical bay; the Grand map does not place it.

**Profiles.** Scenario only.

**Tested by.** E-30.

## Bleeding

**What players do.** A patient bleeds. A medic stops it with gauze and replaces lost blood. The scenario title
also names a tourniquet and saline; the accepted run covers gauze and replenishment.

**Rules that matter.** Blood loss is the `Bloodloss` damage type. The scenario installs the blood profile for its
patient.

**Profiles.** Scenario only for the blood profile used in the run.

**Tested by.** E-31 (blood loss, gauze and replenishment).

## Cloning

**What players do.** A medic scans a body, starts a clone from the console, loads biomass, and the clone grows in
the pod.

**Rules that matter.** The workstation has a scanner, a console, a pod and a biomass pack in the pod's `biomass`
slot. A scan record stays valid for 300 ticks. Incubation takes 12 ticks.

**Profiles.** StationGrand profiles. The host installs it when the preset is `StationGrand` and the scanner
prototype exists.

**Tested by.** E-32.

## Crew monitor

**What players do.** A medic watches the live crew on the crew monitor and sends a paramedic to retrieve a
patient.

**Rules that matter.**

- The monitor lists only people who wear a uniform with the `StationCrewSensorUniform` component. In the kits of this
  version these are the Medical Intern and the Paramedic.
- The sensors are off at first. Each click of the wearer on the worn uniform selects the next setting: a pulse, the
  condition, the condition with the location, and off again.
- The reader needs an ID card with medical access and must be within 1.5 of the device, which needs power.

**Profiles.** StationGrand profiles.

**Tested by.** E-33.

## Toxins and radiation

**What players do.** Two patients are exposed in separate probes, one to a toxin and one to radiation. A medic
gives Dylovene for the toxin and Hyronalin for the radiation.

**Rules that matter.** The exposure probes act only within a short range of 0.20. Each probe matches one
medicine.

**Profiles.** Scenario only. The scenario installs the exposure clinic.

**Tested by.** E-34.

## Terms

- [Prototype](../glossary.md#prototype) — a data record in the package, such as a substance or a reaction.
- [Preset](../glossary.md#preset) — the round definition a profile or scenario selects.
- [Acceptance scenario](../glossary.md#acceptance-scenario) — a scripted server run with an ID such as E-27.

## See also

- [Mechanics map](README.md)
- [Service](service.md)
- [Antagonists and modes](antagonists-and-modes.md#zombie)
- [Scenario reference](../reference/scenarios.md)
