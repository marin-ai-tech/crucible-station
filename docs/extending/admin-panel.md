# Admin panel

The package carries a small declarative panel that the Crucible administrator console shows in its **Plugins**
section. The panel holds text and a few typed fields; it has no code. This page describes the `admin.panel.v1`
schema, the limits the console checks and how to change the panel.

## On this page

- [The shipped panel](#the-shipped-panel)
- [Schema `admin.panel.v1`](#schema-adminpanelv1)
- [Field sources](#field-sources)
- [Limits](#limits)
- [What the console shows on an error](#what-the-console-shows-on-an-error)
- [Changing the panel](#changing-the-panel)
- [Terms](#terms)
- [See also](#see-also)

## The shipped panel

Source `plugin-source/content/station-plugin/package/admin-panel.json`, payload path `payload/admin/panel.json`,
631 bytes:

```json
{
  "schema": "admin.panel.v1",
  "title": "Station",
  "description": "Station roles, departments, and round profiles on the Grand and Classic maps.",
  "fields": [
    {"label": "Package version", "source": "package.version"},
    {"label": "Profiles", "source": "literal",
     "value": "Grand Greenshift, Classic, evacuation, engineering and antagonist profiles"},
    {"label": "Round", "source": "host.round_number"},
    {"label": "Phase", "source": "host.round_phase"},
    {"label": "Players", "source": "host.player_count"}
  ]
}
```

The shipped file is indented across more lines; the content is the same.

The **Profiles** line is fixed literal text, and it does not name the `shift` profile. There is no separate engineering
profile: the engine and power presets (`StationGrandSingularity`, `StationGrandAme`, `StationGrandSolar`,
`StationGrandPacman`, `StationGrandExtended`) run only in acceptance scenarios, and the shift has its own engine, solar
and generator sites. "Classic" means the `dynamic` profile, the only one on the Classic map. The console shows the text
as written; it does not list the 18 profiles or the one that is running. Correcting the text changes the package bytes,
so it needs a new package version and signature.

## Schema `admin.panel.v1`

| Key | Type | Rule |
| --- | --- | --- |
| `schema` | string | Exactly `admin.panel.v1` |
| `title` | string | 1 to 96 printable characters |
| `description` | string | 1 to 240 printable characters |
| `fields` | list | At most 8 field objects |

Each field object:

| Key | Rule |
| --- | --- |
| `label` | 1 to 60 printable characters |
| `source` | One of the six sources below |
| `value` | Only with `source` `literal`: 1 to 128 printable characters |

The top-level object must have exactly these four keys, and each field exactly `label` and `source`, plus `value`
for a literal. Duplicate keys are refused. "Printable" excludes line breaks and other control characters.

## Field sources

| Source | The console shows |
| --- | --- |
| `literal` | The text in `value` |
| `package.version` | The version of the package |
| `package.sha256` | The SHA-256 of the package archive |
| `host.round_phase` | The round phase the host reports |
| `host.round_number` | The round number the host reports |
| `host.player_count` | The number of players the host reports |

The console maps the `host.*` fields to status snapshots that carry the same package identity.

## Limits

- The panel file may be at most 8 KiB.
- The panel is optional. A package without `payload/admin/panel.json` shows no panel.
- The checks above are made by `tools/plugin-preflight/admin_controller.py`, which ships with Crucible Core 0.3.x,
  not with this repository.

## What the console shows on an error

The console verifies the package first. If the panel then fails a check, the package stays verified and the console
shows one of these messages instead of the panel:

- `The signed package uses an unsupported admin panel schema.` — `schema` is not `admin.panel.v1`.
- `The signed package contains an invalid admin panel.` — any other rule is broken.

## Changing the panel

1. Edit `admin-panel.json` within the limits above.
2. Rebuild the package and sign it with your own key. See [Build, sign and install](build-sign-install.md).
3. In the console's `plugins.json`, set the slot's `trusted_key` to your public key, so that the console can verify
   your package.
4. Stage the package into the slot's store and look at the **Plugins** section.

Showing a panel needs only the console and the store. It does not start the host, so the runner's pinned anchors do
not apply. This path has not been tried with a self-signed 0.88.0 package; treat it as untested.

## Terms

- [Admin panel](../glossary.md#admin-panel) — the declarative panel in the package.
- [Package](../glossary.md#package) — the signed archive that carries the panel.
- [Store](../glossary.md#store) — the directory the console reads installed versions from.

## See also

- [Edit the admin panel](../cookbook/edit-the-admin-panel.md) — the change as a recipe.
- [Attach the admin console](../cookbook/attach-the-admin-console.md) — run the console against Station.
- [Limits](../reference/limits.md) — the panel limits with all others.
