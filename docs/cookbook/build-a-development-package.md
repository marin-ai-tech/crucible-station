# Build a development package with a disposable key

Development mode builds and signs a package without a rights approval record. Use it to check a data change on your
own machine. The result is for isolated checks only; do not publish it.

## On this page

- [Goal](#goal)
- [Before you start](#before-you-start)
- [Steps](#steps)
- [Check the result](#check-the-result)
- [What can go wrong](#what-can-go-wrong)
- [Terms](#terms)
- [See also](#see-also)

## Goal

A signed `station-<version>.tar` with a receipt in `dev` mode that your own key verifies.

## Before you start

- Linux x86-64 with `cc`, Python 3 and OpenSSL 3.
- The unpacked `plugin-source/` tree, checked with `sha256sum -c SHA256SUMS` before you change anything.
- The schema value of the host you will use: `./crucible-server --signed-station-compatibility`.

## Steps

1. Make a disposable Ed25519 key outside the source tree:

   ```bash
   mkdir -m 0700 "$HOME/station-keys"
   openssl genpkey -algorithm ed25519 -out "$HOME/station-keys/station-dev.pem"
   openssl pkey -in "$HOME/station-keys/station-dev.pem" -pubout -out "$HOME/station-keys/station-dev.pub.pem"
   chmod 0644 "$HOME/station-keys/station-dev.pub.pem"
   ```

   The inspector and the installer refuse a public key that group or others can write.

2. Make your change in `plugin-source/`. Keep English text only.

3. Build from `plugin-source/` into a new directory outside the tree:

   ```bash
   mkdir -p "$HOME/station-build"
   python3 -B tools/station-release/build_plugin.py --dev \
     --source-commit 0000000000000000000000000000000000000000 \
     --schema-sha256 8ad35d71c6d8478afb27264115fe96477103e4675e628f69601ae15ec358d8a0 \
     --signing-key "$HOME/station-keys/station-dev.pem" \
     --version 0.88.900 \
     --output "$HOME/station-build/dev-0.88.900"
   ```

   Use your own revision for `--source-commit` if you track the tree in Git. In development mode it is recorded,
   not checked.

## Check the result

- `$HOME/station-build/dev-0.88.900/` holds `station-0.88.900.tar`, `SHA256SUMS` and `build-receipt.json`.
- `(cd "$HOME/station-build/dev-0.88.900" && sha256sum -c SHA256SUMS)` prints `OK`.
- `build-receipt.json` has `"mode":"dev"` and `"source_basis":"dev-input-snapshot"`.
- The inspector passes with your public key ([Inspect a package](inspect-a-package.md)).

## What can go wrong

| Message | Cause and fix |
| --- | --- |
| `Station build: build output must be a new directory outside the source tree` | The output exists or is inside `plugin-source/`. Pick a new path outside |
| `Station build: non-English source in package inputs: <file>` | Cyrillic text in an input. Replace it |
| `Station build: expected a bounded regular source file: <file>` | An input is missing, a symbolic link or over 16 MiB |
| `Station build command failed: … Station presets exceed the ABI buffer` | `grand-preset.yml` is over 4,096 bytes |
| `Station build: signing key must be Ed25519` | Wrong key type |
| `Station build: expected a lowercase client schema SHA-256` | Uppercase or wrong length |
| `Station build: expected a full source commit ID` | `--source-commit` is not 40 lowercase hex characters |
| `Station build: expected stable major.minor.patch versions` | A version with a suffix or leading zeros |

A development package signed with your key installs into your own store with that key. The shipped runner pins the
release key, so it refuses to serve this package as shipped. See [Build, sign and
install](../extending/build-sign-install.md#what-you-cannot-reproduce-with-the-public-tree).

## Terms

- [Package](../glossary.md#package) — the signed archive.
- [Approval record](../glossary.md#approval-record) — what release mode needs and development mode skips.
- [Payload](../glossary.md#payload) — the files the builder packs.

## See also

- [Prepare an approval record](prepare-an-approval-record.md) — the step to release mode.
- [Build, sign and install](../extending/build-sign-install.md) — the full page.
- [Custom Greenshift limits](../examples/custom-greenshift-limits.md) — a worked example.
