# Choose between the standard and the campaign host

Each release ships two prebuilt hosts. Both run the same Station package; the campaign host also contains a
separate test campaign extension. This recipe helps you pick one and confirm which one you have.

## On this page

- [Goal](#goal)
- [Before you start](#before-you-start)
- [Steps](#steps)
- [Check the result](#check-the-result)
- [What can go wrong](#what-can-go-wrong)
- [Terms](#terms)
- [See also](#see-also)

## Goal

You run the host variant that fits your use and you can prove which one it is.

## Before you start

| Variant | Archive | Cargo features |
| --- | --- | --- |
| standard | `crucible-station-host-standard-0.3.0-linux-x86_64.tar.gz` | `plugin-tick-lab` |
| campaign | `crucible-station-host-campaign-0.3.0-linux-x86_64.tar.gz` | `plugin-tick-lab,campaign-testbed` |

The campaign feature adds the Testbed campaign extension. It does not add campaign carry-over to Station rounds.
Both variants accept the same `station-0.88.1.tar`, and both contain the same `station-server` command.

## Steps

1. Pick **standard** for Station sessions. Pick **campaign** only if you also want the Testbed campaign extension
   in the same executable.
2. Extract the archive. The directory inside carries the Station version, for example
   `crucible-station-host-standard-0.88.1-linux-x86_64/`.
3. Read `host-build.json`. It records `variant`, `core_version`, `core_revision`, `abi`, `os`, `arch`,
   `schema_sha256`, `host_sha256` and `bound_package_sha256`.
4. Compare the executable and the package with the recorded hashes:

   ```bash
   sha256sum crucible-server "$HOME/station/downloads/station-0.88.1.tar"
   ```

## Check the result

- `variant` in `host-build.json` is the one you picked.
- The hash of `crucible-server` is the `host_sha256` from `host-build.json`.
- The hash of the package is the `bound_package_sha256` from `host-build.json` and the value in the release's
  `SHA256SUMS`.

## What can go wrong

- **You mix files from the two variants.** Each `host-policy.json` lists only its own executable. Use the policy,
  the anchors and the executable from the same directory.
- **You expect Station rounds to carry over.** Campaign carry-over is not a Station feature in 0.88.1.

## Terms

- [Standard variant](../glossary.md#standard-variant) — the host built with `plugin-tick-lab`.
- [Campaign variant](../glossary.md#campaign-variant) — the host that also has `campaign-testbed`.
- [Bound package](../glossary.md#bound-package) — the package SHA-256 recorded in `host-build.json`.

## See also

- [Rebuild the host](rebuild-the-host.md) — build either variant from source.
- [Architecture](../03-architecture.md) — what the host does.
