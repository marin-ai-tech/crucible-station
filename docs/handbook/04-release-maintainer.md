# 4. The release maintainer

Owen builds and signs the packages that Lantern Hall runs, and he follows how official Station releases are made so
that his own builds are just as traceable. This chapter describes the Station release procedure as the maintainer
publishes it: select, verify, review, approve and confirm. It shows how a package is built with a rights approval, how
the hosts are built reproducibly, what the acceptance of 0.88.1 covered and how the assets reach GitHub. It also marks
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

The defaults are version `0.88.1`, Core from `0.3.0` up to, but not including, `0.4.0`, and the compiler `cc`. The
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

The hosts are built from the unpacked host source export with the pinned toolchain, Rust 1.100.0. The build uses
`cargo build --locked --offline --release` for each variant, with `CARGO_INCREMENTAL=0` and `--remap-path-prefix`
flags that keep the builder's home directory out of the executables. For release 0.88.1, two builds of each variant
from the same source directory and flags gave byte-identical executables. A build from a different source directory
embeds that directory in two strings, so its hash differs.

The release records the hashes in these places:

| File | Where its SHA-256 is |
| --- | --- |
| `station-0.88.1.tar` | `SHA256SUMS` of the release, `bound_package_sha256` in both `host-build.json` files |
| `standard` and `campaign` `crucible-server` | `host_sha256` in the `host-build.json` and `SHA256SUMS` of that distribution |

Each host distribution then gets `host-build.json` with the bound package SHA-256 and a signed `host-policy.json`
that pins the executable. It also gets the `station-server` command, `server.example.toml` and `build-client-zip`. The
packing step stores all files private to their owner, with the four trust files at mode `0600`, so an operator can use
the unpacked directory as it is. These steps use maintainer tools that are not public; see [4.6](#s4-6).

<a id="s4-4"></a>
## 4.4 Acceptance of the signed bytes

*Owen · needs: the installed signed package on the prebuilt hosts*

Recorded for 0.88.1 on the build host:

- **Regression.** 74 of 74 server scenarios passed on each of the two hosts, with 599 of 599 checked outcomes and no
  differences.
- **Shift.** The harness has two joint checks: `shift` plays one ordinary round in seven departments, and `shift-modes`
  plays one round for each antagonist mode. In addition, 46 scenarios passed among all sites of the shift, with 411
  checks. See
  [joint checks of the shift](../reference/scenarios.md#joint-checks-of-the-shift).
- **Full shift, on 0.88.0.** This and the next two results come from 0.88.0. Its executables and package payload are
  byte-identical to those of 0.88.1, so the hour was not repeated. One shift of 3600 seconds ran with 30 connected
  players: four official clients without a window and 26 test clients that walk and talk, all on the same machine as
  the server. It ended with the evacuation, nobody was disconnected and the next round started. None of these players
  did department work or boarded the shuttle.
- **Tick times.** In the windows of 165 seconds that lie inside the shift, the mean was 5.7 to 5.9 ms, the highest p95
  was 9.84 ms, the highest p99 was 10.94 ms and the longest tick was 13.23 ms. One tick has 33.3 ms. No ticks were
  skipped there. The server skipped 111 ticks at the start of the first round and 110 at the change to the second. The
  longest pause between two updates for a player was 1.6 seconds.
- **Memory.** The server used 65 MiB early in the shift and 70 MiB at the end.
- **Launcher files.** `/status`, `/info` and `/client.zip` answered an ordinary HTTP client, and four downloads at
  the same time matched the published hash.

Recorded for release 0.87.0, and not a result for 0.88.1:

- **Two clients.** A round with two stock clients ran to tick 2700. Over four complete 20-second windows it missed no
  ticks. The highest window p95 tick time was 8.59 ms and the highest window p99 was 12.20 ms.
- **Cold rollback.** The previous package selection was restored and both clients regained their roles and bodies.
- **Clean environment.** The installer and a regression scenario ran with an empty environment and without a compiler.

A person also joined the published 0.88.0 through the graphical SS14 launcher: the client download, the lobby and the
entry into a running shift worked. Not checked so far: a full shift with live players.

Each result covers the exact Core version, package, client schema and platform it was recorded with. It does not
certify other combinations, and the tick times are one run under those conditions, not a capacity figure.

<a id="s4-5"></a>
## 4.5 Assemble the assets and publish

*Owen · needs: [`MAINTAINING.md`](../../MAINTAINING.md), the approved package and host distributions*

1. **Tree.** The tagged commit holds exactly the repository tree: documentation, licenses, `keys/`,
   `plugin-source/`, `host-source/`, `HOST-SOURCE-MANIFEST.json` and `.github/`. `.gitattributes` turns off line-ending
   conversion, because the checksums need byte-exact files.
2. **Assets.** Pack the source tree and the two host distributions deterministically: sorted names, time 0, owner 0,
   gzip without a name or time. Copy the package. Write `SHA256SUMS` for the four archives in the fixed order.
3. **Tag.** Create the protected annotated tag `v0.88.1` with two trailers, `Reviewed-Tree` and
   `Approved-Checksums-SHA256`, and push it.
4. **Draft.** Create a draft prerelease with the five assets and run the `release.yml` workflow for the tag.
5. **Workflow.** The workflow opens the draft as a prerelease only if the tag, the reviewed tree, the host source
   manifest, the Core release and the checksum manifest all match. It never rebuilds the package, the hosts or the
   host policies. It uses the changelog section of the version as the release notes.
6. **Confirm.** Compare the downloaded checksums and the public tag with the approved evidence.

The workflow fixes the Core version at `0.3.0`. A release for another Core needs the same change in the workflow and in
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
