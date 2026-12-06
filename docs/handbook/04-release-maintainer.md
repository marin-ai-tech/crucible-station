# 4. The release maintainer

Owen builds and signs the packages that Lantern Hall runs, and he follows how official Station releases are made so
that his own builds are just as traceable. This chapter describes the Station release procedure as the maintainer
publishes it: select, verify, review, approve and confirm. It shows how a package is built with a rights approval, how
the hosts are built reproducibly, what the acceptance of 0.87.0 covered and how the assets reach GitHub. It also marks
the steps that only the Station maintainer can do.

## On this page

- [4.1 The release procedure](#s4-1)
- [4.2 Build the package with a rights approval](#s4-2)
- [4.3 Build the hosts reproducibly](#s4-3)
- [4.4 Acceptance of the signed bytes](#s4-4)
- [4.5 Assemble the assets and publish](#s4-5)
- [4.6 What only the Station maintainer can do](#s4-6)
- [Terms](#terms)
- [See also](#see-also)

<a id="s4-1"></a>
## 4.1 The release procedure

*Owen · needs: the [release procedure](../../plugin-source/docs/release.md) and [`MAINTAINING.md`](../../MAINTAINING.md)*

A Station release applies the SDLC approach and uses approved SkillForge skills for the project workflow and
provenance. It has five steps.

```mermaid
flowchart LR
    S[Select] --> V[Verify] --> R[Review] --> A[Approve] --> C[Confirm]
    R -->|a file changes| V
```

1. **Select.** Pin the reviewed source tree and version, the compatibility matrix and the allowed files. Keep a dated
   changelog entry. A compatible patch raises the patch version. An interface addition, or a breaking change before
   1.0, raises the minor version.
2. **Verify.** Build on a controlled build host, verify signatures and provenance, and record source and artifact
   hashes. Check the administrator lifecycle, both prebuilt hosts, all regression scenarios, two stock clients, tick
   p95 and p99 with skipped ticks, and cold rollback. Check the English documentation and the published file list.
3. **Review.** Provide the exact tree, archive hashes, notices, compatibility, limits and the evidence for each
   requirement. Repeat the affected checks if any file changes. Check the distribution rights of every published file.
4. **Approve.** The owner approves that exact set. The protected annotated version tag must match the candidate
   version. The release notes come from the changelog section of the same version.
5. **Confirm.** Compare the public tag with the reviewed commit and verify the downloads against the reviewed
   checksums. Keep the previous verified version for recovery.

<a id="s4-2"></a>
## 4.2 Build the package with a rights approval

*Owen · needs: a C11 compiler, Python 3, OpenSSL with Ed25519, a signing key kept outside the source tree*

The builder is `plugin-source/tools/station-release/build_plugin.py`. In release mode it needs a rights approval
record:

```sh
python3 -B tools/station-release/build_plugin.py \
  --source-commit "$SOURCE_COMMIT" \
  --schema-sha256 "$STATION_SCHEMA_SHA256" \
  --signing-key "$STATION_SIGNING_KEY" \
  --approval "$STATION_APPROVAL" \
  --output "$STATION_OUTPUT"
```

The defaults are version `0.87.0`, Core from `0.2.0` up to, but not including, `0.3.0`, and the compiler `cc`. The
output directory must be new and outside the source tree.

The approval record is a JSON file with these fields:

| Field | Value |
| --- | --- |
| `format` | `1` |
| `source_commit` | Full commit of the approved source snapshot |
| `version`, `core_min`, `core_max_exclusive`, `schema_sha256` | The exact candidate compatibility values |
| `inputs` | Each input path mapped to its SHA-256 |
| `reviewer` | The person who reviewed the inputs and the distribution rights |
| `rights` | The same input paths, each with a `license` and an `evidence` string |

The builder checks the record against the exact files it reads. In a Git checkout it also checks each input against
its blob in the given commit. A development build with `--dev` and a disposable key records the input hashes; use its
`inputs` to prepare the review.

The builder compiles `payload/lib/station.so`, records the size and SHA-256 of every payload file in `manifest.json`,
signs the exact manifest bytes and writes an uncompressed USTAR archive. It also writes `SHA256SUMS` and
`build-receipt.json`. The same inputs, compiler and key give the same archive.

<a id="s4-3"></a>
## 4.3 Build the hosts reproducibly

*Owen · needs: the Rust toolchain pinned in `host-source/backend/rust-toolchain.toml`*

The 0.87.0 hosts were built from the unpacked host source export with Rust 1.100.0 on Ubuntu 24.04. The build used
`cargo build --locked --offline --release` for each variant, with `CARGO_INCREMENTAL=0` and `--remap-path-prefix`
flags that keep the builder's home directory out of the executables. Two builds of each variant from the same source
directory and flags gave byte-identical executables. A build from a different source directory embeds that directory
in two strings, so its hash differs.

The executables need glibc symbol versions up to 2.35. The release records these hashes:

| File | SHA-256 |
| --- | --- |
| `station-0.87.0.tar` | `28ff6c4f85d51704a445bea0a42e71f36c03a6c00aa00e33c84bc5df0266e145` |
| `standard` `crucible-server` | `d8020b1f92658e5c5ce0ec8b34083779ef18b07885c4ef9fc13fc88d97dbc315` |
| `campaign` `crucible-server` | `b3c1458ab47d30dc9bb445b50c9e575c891024b40d1fe25607cbb3247e5f611c` |

Each host distribution then gets `host-build.json` with the bound package SHA-256 and a signed `host-policy.json`
that pins the executable. Both steps use maintainer tools that are not public; see [4.6](#s4-6).

<a id="s4-4"></a>
## 4.4 Acceptance of the signed bytes

*Owen · needs: the installed signed package on the prebuilt hosts*

The acceptance of the signed 0.87.0 bytes on the build host recorded:

- **Regression.** 74 of 74 server scenarios passed, with 599 of 599 checked outcomes and no differences.
- **Two clients.** A round with two stock clients ran to tick 2700. Over four complete 20-second windows it missed no
  ticks. The highest window p95 tick time was 8.59 ms and the highest window p99 was 12.20 ms.
- **Cold rollback.** The previous package selection was restored and both clients regained their roles and bodies.
- **Clean environment.** The installer and a regression scenario ran with an empty environment and without a compiler.

These results cover the exact Core version, package, client schema and platform in the release receipt. They do not
certify other combinations, and the tick times are one run under those conditions, not a capacity figure.

<a id="s4-5"></a>
## 4.5 Assemble the assets and publish

*Owen · needs: [`MAINTAINING.md`](../../MAINTAINING.md), the approved package and host distributions*

1. **Tree.** The tagged commit holds exactly the repository tree: documentation, licenses, `keys/`,
   `plugin-source/`, `host-source/`, `HOST-SOURCE-MANIFEST.json` and `.github/`. `.gitattributes` turns off line-ending
   conversion, because the checksums need byte-exact files.
2. **Assets.** Pack the source tree and the two host distributions deterministically: sorted names, time 0, owner 0,
   gzip without a name or time. Copy the package. Write `SHA256SUMS` for the four archives in the fixed order.
3. **Tag.** Create the protected annotated tag `v0.87.0` with two trailers, `Reviewed-Tree` and
   `Approved-Checksums-SHA256`, and push it.
4. **Draft.** Create a draft prerelease with the five assets and run the `release.yml` workflow for the tag.
5. **Workflow.** The workflow opens the draft as a prerelease only if the tag, the reviewed tree, the host source
   manifest, the Core release and the checksum manifest all match. It never rebuilds the package, the hosts or the
   host policies. It uses the changelog section of the version as the release notes.
6. **Confirm.** Compare the downloaded checksums and the public tag with the approved evidence.

The workflow fixes the Core version at `0.2.0`. A release for another Core needs the same change in the workflow and in
`HOST-SOURCE-MANIFEST.json`.

<a id="s4-6"></a>
## 4.6 What only the Station maintainer can do

| Step | Why Owen cannot do it for an official release |
| --- | --- |
| Sign with the package key `e2ed517e4dbe8b35` | The maintainer holds the private key. No private key is in the repository or a release. |
| Sign a host policy with the key `ef25e973af010ff4` | The same, and the tool that signs host policies is not public. |
| Bind a host to a package (`host-build.json`) | The binding tool is not public. |
| Approve the rights | The approval records stay with the maintainer. |
| Push a protected version tag | The tag ruleset reserves version tags for repository administrators. |

For Lantern Hall's own builds, Owen follows the same steps with Lantern Hall's own package key. He cannot produce a
host policy for a rebuilt host with public tools, so Lantern Hall runs the shipped hosts.

## Terms

- [Approval record](../glossary.md#approval-record) and [development mode](../glossary.md#development-mode)
- [Package](../glossary.md#package), [manifest](../glossary.md#manifest) and [bound package](../glossary.md#bound-package)
- [Host policy](../glossary.md#host-policy) and [key fingerprint](../glossary.md#key-fingerprint)
- [Field prerelease](../glossary.md#field-prerelease)
- [Acceptance scenario](../glossary.md#acceptance-scenario)

## See also

- [Build, sign and install](../extending/build-sign-install.md) — the builder with your own key.
- [Package reference](../reference/package.md) — the manifest and the compatibility values.
- [Release procedure](../../plugin-source/docs/release.md) — the procedure shipped with the plugin source.
- [Builder guide](../../plugin-source/tools/station-release/PLUGIN.md) — the builder's own documentation.
- [Maintaining](../../MAINTAINING.md) — the publication steps with the exact commands.
