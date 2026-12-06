# Install, configure and rebuild Station

This guide covers the prebuilt Station 0.87.0 release first, then how to rebuild the parts from source. An operator who uses the prebuilt hosts and the signed package needs no compiler.

## Requirements

- Linux x86-64 with glibc 2.35 or newer.
- Python 3.12 and OpenSSL 3 with Ed25519 support.
- A compatible game client, obtained separately.
- For the administrator console, a Crucible Core 0.2.x administrator release.

## Check what you downloaded

1. Verify the checksums of the release assets with `sha256sum -c SHA256SUMS`, and the checksums inside an unpacked host distribution with the `SHA256SUMS` file it contains.
2. Obtain the public keys through a channel you trust and compare their fingerprints with the values in the release notes. The package signature is checked against `keys/station-package.pub.pem`, and the host policy signature against `keys/station-host-policy.pub.pem`.
3. Verify the signatures. The repository `README.md` and the release notes give the exact commands.

### The trust anchors inside a host distribution

Each host distribution carries two public keys under historical file names.

| File in the host distribution | What it is |
| --- | --- |
| `tools/plugin-host-policy-lab/trusted_test_public.pem` | The public key of the host policy signer. It is byte-identical to `keys/station-host-policy.pub.pem`. |
| `tools/plugin-signed-callback-lab/trusted_fixture_public.pem` | The public key of the package signer. It is byte-identical to `keys/station-package.pub.pem`. |

Despite the words "test" and "fixture" in their names, these two files are the release trust anchors of this distribution. The names were kept because the files are covered by the distribution checksums and the helper scripts look for them by name. Compare them with the files in `keys/` and with the fingerprints in the release notes before you rely on them. The matching `trusted_test_anchor.json` and `trusted_fixture_anchor.json` pin the policy hash, the host hash, the client schema value and the key fingerprints of that distribution.

## Install the verified package

1. Extract one host distribution archive into an operator-owned directory. Create a private store and use the distribution's installer to install the signed archive. Keep the profile, tick-history and checkpoint files in writable storage owned by the service account. Run the example from the extracted host directory. Set `STATION_PACKAGE_PUBLIC_KEY` to the absolute path of the Station package public key that you verified, and `STATION_SCHEMA_SHA256` to the value printed by `./crucible-server --signed-station-compatibility`. For this release it is `8ad35d71c6d8478afb27264115fe96477103e4675e628f69601ae15ec358d8a0`.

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

The installer verifies the signature, the module list, the schema value and every payload hash before it selects the package.

2. Start the signed runner from the host directory.

```bash
python3 -I tools/plugin-signed-callback-lab/runner.py \
  --crucible-tick-host --serve-grand --station-profile greenshift \
  --installed-store "$HOME/station/store" \
  --profiles "$HOME/station/data/profiles.sqlite" \
  --metrics-db "$HOME/station/data/ticks.sqlite" \
  ./crucible-server ./host-policy.json ./host-policy.sig
```

Wait for the listening address reported by the runner. Connect two compatible clients on the agreed network path, join the map and select roles. A normal shutdown uses `quit` on standard input. To exercise recovery, add `--rollback-witness "$HOME/station/checkpoints/round.json"` at startup and let an active round complete at least one tick before you shut down. Use a fresh witness path for each session.

The signed host policy (`host-policy.json` and `host-policy.sig`) pins the exact `crucible-server` executable of the distribution. A different executable, including one you rebuilt, is refused by that policy.

## Configure the admin console

Use the administrator from a Crucible Core 0.2.x release. It binds to loopback and starts a preconfigured executable with fixed arguments. Connect from a workstation with an SSH tunnel. Configure the `station` slot in `plugins.json` as the Core administrator guide describes. Set the store, the incoming archive directory, the package public key, the module allowlist and the compatibility fields printed by the host. The store and the incoming archive directory must be owned by the service account and private.

With `host`, `core` and `state` set to the respective absolute directories (`core` is the unpacked Core release), run the console against the signed runner.

