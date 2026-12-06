# Crucible Station

Crucible Station is a round-based station simulation for the
[Crucible](https://github.com/marin-ai-tech/crucible-core) server. Crew roles
interact through access control, power, atmosphere, communications,
engineering, research, medicine, cargo and service systems on the Grand map;
some of these systems run only in the acceptance scenarios, as the
[mechanics overview](docs/mechanics/README.md) shows.
Station is delivered as a signed plugin package that a Crucible host verifies
before it loads the native library. Players connect with a compatible game
client that you obtain separately. This repository contains no client assets;
the few screenshots in the documentation are credited in
[`docs/IMAGE-CREDITS.md`](docs/IMAGE-CREDITS.md).

The current release is **0.87.0**, a field prerelease for Crucible Core 0.2.0
up to, but not including, 0.3.0, on Linux x86-64.

**Documentation:** start at [`docs/README.md`](docs/README.md) for the
quickstart, the handbook for operators, content designers, plugin developers
and release maintainers, the mechanics, the extending guides, the cookbook and
the glossary.

## What a release contains

Each GitHub release carries exactly these assets.

| Asset | What it is |
| --- | --- |
| `crucible-station-<version>-source.tar.gz` | This repository tree at the release tag: documentation, workflow, public keys, and the plugin and host source exports. |
| `station-<version>.tar` | The signed Station package (an uncompressed USTAR archive with `manifest.json`, `manifest.ed25519` and the payload). |
| `crucible-station-host-standard-<core>-linux-x86_64.tar.gz` | Prebuilt `standard` host distribution, built for Core `<core>`. Features: `plugin-tick-lab`. |
| `crucible-station-host-campaign-<core>-linux-x86_64.tar.gz` | Prebuilt `campaign` host distribution. Features: `plugin-tick-lab` and `campaign-testbed`. |
| `SHA256SUMS` | SHA-256 of the four archives above. |

Each host distribution holds the `crucible-server` executable, the runner and
installer scripts, the public trust anchors, the signed host policy
(`host-policy.json`, `host-policy.sig`), the licenses, the third-party notices
and its own `SHA256SUMS`. The archive name carries the Core version the host
was built for. The directory inside carries the Station version, for example
`crucible-station-host-standard-0.87.0-linux-x86_64/`.

## Repository layout

| Path | Content |
| --- | --- |
| `plugin-source/` | Reviewed source export for the Station package: native callback, preset data, maps, prototypes, admin panel, builder and the English guides in `plugin-source/docs/`. Its own `SHA256SUMS` and `SOURCE-MANIFEST.json` list every file. |
| `host-source/` | Reviewed source export of the Crucible host subset that links the plugin loader. Its own `SHA256SUMS` and `SOURCE-MANIFEST.json` list every file. |
| `docs/` | Extended documentation: quickstart, handbook by role, mechanics, extending guides, cookbook, worked examples, reference and glossary. Start at `docs/README.md`. |
| `keys/` | The two public Ed25519 keys: `station-package.pub.pem` (package signature) and `station-host-policy.pub.pem` (host policy signature). |
| `HOST-SOURCE-MANIFEST.json` | License and SHA-256 of every file in `host-source/`, checked by the release workflow. |
| `VERSION`, `CHANGELOG.md` | Current version and release history. The changelog section of a version becomes its release notes. |
| `MAINTAINING.md` | How a release is prepared and published. |
| `.github/` | The publication workflow and the tag ruleset. |

## Verify a release

Download the five assets of a release into one empty directory and run the
commands below there. Compare the key fingerprints with the values printed in
the release notes before you trust a key: compute a fingerprint with
`openssl pkey -pubin -in <key> -outform DER | sha256sum`. The first 16
hexadecimal characters must be `e2ed517e4dbe8b35` for the package key and
`ef25e973af010ff4` for the host policy key.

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

Each host distribution also contains two copies of the public keys under the
names `tools/plugin-host-policy-lab/trusted_test_public.pem` and
`tools/plugin-signed-callback-lab/trusted_fixture_public.pem`. Despite those
historical names they are the release trust anchors, byte-identical to the
files in `keys/`. Compare them with `keys/` before you use a distribution.

The source exports are checked on their own: run `sha256sum -c SHA256SUMS` in
`plugin-source/` and in `host-source/`.

## Install and build

Before the first run of a host distribution, set its four trust files to mode
`0600`: the runner refuses trust files that other users can read, and an
archive unpacked with the usual `umask 022` leaves them at `0644`.

```sh
chmod 600 tools/plugin-host-policy-lab/trusted_test_anchor.json \
  tools/plugin-host-policy-lab/trusted_test_public.pem \
  tools/plugin-signed-callback-lab/trusted_fixture_anchor.json \
  tools/plugin-signed-callback-lab/trusted_fixture_public.pem
```

Run it inside the unpacked `crucible-station-host-<variant>-0.87.0-linux-x86_64/`
directory. The [quickstart](docs/02-quickstart.md) walks through the whole run.

Follow `plugin-source/docs/operator-guide.md` to install the package into a
host, run it, attach the Crucible administrator console, update and roll
back, and rebuild the host or the package from source. The guide for the
package builder is `plugin-source/tools/station-release/PLUGIN.md`. The host
build is described in `host-source/README.md`.

## Limits

- The package is for Linux x86-64 hosts and Crucible Core 0.2.x.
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
`host-source/` record the license of every file. The screenshots in
`docs/assets/` show Space Station 14 art under CC BY-SA 3.0; see
`docs/IMAGE-CREDITS.md`.
