#!/usr/bin/env python3
"""Build a reproducible signed Station package for the Linux x86-64 pilot host."""

import argparse
from hashlib import sha256
from io import BytesIO
import json
from pathlib import Path
import re
import subprocess
import sys
import tarfile
from tempfile import TemporaryDirectory


ROOT = Path(__file__).resolve().parents[2]
PLUGIN = "content/station-plugin/package"
MAPS = "content/station/maps"
ABI_HEADER = "tools/plugin-abi-lab/lab_abi.h"
NATIVE_SOURCE = f"{PLUGIN}/station.c"
PRESETS = f"{PLUGIN}/grand-preset.yml"
NATIVE = "payload/lib/station.so"
INPUTS = {
    "payload/admin/panel.json": f"{PLUGIN}/admin-panel.json",
    "payload/maps/arena-layout.rs": "backend/extensions/ext-station/src/deathmatch.rs",
    "payload/maps/classic.yml": f"{MAPS}/classic.yml",
    "payload/maps/grand.yml": f"{MAPS}/grand.yml",
    "payload/maps/grand-evacuation-shuttle.yml": f"{MAPS}/grand-evacuation-shuttle.yml",
    "payload/maps/grand-freight-carrier.yml": f"{MAPS}/grand-freight-carrier.yml",
    "payload/maps/grand-freight-trading-station.yml": f"{MAPS}/grand-freight-trading-station.yml",
    "payload/maps/grand-salvage-derelict.yml": f"{MAPS}/grand-salvage-derelict.yml",
    "payload/maps/grand-xenoborg-mothership.yml": f"{MAPS}/grand-xenoborg-mothership.yml",
    "payload/prototypes/classic.yml": f"{PLUGIN}/classic-prototypes.yml",
    "payload/prototypes/grand.yml": f"{PLUGIN}/grand-prototypes.yml",
}
MODULES = (
    "access", "ai", "combat", "comms", "crafting", "device-controls", "device-fire-alarm",
    "device-gas-alarm", "device-network", "device-pressure-alarm", "device-timer",
    "device-wiring", "environment", "light", "pacman-fuel", "power-cell-slot", "power-grid",
    "rounds", "station-door-wiring", "status", "substances", "transport",
)
RECIPE = "tools/station-release/build_plugin.py"
DOCUMENTATION = "tools/station-release/PLUGIN.md"
VERSION = re.compile(r"(?:0|[1-9][0-9]*)\.(?:0|[1-9][0-9]*)\.(?:0|[1-9][0-9]*)")
CYRILLIC = re.compile(r"[\u0400-\u052f\u1c80-\u1c8f\u2de0-\u2dff\ua640-\ua69f]")
ED25519_PREFIX = bytes.fromhex("302a300506032b6570032100")


def canonical_json(value):
    return (json.dumps(value, sort_keys=True, separators=(",", ":")) + "\n").encode()


def read_inputs():
    files = sorted({*INPUTS.values(), ABI_HEADER, NATIVE_SOURCE, PRESETS, RECIPE, DOCUMENTATION})
    data = {}
    for filename in files:
        path = ROOT / filename
        if path.resolve() != path or not path.is_file() or path.stat().st_size > 16 * 1024 * 1024:
            raise ValueError(f"expected a bounded regular source file: {filename}")
        content = path.read_bytes()
        if filename != RECIPE and CYRILLIC.search(content.decode("utf-8")):
            raise ValueError(f"non-English source in package inputs: {filename}")
        data[filename] = content
    return data


