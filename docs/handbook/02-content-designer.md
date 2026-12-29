# 2. The content designer

Leo shapes what the Lantern Hall crew finds on the station: which jobs exist, how many players fit in a round, which
doors a role opens, which recipes a lathe offers and how long the evacuation takes. In Station all of that is data in
the package. Leo edits that data, builds a package signed with Lantern Hall's own key and checks that the host still
accepts it. This chapter shows what he can change, the budgets he must stay inside and what data alone cannot do.

## On this page

- [2.1 What is data in Station](#s2-1)
- [2.2 Prototypes](#s2-2)
- [2.3 Roles, slot sets and player limits](#s2-3)
- [2.4 Presets and the 4 KiB budget](#s2-4)
- [2.5 Maps](#s2-5)
- [2.6 The admin panel](#s2-6)
- [2.7 Build and try your change](#s2-7)
- [2.8 Limits for outside designers](#s2-8)
- [Terms](#terms)
- [See also](#see-also)

<a id="s2-1"></a>
## 2.1 What is data in Station

*Leo · needs: the plugin source in `plugin-source/`*

These files in `plugin-source/` become the package payload. The set is fixed: the builder reads an explicit list and
never scans directories.

| Source file | Payload path | What it holds |
| --- | --- | --- |
| `content/station-plugin/package/grand-prototypes.yml` | `payload/prototypes/grand.yml` | Prototypes for the Grand profiles |
| `content/station-plugin/package/classic-prototypes.yml` | `payload/prototypes/classic.yml` | Prototypes for the Classic profile |
| `content/station-plugin/package/grand-preset.yml` | compiled into `payload/lib/station.so` | 21 round presets |
| `content/station/maps/grand.yml`, `classic.yml` | `payload/maps/` | The two main maps |
| `content/station/maps/grand-*.yml` (5 files) | `payload/maps/` | Supporting maps: shuttle, freight carrier, trading station, salvage derelict, mothership |
| `backend/extensions/ext-station/src/deathmatch.rs` | `payload/maps/arena-layout.rs` | The arena layout, as source text |
| `content/station-plugin/package/admin-panel.json` | `payload/admin/panel.json` | The admin panel |

You can change the contents of these files. You cannot add a payload file without changing the builder, the runner
and the host.

<a id="s2-2"></a>
## 2.2 Prototypes

*Leo · needs: [2.1](#s2-1)*

Each prototype document is a YAML list of records. Each record has a `type` (its kind) and an `id`. Both documents
use 47 kinds. The Grand document has 636 records and the Classic document 615.

The kinds Leo uses most:

| Kind | Count in Grand | What it defines |
| --- | --- | --- |
| `role` | 25 | Jobs, from Captain to Passenger, Station AI and Xenoborg Collector |
| `roleDepartment` | 10 | Departments such as Command, Security, Engineering and Medical |
| `roleSlotSet` | 10 | Which roles a round offers and how many players fit |
| `accessTag` | 31 | Access such as Maintenance, Brig, Armory, Chemistry or Bar |
| `inventoryTemplate` | 13 | Starting kits |
| `commsChannel` | 7 | Radio channels: Common, Command, Engineering, Medical, Security, Supply, Service |
| `substance` | 18 | Gases, medicines, meals and drinks |
| `craftingRecipe` | 5 | Lathe and fabrication recipes |
| `craftingMaterial` | 10 | Materials for recipes |
| `damageType` | 13 | Blunt, Piercing, Heat, Radiation and the others |
| `statusDefinition` | 4 | Status effects such as a baton stun |
| `supplyOrder` | 3 | Cargo orders |

![The autolathe window with a screwdriver recipe that costs 2 steel and 0.5 plastic, the materials list and the build queue.](../assets/station-crafting-playtest.png)

*Early Crucible Station playtest on a small test map, shown in the Space Station 14 client. Game art and interface ©
Space Station 14 contributors and the original authors listed in the client's resource metadata (including tgstation,
vgstation13 and CEV-Eris contributors), licensed CC BY-SA 3.0. This screenshot is licensed CC BY-SA 3.0.*

*Captured in November 2026 on an early test map, not on the Grand map and not with the 0.88.1 package. See
[image credits](../IMAGE-CREDITS.md).*

### Pitfalls

- Use only kinds the host already understands. A new kind does nothing without host code that reads it.
- The host checks that the records a profile needs exist. If a required ID is missing, it refuses that profile.
- Several systems install only when the active preset is `StationGrand` and a specific prototype exists. Removing a
  record can turn a system off for some profiles.

<a id="s2-3"></a>
## 2.3 Roles, slot sets and player limits

*Leo · needs: [2.2](#s2-2)*

A `roleSlotSet` lists roles with a `capacity` each and a `limit`: the most playable slots that can be occupied at the
same time. Each preset names one slot set and a fallback role in `mapRoles`.

| Slot set | `limit` | Used by |
| --- | --- | --- |
| `StationSignedGreenshiftCrew` | 3 | `greenshift` |
| `StationSignedGrandMedicalCrew` | 30 | `shift`, the other `StationGrand` profiles and most mode profiles |
| `StationArenaDeathmatchRoles` | 15 | `arena`, Passenger only |
| `StationGrandXenoborgRoles` | 30 | `xenoborgs` |
| `StationEvacuationRoles` | none set | `dynamic` |

To change how many players fit in a Greenshift round, Leo edits `limit` or the slot capacities of
`StationSignedGreenshiftCrew`. To change a role's kit or doors, he edits its `inventoryTemplate` or its access tags.
The [custom Greenshift limits example](../examples/custom-greenshift-limits.md) walks through such a change.

<a id="s2-4"></a>
## 2.4 Presets and the 4 KiB budget

*Leo · needs: [2.1](#s2-1)*

`grand-preset.yml` holds 21 `roundPreset` records. A preset names a `hub`, its `rules`, `evacuationTicks` and
`mapRoles`. For example:

```yaml
- type: roundPreset
  id: StationGrandGreenshift
  hub: station-roles
  rules: []
  evacuationTicks: 1800
  mapRoles: {slotSet: StationSignedGreenshiftCrew, fallback: Passenger}
```

All presets use the hub `station-roles`. `evacuationTicks` is 1800 in most of them, 5400 in `StationGrand` and 900 in
`StationDynamic`. The host runs 30 ticks in a second, so the shuttle of the `shift` profile is called three minutes
before the round time runs out. Two more presets, `StationArenaDeathmatch` and `StationGrandXenoborgs`, sit in the
prototype documents.

The builder compiles this file into `station.so`, and the ABI allows at most **4,096 bytes**. Version 0.88.1 uses
4,057 bytes, so **39 bytes** are left. A longer value or a new rule name can push the file over the limit, and the
build then fails.

### Pitfalls

- Keep the preset IDs. The runner maps its 18 profile names to fixed preset IDs, and the host has install logic per
  preset. A new preset ID is not playable without host and runner changes.
- `StationGrand` is shared. The profiles `shift`, `mindshield`, `disposal`, `brig` and `guest-role` all use it, so a
  change there reaches all five.

<a id="s2-5"></a>
## 2.5 Maps

*Leo · needs: [2.1](#s2-1)*

The maps use the Space Station 14 map format, version 7, in YAML.

| Map | Size | Limit |
| --- | --- | --- |
| `grand.yml` | 639,488 bytes, 3,459 entities | 1 MiB |
| `classic.yml` | 15,557 bytes, 118 entities, one 16×16 grid | See [limits](../reference/limits.md) |
| Each supporting map | 3,007 to 4,911 bytes | 64 KiB |

The generator of the Grand map is not public, so Leo edits `grand.yml` by hand. Some acceptance scenarios pin map
hashes, and a cold restore refuses a round whose map hash differs, so an edited map needs fresh recovery state.

<a id="s2-6"></a>
## 2.6 The admin panel

*Leo · needs: [2.1](#s2-1)*

`admin-panel.json` uses the schema `admin.panel.v1`. The Crucible administrator renders it as text. The 0.88.1 panel
has the title "Station" and five fields: the package version, a literal list of profiles, the round number, the round
phase and the player count.

The validator that ships with Crucible Core sets these limits: at most 8 KiB, exactly the keys `schema`, `title`,
`description` and `fields`, a title of at most 96 characters, a description of at most 240, at most 8 fields, labels
of at most 60 characters and literal values of at most 128. A field's `source` is one of `literal`,
`package.version`, `package.sha256`, `host.round_phase`, `host.round_number` or `host.player_count`. See
[admin panel](../extending/admin-panel.md).

<a id="s2-7"></a>
## 2.7 Build and try your change

*Leo · needs: a C11 compiler, Python 3, OpenSSL with Ed25519, an Ed25519 key of your own*

1. Leo prints the compatibility values of the host he targets with `crucible-server --signed-station-compatibility`.
2. He builds in development mode with a disposable key. Development mode replaces the rights approval with `--dev` and
   is meant for isolated checks. The output directory must be new and outside the source tree:

   ```sh
   python3 -B tools/station-release/build_plugin.py \
     --source-commit "$SOURCE_COMMIT" \
     --schema-sha256 "$STATION_SCHEMA_SHA256" \
     --signing-key "$STATION_SIGNING_KEY" \
     --version 0.88.900 \
     --dev \
     --output "$STATION_OUTPUT"
   ```

   The builder writes `station-0.88.900.tar`, `SHA256SUMS` and `build-receipt.json`. Without `--version` it would
   reuse 0.88.1; give changed bytes a new version.
3. He installs the result with the [installer script](../cookbook/install-the-package.md#the-installer-script) and
   `--trusted-key` set to his own public key. `station-server install` accepts only the release key.

### Pitfalls

- Every build input must be a regular file of at most 16 MiB, not a symbolic link. The builder refuses Cyrillic text
  in its inputs.
- Versions have the form `major.minor.patch`, at most 32 characters.
- The shipped runner, and so `station-server`, does not serve this package. `trusted_fixture_anchor.json` pins the
  release package key
  and the released `station.so`, so it stops with `untrusted fixture key`. Leo can build, inspect and install the
  package into his own store, and show its panel in the administrator console with his key.

<a id="s2-8"></a>
## 2.8 Limits for outside designers

- **Your own key for every edit.** Any changed byte breaks the release signature. The release key stays with the
  maintainer.
- **Rules run in the host.** Data can tune what the host already does. A new kind of behaviour needs host code.
- **Fixed lists.** The payload files, the 18 profiles and the 22 modules are fixed by the builder, the runner and the
  host.
- **Tight preset budget.** 39 bytes are left in the preset document.

## Terms

- [Prototype](../glossary.md#prototype) and [composed prototypes](../glossary.md#composed-prototypes)
- [Slot set](../glossary.md#slot-set) and [preset](../glossary.md#preset)
- [Grand](../glossary.md#grand), [Classic](../glossary.md#classic) and [supporting grid](../glossary.md#supporting-grid)
- [Admin panel](../glossary.md#admin-panel)
- [Development mode](../glossary.md#development-mode)

## See also

- [Data and prototypes](../extending/data-and-prototypes.md) — all 47 kinds and the IDs the host requires.
- [Presets and profiles](../extending/presets-and-profiles.md) — preset fields and why new profiles need the host.
- [Maps](../extending/maps.md) — map files, limits and hashes.
- [Build, sign and install](../extending/build-sign-install.md) — the builder in detail.
- [Builder guide](../../plugin-source/tools/station-release/PLUGIN.md) — the guide shipped with the builder.
