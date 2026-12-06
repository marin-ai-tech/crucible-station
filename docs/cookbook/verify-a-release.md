# Verify a release download

Before you install anything, check that the five release assets are the ones the maintainer signed. This recipe
checks the checksums, the key fingerprints, the package signature, both host policy signatures and the trust anchors
inside each host distribution. It needs only `sha256sum`, `tar`, `cmp` and OpenSSL 3.

## On this page

- [Goal](#goal)
- [Before you start](#before-you-start)
- [Steps](#steps)
- [Check the result](#check-the-result)
- [What can go wrong](#what-can-go-wrong)
- [Terms](#terms)
- [See also](#see-also)

## Goal

Every checksum matches, both public keys have the published fingerprints, and every signature prints
`Signature Verified Successfully`.

## Before you start

- Download the five assets of release 0.87.0 into one empty directory: `crucible-station-0.87.0-source.tar.gz`,
  `station-0.87.0.tar`, `crucible-station-host-standard-0.2.0-linux-x86_64.tar.gz`,
  `crucible-station-host-campaign-0.2.0-linux-x86_64.tar.gz` and `SHA256SUMS`.
- Get the published key fingerprints through a channel you trust: package key `e2ed517e4dbe8b35`, host policy key
  `ef25e973af010ff4` (first 16 hex characters of the SHA-256 of the DER public key).

## Steps

1. Check the checksums, unpack the source and verify the package signature:

   ```sh
   sha256sum -c SHA256SUMS
   tar -xzf crucible-station-0.87.0-source.tar.gz
   keys=crucible-station-0.87.0-source/keys
   mkdir verify
   tar -xf station-0.87.0.tar -C verify manifest.json manifest.ed25519
   openssl pkeyutl -verify -pubin -inkey "$keys/station-package.pub.pem" \
     -rawin -in verify/manifest.json -sigfile verify/manifest.ed25519
   ```

2. Compare the key fingerprints with the published values:

   ```sh
   openssl pkey -pubin -in "$keys/station-package.pub.pem" -outform DER | sha256sum
   openssl pkey -pubin -in "$keys/station-host-policy.pub.pem" -outform DER | sha256sum
   ```

3. Unpack both host distributions, check their own checksums and verify their host policies:

   ```sh
   for variant in standard campaign; do
     tar -xzf "crucible-station-host-$variant-0.2.0-linux-x86_64.tar.gz"
     d="crucible-station-host-$variant-0.87.0-linux-x86_64"
     (cd "$d" && sha256sum -c SHA256SUMS)
     openssl pkeyutl -verify -pubin -inkey "$keys/station-host-policy.pub.pem" \
       -rawin -in "$d/host-policy.json" -sigfile "$d/host-policy.sig"
   done
   ```

4. Compare the trust anchors in each distribution with `keys/`:

   ```sh
   for variant in standard campaign; do
     d="crucible-station-host-$variant-0.87.0-linux-x86_64"
     cmp "$d/tools/plugin-host-policy-lab/trusted_test_public.pem" "$keys/station-host-policy.pub.pem"
     cmp "$d/tools/plugin-signed-callback-lab/trusted_fixture_public.pem" "$keys/station-package.pub.pem"
   done
   ```

5. Optional: check the source exports.

   ```sh
   (cd crucible-station-0.87.0-source/plugin-source && sha256sum -c SHA256SUMS)
   (cd crucible-station-0.87.0-source/host-source && sha256sum -c SHA256SUMS)
   ```

## Check the result

- Every `sha256sum -c` line ends with `OK`.
- The fingerprints start with `e2ed517e4dbe8b35` (package) and `ef25e973af010ff4` (host policy).
- Each of the three `openssl pkeyutl -verify` commands prints `Signature Verified Successfully`.
- `cmp` prints nothing.

## What can go wrong

- **A checksum fails.** Download that asset again. Do not use it.
- **A fingerprint differs.** Stop. You have a different key than the one the maintainer published.
- **`cmp` prints a difference.** The anchor in that distribution is not the release key. Do not use that
  distribution.
- **The anchor names look like test files.** `trusted_test_public.pem` and `trusted_fixture_public.pem` are the
  release trust anchors despite their historical names.

## Terms

- [Trust anchor](../glossary.md#trust-anchor) — a public key file the tools pin.
- [Host policy](../glossary.md#host-policy) — the signed list of host executables the runner accepts.
- [Package](../glossary.md#package) — the signed Station archive.

## See also

- [Install the package](install-the-package.md) — the next step.
- [Quickstart](../02-quickstart.md) — verify, install and run in one pass.
- [Package reference](../reference/package.md) — what the archive contains.