def edition(args):
    versions = (args.version, args.core_min, args.core_max_exclusive)
    if any(len(value) > 32 or not VERSION.fullmatch(value) for value in versions):
        raise ValueError("expected stable major.minor.patch versions")
    minimum, maximum = (tuple(map(int, version.split("."))) for version in versions[1:])
    if minimum >= maximum:
        raise ValueError("empty supported core version range")
    if not re.fullmatch(r"[0-9a-f]{64}", args.schema_sha256):
        raise ValueError("expected a lowercase client schema SHA-256")
    if not args.dev and len(set(args.schema_sha256)) == 1:
        raise ValueError("a field candidate requires the verified client schema hash")
    if not re.fullmatch(r"[0-9a-f]{40}", args.source_commit):
        raise ValueError("expected a full source commit ID")
    return {
        "version": args.version,
        "core_min": args.core_min,
        "core_max_exclusive": args.core_max_exclusive,
        "schema_sha256": args.schema_sha256,
    }


def read_approval(path, expected):
    raw = path.read_bytes()
    approval = json.loads(raw, object_pairs_hook=distinct_fields)
    if not isinstance(approval, dict) or set(approval) != {*expected, "reviewer", "rights"}:
        raise ValueError("unexpected release approval fields")
    if any(approval[key] != value for key, value in expected.items()):
        raise ValueError("release approval does not match the exact source bytes and compatibility")
    if not isinstance(approval["reviewer"], str) or not approval["reviewer"].strip():
        raise ValueError("release approval requires a reviewer")
    rights = approval["rights"]
    if not isinstance(rights, dict) or set(rights) != set(expected["inputs"]):
        raise ValueError("release approval requires evidence for every build input")
    for path, record in rights.items():
        if (not isinstance(record, dict) or set(record) != {"license", "evidence"}
                or any(not isinstance(value, str) or not value.strip() for value in record.values())):
            raise ValueError(f"missing license or review evidence: {path}")
    return sha256(raw).hexdigest()


def distinct_fields(entries):
    result = {}
    for key, value in entries:
        if key in result:
            raise ValueError(f"duplicate approval field: {key}")
        result[key] = value
    return result


def run(command, **options):
    return subprocess.run(command, check=True, capture_output=True, timeout=45, **options).stdout


def verify_checkout(revision, inputs):
    if not (ROOT / ".git").exists():
        return "reviewed-source-archive"
    for filename, expected in inputs.items():
        try:
            blob = run(["git", "show", f"{revision}:{filename}"], cwd=ROOT)
        except subprocess.CalledProcessError as error:
            raise ValueError(f"release input is absent from the pinned Git commit: {filename}") from error
        if sha256(blob).hexdigest() != expected:
            raise ValueError(f"release input differs from the pinned Git commit: {filename}")
    return "pinned-git-checkout"


def compile_library(directory, compiler, data):
    source = directory / "station.c"
    library = directory / "station.so"
    source.write_bytes(data[NATIVE_SOURCE])
    (directory / "lab_abi.h").write_bytes(data[ABI_HEADER])
    presets = data[PRESETS]
    include_lines = []
    for offset in range(0, len(presets), 20):
        include_lines.append(", ".join(str(byte) for byte in presets[offset:offset + 20]) + ",\n")
    (directory / "station_presets.inc").write_text("".join(include_lines), encoding="ascii")
    run([compiler, "-std=c11", "-Wall", "-Wextra", "-Werror", "-O2", "-fno-builtin", "-fPIC",
         "-shared", "-nostdlib", "-Wl,--build-id=none", "-Wl,-z,noexecstack",
         "-o", "station.so", "station.c"], cwd=directory)
    return library.read_bytes()


def sign_manifest(directory, signing_key, manifest):
    public = run(["openssl", "pkey", "-in", signing_key, "-pubout", "-outform", "DER"],
                 stdin=subprocess.DEVNULL)
    if not public.startswith(ED25519_PREFIX) or len(public) != len(ED25519_PREFIX) + 32:
        raise ValueError("signing key must be Ed25519")
    manifest_path = directory / "manifest.json"
    manifest_path.write_bytes(manifest)
    signature = run(["openssl", "pkeyutl", "-sign", "-inkey", signing_key, "-rawin", "-in",
                     manifest_path], stdin=subprocess.DEVNULL)
    if len(signature) != 64:
        raise ValueError("unexpected Ed25519 signature size")
    return signature, sha256(public).hexdigest()


