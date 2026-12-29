# Service

This page covers the service department: hydroponics, the kitchen, butchery, the bar, janitorial work and
disposal. The greenhouse, kitchen route and bar are installed in the five StationGrand profiles. Spill cleaning
runs in every Grand profile. Disposal runs in `shift` and in its own `disposal` profile. Butchery is part of the ordinary
shift. Each site is a small authored slice with original items, not the full Space Station 14
service content.

## On this page

- [Hydroponics](#hydroponics)
- [Kitchen](#kitchen)
- [Butchery](#butchery)
- [Bar](#bar)
- [Janitorial](#janitorial)
- [Disposal](#disposal)
- [Terms](#terms)
- [See also](#see-also)

## Hydroponics

**What players do.** A botanist plants a seed in a tray, waters and feeds it, harvests the fruit and extracts
seeds. A prism charge makes the plant produce a mutated variant.

**Rules that matter.**

- The loop uses a hydroponic tray, a seed extractor, water and feed. The plain crop is the lumen pod; the
  mutated crop is the prism lumen pod.
- A crop grows in 30 ticks. The player works within a range of 2.0.
- The mutated variant is available only when the prism charge prototype exists in the package. It does in
  0.88.1.

**Configuration.** The tray, feed, water, fruit and prism charge entity prototypes in
[`grand-prototypes.yml`](../../plugin-source/content/station-plugin/package/grand-prototypes.yml).

**Profiles.** StationGrand profiles. The host installs it when the preset is `StationGrand` and the tray prototype
exists.

**Tested by.** F-35 (plant to seeds) and F-39 (mutation).

## Kitchen

**What players do.** The Chef orders a pantry packet from Cargo, takes a harvest from the greenhouse, and cooks a
meal in the microwave.

**Rules that matter.**

- The recipe `GrandLumenPantryMeal` takes 1 `GrandLumenHarvest` and 1 `GrandPantryPacket` and cooks for 24 ticks.
- The pantry order follows the `StationGrand` supply order: the Chef requests at the pantry console, the
  Quartermaster approves, a telepad delivers to the kitchen. Budget 100, cost 40, transit 90 ticks.

**Configuration.** `craftingRecipe` `GrandLumenPantryMeal` and `supplyOrder` `StationGrand`.

**Profiles.** StationGrand profiles. The host skips this route when the bounty dispatch site or the butchery site
is selected, because they share equipment.

**Tested by.** F-36.

## Butchery

**What players do.** The Chef hangs a carcass on a hook and cuts portions from it.

**Rules that matter.** The carcass `CrucibleLumenGrazerCarcass` gives `CrucibleLumenGrazerPortion`. The Chef works
within 1.5 and must not move more than 0.2 during the step.

**Profiles.** `shift`.

**Tested by.** F-37.

## Bar

**What players do.** The Bartender mixes one two-dose cocktail and serves it. A Passenger drinks it and becomes
intoxicated for a short time.

**Rules that matter.**

- The reaction takes 100 `CrucibleLumenCordial` and 100 `CrucibleDuskNectar` and makes 200 `CrucibleDuskLumen`.
- The drink is absorbed through `CrucibleGrandBarMetabolism`: capacity 200, one digestion step every 4 ticks.
- `CrucibleGrandBarIntoxication` lasts 90 ticks, stacks once and resets on a new dose.

**Configuration.** `substanceReaction`, `metabolismProfile` and `statusDefinition`.

**Profiles.** StationGrand profiles. The host installs the bar when the preset is `StationGrand` and the serving
glass prototype exists.

**Tested by.** F-38.

## Janitorial

**What players do.** Liquid spills leave puddles. Players slip on them until the janitor mops the puddle into a
bucket and empties it into a floor drain.

**Rules that matter.**

- `CrucibleJanitorSlip` lasts 15 ticks and blocks movement.
- Mopping conserves the mixture: what leaves the floor goes into the bucket and then the drain.
- The player works within 1.5.

**Profiles.** All Grand profiles. The host installs spills whenever the puddle prototype exists, which it does in
0.88.1.

**Tested by.** J-59.

**Limits.** The private built-in Station also has an AI-crew cleaning task. It is not part of 0.88.1.

## Disposal

**What players do.** The janitor puts trash or a towed body into a disposal intake. It travels through the pipes
and a router to a reclaim point.

**Rules that matter.** The route has an intake, a feeder, pipes, a router switch, a reclaim and a recovery point.
Each pipe segment takes 8 ticks. The player works within 2.0. The scenario uses a training body, not a crew
member.

**Profiles.** `shift` and `disposal`.

**Tested by.** J-60.

## Terms

- [Profile](../glossary.md#profile) — a runner name for a playable round setup.
- [Preset](../glossary.md#preset) — the round definition a profile selects.
- [Acceptance scenario](../glossary.md#acceptance-scenario) — a scripted server run with an ID such as F-36.

## See also

- [Mechanics map](README.md)
- [Cargo and salvage](cargo-and-salvage.md)
- [Medical and chemistry](medical-and-chemistry.md)
- [Profiles and presets reference](../reference/profiles-and-presets.md)
