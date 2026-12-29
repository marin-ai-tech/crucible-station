# Build, sign and install

This page takes a changed source tree to an installed package. It covers the package builder, its two modes, the
rights approval record, signing with your own Ed25519 key, installing with that key, and the parts of the release
process that you cannot reproduce with the public tree. Run every command on a Linux x86-64 machine with a C
compiler, Python 3 and OpenSSL 3.

## On this page

- [What the builder does](#what-the-builder-does)
- [Make your own signing key](#make-your-own-signing-key)
- [Development mode](#development-mode)
- [Release mode and the approval record](#release-mode-and-the-approval-record)
- [Check and install with your own key](#check-and-install-with-your-own-key)
- [Reproducible builds](#reproducible-builds)
- [What you cannot reproduce with the public tree](#what-you-cannot-reproduce-with-the-public-tree)
- [Terms](#terms)
- [See also](#see-also)

## What the builder does

The builder is `plugin-source/tools/station-release/build_plugin.py`. Run it from `plugin-source/`. It:

1. Reads a fixed list of inputs: the 11 payload sources, `lab_abi.h`, `station.c`, `grand-preset.yml`,
   `build_plugin.py` and `PLUGIN.md`. Each must be a regular file of at most 16 MiB, with no Cyrillic text.
2. Checks the versions, the schema value and the source commit.
3. In release mode, checks the approval record against the exact input hashes. In a Git checkout it also compares
   every input with its blob in `--source-commit`.
4. Compiles `station.so` with `--cc` (default `cc`).
5. Writes `manifest.json`, signs it with `openssl pkeyutl -sign` and checks that the key is Ed25519.
6. Writes `station-<version>.tar`, `SHA256SUMS` and `build-receipt.json` into `--output`.

`--output` must be a new directory whose parent exists, outside the source tree. The builder stages everything in a
temporary directory and renames it into place at the end, so a failed build leaves no output.

## Make your own signing key

Keep the private key outside the source tree.

```bash
mkdir -m 0700 "$HOME/station-keys"
openssl genpkey -algorithm ed25519 -out "$HOME/station-keys/station-dev.pem"
openssl pkey -in "$HOME/station-keys/station-dev.pem" -pubout -out "$HOME/station-keys/station-dev.pub.pem"
chmod 0600 "$HOME/station-keys/station-dev.pem"
chmod 0644 "$HOME/station-keys/station-dev.pub.pem"
```

The installer refuses a public key that group or others can write. Print the fingerprint the same way the release
does:

```bash
openssl pkey -pubin -in "$HOME/station-keys/station-dev.pub.pem" -outform DER | sha256sum
```

Never use the release key names for your key, and never present your key as a release key.

## Development mode

Development mode skips the approval record. Use it for checks on your own machine with a disposable key.

```bash
mkdir -p "$HOME/station-build"
cd plugin-source
python3 -B tools/station-release/build_plugin.py --dev \
  --source-commit 0000000000000000000000000000000000000000 \
  --schema-sha256 8ad35d71c6d8478afb27264115fe96477103e4675e628f69601ae15ec358d8a0 \
  --signing-key "$HOME/station-keys/station-dev.pem" \
  --version 0.88.900 \
  --output "$HOME/station-build/dev-0.88.900"
```

- `--source-commit` must be 40 lowercase hex characters. In development mode it is only recorded; nothing is
  compared with it. Use the revision of your own fork if you have one.
- `--schema-sha256` must match the host you will install on. Print it with
  `./crucible-server --signed-station-compatibility`.
- Give changed bytes a new `--version`.

The receipt has `"mode": "dev"`, `"source_basis": "dev-input-snapshot"` and `"approval_sha256": null`. Its `inputs`
object lists every input with its SHA-256; use it to prepare an approval record.

## Release mode and the approval record

Release mode replaces `--dev` with `--approval FILE`. The approval record is a JSON object with exactly these nine
fields and no duplicate keys:

| Field | Value |
| --- | --- |
| `format` | The number `1` |
| `source_commit` | The same 40-hex value you pass to `--source-commit` |
| `version`, `core_min`, `core_max_exclusive`, `schema_sha256` | The same values you pass to the builder |
| `inputs` | Every input path mapped to its SHA-256, exactly as the builder computes them |
| `reviewer` | A non-empty name of the person who reviewed the inputs and their rights |
| `rights` | An object with one entry per input path, each `{"license": "...", "evidence": "..."}` with non-empty strings |

A shortened example (the real `inputs` and `rights` objects have one entry per input, 16 in total):

```json
{
  "format": 1,
  "source_commit": "<40 hex>",
  "version": "0.88.900",
  "core_min": "0.3.0",
  "core_max_exclusive": "0.4.0",
  "schema_sha256": "8ad35d71c6d8478afb27264115fe96477103e4675e628f69601ae15ec358d8a0",
  "inputs": {
    "content/station-plugin/package/admin-panel.json": "<sha256>"
  },
  "reviewer": "<your name>",
  "rights": {
    "content/station-plugin/package/admin-panel.json": {
      "license": "MIT OR Apache-2.0",
      "evidence": "<where the origin and license are recorded>"
    }
  }
}
```

The builder refuses the record if a field is missing or extra (`unexpected release approval fields`), if a value
differs from the build (`release approval does not match the exact source bytes and compatibility`), if `reviewer`
is empty, or if any input has no rights entry. In release mode the schema value may not be one repeated character.

Where the inputs come from decides the `source_basis`:

- In a Git checkout, every input must equal its blob at `--source-commit`: `pinned-git-checkout`.
- In the exported `plugin-source/` tree, which has no `.git`, the builder records `reviewed-source-archive`. Verify
  the export with `sha256sum -c SHA256SUMS` first; the approval record then binds the inputs.

The release's own approval records are kept by the maintainer and are not published.

## Check and install with your own key

Run these from an extracted host distribution. `station-server install` accepts only the release key, so call the
inspector and the installer script yourself, with one `--module` flag for each of the 22 modules.

```bash
modules=()
for module in rounds light power-grid crafting substances comms access combat environment \
  station-door-wiring device-network device-timer device-controls device-wiring \
  device-pressure-alarm device-gas-alarm device-fire-alarm power-cell-slot pacman-fuel \
  transport status ai; do
  modules+=(--module "$module")
done
python3 -E -s -B tools/plugin-preflight/inspect_package.py \
  "$HOME/station-build/dev-0.88.900/station-0.88.900.tar" \
  --trusted-key "$HOME/station-keys/station-dev.pub.pem" \
  --core 0.3.0 --abi 1 --os linux --arch x86_64 \
  --schema-sha256 8ad35d71c6d8478afb27264115fe96477103e4675e628f69601ae15ec358d8a0 \
  "${modules[@]}"
mkdir -p -m 0700 "$HOME/station-dev/store"
python3 -E -s -B tools/plugin-preflight/install_package.py install \
  --store "$HOME/station-dev/store" --id station --core 0.3.0 --abi 1 --os linux --arch x86_64 \
  --schema-sha256 8ad35d71c6d8478afb27264115fe96477103e4675e628f69601ae15ec358d8a0 \
  "${modules[@]}" --trusted-key "$HOME/station-keys/station-dev.pub.pem" \
  --archive "$HOME/station-build/dev-0.88.900/station-0.88.900.tar"
```

The inspector prints `PASS: signed package station 0.88.900 inspected; no code loaded or installed`. The installer
prints `installed and selected: station--0.88.900--<sha256>; no native code loaded`. Use a separate store for your
own builds, so that the release store keeps its selection.

**Status:** the builder, inspector and installer steps follow the tools' source and the operator guide. A
self-signed package was built, inspected and installed this way with a development build of 0.88.0. It was not played.

## Reproducible builds

The same input bytes, compiler, linker and key should produce the same archive. According to the maintainer's build
records, which are not published, the package of release 0.87.0 was built twice from fresh directories with the same
compiler (GCC 13.3.0), OpenSSL and key, and gave byte-identical archives. With another compiler your `station.so`
differs from the released one even when your presets are the same.

## What you cannot reproduce with the public tree

| Step | Why not |
| --- | --- |
| Sign with the release package key | The private keys are held by the maintainer |
| Sign a host policy for a host you built | The host policy signing tool is not part of the release |
| Bind a host to your package (`host-build.json`) | The binding tool is not public |
| Run your package on the shipped host as shipped | The runner's `trusted_fixture_anchor.json` pins the release key fingerprint and the released `station.so` hash. Your package fails with `untrusted fixture key`, and a different library with `unapproved synthetic fixture` |
| Run a host you built | The shipped `host-policy.json` lists only the shipped executable |
| Run the release's own acceptance on your build | `cargo test` is not supported on the host export, and the release receipts are not public |

What is left open: the anchor files live in your copy of the host distribution. Replacing
`trusted_fixture_public.pem` with your public key and updating `key_spki_sha256` (and, if your library differs,
`fixture_sha256`) in `trusted_fixture_anchor.json` would, from reading the runner source, let your package pass the
runner's checks. The runner also wants both files owned by you with mode `0600`. This changes the trust decision of
that copy and breaks its `SHA256SUMS`. It has **not been tested** with 0.88.1, and the release does not document it
as supported.

## Terms

- [Approval record](../glossary.md#approval-record) — the reviewed list of inputs, licences and evidence for a release build.
- [Package](../glossary.md#package) — the signed archive the builder produces.
- [Trust anchor](../glossary.md#trust-anchor) — a key or hash file the runner pins.
- [Host policy](../glossary.md#host-policy) — the signed list of executables the runner accepts.
- [Store](../glossary.md#store) — the private directory the installer writes to.

## See also

- [Build a development package](../cookbook/build-a-development-package.md) — the short recipe.
- [Prepare an approval record](../cookbook/prepare-an-approval-record.md) — the record step by step.
- [Package reference](../reference/package.md) — the archive, manifest and receipt fields.
- [Release maintainer handbook](../handbook/04-release-maintainer.md) — the publication workflow.
- [`PLUGIN.md`](../../plugin-source/tools/station-release/PLUGIN.md) — the builder's own guide.