def write_archive(path, members):
    with tarfile.open(path, "x:", format=tarfile.USTAR_FORMAT) as archive:
        for name, data in members:
            info = tarfile.TarInfo(name)
            info.size = len(data)
            archive.addfile(info, BytesIO(data))


def build(args):
    compatibility = edition(args)
    data = read_inputs()
    inputs = {path: sha256(file).hexdigest() for path, file in data.items()}
    review = {"format": 1, "source_commit": args.source_commit, **compatibility, "inputs": inputs}
    source_basis = "dev-input-snapshot" if args.dev else verify_checkout(args.source_commit, inputs)
    approval_hash = None if args.dev else read_approval(args.approval, review)
    signing_key = args.signing_key.resolve(strict=True)
    output = args.output.parent.resolve(strict=True) / args.output.name
    if output.exists() or output.is_symlink() or output.is_relative_to(ROOT):
        raise ValueError("build output must be a new directory outside the source tree")

    with TemporaryDirectory(prefix=".station-build-", dir=output.parent) as path:
        directory = Path(path)
        staged = directory / "output"
        staged.mkdir(mode=0o700)
        payload = {target: data[source] for target, source in INPUTS.items()}
        payload[NATIVE] = compile_library(directory, args.cc, data)
        members = sorted(payload.items())
        manifest = canonical_json({
            "format": 1, "id": "station", "abi": 1, **compatibility,
            "os": "linux", "arch": "x86_64", "native_library": NATIVE, "modules": MODULES,
            "files": [{"path": name, "size": len(blob), "sha256": sha256(blob).hexdigest()}
                      for name, blob in members],
        })
        signature, key_hash = sign_manifest(directory, signing_key, manifest)
        filename = f"station-{args.version}.tar"
        archive = staged / filename
        write_archive(archive, [("manifest.json", manifest), ("manifest.ed25519", signature), *members])
        archive_hash = sha256(archive.read_bytes()).hexdigest()
        receipt = {
            **review, "mode": "dev" if args.dev else "release",
            "source_basis": source_basis,
            "approval_sha256": approval_hash, "signing_key_spki_sha256": key_hash,
            "archive_sha256": archive_hash, "manifest_sha256": sha256(manifest).hexdigest(),
            "compiler": run([args.cc, "--version"]).decode().splitlines()[0],
            "openssl": run(["openssl", "version"]).decode().strip(),
        }
        (staged / "build-receipt.json").write_bytes(canonical_json(receipt))
        (staged / "SHA256SUMS").write_text(f"{archive_hash}  {filename}\n", encoding="ascii")
        staged.rename(output)


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    mode = parser.add_mutually_exclusive_group(required=True)
    mode.add_argument("--dev", action="store_true", help="build for isolated dev checks")
    mode.add_argument("--approval", type=Path, help="review record for the public build inputs")
    parser.add_argument("--version", default="0.87.0")
    parser.add_argument("--core-min", default="0.2.0")
    parser.add_argument("--core-max-exclusive", default="0.3.0")
    parser.add_argument("--schema-sha256", required=True)
    parser.add_argument("--source-commit", required=True)
    parser.add_argument("--signing-key", required=True, type=Path)
    parser.add_argument("--cc", default="cc")
    parser.add_argument("--output", required=True, type=Path)
    build(parser.parse_args())


if __name__ == "__main__":
    try:
        main()
    except subprocess.CalledProcessError as error:
        print(f"Station build command failed: {error.stderr.decode(errors='replace').strip()}",
              file=sys.stderr)
        sys.exit(1)
    except (OSError, ValueError, subprocess.TimeoutExpired) as error:
        print(f"Station build: {error}", file=sys.stderr)
        sys.exit(1)
