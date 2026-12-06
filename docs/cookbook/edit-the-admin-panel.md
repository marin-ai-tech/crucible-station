# Rename or reword the admin panel

The Station panel in the administrator console is a small JSON file in the package. This recipe changes its
description and adds a field that shows the package SHA-256.

## On this page

- [Goal](#goal)
- [Before you start](#before-you-start)
- [Steps](#steps)
- [Check the result](#check-the-result)
- [What can go wrong](#what-can-go-wrong)
- [Terms](#terms)
- [See also](#see-also)

## Goal

The console shows your description and a sixth field, "Package SHA-256".

**Status:** the edit and the build follow the sources and the console's validator. Showing the panel of a
self-signed package in the console has not been tried.

## Before you start

- The `plugin-source/` tree and a disposable signing key.
- A Crucible Core 0.2.x administrator and a plugin slot you control ([Attach the admin
  console](attach-the-admin-console.md)).

## Steps

1. Edit `content/station-plugin/package/admin-panel.json`. Change `description` and add a field at the end of
   `fields`:

   ```json
   {
     "label": "Package SHA-256",
     "source": "package.sha256"
   }
   ```

2. Check the limits: `title` at most 96 characters, `description` at most 240, at most 8 fields, each `label` at most
   60, each literal `value` at most 128, no line breaks in any text, whole file at most 8 KiB.

3. Build a development package with a new version.

4. Set the slot's `trusted_key` in `plugins.json` to your public key. Use a separate store for your builds.

5. Stage your package into that store and open **Plugins** in the console.

## Check the result

- The version shows as verified.
- The panel shows your description and the "Package SHA-256" field with the archive hash.

## What can go wrong

| Console shows | Cause |
| --- | --- |
| `The signed package uses an unsupported admin panel schema.` | `schema` is not `admin.panel.v1` |
| `The signed package contains an invalid admin panel.` | Any other rule is broken: an extra key, a text too long or empty, a line break, an unknown `source`, more than 8 fields, a `value` on a non-literal field |
| The version is not verified | The slot's `trusted_key` does not match your signing key, or the compatibility values differ |

## Terms

- [Admin panel](../glossary.md#admin-panel) — the declarative panel in the package.
- [Package](../glossary.md#package) — the signed archive that carries it.

## See also

- [Admin panel](../extending/admin-panel.md) — the schema and every rule.
- [Build a development package](build-a-development-package.md) — the build step.
- [Attach the admin console](attach-the-admin-console.md) — the console setup.
