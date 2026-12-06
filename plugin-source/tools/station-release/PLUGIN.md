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
uses Station 0.87.0 with Core versions from 0.2.0 up to 0.3.0, exclusive. The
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
produces `station-0.87.0.tar`, `SHA256SUMS`, and `build-receipt.json`. The
archive contains the detached signature and signed manifest, native library,
admin panel, map and layout data, and the two composed prototype documents.
The signing key and review record stay outside the archive. The same bytes,
compiler/linker and signing key produce the same archive. No build uses
directory scanning to select payload files.

On an isolated dev run, replace `--approval "$STATION_APPROVAL"` with
`--dev`, use a disposable key and keep the output internal. The resulting
receipt has mode `dev`. The 0.86.0 field harness accepts only its pilot core
and schema values. An explicit dev-only compatibility override can exercise
the package against that host without implying support for the future release
host.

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
licenses and third-party notices. Verify the final archive on dev using the
package inspector and the released host loader's external trust policy. Obtain
the public trust anchor separately and pin its fingerprint.

### Pilot data lineage

The composed preset and prototype inputs originate from the private
Station 0.86.0 field archive with SHA-256
`ae090530d145e3c2894c5055635499f36dd0de342091ae36e11d16b5de250840`.
The pilot used the Station data and composition recipe at revision
`a4f679876aa92aaafc4d7bd08c0e2ae98f3871d4`. Its original preset table was
embedded in the native library. The builder compiles that document into a
new library from `content/station-plugin/package/station.c`; the library contains no
fixture initialization code. The pilot archive and ELF are historical
evidence and are unnecessary to run this build.

| Input | SHA-256 in the pilot |
| --- | --- |
| Grand preset document | `a01ac3540780bc0424bd0e676da167988e7de6bf166f061356b79f06b33e0a70` |
| Grand prototypes before comment translation | `c02d59110dac0879b9db10a7b940123187ca9599313c2104bc3fa2f4f3c87991` |
| Classic prototypes before comment translation | `ebe735f80a90b176c8bbce883458d7adae40605787a8fadb583cc59f84cd34dc` |
| Classic map before comment translation | `4a634d9f2758913d40399f60092c75419a261ee9f5a59f967b1a54d57bc8e563` |

The prototype snapshots and Classic map use English comments. The prototype
snapshots retain the existing MIT copyright and upstream source paths for the
applicable Space Wizards Federation records. See the original Station data
attribution ledger and exact curated inputs during release review. The
remaining map and arena-layout inputs are read from the existing Station
source paths specified by the build recipe. No client asset archive is built
or included by this recipe.
