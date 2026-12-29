# Changelog

## 0.88.1

A documentation release. The game, its rules and both servers are the same as
in 0.88.0.

### Fixed

- The player guide and the quickstart say that the official launcher needs a
  Space Station 14 account. The guide of 0.88.0 spoke of a guest name, but the
  launcher does not connect before you sign in. The server itself still does
  not check accounts.

### Changed

- The examples that build your own package use the version `0.88.900`, so
  that such a package is not mistaken for a release.

### Compatibility

- The same Core range, client version and client schema as 0.88.0. The client
  archive you built for 0.88.0 stays valid.
- A server that runs 0.88.0 does not need this update.

### Checks

Recorded on the Linux build host with the signed files.

- All 74 regression scenarios passed on both hosts, with 599 of 599 expected
  outcomes on each. The 46 department scenarios that fit the shift passed in it,
  with 411 of 411.
- One round in which the departments work together, and nine rounds that cover a
  calm shift and every antagonist mode, all ended with results.
- Both executables and all payload files of the package are byte-identical to
  those of 0.88.0. The full shift of an hour was therefore not repeated; its
  results are in the section of 0.88.0.
- A person joined the published 0.88.0 through the graphical launcher and
  entered a running shift.
- Not checked: a full shift with live players.

### Verify

| File | SHA-256 |
| --- | --- |
| standard `crucible-server` | `4c5647d88404363a5247c667b85b5cbb6617fa1ad07eac1758015fd3d49436df` |
| campaign `crucible-server` | `f5d4cdf3876027a6631704ca5a4c49903311711a259fcd44cec96183b6ab11bb` |

- `SHA256SUMS` lists the four archives, the package among them.
- The public keys are the same as in 0.88.0: package key `e2ed517e4dbe8b35`,
  host policy key `ef25e973af010ff4`.

## 0.88.0

A complete game to host and play: one shift with all departments, antagonists,
an evacuation shuttle and results, for the official Space Station 14 launcher.

### Added

- The `shift` mode, now the default of an ordinary server. Power, atmosphere,
  medicine, chemistry, cargo, science, security and service work together in one
  round on the Grand map.
- Six antagonist modes inside the shift: thief, changeling, revenant,
  revolution, space dragon and zombie outbreak. The server picks a calm shift or
  a mode that fits the number of ready players. The owner can fix the choice.
- The evacuation shuttle comes by itself three minutes before the end of a
  shift. After the results the next shift starts without a restart.
- `station-server`: install, check, run and stop a server with one settings
  file. It has no time limit and listens on the local address by default.
- `build-client-zip`: builds the client archive for the launcher from the
  official Space Station 14 repository.
- A description of the game, its jobs and modes, a guide for new players and a
  guide for server owners.

### Changed

- Requires Crucible Core 0.3.
- The host archive keeps its files private after unpacking. The manual change
  of file modes from 0.87.0 is no longer needed.
- The random choices of a server differ after every start unless a seed is set.
- The station's own items appear in the unmodified client under their own names.

### Removed

- The experimental adapter for a separate client protocol. The hosts serve the
  official Space Station 14 client, as before.

### Compatibility

- Crucible Core from 0.3.0 up to, but not including, 0.4.0, on Linux x86_64.
- Players need the official launcher. The server gives it the client version
  that the release is pinned to.
- Client schema SHA-256:
  `8ad35d71c6d8478afb27264115fe96477103e4675e628f69601ae15ec358d8a0`.
- Plugin management needs the Crucible Core 0.3.0 administrator client.
- The native ABI remains under review.

### Checks

Recorded on the Linux build host. They describe this package, these hosts and
this client schema, and are not a capacity figure.

- All 74 regression scenarios passed on both hosts, with 599 of 599 expected
  outcomes on each. The 46 department scenarios that fit the shift passed in it,
  with 411 of 411.
- One round in which the departments work together, and nine rounds that cover a
  calm shift and every antagonist mode, all ended with results.
- One full shift of an hour with 30 connected players: four official clients
  without a window and 26 test clients that walk and talk. It ended with the
  evacuation, nobody was disconnected and the next round started. During the
  shift a tick took 5.8 ms on average and at most 13.2 ms of the 33.3 ms
  available. Around the start of a round the server skipped about 110 ticks, and
  the longest pause for a player was 1.6 seconds.
- Two builds of each host from the same directory gave identical executables.
- Not checked: a login through the graphical launcher, and a shift with live
  players.

### Verify

| File | SHA-256 |
| --- | --- |
| standard `crucible-server` | `4c5647d88404363a5247c667b85b5cbb6617fa1ad07eac1758015fd3d49436df` |
| campaign `crucible-server` | `f5d4cdf3876027a6631704ca5a4c49903311711a259fcd44cec96183b6ab11bb` |

- `SHA256SUMS` lists the four archives, the package among them.
  `host-build.json` in each host names the hash of its executable and of the
  package it accepts.
- Public key fingerprints (first 16 hexadecimal characters of the SHA-256 of
  the DER public key): package key `e2ed517e4dbe8b35`, host policy key
  `ef25e973af010ff4`. They are the same keys as in 0.87.0.
- `docs/02-quickstart.md` has the commands.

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
