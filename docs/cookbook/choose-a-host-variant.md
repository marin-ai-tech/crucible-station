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

| Variant | Archive | Cargo features | Executable SHA-256 |
| --- | --- | --- | --- |
| standard | `crucible-station-host-standard-0.2.0-linux-x86_64.tar.gz` | `plugin-tick-lab` | `d8020b1f92658e5c5ce0ec8b34083779ef18b07885c4ef9fc13fc88d97dbc315` |
| campaign | `crucible-station-host-campaign-0.2.0-linux-x86_64.tar.gz` | `plugin-tick-lab,campaign-testbed` | `b3c1458ab47d30dc9bb445b50c9e575c891024b40d1fe25607cbb3247e5f611c` |

The campaign feature adds the Testbed campaign extension. It does not add campaign carry-over to Station rounds.
Both variants accept the same `station-0.87.0.tar`.

## Steps

1. Pick **standard** for Station sessions. Pick **campaign** only if you also want the Testbed campaign extension
   in the same executable.
2. Extract the archive. The directory inside carries the Station version, for example
   `crucible-station-host-standard-0.87.0-linux-x86_64/`.
3. Read `host-build.json`. It records `variant`, `core_version`, `core_revision`, `abi`, `os`, `arch`,
   `schema_sha256`, `host_sha256` and `bound_package_sha256`.
4. Compare the executable with the recorded hash:

   ```bash
   sha256sum crucible-server
   ```

## Check the result

- `variant` in `host-build.json` is the one you picked.
- `sha256sum crucible-server` prints the `host_sha256` from `host-build.json` and the value in the table above.
- `bound_package_sha256` is `28ff6c4f85d51704a445bea0a42e71f36c03a6c00aa00e33c84bc5df0266e145`.

## What can go wrong

- **You mix files from the two variants.** Each `host-policy.json` lists only its own executable. Use the policy,
  the anchors and the executable from the same directory.
- **You expect Station rounds to carry over.** Campaign carry-over is not a Station feature in 0.87.0.

## Terms

- [Standard variant](../glossary.md#standard-variant) — the host built with `plugin-tick-lab`.
- [Campaign variant](../glossary.md#campaign-variant) — the host that also has `campaign-testbed`.
- [Bound package](../glossary.md#bound-package) — the package SHA-256 recorded in `host-build.json`.

## See also

- [Rebuild the host](rebuild-the-host.md) — build either variant from source.
- [Architecture](../03-architecture.md) — what the host does.
