# Crucible Station

Crucible Station is a round-based station simulation for the
[Crucible](https://github.com/marin-ai-tech/crucible-core) server. A crew of players takes jobs on a space
station and works through access control, power, atmosphere, medicine, cargo, security and service systems
until the round ends. Station is delivered as a signed plugin package that a Crucible host verifies before it
loads the native library. Players connect with a compatible game client that you obtain separately.

The current release is **0.87.0**, a field prerelease for Crucible Core 0.2.0 up to, but not including, 0.3.0,
on Linux x86-64.

**[Documentation](docs/README.md)** · **[Quickstart](docs/02-quickstart.md)** ·
**[Mechanics](docs/mechanics/README.md)** · **[Cookbook](docs/cookbook/README.md)** ·
**[Releases](https://github.com/marin-ai-tech/crucible-station/releases)**

## On this page

- [📷 Screenshots](#-screenshots)
- [✨ At a glance](#-at-a-glance)
- [📚 Documentation](#-documentation)
- [📦 What a release contains](#-what-a-release-contains)
- [🔐 Verify a release](#-verify-a-release)
- [🔧 Install and build](#-install-and-build)
- [📁 Repository layout](#-repository-layout)
- [🚧 Limits](#-limits)
- [📜 License](#-license)

## 📷 Screenshots

| Roles and objectives | End of round | Crafting |
| --- | --- | --- |
| [![A character window for a Passenger with the objective "Emergency inspection".](docs/assets/station-roles-briefing-playtest.png)](docs/assets/station-roles-briefing-playtest.png) | [![The Round End Summary window for a station evacuation.](docs/assets/station-rounds-playtest.png)](docs/assets/station-rounds-playtest.png) | [![The autolathe window with a screwdriver recipe and the build queue.](docs/assets/station-crafting-playtest.png)](docs/assets/station-crafting-playtest.png) |
| The character window shows the job and its objectives. | The round summary shows who evacuated and who stayed. | The autolathe turns materials into tools. |

Early Crucible Station playtests on a small test map, shown in the Space Station 14 client. Game art and
interface are by Space Station 14 contributors and the original authors, under CC BY-SA 3.0; full credits are in
[`docs/IMAGE-CREDITS.md`](docs/IMAGE-CREDITS.md). This repository does not include client assets.

## ✨ At a glance

| What | In 0.87.0 |
| --- | --- |
| Maps | Grand (3,459 entities, nine sectors), Classic, five supporting maps and an arena layout |
| Profiles you can start | 17, from Greenshift and evacuation to zombie, revolution, wizard and deathmatch |
| Round presets | 23: 14 selected by profiles, 9 that run only in the scenario harness |
| Roles and departments | 25 roles in 10 departments, 7 radio channels |
| Host modules | 22 required by the package |
| Acceptance | 74 scenarios, 599 checked outcomes, all passed on the signed bytes |

Some systems that the code supports run only in the acceptance scenarios, not in a profile you can start. The
[mechanics overview](docs/mechanics/README.md) shows where each one is available.

## 📚 Documentation

The full set lives in [`docs/`](docs/README.md). The most used pages:

**🚀 Start here**
[What Crucible Station is](docs/01-what-is-station.md) ·
[Quickstart](docs/02-quickstart.md) ·
[Architecture](docs/03-architecture.md) ·
[Glossary](docs/glossary.md)

**🧭 Handbook by role**
[Operator](docs/handbook/01-operator.md) ·
[Content designer](docs/handbook/02-content-designer.md) ·
[Plugin developer](docs/handbook/03-plugin-developer.md) ·
[Release maintainer](docs/handbook/04-release-maintainer.md)

**⚙️ Mechanics**
[Overview](docs/mechanics/README.md) ·
[Crew and access](docs/mechanics/crew-and-access.md) ·
[Engineering and power](docs/mechanics/engineering-and-power.md) ·
[Atmosphere and hazards](docs/mechanics/atmosphere-and-hazards.md) ·
[Medical and chemistry](docs/mechanics/medical-and-chemistry.md) ·
[Service](docs/mechanics/service.md) ·
[Cargo and salvage](docs/mechanics/cargo-and-salvage.md) ·
[Security](docs/mechanics/security.md) ·
[Science](docs/mechanics/science.md) ·
[Comms](docs/mechanics/comms.md) ·
[Rounds and profiles](docs/mechanics/rounds-and-profiles.md) ·
[Antagonists and modes](docs/mechanics/antagonists-and-modes.md)

**🧩 Extending**
[Overview](docs/extending/README.md) ·
[Data and prototypes](docs/extending/data-and-prototypes.md) ·
[Presets and profiles](docs/extending/presets-and-profiles.md) ·
[Maps](docs/extending/maps.md) ·
[Admin panel](docs/extending/admin-panel.md) ·
[Native ABI](docs/extending/native-abi.md) ·
[Host modules](docs/extending/host-modules.md) ·
[Scenarios](docs/extending/scenarios.md) ·
[Build, sign and install](docs/extending/build-sign-install.md)

**🍳 Cookbook**
[All recipes](docs/cookbook/README.md) ·
[Verify a release](docs/cookbook/verify-a-release.md) ·
[Install the package](docs/cookbook/install-the-package.md) ·
[Run a session](docs/cookbook/run-a-session.md) ·
[Choose a host variant](docs/cookbook/choose-a-host-variant.md) ·
[Update and roll back](docs/cookbook/update-and-roll-back.md) ·
[Recover a round](docs/cookbook/recover-a-round.md) ·
[Attach the admin console](docs/cookbook/attach-the-admin-console.md) ·
[Change a role kit or access](docs/cookbook/change-a-role-kit-or-access.md) ·
[Change slot limits](docs/cookbook/change-slot-limits.md) ·
[Adjust evacuation timing](docs/cookbook/adjust-evacuation-timing.md) ·
[Edit the admin panel](docs/cookbook/edit-the-admin-panel.md) ·
[Build a development package](docs/cookbook/build-a-development-package.md) ·
[Rebuild the host](docs/cookbook/rebuild-the-host.md) ·
[Run one scenario](docs/cookbook/run-one-scenario.md)

**💡 Worked examples**
[First field session](docs/examples/first-field-session.md) ·
[Custom Greenshift limits](docs/examples/custom-greenshift-limits.md)

**📖 Reference**
[Package](docs/reference/package.md) ·
[Profiles and presets](docs/reference/profiles-and-presets.md) ·
[Modules](docs/reference/modules.md) ·
[Scenarios](docs/reference/scenarios.md) ·
[Runner CLI](docs/reference/runner-cli.md) ·
[Limits](docs/reference/limits.md)

## 📦 What a release contains

Each GitHub release carries exactly these assets.

| Asset | What it is |
| --- | --- |
| `crucible-station-<version>-source.tar.gz` | This repository tree at the release tag: documentation, workflow, public keys, and the plugin and host source exports. |
| `station-<version>.tar` | The signed Station package (an uncompressed USTAR archive with `manifest.json`, `manifest.ed25519` and the payload). |
| `crucible-station-host-standard-<core>-linux-x86_64.tar.gz` | Prebuilt `standard` host distribution, built for Core `<core>`. Features: `plugin-tick-lab`. |
| `crucible-station-host-campaign-<core>-linux-x86_64.tar.gz` | Prebuilt `campaign` host distribution. Features: `plugin-tick-lab` and `campaign-testbed`. |
| `SHA256SUMS` | SHA-256 of the four archives above. |

Each host distribution holds the `crucible-server` executable, the runner and installer scripts, the public
trust anchors, the signed host policy (`host-policy.json`, `host-policy.sig`), the licenses, the third-party
notices and its own `SHA256SUMS`. The archive name carries the Core version the host was built for. The
directory inside carries the Station version, for example `crucible-station-host-standard-0.87.0-linux-x86_64/`.

## 🔐 Verify a release

Download the five assets of a release into one empty directory and run the commands below there. Compare the
key fingerprints with the values printed in the release notes before you trust a key: compute a fingerprint
with `openssl pkey -pubin -in <key> -outform DER | sha256sum`. The first 16 hexadecimal characters must be
`e2ed517e4dbe8b35` for the package key and `ef25e973af010ff4` for the host policy key.

```sh
sha256sum -c SHA256SUMS
tar -xzf crucible-station-0.87.0-source.tar.gz
keys=crucible-station-0.87.0-source/keys
mkdir verify
tar -xf station-0.87.0.tar -C verify manifest.json manifest.ed25519
openssl pkeyutl -verify -pubin -inkey "$keys/station-package.pub.pem" \
  -rawin -in verify/manifest.json -sigfile verify/manifest.ed25519
for variant in standard campaign; do
  tar -xzf "crucible-station-host-$variant-0.2.0-linux-x86_64.tar.gz"
  d="crucible-station-host-$variant-0.87.0-linux-x86_64"
  (cd "$d" && sha256sum -c SHA256SUMS)
  openssl pkeyutl -verify -pubin -inkey "$keys/station-host-policy.pub.pem" \
    -rawin -in "$d/host-policy.json" -sigfile "$d/host-policy.sig"
done
```

Every `openssl` command must print `Signature Verified Successfully`.

Each host distribution also contains two copies of the public keys under the names
`tools/plugin-host-policy-lab/trusted_test_public.pem` and
`tools/plugin-signed-callback-lab/trusted_fixture_public.pem`. Despite those historical names they are the
release trust anchors, byte-identical to the files in `keys/`. Compare them with `keys/` before you use a
distribution.

The source exports are checked on their own: run `sha256sum -c SHA256SUMS` in `plugin-source/` and in
`host-source/`.

## 🔧 Install and build

Before the first run of a host distribution, set its four trust files to mode `0600`: the runner refuses trust
files that other users can read, and an archive unpacked with the usual `umask 022` leaves them at `0644`.

```sh
chmod 600 tools/plugin-host-policy-lab/trusted_test_anchor.json \
  tools/plugin-host-policy-lab/trusted_test_public.pem \
  tools/plugin-signed-callback-lab/trusted_fixture_anchor.json \
  tools/plugin-signed-callback-lab/trusted_fixture_public.pem
```

Run it inside the unpacked `crucible-station-host-<variant>-0.87.0-linux-x86_64/` directory. The
[quickstart](docs/02-quickstart.md) walks through the whole run.

Follow `plugin-source/docs/operator-guide.md` to install the package into a host, run it, attach the Crucible
administrator console, update and roll back, and rebuild the host or the package from source. The guide for
the package builder is `plugin-source/tools/station-release/PLUGIN.md`. The host build is described in
`host-source/README.md`.

## 📁 Repository layout

| Path | Content |
| --- | --- |
| `docs/` | Extended documentation: quickstart, handbook by role, mechanics, extending guides, cookbook, worked examples, reference and glossary. Start at `docs/README.md`. |
| `plugin-source/` | Reviewed source export for the Station package: native callback, preset data, maps, prototypes, admin panel, builder and the English guides in `plugin-source/docs/`. Its own `SHA256SUMS` and `SOURCE-MANIFEST.json` list every file. |
| `host-source/` | Reviewed source export of the Crucible host subset that links the plugin loader. Its own `SHA256SUMS` and `SOURCE-MANIFEST.json` list every file. |
| `keys/` | The two public Ed25519 keys: `station-package.pub.pem` (package signature) and `station-host-policy.pub.pem` (host policy signature). |
| `HOST-SOURCE-MANIFEST.json` | License and SHA-256 of every file in `host-source/`, checked by the release workflow. |
| `VERSION`, `CHANGELOG.md` | Current version and release history. The changelog section of a version becomes its release notes. |
| `MAINTAINING.md` | How a release is prepared and published. |
| `.github/` | The publication workflow and the tag ruleset. |

## 🚧 Limits

- The package is for Linux x86-64 hosts and Crucible Core 0.2.x.
- The native plugin runs with the host's privileges. A signature shows which signer approved the package bytes;
  it does not isolate the code. Install only packages whose signer you trust.
- The shipped runner accepts only packages signed with the release key. To run your own changes you need your
  own host build and trust anchor; see [Extending](docs/extending/README.md).
- The source exports are for reading and building. `cargo test` is not supported on the host export, because
  tests and development dependencies are removed from it.
- The signing keys are held by the maintainer. No private key is part of this repository or of any release.

## 📜 License

The code in this repository is available under `MIT OR Apache-2.0`; see `LICENSE-MIT` and `LICENSE-APACHE`.
Station maps and prototypes include selected Space Station 14 records under the MIT license. See
`THIRD_PARTY_NOTICES.md`; the manifests inside `plugin-source/` and `host-source/` record the license of every
file. The screenshots in `docs/assets/` show Space Station 14 art under CC BY-SA 3.0; see
`docs/IMAGE-CREDITS.md`.
