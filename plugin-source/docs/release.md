# Station publication procedure

This page describes how a Station release is selected, checked and published, and what the Station 0.88.1 release contains. The process applies the SDLC approach to Station and uses approved SkillForge skills for the project workflow and provenance. [SDLC change lifecycle](https://github.com/marin-ai-tech/sdlc/blob/master/docs/en/05-guide.md#53-lifecycle-of-a-change) · [SDLC release workflow](https://github.com/marin-ai-tech/sdlc/blob/master/.github/workflows/release.yml)

1. **Select.** Pin the reviewed source tree and version, the compatibility matrix and the allowed files. Keep a dated changelog entry. A compatible patch increments the patch version; an interface addition or a breaking change before 1.0 increments the minor version.
2. **Verify.** Build on a controlled build host, verify signatures and provenance, and record source and artifact hashes. Check the administrator lifecycle, the two prebuilt hosts, all 74 regression cases, the ordinary shift with all its sites and antagonist modes, stock clients, a full server under load, the `station-server` command from an unpacked archive, and cold rollback. Check the English documentation and the published file list. Remove transient files, test fixtures and temporary trust material from the exports.
3. **Review.** Provide the exact tree, archive hashes, notices, compatibility, limitations and the evidence for each requirement. Repeat the affected checks if any file changes. Verify the distribution rights and obligations of every file that is published, including maps and other third-party material.
4. **Approve.** The owner approves that exact set. The approved protected annotated version tag must match the candidate version. The release attaches the allowed archives and `SHA256SUMS`. The release notes come from the changelog section of the same version.
5. **Confirm.** Compare the peeled public tag with the reviewed commit and verify the downloads against the reviewed checksums. Record the result and keep the previous verified version for recovery.

## Station 0.88.1

Crucible Core 0.3.0 is published as a stable release at <https://github.com/marin-ai-tech/crucible-core/releases>. Station 0.88.1 is published separately in `marin-ai-tech/crucible-station` as a field prerelease for Core 0.3.0 up to, but not including, 0.4.0 on Linux x86-64.

The release has exactly five assets:

| Asset | Content |
| --- | --- |
| `crucible-station-0.88.1-source.tar.gz` | The release repository tree: documentation, workflow, keys, the plugin source export and the host source export. |
| `station-0.88.1.tar` | The signed Station package. |
| `crucible-station-host-standard-0.3.0-linux-x86_64.tar.gz` | Prebuilt `standard` host distribution, built for Core 0.3.0. |
| `crucible-station-host-campaign-0.3.0-linux-x86_64.tar.gz` | Prebuilt `campaign` host distribution, built for Core 0.3.0. |
| `SHA256SUMS` | SHA-256 of the four archives above. |

The publication workflow opens a staged draft only if the annotated tag, the reviewed tree, the host source manifest, the Core release and the checksum manifest all match what the owner approved. The package, the host binaries and the signed host policies are never rebuilt by the workflow.

The changelog of the release lists the acceptance results of 0.88.1. They cover the exact Core version, package, client schema and platform of this release and are not a certification of fitness for other combinations.
