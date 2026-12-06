# Give a role a different starting kit or access

A role's starting kit is the `equipment` map on its `role` record. Its access comes from the access tags on the ID
card in that kit. This recipe gives the Station Engineer a different ID card and adds an access tag to the engineer
card.

## On this page

- [Goal](#goal)
- [Before you start](#before-you-start)
- [Steps](#steps)
- [Check the result](#check-the-result)
- [What can go wrong](#what-can-go-wrong)
- [Terms](#terms)
- [See also](#see-also)

## Goal

A package in which the engineer's ID card carries the `Maintenance` tag in addition to its current tags.

**Status:** the edit and the build follow the sources. Playing the changed package on the shipped host has not been
tried.

## Before you start

- The `plugin-source/` tree and a disposable signing key.
- The 31 access tags: Common, Maintenance, External, Command, Captain, HeadOfPersonnel, Security, Brig, Armory,
  Detective, GenpopEnter, GenpopLeave, Engineering, ChiefEngineer, Atmospherics, Medical, ChiefMedicalOfficer,
  Chemistry, Cryogenics, Research, ResearchDirector, Cargo, Quartermaster, Salvage, Service, Kitchen, Bar,
  Hydroponics, Janitor, Theatre, Chapel.

## Steps

1. In `content/station-plugin/package/grand-prototypes.yml`, find the role. Its `equipment` names the items it
   spawns with, by slot:

   ```yaml
   - type: role
     id: StationEngineer
     department: Engineering
     body: MobHuman
     equipment:
       back: ClothingBackpack
       ears: ClothingHeadsetEngineering
       id: SeniorEngineerIDCard
     equipmentContents:
       ears:
         key_slots: EncryptionKeyCommon
         department_key: EncryptionKeyEngineering
   ```

   `equipmentContents` fills slots inside a kit item; here it puts radio keys into the headset.

2. Follow the `id:` item to its `entity` record. For example, `SeniorEngineerIDCard` carries:

   ```yaml
   - type: AccessCredential
     tags: [Common, Engineering]
   ```

3. Add the tag: `tags: [Common, Engineering, Maintenance]`. Use only tags that exist as `accessTag` records.

4. To change the kit instead, change an item ID in `equipment` to another `entity` ID that fits the slot. The slot
   names come from the humanoid `inventoryTemplate`, `StationHumanoid`: `right`, `left`, `shoes`, `jumpsuit`,
   `outerClothing`, `gloves`, `neck`, `mask`, `eyes`, `ears`, `head`, `pocket1`, `pocket2`, `suitstorage`, `id`,
   `belt` and `back`.

5. Repeat in `classic-prototypes.yml` if the role should change on the Classic map too.

6. Build and inspect a development package with a new version.

## Check the result

- The build succeeds and the inspector prints `PASS` with your key.
- The changed card record in `payload/prototypes/grand.yml` of your archive shows the new tag.
- In a round, the scenario that covers the mechanic is the check: B-07 (department doors only) and B-08 (the HoP
  changes access at the ID console). Running scenarios on your own package needs the runner to accept your key,
  which the shipped runner does not.

## What can go wrong

- **An unknown tag does nothing.** A tag that is not an `accessTag` record matches no door.
- **A shared card changes several roles.** Several roles can point at the same card entity. Search for the card ID
  before you change it, or make a new card entity for one role.
- **The kit item does not fit the slot.** The item's `Item` component lists `categories` such as `Handheld` and
  `Wearable`; the slot's `category` must match.
- **A scenario fails.** Scenarios check fixed outcomes. A changed kit or access can make one fail even if the game
  still works.

## Terms

- [Prototype](../glossary.md#prototype) — a record such as `role` or `entity`.
- [Slot set](../glossary.md#slot-set) — which roles a preset offers.

## See also

- [Data and prototypes](../extending/data-and-prototypes.md) — how the records connect.
- [Crew and access mechanics](../mechanics/crew-and-access.md) — doors, ID console and credentials.
- [Build a development package](build-a-development-package.md) — build the result.
