# Station publication procedure

This page describes how a Station release is selected, checked and published, and what the Station 0.87.0 release contains. The process applies the SDLC approach to Station and uses approved SkillForge skills for the project workflow and provenance. [SDLC change lifecycle](https://github.com/marin-ai-tech/sdlc/blob/master/docs/en/05-guide.md#53-lifecycle-of-a-change) · [SDLC release workflow](https://github.com/marin-ai-tech/sdlc/blob/master/.github/workflows/release.yml)

1. **Select.** Pin the reviewed source tree and version, the compatibility matrix and the allowed files. Keep a dated changelog entry. A compatible patch increments the patch version; an interface addition or a breaking change before 1.0 increments the minor version.
2. **Verify.** Build on a controlled build host, verify signatures and provenance, and record source and artifact hashes. Check the administrator lifecycle, the two prebuilt hosts, all 74 regression cases, two stock clients, tick p95 and p99 with skipped ticks, and cold rollback. Check the English documentation and the published file list. Remove transient files, test fixtures and temporary trust material from the exports.
3. **Review.** Provide the exact tree, archive hashes, notices, compatibility, limitations and the evidence for each requirement. Repeat the affected checks if any file changes. Verify the distribution rights and obligations of every file that is published, including maps and other third-party material.
4. **Approve.** The owner approves that exact set. The approved protected annotated version tag must match the candidate version. The release attaches the allowed archives and `SHA256SUMS`. The release notes come from the changelog section of the same version.
5. **Confirm.** Compare the peeled public tag with the reviewed commit and verify the downloads against the reviewed checksums. Record the result and keep the previous verified version for recovery.

## Station 0.87.0

Crucible Core 0.2.0 and Crucible Core 0.2.1 are published as stable releases at <https://github.com/marin-ai-tech/crucible-core/releases>. Station 0.87.0 is published separately in `marin-ai-tech/crucible-station` as a field prerelease for Core 0.2.0 up to, but not including, 0.3.0 on Linux x86-64.

The release has exactly five assets:

| Asset | Content |
| --- | --- |
| `crucible-station-0.87.0-source.tar.gz` | The release repository tree: documentation, workflow, keys, the plugin source export and the host source export. |
| `station-0.87.0.tar` | The signed Station package. |
| `crucible-station-host-standard-0.2.0-linux-x86_64.tar.gz` | Prebuilt `standard` host distribution, built for Core 0.2.0. |
| `crucible-station-host-campaign-0.2.0-linux-x86_64.tar.gz` | Prebuilt `campaign` host distribution, built for Core 0.2.0. |
| `SHA256SUMS` | SHA-256 of the four archives above. |

The publication workflow opens a staged draft only if the annotated tag, the reviewed tree, the host source manifest, the Core release and the checksum manifest all match what the owner approved. The package, the host binaries and the signed host policies are never rebuilt by the workflow.

The acceptance of the signed 0.87.0 bytes covered the following results on the build host.

- The 74 server regression cases passed (599 of 599 check identifiers), with no expected or observed differences.
- A round with two stock clients ran to its terminal tick with no skipped ticks. The highest window p95 was about 8.6 ms and the highest window p99 about 12.2 ms.
- A cold rollback restored the previous package selection and both clients regained their roles and bodies.
- The installer and a regression case ran with an empty environment and without starting any compiler.

The release receipt identifies the exact Core version, plugin, client schema and platform covered by these checks. These results are not a certification of fitness for other combinations.
