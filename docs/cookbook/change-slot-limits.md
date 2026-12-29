# Change a role's slot capacity or the player limit

Each preset offers roles through a slot set. The slot set says how many players may hold each role (`capacity`)
and how many players may hold a playable slot at once (`limit`). This recipe raises the Greenshift player limit from
3 to 4 and gives Greenshift a second engineer slot.

## On this page

- [Goal](#goal)
- [Before you start](#before-you-start)
- [Steps](#steps)
- [Check the result](#check-the-result)
- [What can go wrong](#what-can-go-wrong)
- [Terms](#terms)
- [See also](#see-also)

## Goal

A package in which `StationSignedGreenshiftCrew` has `limit: 4` and `StationEngineer` has `capacity: 2`.

**Status:** the data edit and the build follow the sources. Playing the changed package on the shipped host has not
been tried; the shipped runner refuses packages signed with another key (see below).

## Before you start

- The `plugin-source/` tree and a disposable signing key ([Build a development
  package](build-a-development-package.md)).
- The current slot sets and their limits:

  | Slot set | `limit` | Used by |
  | --- | --- | --- |
  | `StationSignedGreenshiftCrew` | 3 | `greenshift` |
  | `StationSignedGrandMedicalCrew` | 30 | `shift`, the other StationGrand profiles and most antagonist profiles |
  | `StationArenaDeathmatchRoles` | 15 | `arena` |
  | `StationGrandXenoborgRoles` | 30 | `xenoborgs` |
  | `StationEvacuationRoles` | no `limit` line | `dynamic` |
  | `StationSignedGrandCrew` | 2 | scenario-only presets |
  | `StationSignedGrandEngineCrew` | 2 | scenario-only presets |
  | `StationSignedCargoCrew` | 3 | scenario-only presets |
  | `StationSignedGrandExtendedCrew` | 30 | scenario-only preset |
  | `StationGrandSiliconRoles` | 2 | silicon roles |

## Steps

1. Open `content/station-plugin/package/grand-prototypes.yml` and find `id: StationSignedGreenshiftCrew`:

   ```yaml
   - type: roleSlotSet
     id: StationSignedGreenshiftCrew
     observer: StationRoleObserver
     limit: 3
     slots:
     - {role: Captain, capacity: 1}
     - {role: StationEngineer, capacity: 1}
   ```

2. Change `limit: 3` to `limit: 4` and the engineer line to `- {role: StationEngineer, capacity: 2}`.

3. Make the same change in `content/station-plugin/package/classic-prototypes.yml` if you want both documents to
   agree. Greenshift uses the Grand document.

4. Build a development package with a new version and inspect it with your key
   ([Build a development package](build-a-development-package.md), [Inspect a package](inspect-a-package.md)).

## Check the result

- The build succeeds and the inspector prints `PASS`.
- Extract `payload/prototypes/grand.yml` from your archive and confirm the two new values.
- `payload/lib/station.so` is unchanged in content, because prototype documents are not compiled into it. Built
  with the same compiler as the release, its SHA-256 can match the released library.

## What can go wrong

- **The shipped runner refuses the package with `untrusted fixture key`.** It pins the release key. See
  [Build, sign and install](../extending/build-sign-install.md#what-you-cannot-reproduce-with-the-public-tree).
- **A profile refuses to start with `selected Station profile requires signed prototype <id>`.** You removed or
  renamed a record the profile needs. Change values only.
- **More players than the client or the map supports.** The limit is data; whether the map has spawn points and the
  rest of the round copes with more players was not checked.

## Terms

- [Slot set](../glossary.md#slot-set) — the roles a preset offers and its player limit.
- [Prototype](../glossary.md#prototype) — one record such as `roleSlotSet`.
- [Greenshift](../glossary.md#greenshift) — the small profile that this recipe changes.

## See also

- [Data and prototypes](../extending/data-and-prototypes.md) — how roles, cards and slot sets connect.
- [Custom Greenshift limits](../examples/custom-greenshift-limits.md) — this change as a worked example.
- [Crew and access mechanics](../mechanics/crew-and-access.md) — what slots mean in a round.
