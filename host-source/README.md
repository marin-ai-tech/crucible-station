# Crucible host sources for Station

These sources build the Crucible server host that runs the Station plugin on
Linux x86-64. They contain the Rust workspace subset that the `crucible-server`
package links, the C loader and ABI header for signed plugin callbacks, and the
pinned client schema input. The Station plugin itself, the game client and
private built-in settings are not part of this tree.

Two host variants are built from the same tree:

| Variant  | Cargo features                          |
|----------|------------------------------------------|
| standard | `plugin-tick-lab`                        |
| campaign | `plugin-tick-lab,campaign-testbed`       |

## Build

Run `sha256sum -c SHA256SUMS` in this directory first. Install a C compiler and
the Rust toolchain pinned by `backend/rust-toolchain.toml`. Then build from the
`backend` directory:

```sh
cd backend
cargo build --locked --release -p crucible-server --no-default-features \
  --features plugin-tick-lab
cp target/release/crucible-server ../crucible-server-standard
cargo build --locked --release -p crucible-server --no-default-features \
  --features plugin-tick-lab,campaign-testbed
cp target/release/crucible-server ../crucible-server-campaign
```

Cargo needs network access to the crates.io index unless you provision the
locked dependencies yourself. Use `--offline` only after that.

`crucible-server --signed-station-compatibility` prints the version, ABI,
platform and client schema SHA-256 of a built host.

## Contents

- `backend/` is a generated Cargo workspace. Its members are exactly the crates
  that either variant links. Manifests do not list development dependencies,
  and the tests, benchmarks and examples of those crates are not included, so
  `cargo test` is not supported here. `backend/Cargo.lock` is pruned to the same
  members.
- `backend/extensions/ext-station/src/` holds only the modules that the host
  compiles in directly by path.
- `tools/plugin-signed-callback-lab/host.c` and `tools/plugin-abi-lab/lab_abi.h`
  are compiled by the server build script.
- `backend/compat/robust/crucible-schema/schema/schema.client.json.gz` is the
  pinned client schema input.
- `SOURCE-MANIFEST.json` identifies the reviewed source tree, the two variant
  closures and the license and SHA-256 of every file.
- `THIRD_PARTY_NOTICES.md`, `LICENSE-MIT` and `LICENSE-APACHE` apply to the
  whole tree.
