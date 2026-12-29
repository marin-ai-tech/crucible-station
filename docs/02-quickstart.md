# Quickstart

This page takes you from an empty directory to a running Station server on your own machine. You verify the release,
install the signed package and start a shift. You need no compiler. When this works, [Host a server](host-a-server.md)
shows how to let other people join.

If you only want to play on somebody's server, read [How to play](game/how-to-play.md) instead.

## On this page

- [Before you start](#before-you-start) — the machine and the files.
- [1. Download and verify](#1-download-and-verify) — checksums, signatures and key fingerprints.
- [2. Install the package](#2-install-the-package)
- [3. Start the server](#3-start-the-server)
- [4. Join and stop](#4-join-and-stop)
- [If something is refused](#if-something-is-refused) — the usual causes.
- [Terms](#terms)
- [See also](#see-also)

## Before you start

- A Linux x86-64 machine with glibc 2.35 or newer.
- Python 3.12 and OpenSSL 3 with Ed25519 support.
- To play: the official launcher from the [Space Station 14 site](https://spacestation14.com/), on this or another
  machine, and a Space Station 14 account to sign in to it. To let it join, you also build a client archive; see
  step 4.
- The five assets of the [0.88.1 release](https://github.com/marin-ai-tech/crucible-station/releases):
  `crucible-station-0.88.1-source.tar.gz`, `station-0.88.1.tar`,
  `crucible-station-host-standard-0.3.0-linux-x86_64.tar.gz`,
  `crucible-station-host-campaign-0.3.0-linux-x86_64.tar.gz` and `SHA256SUMS`.

This page uses `~/station` as the working directory and `~/station/downloads` for the assets.

## 1. Download and verify

1. Put the five assets into one empty directory:

   ```sh
   mkdir -p ~/station/downloads
   cd ~/station/downloads
   ```

2. Run the verification commands there:

   ```sh
   sha256sum -c SHA256SUMS
   tar -xzf crucible-station-0.88.1-source.tar.gz
   keys=crucible-station-0.88.1-source/keys
   mkdir verify
   tar -xf station-0.88.1.tar -C verify manifest.json manifest.ed25519
   openssl pkeyutl -verify -pubin -inkey "$keys/station-package.pub.pem" \
     -rawin -in verify/manifest.json -sigfile verify/manifest.ed25519
   tar -xzf crucible-station-host-standard-0.3.0-linux-x86_64.tar.gz
   d=crucible-station-host-standard-0.88.1-linux-x86_64
   (cd "$d" && sha256sum -c --quiet SHA256SUMS)
   openssl pkeyutl -verify -pubin -inkey "$keys/station-host-policy.pub.pem" \
     -rawin -in "$d/host-policy.json" -sigfile "$d/host-policy.sig"
   ```

   Every `openssl` command must print `Signature Verified Successfully`.

3. Check the key fingerprints before you trust the keys:

   ```sh
   openssl pkey -pubin -in "$keys/station-package.pub.pem" -outform DER | sha256sum
   openssl pkey -pubin -in "$keys/station-host-policy.pub.pem" -outform DER | sha256sum
   ```

   The first 16 hexadecimal characters must be `e2ed517e4dbe8b35` for the package key and `ef25e973af010ff4` for the
   host policy key. Compare them with a copy of the release notes that you got through a channel you trust.

4. The host carries its own copies of the two keys under historical file names. Make sure that they are the same:

   ```sh
   cmp "$d/tools/plugin-host-policy-lab/trusted_test_public.pem" "$keys/station-host-policy.pub.pem"
   cmp "$d/tools/plugin-signed-callback-lab/trusted_fixture_public.pem" "$keys/station-package.pub.pem"
   ```

   No output means that the files are identical.

## 2. Install the package

Go to the host directory, copy the example settings and install the package:

```sh
cd ~/station/downloads/crucible-station-host-standard-0.88.1-linux-x86_64
cp server.example.toml server.toml
./station-server install ~/station/downloads/station-0.88.1.tar
./station-server check
```

`install` checks the signature, the compatibility and the hash of every file in the package before it selects it.
`check` reads the settings and checks the host, the package and the map of the selected mode. It must end with
`The server can start`. It does not check whether the port is free.

## 3. Start the server

```sh
./station-server run
```

Wait for the line that starts with `Station is ready`. The default settings run the `shift` mode: a full shift on the
Grand station, with a two-minute lobby, at most one hour of play and a random choice between a calm shift and an
antagonist. The next shift starts by itself.

Only programs on the same machine can connect until you change the address.

## 4. Join and stop

1. The launcher gets its client files from your server, so build the client archive once. This needs Git, the .NET 10
   SDK, about 4 GB of free space and several minutes. In another terminal, in the same directory:

   ```sh
   ./build-client-zip --work ~/station/client-source --output ~/station/client.zip
   ```

2. Set `client_zip` in the `[files]` section of `server.toml` to the full path of `client.zip`, and start the server
   again. It now prints the address for the launcher.
3. In the launcher, connect directly to the address `ss14://localhost:1212`. If the launcher runs on another machine,
   [open the server](host-a-server.md#open-the-server-to-players) first.
4. Pick a job, press Ready and play. [How to play](game/how-to-play.md) helps with the first shift.
5. To stop the server, type `quit` or press Ctrl+C in its terminal. From another terminal, use `./station-server stop`.

## If something is refused

| Symptom | Likely cause | What to do |
| --- | --- | --- |
| `sha256sum -c` reports `FAILED` | A damaged or incomplete download | Download the asset again |
| `openssl` does not print `Signature Verified Successfully` | Wrong key, or changed bytes | Check the key fingerprints. Do not install |
| `install` refuses the package | The package and the host are from different releases, or the file is damaged | Use both files from the same release |
| `check` or `run` refuses the host | `crucible-server` is not the one the signed policy names | Unpack the host again |
| `unsafe or oversized file` | Files were copied without their access rights, or belong to another account | Unpack the archive as the account that runs the server |
| `untrusted fixture key` | The package was signed with another key | The released host runs only the released package. See [Extending Station](extending/README.md#what-you-cannot-do-with-the-public-tree) |

More cases are in [Host a server](host-a-server.md#common-problems).

## Terms

- [Host distribution](glossary.md#host-distribution) and [host policy](glossary.md#host-policy)
- [Trust anchor](glossary.md#trust-anchor) and [key fingerprint](glossary.md#key-fingerprint)
- [Installer](glossary.md#installer) and [store](glossary.md#store)
- [Profile](glossary.md#profile)

## See also

- [Host a server](host-a-server.md) — settings, network, service and updates.
- [The game](game/README.md) — what you have just started.
- [The operator](handbook/01-operator.md) — recovery, the admin console and scenarios.
- [Operator guide](../plugin-source/docs/operator-guide.md) — the guide shipped with the plugin source.
