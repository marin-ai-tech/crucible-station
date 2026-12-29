# Data and prototypes

Most of what a Station round contains is data in two prototype documents: roles, departments, ID cards, access
tags, radio channels, substances, recipes and every entity on the maps. This page explains the two documents, the
47 prototype kinds they use, how the host checks them and what you can safely change. All changes here need a new
package signed with your own key.

## On this page

- [The two prototype documents](#the-two-prototype-documents)
- [The 47 prototype kinds](#the-47-prototype-kinds)
- [How records fit together](#how-records-fit-together) — role, ID card, access and slot set.
- [IDs the host requires](#ids-the-host-requires)
- [Rules for safe changes](#rules-for-safe-changes)
- [Licence comments](#licence-comments)
- [Terms](#terms)
- [See also](#see-also)

## The two prototype documents

| Source file in `plugin-source/` | Payload path | Records | Entities | Used with |
| --- | --- | --- | --- | --- |
| `content/station-plugin/package/grand-prototypes.yml` | `payload/prototypes/grand.yml` | 636 | 402 | The Grand map and the arena layout |
| `content/station-plugin/package/classic-prototypes.yml` | `payload/prototypes/classic.yml` | 615 | 381 | The Classic map (`dynamic` profile) |

Both documents use the same 47 kinds. The Classic document has one more `inventoryTemplate` (14) and one more
`environmentProfile` (5). The Grand document has one more `backupPowerSite` and one more `containedEngineLayout`,
which the `shift` profile uses. The role IDs are identical in both. If you change a role, change it in both documents
unless you only want it on one map.

The host loads the preset document from `station.so` and the matching prototype document together. That is why two
presets, `StationArenaDeathmatch` and `StationGrandXenoborgs`, live in the prototype documents and not in the preset
document: they do not use the 4 KiB preset budget.

## The 47 prototype kinds

Counts are for the Grand document.

| Group | Kinds (count) |
| --- | --- |
| World | `entity` (379), `tile` (4) |
| Crew | `role` (25), `roleDepartment` (10), `roleSlotSet` (10), `roleObserver` (1), `inventoryTemplate` (13), `slotCategory` (9) |
| Access | `accessTag` (31), `accessRuleProfile` (1) |
| Comms | `commsChannel` (7), `speechMode` (3), `speechPolicy` (1) |
| Body and health | `damageType` (13), `damageGroup` (4), `damageModifierSet` (2), `metabolismProfile` (3), `statusDefinition` (4), `actionDefinition` (5) |
| Substances and environment | `substance` (18), `substanceReaction` (2), `environmentSubstance` (7), `environmentProfile` (4), `environmentReaction` (1) |
| Crafting | `craftingMaterial` (10), `craftingRecipe` (5), `toolQuality` (7), `constructionGraph` (3) |
| Combat | `combatMelee` (7), `combatShot` (1), `combatProjectile` (1), `combatGuard` (1), `combatAmmo` (1) |
| AI | `aiFaction` (2), `aiTask` (1) |
| Rounds and cargo | `roundPreset` (2), `supplyOrder` (3) |
| Fixture sites and layouts | `solarPowerSite`, `pressureBreachSite`, `plasmaResponseSite`, `panicExhaustSite`, `meteredSourceSite`, `gasPipelineSite`, `fireResponseSite`, `stationDoorWireLayout` (1 each), `backupPowerSite`, `containedEngineLayout` (2 each) |

To list the IDs of one kind, search the document for its `type:` line, for example `- type: accessTag`. The
[mechanics pages](../mechanics/README.md) name the IDs each system uses.

## How records fit together

A playable job is several records that point at each other. This is the Captain in the Grand document:

```yaml
- type: role
  id: Captain
  department: Command
  body: MobHuman
  equipment:
    back: ClothingBackpack
    ears: ClothingHeadsetGrey
    id: CaptainIDCard
```

The ID card is an entity. Its `AccessCredential` component carries the access tags:

```yaml
- type: entity
  id: CaptainIDCard
  name: captain ID card
  components:
  # Sprite and Item components omitted here
  - type: AccessCredential
    tags: [Command, Engineering]
  - type: RoleDocument
    role: Captain
    department: Command
    icon: JobIconCaptain
```

A slot set lists which roles a preset offers, how many of each, and the most players at once:

```yaml
- type: roleSlotSet
  id: StationSignedGreenshiftCrew
  observer: StationRoleObserver
  limit: 3
  slots:
  - {role: Captain, capacity: 1}
  - {role: StationEngineer, capacity: 1}
```

The preset names the slot set and the fallback role in `mapRoles`, for example
`mapRoles: {slotSet: StationSignedGreenshiftCrew, fallback: Passenger}`.

## IDs the host requires

The host code refers to many IDs by name. When a profile starts, the host checks that the prototypes it needs exist.
If one is missing, the start fails with `selected Station profile requires signed prototype <id>`. Profiles that
need the evacuation shuttle also fail with `selected Station profile requires the signed evacuation shuttle map`
when the shuttle grid is missing.

| Profile | Checks required prototypes |
| --- | --- |
| `greenshift`, `dynamic`, `changeling` | No profile-specific check |
| `shift` | Yes, in `station_grand_shift.rs`: the checks for the shuttle, disposal, the brig, the guest role and the antagonist modes |
| All other profiles | Yes, in `missing_prototype` of the profile's module |

To see the exact IDs, read the `missing_prototype` function in the module directory under
`host-source/backend/apps/server/src/`, for example `station_grand_wizard/mod.rs`. The profile-to-module mapping is
in `SignedStationProfile::validate` in `host-source/backend/apps/server/src/station_package_runtime.rs`.

Many systems also install only when the active preset and the prototypes they need are both present. Removing a
record can switch a system off without an error. Do not rename or remove an ID unless you have searched the host
source for it.

## Rules for safe changes

- Change values inside existing kinds: capacities, limits, equipment, access tags, recipe materials, durations.
- Keep every ID the host source names. Search `host-source/backend/` for the ID before you change it.
- Keep every entity prototype that a map uses. The host refuses a map that uses an undefined entity prototype.
- Keep both documents under 512 KiB, and the whole Grand bundle under its limit (see
  [Limits](../reference/limits.md)).
- Write comments in English. The builder refuses Cyrillic text in its inputs.
- Give the changed package a new version (`--version`).

## Licence comments

Some records come from Space Station 14 and stay under the MIT licence. Each block carries a comment such as
`# SS14 tile: space-wizards/space-station-14 @ 52cf1558aa, ...` with the copyright line. Keep these comments when
you edit or move a record. If you add records from another project, add the same kind of comment and record the
licence in your approval record.

## Terms

- [Prototype](../glossary.md#prototype) — one typed record in a prototype document.
- [Composed prototypes](../glossary.md#composed-prototypes) — the two documents built from Station and SS14 records.
- [Slot set](../glossary.md#slot-set) — the roles a preset offers and its player limit.
- [Profile](../glossary.md#profile) — a mode name that selects a preset and a map.

## See also

- [Change slot limits](../cookbook/change-slot-limits.md) — a recipe that edits a slot set.
- [Change a role's kit or access](../cookbook/change-a-role-kit-or-access.md) — a recipe that edits a role and its card.
- [Crew and access mechanics](../mechanics/crew-and-access.md) — what these records do in a round.
- [Build, sign and install](build-sign-install.md) — how to turn your change into a package.
