# Rebuild the host and print its compatibility values

The host source export builds both host variants. You can build them, compare them with the release and print
their compatibility values. You cannot run a host you built through the signed runner, because that needs a host
policy signed for your executable.

## On this page

- [Goal](#goal)
- [Before you start](#before-you-start)
- [Steps](#steps)
- [Check the result](#check-the-result)
- [What can go wrong](#what-can-go-wrong)
- [Terms](#terms)
- [See also](#see-also)

## Goal

You have a `crucible-server` built from `host-source/` and know whether it matches the shipped bytes.

## Before you start

- Linux x86-64, a C compiler and the Rust toolchain pinned by `host-source/backend/rust-toolchain.toml`. The pinned
  toolchain is Rust 1.100.0. The maintainer's build host (Ubuntu 24.04, GCC 13.3.0) is not described in the public
  release notes.
- Network access to the crates.io index, unless you provide the locked dependencies yourself.
- You checked the export: `sha256sum -c SHA256SUMS` in `host-source/`.

## Steps

1. Build both variants from `host-source/backend`:

   ```sh
   cd backend
   cargo build --locked --release -p crucible-server --no-default-features \
     --features plugin-tick-lab
   cp target/release/crucible-server ../crucible-server-standard
   cargo build --locked --release -p crucible-server --no-default-features \
     --features plugin-tick-lab,campaign-testbed
   cp target/release/crucible-server ../crucible-server-campaign
   ```

2. Print the compatibility values:

   ```sh
   ../crucible-server-standard --signed-station-compatibility
   ```

3. To try for byte-identical output, use the release recipe. Unpack the export at `/tmp/crucible-host-src`, then
   from its `backend/`:

   ```sh
   export CARGO_INCREMENTAL=0
   export RUSTFLAGS="--remap-path-prefix=$HOME/.cargo=/cargo --remap-path-prefix=/tmp/crucible-host-src=/src --remap-path-prefix=$HOME/.rustup=/rustup"
   cargo build --locked --offline --release -j 2 -p crucible-server --no-default-features --features plugin-tick-lab
   ```

   `--offline` works only after the locked dependencies are available locally.

## Check the result

- The compatibility line shows `"core_version":"0.2.0"`, `"abi":1`, `"os":"linux"`, `"arch":"x86_64"` and
  `"schema_sha256":"8ad35d71c6d8478afb27264115fe96477103e4675e628f69601ae15ec358d8a0"`.
- With the release recipe, compare `sha256sum target/release/crucible-server` with
  `d8020b1f92658e5c5ce0ec8b34083779ef18b07885c4ef9fc13fc88d97dbc315` (standard) or
  `b3c1458ab47d30dc9bb445b50c9e575c891024b40d1fe25607cbb3247e5f611c` (campaign). The operator guide says byte-identical
  output needs the same source directory and flags; a different source directory changes embedded source paths,
  so the hash then differs.

## What can go wrong

- **`cargo test` fails.** It is not supported on the export: tests and development dependencies are removed.
- **The hash differs.** Different source directory, toolchain or flags. The binary can still work; it is just not
  the shipped one.
- **The runner refuses your host.** The shipped `host-policy.json` lists only the shipped executable, and the tool
  that signs host policies is not public. You can build and inspect your host, but not run it through the runner.

## Terms

- [Host](../glossary.md#host) — the `crucible-server` executable.
- [Host policy](../glossary.md#host-policy) — the signed list of executables the runner accepts.
- [Client schema fingerprint](../glossary.md#client-schema-fingerprint) — the `schema_sha256` value.

## See also

- [Choose a host variant](choose-a-host-variant.md) — what the two variants differ in.
- [Host modules](../extending/host-modules.md) — what you might change before you build.
- [Build, sign and install](../extending/build-sign-install.md#what-you-cannot-reproduce-with-the-public-tree) —
  the steps you cannot reproduce.
