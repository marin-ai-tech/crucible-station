# Publish the Station field prerelease

Use the standalone `marin-ai-tech/crucible-station` repository and the
approved, separately built artifacts. The Core 0.3.0 stable release must
already be published, not a draft and not a prerelease. The maintainer
activates the [version-tag ruleset](.github/release-tags-ruleset.json) in the
public repository before pushing a version tag. It reserves creation, updates
and deletion of matching tags for repository administrators.

## Repository tree

The tagged commit holds exactly the following tree. Commit it as it is:
`.gitattributes` turns off line-ending conversion, because the checksum files
and the tree hash require byte-exact content. Every file is a regular,
non-executable file.

| Path | Content |
| --- | --- |
| `README.md`, `CHANGELOG.md`, `MAINTAINING.md`, `VERSION`, `docs/` | Documentation and the version. `VERSION` holds the version without a prefix, for example `0.88.0`. |
| `LICENSE-MIT`, `LICENSE-APACHE`, `THIRD_PARTY_NOTICES.md` | Licenses and notices. |
| `keys/` | The two public keys: `station-package.pub.pem` and `station-host-policy.pub.pem`. |
| `plugin-source/` | The unpacked plugin source export, with its own `SHA256SUMS`. |
| `host-source/` | The unpacked host source export, with its own `SHA256SUMS`. |
| `HOST-SOURCE-MANIFEST.json` | Manifest of the host source, described below. |
| `.github/workflows/release.yml`, `.github/release-tags-ruleset.json` | The publication workflow and the tag ruleset. |

## Approve the exact release

Complete the Station host source review before you prepare a draft. At the
approved public commit include `HOST-SOURCE-MANIFEST.json` with the following
fields.

| Field | Expected value |
| --- | --- |
| `format` | `1` |
| `kind` | `station-host-source` |
| `station_version` | The release version, for example `0.88.0` |
| `core_version` | `0.3.0` (the Core release that the workflow checks and that names the host archives) |
| `source_commit` | Full commit of the reviewed host inputs |
| `files` | Paths relative to the repository root of the reviewed host source files (every path starts with `host-source/`), each with a lowercase SHA-256 in `sha256` and its reviewed `license` |

Derive `files` from `host-source/SOURCE-MANIFEST.json` and check each entry
against the file in the tree. `sha256` is the hash of the file as it appears
in the tree: use `staged_sha256` from the export manifest where an entry has
one (the export rewrote that file), otherwise its `sha256`. Path elements may
contain only letters, digits, `.`, `_` and `-`.

The source archive uses the prefix `crucible-station-0.88.0-source/` and
holds the repository tree, including that manifest exactly as checked in.
Complete verification, the source rights review and the acceptance runs on
the build host before you build the assets.

## Build the assets

Start from the committed tree in `repo/`, the signed package in `package/` and
the two approved host archives in `host/`. The host archives come from the
maintainer's packing tool, which stores every file with mode 0600, or 0700 for
the commands. Do not pack them again with other modes: the server refuses trust
files that other accounts can read. All archives are deterministic: sorted
names, modification time 0, owner 0, fixed modes and gzip without a name or
time.

```sh
version=0.88.0
core=0.3.0
root="crucible-station-$version-source"
pack() { tar --sort=name --mtime=@0 --owner=0 --group=0 --numeric-owner \
  --mode='u+rw,go+r,go-w' "$@" | gzip -9n; }

mkdir assets
pack --exclude=./.git --transform "s,^\.,$root," -cf - -C repo . \
  > "assets/$root.tar.gz"
cp package/station-$version.tar assets/
for variant in standard campaign; do
  cp "host/crucible-station-host-$variant-$core-linux-x86_64.tar.gz" assets/
done
(cd assets && sha256sum "$root.tar.gz" station-$version.tar \
  crucible-station-host-standard-$core-linux-x86_64.tar.gz \
  crucible-station-host-campaign-$core-linux-x86_64.tar.gz > SHA256SUMS)
```

The checksum manifest must list the four archives in exactly this order. The
workflow compares it byte by byte with the output of `sha256sum` run on the
downloaded assets.

## Stage the approved draft

Commit the tree and push it to `main`. Set `assets` to the absolute path of
the approved assets. Create and push the protected annotated tag with the
reviewed tree and the SHA-256 of the approved checksum manifest.

```sh
tag=v0.88.0
tree=$(git rev-parse 'HEAD^{tree}')
checksums=$(sha256sum "$assets/SHA256SUMS" | cut -d ' ' -f 1)
git tag -a "$tag" -m "Crucible Station 0.88.0" \
  -m "$(printf 'Reviewed-Tree: %s\nApproved-Checksums-SHA256: %s' "$tree" "$checksums")"
git push origin "refs/tags/$tag:refs/tags/$tag"

gh release create "$tag" --repo marin-ai-tech/crucible-station --verify-tag \
  --draft --prerelease --title "Crucible Station 0.88.0" --notes "Approved Station release draft." \
  "$assets/crucible-station-0.88.0-source.tar.gz" "$assets/station-0.88.0.tar" \
  "$assets/crucible-station-host-standard-0.3.0-linux-x86_64.tar.gz" \
  "$assets/crucible-station-host-campaign-0.3.0-linux-x86_64.tar.gz" "$assets/SHA256SUMS"

gh workflow run release.yml --repo marin-ai-tech/crucible-station --ref main -f "tag=$tag"
```

Keep the staged draft and the annotated tag fixed while the workflow runs. It
checks the publication metadata and the asset integrity, then opens the draft
as a prerelease. It uses the changelog section of the selected version as
the release notes. All builds and product checks run on the build host, not
in the workflow. After publication, compare the downloaded archive checksums
and the public tag with the approved release evidence.

## Workflow notes

- The version in the workflow is read from the tag. It accepts only stable
  tags of the form `vMAJOR.MINOR.PATCH`, passes the tag to the shell through
  an environment variable and never interpolates it into a script.
- `core_version` is fixed in `release.yml` (`0.3.0`). A release that targets
  another Core release needs the same change in the workflow and in
  `HOST-SOURCE-MANIFEST.json`, reviewed with the release.
- Host archive names carry the Core version, not the Station version. A later
  Station release for the same Core version therefore uses the same two host
  asset names in a different release.
