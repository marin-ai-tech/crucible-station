# Signed Station plugin package

This build produces the Station package for the Linux x86-64 field host. It
uses a C11 compiler, Python 3, OpenSSL with Ed25519, a caller-supplied signing
key, and a pinned source snapshot. The native callback implements the narrow
proposed pilot ABI. Station systems and network integration run on the host.

## Build on the development server

Choose a new output directory outside the source checkout. Set
`SOURCE_COMMIT` to the vetted source revision, `STATION_SCHEMA_SHA256` to the
verified host/client schema fingerprint, and `STATION_SIGNING_KEY` to the path
of the approved Ed25519 private key kept outside the source tree. The example
uses Station 0.88.0 with Core versions from 0.3.0 up to 0.4.0, exclusive. The
release compatibility table must name the exact hosts tested with the result.

```sh
python3 -B tools/station-release/build_plugin.py \
  --source-commit "$SOURCE_COMMIT" \
  --schema-sha256 "$STATION_SCHEMA_SHA256" \
  --signing-key "$STATION_SIGNING_KEY" \
  --approval "$STATION_APPROVAL" \
  --output "$STATION_OUTPUT"
```

The build uses fixed source paths and an explicit payload inventory. It
produces `station-0.88.0.tar`, `SHA256SUMS`, and `build-receipt.json`. The
archive contains the detached signature and signed manifest, native library,
admin panel, map and layout data, and the two composed prototype documents.
The signing key and review record stay outside the archive. The same bytes,
compiler/linker and signing key produce the same archive. No build uses
directory scanning to select payload files.

On an isolated dev run, replace `--approval "$STATION_APPROVAL"` with
`--dev`, use a disposable key and keep the output internal. The resulting
receipt has mode `dev`. A released host refuses such a package, because it
trusts only the release key.

### Review exact inputs

For the public candidate, the review JSON contains these top-level fields:

| Field | Value |
| --- | --- |
| `format` | `1` |
| `source_commit` | Full commit identifier of the approved source snapshot |
| `version`, `core_min`, `core_max_exclusive`, `schema_sha256` | Exact candidate compatibility values |
| `inputs` | Object mapping each input path to its SHA-256 |
| `reviewer` | Person reviewing the source inputs and distribution rights |
| `rights` | Object keyed by the same input paths, each with `license` and `evidence` strings |

Use the `inputs` object in a dev receipt to prepare the review. The builder
checks the review record against the exact files it reads. In a Git checkout,
release mode also checks every input against its blob in the supplied commit.
For an exported source archive without Git metadata, verify its source
checksum manifest and use the review record binding the identical inputs to
the export revision. Dev mode records the exact local input hashes and
identifies them as a dev snapshot. The reviewer establishes the accuracy of
the recorded origins and rights. The release
process separately reviews the complete public source export, host binaries,
licenses and third-party notices. Verify the final archive on the build host using the
package inspector and the released host loader's external trust policy. Obtain
the public trust anchor separately and pin its fingerprint.

### Data origin

The prototype snapshots and Classic map use English comments. The prototype
snapshots retain the existing MIT copyright and upstream source paths for the
applicable Space Wizards Federation records. The
remaining map and arena-layout inputs are read from the existing Station
source paths specified by the build recipe. No client asset archive is built
or included by this recipe.
