# Custom Greenshift limits

This example changes the Greenshift slot set so that four players can join and two of them can be engineers. It
builds a development package with your own key, inspects it and installs it into a separate store. It ends where the
public tree ends: the shipped runner does not serve a package signed with another key.

## On this page

- [Status](#status)
- [What you need](#what-you-need)
- [1. Make a key](#1-make-a-key)
- [2. Change the data](#2-change-the-data)
- [3. Build](#3-build)
- [4. Inspect and install](#4-inspect-and-install)
- [5. Where it stops](#5-where-it-stops)
- [Terms](#terms)
- [See also](#see-also)

## Status

**Walkthrough only.** Every command and file name comes from the builder, the inspector, the installer and the
runner sources. Nobody has run this sequence end to end for 0.88.1. Steps 1 to 4 do not involve the runner's
pinned anchors and are expected to work; step 5 explains why a session does not start with the shipped files.

## What you need

- Linux x86-64 with `cc`, Python 3 and OpenSSL 3.
- The unpacked release source `crucible-station-0.88.1-source/` and an extracted host distribution.

## 1. Make a key

```bash
mkdir -m 0700 "$HOME/station-keys"
openssl genpkey -algorithm ed25519 -out "$HOME/station-keys/station-dev.pem"
openssl pkey -in "$HOME/station-keys/station-dev.pem" -pubout -out "$HOME/station-keys/station-dev.pub.pem"
```

## 2. Change the data

Copy the plugin source so the release tree stays untouched, and check it:

```bash
cp -r crucible-station-0.88.1-source/plugin-source "$HOME/station-src"
cd "$HOME/station-src" && sha256sum -c SHA256SUMS
```

In `content/station-plugin/package/grand-prototypes.yml`, change the Greenshift slot set:

```yaml
- type: roleSlotSet
  id: StationSignedGreenshiftCrew
  observer: StationRoleObserver
  limit: 4
  slots:
  - {role: Captain, capacity: 1}
  - {role: StationEngineer, capacity: 2}
```

Only `limit` (3 to 4) and the `StationEngineer` capacity (1 to 2) change. Leave the other slot lines as they are.
After the edit, `sha256sum -c SHA256SUMS` reports the prototype file as changed; that is expected.

## 3. Build

```bash
mkdir -p "$HOME/station-build"
python3 -B tools/station-release/build_plugin.py --dev \
  --source-commit 0000000000000000000000000000000000000000 \
  --schema-sha256 8ad35d71c6d8478afb27264115fe96477103e4675e628f69601ae15ec358d8a0 \
  --signing-key "$HOME/station-keys/station-dev.pem" \
  --version 0.88.900 \
  --output "$HOME/station-build/greenshift-4"
```

`$HOME/station-build/greenshift-4/` now holds `station-0.88.900.tar`, `SHA256SUMS` and `build-receipt.json` with
`"mode":"dev"`.

## 4. Inspect and install

`station-server install` accepts only the release key, so use the inspector and the installer script with your key.
From the host directory:

```bash
modules=()
for module in rounds light power-grid crafting substances comms access combat environment \
  station-door-wiring device-network device-timer device-controls device-wiring \
  device-pressure-alarm device-gas-alarm device-fire-alarm power-cell-slot pacman-fuel \
  transport status ai; do
  modules+=(--module "$module")
done
python3 -E -s -B tools/plugin-preflight/inspect_package.py "$HOME/station-build/greenshift-4/station-0.88.900.tar" \
  --trusted-key "$HOME/station-keys/station-dev.pub.pem" \
  --core 0.3.0 --abi 1 --os linux --arch x86_64 \
  --schema-sha256 8ad35d71c6d8478afb27264115fe96477103e4675e628f69601ae15ec358d8a0 "${modules[@]}"
mkdir -p -m 0700 "$HOME/station-dev/store"
python3 -E -s -B tools/plugin-preflight/install_package.py install \
  --store "$HOME/station-dev/store" --id station --core 0.3.0 --abi 1 --os linux --arch x86_64 \
  --schema-sha256 8ad35d71c6d8478afb27264115fe96477103e4675e628f69601ae15ec358d8a0 \
  "${modules[@]}" --trusted-key "$HOME/station-keys/station-dev.pub.pem" \
  --archive "$HOME/station-build/greenshift-4/station-0.88.900.tar"
```

Expected: `PASS: signed package station 0.88.900 inspected; no code loaded or installed`, then
`installed and selected: station--0.88.900--<sha256>; no native code loaded`.

## 5. Where it stops

If you start the shipped runner against `$HOME/station-dev/store`, it refuses before the host starts.
`station-server` uses the same runner and refuses for the same reason:

```text
synthetic callback refused: untrusted fixture key
```

The runner's `trusted_fixture_anchor.json` pins the release package key. Your prototype change did not touch
`station.so`, so with the same compiler as the release the native library hash could still match; the key does not.

What you can do from here:

- Show the package in the administrator console with your key in the slot's `trusted_key`
  ([Edit the admin panel](../cookbook/edit-the-admin-panel.md)).
- Keep the change and the receipt for a maintainer who can sign with a trusted key.
- Replace the package anchor in your own copy of the host distribution. This is **untested**; see
  [Build, sign and install](../extending/build-sign-install.md#what-you-cannot-reproduce-with-the-public-tree).

## Terms

- [Slot set](../glossary.md#slot-set) — the roles a preset offers and its player limit.
- [Trust anchor](../glossary.md#trust-anchor) — the pinned key the runner checks.
- [Greenshift](../glossary.md#greenshift) — the small profile that this example changes.
- [Package](../glossary.md#package) — the signed archive you built.

## See also

- [Change slot limits](../cookbook/change-slot-limits.md) — the data change as a recipe.
- [Build a development package](../cookbook/build-a-development-package.md) — the build step.
- [Content designer handbook](../handbook/02-content-designer.md) — the content track.
