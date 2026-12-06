# Quickstart

This page takes you from an empty directory to a running Greenshift round with two clients. You verify the five
release assets, install the signed package with the installer of the `standard` host, start the signed runner and
connect your clients. The commands come from the repository `README.md` and the
[operator guide](../plugin-source/docs/operator-guide.md). You need no compiler.

## On this page

- [Before you start](#before-you-start) — the machine and the client.
- [1. Download and verify](#1-download-and-verify) — checksums, signatures and key fingerprints.
- [2. Check the trust anchors](#2-check-the-trust-anchors) — the keys inside the host distribution.
- [3. Install the package](#3-install-the-package) — put the package into a private store.
- [4. Run Greenshift](#4-run-greenshift) — start the signed runner.
- [5. Connect clients and stop](#5-connect-clients-and-stop) — join the round and shut down cleanly.
- [If something is refused](#if-something-is-refused) — the usual causes.
- [Terms](#terms)
- [See also](#see-also)

## Before you start

- A Linux x86-64 machine with glibc 2.35 or newer.
- Python 3.12 and OpenSSL 3 with Ed25519 support.
- Two compatible game clients, obtained separately. The release does not include a client.
- The five assets of the [0.87.0 release](https://github.com/marin-ai-tech/crucible-station/releases):
  `crucible-station-0.87.0-source.tar.gz`, `station-0.87.0.tar`,
  `crucible-station-host-standard-0.2.0-linux-x86_64.tar.gz`,
  `crucible-station-host-campaign-0.2.0-linux-x86_64.tar.gz` and `SHA256SUMS`.

This page uses `~/station` as the working root and `~/station/downloads` for the assets. For a server that others
rely on, use an operator-owned directory and a service account, as the [operator chapter](handbook/01-operator.md)
describes.

## 1. Download and verify

1. Put the five assets into one empty directory:

   ```sh
   mkdir -p ~/station/downloads
   cd ~/station/downloads
   ```

2. Run the verification commands from the repository `README.md` in that directory:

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

3. Check the key fingerprints before you trust a key:

   ```sh
   openssl pkey -pubin -in "$keys/station-package.pub.pem" -outform DER | sha256sum
   openssl pkey -pubin -in "$keys/station-host-policy.pub.pem" -outform DER | sha256sum
   ```

   The first 16 hexadecimal characters must be `e2ed517e4dbe8b35` for the package key and `ef25e973af010ff4` for the
   host policy key. Compare them with a copy of the release notes that you got through a channel you trust.

## 2. Check the trust anchors

Each host distribution carries the two public keys under historical file names. Despite the words "test" and
"fixture", they are the release trust anchors. Compare them with `keys/`:

```sh
d=crucible-station-host-standard-0.87.0-linux-x86_64
cmp "$d/tools/plugin-host-policy-lab/trusted_test_public.pem" "$keys/station-host-policy.pub.pem"
cmp "$d/tools/plugin-signed-callback-lab/trusted_fixture_public.pem" "$keys/station-package.pub.pem"
```

No output means the files are identical.

The runner reads four trust files only if they belong to the account that runs it and have mode `0600`; it refuses
any other mode with `unsafe or oversized file`. The archive stores them with mode `0644`, so restrict them once.
This step comes from the runner source; the release documents do not show it:

```sh
chmod 0600 "$d"/tools/plugin-host-policy-lab/trusted_test_anchor.json \
  "$d"/tools/plugin-host-policy-lab/trusted_test_public.pem \
  "$d"/tools/plugin-signed-callback-lab/trusted_fixture_anchor.json \
  "$d"/tools/plugin-signed-callback-lab/trusted_fixture_public.pem
```

The change of mode does not affect the distribution checksums.

## 3. Install the package

1. Go to the `standard` host directory and print its compatibility values:

   ```sh
   cd ~/station/downloads/crucible-station-host-standard-0.87.0-linux-x86_64
   ./crucible-server --signed-station-compatibility
   ```

   The client schema SHA-256 of this release is
   `8ad35d71c6d8478afb27264115fe96477103e4675e628f69601ae15ec358d8a0`.

2. Set the two values the installer needs. Use the absolute path of the package key you verified:

   ```sh
   export STATION_PACKAGE_PUBLIC_KEY="$HOME/station/downloads/crucible-station-0.87.0-source/keys/station-package.pub.pem"
   export STATION_SCHEMA_SHA256=8ad35d71c6d8478afb27264115fe96477103e4675e628f69601ae15ec358d8a0
   ```

3. Create the private directories and install. This is the command from the operator guide:

   ```bash
   archive="$HOME/station/downloads/station-0.87.0.tar"
   root="$HOME/station"
   mkdir -p -m 0700 "$root/store" "$root/data" "$root/checkpoints"
   modules=()
   for module in rounds light power-grid crafting substances comms access combat environment \
     station-door-wiring device-network device-timer device-controls device-wiring \
     device-pressure-alarm device-gas-alarm device-fire-alarm power-cell-slot pacman-fuel \
     transport status ai; do
     modules+=(--module "$module")
   done
   python3 -E -s -B tools/plugin-preflight/install_package.py install \
     --store "$root/store" --id station --core 0.2.0 --abi 1 --os linux --arch x86_64 \
     --schema-sha256 "$STATION_SCHEMA_SHA256" \
     "${modules[@]}" --trusted-key "$STATION_PACKAGE_PUBLIC_KEY" --archive "$archive"
   ```

   The installer checks the signature, the list of 22 modules, the schema value and the hash of every payload file
   before it selects the package.

## 4. Run Greenshift

Start the signed runner from the same host directory. `greenshift` is the default profile. It runs the
`StationGrandGreenshift` preset on the Grand map, with at most three playable crew slots occupied at a time.

```bash
python3 -I tools/plugin-signed-callback-lab/runner.py \
  --crucible-tick-host --serve-grand --station-profile greenshift \
  --installed-store "$HOME/station/store" \
  --profiles "$HOME/station/data/profiles.sqlite" \
  --metrics-db "$HOME/station/data/ticks.sqlite" \
  ./crucible-server ./host-policy.json ./host-policy.sig
```

- `--profiles` keeps player profiles in a SQLite file between sessions.
- `--metrics-db` records the tick history.
- The last three arguments are the host executable and its signed host policy. The runner refuses an executable that
  the policy does not pin.

Wait until the runner prints its listening address, a line that starts with `signed-station-listening:`. The
listener binds to the loopback address of the host, so plan how your clients reach it, for example through an SSH
tunnel.

## 5. Connect clients and stop

1. Connect two compatible clients to the listening address over the network path you prepared.
2. Join the map and select roles in the lobby.
3. To stop, type `quit` on the runner's standard input. This is the normal shutdown.

The runner also stops the listener by itself 300 seconds after it opened, and at once if its standard input
closes, for example when you start it with `< /dev/null`. Keep the terminal open, and plan a session of at most five
minutes. Both rules come from the runner source (`SERVER_WINDOW`); they were not measured in a session.

To try recovery later, start with `--rollback-witness "$HOME/station/checkpoints/round.json"` and let an active round
run for at least one tick before you stop. Use a fresh witness path for each session. The
[operator chapter](handbook/01-operator.md#s1-5) explains recovery.

## If something is refused

| Symptom | Likely cause | What to do |
| --- | --- | --- |
| `sha256sum -c` reports `FAILED` | A damaged or incomplete download | Download the asset again. |
| `openssl` does not print `Signature Verified Successfully` | Wrong key, or changed bytes | Check the key fingerprints. Do not install. |
| The installer refuses the archive | Wrong key path, schema value or module list | Use the verified package key, the schema value printed by the host and all 22 modules. |
| The runner refuses the host | The executable is not the one the host policy pins | Use the `crucible-server` from the same distribution as `host-policy.json`. |
| `--station-profile` rejects the name | The name is not one of the 17 profiles | Use a name from the [profile reference](reference/profiles-and-presets.md). |
| The runner prints `unsafe or oversized file` | A trust file is not mode `0600` or not owned by you | Run the `chmod` in [step 2](#2-check-the-trust-anchors) as the account that runs the server. |
| The runner prints `untrusted fixture key` or `unapproved synthetic fixture` | The selected package is not the released one, for example a package you signed yourself | The shipped runner serves only the release package. See [Extending Station](extending/README.md#what-you-cannot-do-with-the-public-tree). |

## Terms

- [Host distribution](glossary.md#host-distribution) and [host policy](glossary.md#host-policy)
- [Trust anchor](glossary.md#trust-anchor) and [key fingerprint](glossary.md#key-fingerprint)
- [Installer](glossary.md#installer) and [store](glossary.md#store)
- [Runner](glossary.md#runner) and [profile](glossary.md#profile)
- [Client schema fingerprint](glossary.md#client-schema-fingerprint)
- [Rollback witness](glossary.md#rollback-witness)

## See also

- [The operator](handbook/01-operator.md) — profiles, recovery, updates and the admin console.
- [A first field session](examples/first-field-session.md) — the same steps with recovery, end to end.
- [Runner and installer options](reference/runner-cli.md) — every flag.
- [Operator guide](../plugin-source/docs/operator-guide.md) — the guide shipped with the plugin source.
