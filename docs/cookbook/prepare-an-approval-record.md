# Prepare a rights approval record for a release build

Release mode needs a JSON record in which a named reviewer confirms the exact inputs and the licence of each one.
The builder compares that record with the files it reads and refuses any difference. This recipe builds the record
from a development receipt.

## On this page

- [Goal](#goal)
- [Before you start](#before-you-start)
- [Steps](#steps)
- [Check the result](#check-the-result)
- [What can go wrong](#what-can-go-wrong)
- [Terms](#terms)
- [See also](#see-also)

## Goal

`build_plugin.py --approval approval.json` builds a package with `"mode":"release"` from the reviewed inputs.

## Before you start

- A development build of exactly the inputs you want to release ([Build a development
  package](build-a-development-package.md)), with the same `--version`, `--core-min`, `--core-max-exclusive` and
  `--schema-sha256` you will use for the release.
- The `--source-commit` you will use for the release.
- A reviewer who has checked the origin and licence of every input.
- Your own signing key. The release key is not available to you.

## Steps

1. Open `build-receipt.json` from the development build. Copy its `inputs` object. It has 16 entries: the payload
   sources, `tools/plugin-abi-lab/lab_abi.h`, `content/station-plugin/package/station.c`,
   `content/station-plugin/package/grand-preset.yml`, `tools/station-release/build_plugin.py` and
   `tools/station-release/PLUGIN.md`.

2. Write `approval.json` outside the source tree with exactly these fields:

   ```json
   {
     "format": 1,
     "source_commit": "<the 40-hex value you will pass>",
     "version": "0.88.900",
     "core_min": "0.3.0",
     "core_max_exclusive": "0.4.0",
     "schema_sha256": "8ad35d71c6d8478afb27264115fe96477103e4675e628f69601ae15ec358d8a0",
     "inputs": { "<path>": "<sha256>" },
     "reviewer": "<name of the reviewer>",
     "rights": { "<path>": { "license": "<licence>", "evidence": "<where the origin is recorded>" } }
   }
   ```

   `rights` needs one entry for every path in `inputs`, and nothing else. Use the licences recorded in
   `plugin-source/SOURCE-MANIFEST.json` and `THIRD_PARTY_NOTICES.md` for the files you did not write.

3. Build in release mode from `plugin-source/`:

   ```bash
   python3 -B tools/station-release/build_plugin.py \
     --approval "$HOME/station-review/approval.json" \
     --source-commit "$SOURCE_COMMIT" \
     --schema-sha256 8ad35d71c6d8478afb27264115fe96477103e4675e628f69601ae15ec358d8a0 \
     --signing-key "$HOME/station-keys/station-release.pem" \
     --version 0.88.900 \
     --output "$HOME/station-build/release-0.88.900"
   ```

## Check the result

- `build-receipt.json` has `"mode":"release"` and an `approval_sha256` equal to `sha256sum approval.json`.
- `source_basis` is `pinned-git-checkout` in a Git checkout, or `reviewed-source-archive` in the exported tree.

## What can go wrong

| Message | Cause |
| --- | --- |
| `unexpected release approval fields` | A field is missing or extra |
| `duplicate approval field: <name>` | The same key appears twice |
| `release approval does not match the exact source bytes and compatibility` | An input changed after the review, or a value differs from the command line |
| `release approval requires a reviewer` | `reviewer` is empty |
| `release approval requires evidence for every build input` | `rights` does not have exactly the `inputs` paths |
| `missing license or review evidence: <path>` | An entry lacks `license` or `evidence`, or has an empty string |
| `release input differs from the pinned Git commit: <file>` | In a Git checkout, the working file differs from `--source-commit` |
| `a field candidate requires the verified client schema hash` | The schema value is one repeated character |

## Terms

- [Approval record](../glossary.md#approval-record) — the reviewed list of inputs and rights.
- [Package](../glossary.md#package) — what the release build produces.

## See also

- [Build, sign and install](../extending/build-sign-install.md#release-mode-and-the-approval-record) — the field
  rules in full.
- [Release maintainer handbook](../handbook/04-release-maintainer.md) — how the record fits the publication process.
- [`PLUGIN.md`](../../plugin-source/tools/station-release/PLUGIN.md) — the builder's own description.
