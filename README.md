# Crucible Station

Crucible Station is a multiplayer game about one shift on a space station, and
the server that runs it. Up to 30 players take jobs, from the Captain to the
Janitor, keep the station working and try to be on the evacuation shuttle when
it leaves. Some shifts are quiet. In others there is a thief, a revolution or
something worse on board.

Players connect with the official Space Station 14 launcher. The server is an
independent implementation written in Rust on
[Crucible Core](https://github.com/marin-ai-tech/crucible-core). It works on
its own: no external services, keys or accounts are needed, and every part in
the game is played by a person or by fixed server rules.

The current release is **0.88.1**, a field prerelease for Linux x86-64.

## Where to go

| You want to | Read |
| --- | --- |
| Know what the game is | [The game](docs/game/README.md), [jobs](docs/game/jobs.md), [antagonist modes](docs/game/modes.md) |
| Play | [How to play](docs/game/how-to-play.md) |
| Run a server | [Quickstart](docs/02-quickstart.md), then [Host a server](docs/host-a-server.md) |
| Know the exact rules | [Mechanics](docs/mechanics/README.md) |
| Change or build Station | [Extending Station](docs/extending/README.md), [cookbook](docs/cookbook/README.md) |
| Find anything else | [Documentation index](docs/README.md) |

## Start a server

After you have [verified the release](docs/02-quickstart.md#1-download-and-verify)
and unpacked the `standard` host, run this inside its directory:

```sh
cp server.example.toml server.toml
./station-server install ../station-0.88.1.tar
./station-server check
./station-server run
```

The server listens only on the local machine until you change its address. For
the launcher you also need a client archive. The release contains no client
files; `./build-client-zip` builds the archive on your machine from the
official Space Station 14 repository.

## What a release contains

Each GitHub release carries exactly these assets.

| Asset | What it is |
| --- | --- |
| `crucible-station-<version>-source.tar.gz` | This repository tree at the release tag: documentation, workflow, public keys, and the plugin and host source exports. |
| `station-<version>.tar` | The signed Station package (an uncompressed USTAR archive with `manifest.json`, `manifest.ed25519` and the payload). |
| `crucible-station-host-standard-<core>-linux-x86_64.tar.gz` | The host for an ordinary server, built for Core `<core>`. Features: `plugin-tick-lab`. |
| `crucible-station-host-campaign-<core>-linux-x86_64.tar.gz` | The same host with a test campaign extension. Features: `plugin-tick-lab` and `campaign-testbed`. |
| `SHA256SUMS` | SHA-256 of the four archives above. |

Each host distribution holds the `crucible-server` executable, the
`station-server` and `build-client-zip` commands with an example settings file,
the test bench and installer scripts, the public trust anchors, the signed host
policy (`host-policy.json`, `host-policy.sig`), the licenses, the third-party
notices and its own `SHA256SUMS`. The archive name carries the Core version the
host was built for. The directory inside carries the Station version, for
example `crucible-station-host-standard-0.88.1-linux-x86_64/`.

## Repository layout

| Path | Content |
| --- | --- |
| `docs/` | The game, the quickstart, server hosting, handbook by role, mechanics, extending guides, cookbook, worked examples, reference and glossary. Start at `docs/README.md`. |
| `plugin-source/` | Reviewed source export for the Station package: native callback, preset data, maps, prototypes, admin panel, builder and the English guides in `plugin-source/docs/`. Its own `SHA256SUMS` and `SOURCE-MANIFEST.json` list every file. |
| `host-source/` | Reviewed source export of the Crucible host subset that links the plugin loader. Its own `SHA256SUMS` and `SOURCE-MANIFEST.json` list every file. |
| `keys/` | The two public Ed25519 keys: `station-package.pub.pem` (package signature) and `station-host-policy.pub.pem` (host policy signature). |
| `HOST-SOURCE-MANIFEST.json` | License and SHA-256 of every file in `host-source/`, checked by the release workflow. |
| `VERSION`, `CHANGELOG.md` | Current version and release history. The changelog section of a version becomes its release notes. |
| `MAINTAINING.md` | How a release is prepared and published. |
| `.github/` | The publication workflow and the tag ruleset. |

## Trust

The package and the host are signed with two Ed25519 keys. The first 16
hexadecimal characters of their SHA-256 fingerprints are `e2ed517e4dbe8b35` for
the package key and `ef25e973af010ff4` for the host policy key. The
[quickstart](docs/02-quickstart.md#1-download-and-verify) has the commands that
check the archives, both signatures and the fingerprints. Compare the
fingerprints with the values in the release notes before you trust a key.

The source exports are checked on their own: run `sha256sum -c SHA256SUMS` in
`plugin-source/` and in `host-source/`.

## Limits

- The package is for Linux x86-64 hosts and Crucible Core from 0.3.0 up to, but
  not including, 0.4.0.
- The server does not check Space Station 14 accounts. Anyone who can reach its
  port can join under any name.
- The native plugin runs with the host's privileges. A signature shows which
  signer approved the package bytes; it does not isolate the code. Install
  only packages whose signer you trust.
- The source exports are for reading and building. `cargo test` is not
  supported on the host export, because tests and development dependencies
  are removed from it.
- The signing keys are held by the maintainer. No private key is part of this
  repository or of any release.

## License

The code in this repository is available under `MIT OR Apache-2.0`; see
`LICENSE-MIT` and `LICENSE-APACHE`. Station maps and prototypes include
selected Space Station 14 records under the MIT license. See
`THIRD_PARTY_NOTICES.md`; the manifests inside `plugin-source/` and
`host-source/` record the license of every file.

This repository contains no game client and no client assets. The screenshots in
`docs/assets/` show Space Station 14 art under CC BY-SA 3.0; see
[`docs/IMAGE-CREDITS.md`](docs/IMAGE-CREDITS.md). Crucible Station is not
affiliated with the Space Station 14 project.