```bash
crucible-admin --server /usr/bin/python3 --workdir "$host" \
  --metrics-db "$state/ticks.sqlite" --log "$state/station.log" \
  --plugins-config "$state/plugins.json" \
  --plugin-controller "$core/tools/plugin-preflight/admin_controller.py" -- \
  -I "$host/tools/plugin-signed-callback-lab/runner.py" --crucible-tick-host --serve-grand \
  --station-profile greenshift --installed-store "$state/store" \
  --profiles "$state/profiles.sqlite" \
  "$host/crucible-server" "$host/host-policy.json" "$host/host-policy.sig"
```

The **Plugins** section shows which version is selected, which package the managed host reports and the verified Station panel. In the console, select a prepared package while the host is stopped. Use the **Start engine** action to apply the selection at launch. The listener is scoped to a field session.

## Update and roll back

Stage the signed candidate while the current server runs. At the maintenance window, stop gracefully, retain the selected package identity and preserve the round witness and the closed profile database. Give the candidate its own writable copy of the checkpoint and the profiles. Select the verified candidate and confirm readiness with the selected core and package hashes.

If startup is refused, stop that process, restore the exact previous selection and prepare a fresh restore copy from the preserved checkpoint. Start the previous host and package against that state. Check that both clients regain their roles and bodies and can issue new input. Read the store state before you retry an operation that was reported as uncertain.

## Rebuild from source

Rebuilding produces files with different hashes. The shipped signatures, the signed host policy and the trust anchors cover only the shipped bytes. Use your own keys and policy for anything you build yourself. Do not reuse the release keys or ask a host to trust a package or executable it was not signed for.

### The host

The host source export holds the Rust workspace subset that `crucible-server` links. Run `sha256sum -c SHA256SUMS` in its directory, install a C compiler and the Rust toolchain pinned by `backend/rust-toolchain.toml`, and build from the `backend` directory.

```bash
cd backend
cargo build --locked --release -p crucible-server --no-default-features \
  --features plugin-tick-lab
cp target/release/crucible-server ../crucible-server-standard
cargo build --locked --release -p crucible-server --no-default-features \
  --features plugin-tick-lab,campaign-testbed
cp target/release/crucible-server ../crucible-server-campaign
```

The `campaign` variant adds the `campaign-testbed` feature. Cargo needs access to the crates.io index unless you provision the locked dependencies yourself; use `--offline` only after that. The release notes list the compiler, flags and build host used for the shipped executables. Byte-identical output needs the same source directory and flags. Print the compatibility values of a built host with `crucible-server --signed-station-compatibility`.

A host you build yourself needs its own signed host policy before the runner accepts it. The maintainer tool that signs host policies is not part of this release. The helper scripts in `tools/plugin-host-policy-lab` and `tools/plugin-host-binding-lab` of a host distribution show how a policy is checked.

### The package

The plugin source export documents the package builder in `tools/station-release/PLUGIN.md`. It needs a pinned source tree, the native library source and ABI header, the maps and prototypes, the version and compatibility values, a rights approval that names every input, and an Ed25519 signing key that you keep outside the source tree.

```bash
python3 -B tools/station-release/build_plugin.py \
  --source-commit "$SOURCE_COMMIT" \
  --schema-sha256 "$STATION_SCHEMA_SHA256" \
  --signing-key "$STATION_SIGNING_KEY" \
  --approval "$STATION_APPROVAL" \
  --output "$STATION_OUTPUT"
```

Both hosts must agree on the compatibility fields that the builder records. The builder compiles `payload/lib/station.so` and records the size and SHA-256 of every payload file in `manifest.json`. The signer signs the exact manifest bytes. The packaging step writes `manifest.json`, `manifest.ed25519` and the hashed regular payload files into an uncompressed USTAR archive. Give changed bytes a new package version and record the archive SHA-256. For an isolated check of your own, use a disposable key and the builder's development mode described in `PLUGIN.md`.
