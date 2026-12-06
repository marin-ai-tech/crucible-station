# Changelog

## 0.87.0

The first Station field prerelease for Crucible Core 0.2.0 on Linux x86-64.
The native ABI remains under review.

### Added

- A signed Station package with Grand and Classic maps, round profiles,
  prototype data and a declarative Station panel for Crucible Admin. It
  declares 22 host modules and Core 0.2.0 up to, but not including, 0.3.0.
- Prebuilt `standard` and `campaign` Station hosts with signed host policies,
  an operator guide and reviewed sources for rebuilding the plugin and the
  hosts.

### Compatibility

- Requires the published Crucible Core 0.2.0 administrator client for plugin
  management. Core 0.2.1 lies inside the declared range. The hosts report
  core version 0.2.0, plugin ABI 1, linux and x86_64.
- Client schema SHA-256:
  `8ad35d71c6d8478afb27264115fe96477103e4675e628f69601ae15ec358d8a0`.
- Obtain the compatible game client separately.

### Checks

- Acceptance of the signed bytes: 74 of 74 server regression cases, a
  two-client round with no skipped ticks, and a cold rollback.

### Verify

| File | SHA-256 |
| --- | --- |
| `station-0.87.0.tar` | `28ff6c4f85d51704a445bea0a42e71f36c03a6c00aa00e33c84bc5df0266e145` |
| standard `crucible-server` | `d8020b1f92658e5c5ce0ec8b34083779ef18b07885c4ef9fc13fc88d97dbc315` |
| campaign `crucible-server` | `b3c1458ab47d30dc9bb445b50c9e575c891024b40d1fe25607cbb3247e5f611c` |

Public key fingerprints (first 16 hexadecimal characters of the SHA-256 of
the DER public key): package key `e2ed517e4dbe8b35`, host policy key
`ef25e973af010ff4`. The repository `README.md` lists the verification
commands. Each host distribution carries its trust anchors under the names
`trusted_test_public.pem` and `trusted_fixture_public.pem`; they are the
release keys despite those names and are identical to the files in `keys/`.
