# Native ABI

The Station package contains one small native library, `payload/lib/station.so`. It talks to the host through
ABI version 1, defined in `lab_abi.h`. The library has no game logic: it answers a tick callback and hands the host
the preset document. This page describes the header, the library, the capabilities and the checks the host makes.
The header marks the ABI as a proposed experiment with no stability guarantee.

## On this page

- [The header](#the-header)
- [The descriptor](#the-descriptor)
- [Capabilities](#capabilities)
- [`station.c`](#stationc)
- [How the library is built](#how-the-library-is-built)
- [What the host checks](#what-the-host-checks)
- [Ownership rules](#ownership-rules)
- [Adding a callback](#adding-a-callback)
- [Terms](#terms)
- [See also](#see-also)

## The header

The header is `tools/plugin-abi-lab/lab_abi.h`. It is in both `plugin-source/` and `host-source/`. Its first comment
reads "Proposed experiment only: no stability or production guarantees."

| Constant | Value | Meaning |
| --- | --- | --- |
| `LAB_ABI_MAJOR` | 1 | ABI major version |
| `LAB_HOST_MINOR` | 2 | Host minor version without preset support |
| `LAB_PRESET_HOST_MINOR` | 3 | Host minor version with preset support. The Station host reports this one |
| `LAB_CAP_TICK` | 1 | Capability bit: tick callback |
| `LAB_CAP_ROUND_PRESET` | 2 | Capability bit: round preset document |
| `LAB_MAX_ROUND_PRESET` | 4096 | Largest preset document, in bytes |

## The descriptor

The library exports `crucible_lab_entry`, which returns a pointer to this structure:

```c
typedef int32_t (*lab_tick_fn)(uint64_t input, uint64_t *out_value);
struct lab_plugin_v1 {
    uint32_t size;
    uint32_t abi_major;
    uint32_t min_host_minor;
    uint32_t reserved;
    uint64_t required_capabilities;
    lab_tick_fn tick;
};
const struct lab_plugin_v1 *crucible_lab_entry(void);
```

The library owns the descriptor for as long as it is loaded. The descriptor must not change.

## Capabilities

| Capability | Symbol the host looks up | Signature |
| --- | --- | --- |
| `LAB_CAP_TICK` | the `tick` pointer in the descriptor | `int32_t tick(uint64_t input, uint64_t *out_value)` |
| `LAB_CAP_ROUND_PRESET` | `crucible_lab_round_preset` | `int32_t crucible_lab_round_preset(uint8_t *buffer, uint32_t capacity, uint32_t *length)` |

The preset callback writes one UTF-8 YAML document into a buffer the host owns and returns 0. A host that loads a
map refuses a library that does not declare `LAB_CAP_ROUND_PRESET`.

## `station.c`

`plugin-source/content/station-plugin/package/station.c` is 1,054 bytes. It exports exactly the two symbols above.

| Part | What it does |
| --- | --- |
| Descriptor | `size = sizeof(STATION)`, `abi_major = LAB_ABI_MAJOR`, `min_host_minor = LAB_PRESET_HOST_MINOR`, `reserved = 0`, `required_capabilities = LAB_CAP_TICK \| LAB_CAP_ROUND_PRESET` |
| `on_tick(input, output)` | Writes `input + 1`. Returns -1 if `output` is `NULL` or `input` is `UINT64_MAX`, otherwise 0 |
| `crucible_lab_round_preset` | Copies the embedded preset bytes. Returns -1 if a pointer is `NULL` or `capacity` is too small |
| `PRESETS` | The bytes of `grand-preset.yml`, included from `station_presets.inc` at build time |

A compile-time check keeps the presets inside the ABI buffer:

```c
_Static_assert(sizeof(PRESETS) <= LAB_MAX_ROUND_PRESET, "Station presets exceed the ABI buffer");
```

All Station game rules run in the host. The tick callback only proves that the host can call into the signed
library.

## How the library is built

The builder writes `station_presets.inc` from `grand-preset.yml` (20 bytes per line) and runs:

```sh
cc -std=c11 -Wall -Wextra -Werror -O2 -fno-builtin -fPIC -shared -nostdlib \
  -Wl,--build-id=none -Wl,-z,noexecstack -o station.so station.c
```

The library links no C library. The size and SHA-256 of the released `station.so` are in `manifest.json` of the
package, and the host distribution pins the hash as `fixture_sha256` in `trusted_fixture_anchor.json`. The library of
0.88.0 differs from the one of 0.87.0, because the evacuation time of `StationGrand` is compiled into it. In 0.87.0 the
file had 17,960 bytes, built with GCC 13.3.0. Another compiler or version gives different bytes.

## What the host checks

Before loading, the runner checks the library with an ELF policy (`tools/plugin-abi-lab/elf_guard.py` in a host
distribution). The policy wants exactly one dynamic segment, a non-executable stack declaration and only the
segment types it knows. It is not a sandbox.

Then the host loader (`tools/plugin-signed-callback-lab/host.c`, compiled into `crucible-server`) opens the sealed
library and checks the descriptor. It refuses the library if any of these is true:

- `size` is smaller than the structure.
- `abi_major` is not 1.
- `min_host_minor` is greater than 3.
- `reserved` is not 0.
- `required_capabilities` has a bit other than `LAB_CAP_TICK` and `LAB_CAP_ROUND_PRESET`.
- `tick` is `NULL`.
- The preset callback is missing, fails, or returns a length of 0 or more than 4,096.

The loader comment notes that native constructors run when the library is opened, before these checks. This is
why a signature is not isolation: install only packages whose signer you trust.

## Ownership rules

From the header comment: the caller owns `out_value`, and the callback may write it only during the call. No
retention, allocation transfer, threading, re-entry, World pointers or Rust values.

## Adding a callback

ABI version 1 has only the tick and the round preset. A new callback needs a new capability bit in `lab_abi.h`, a
new symbol lookup in `host.c`, host code that uses it, a rebuilt host and a host policy signed for it. The host
policy signer is not public, so you cannot run such a host through the shipped runner.

## Terms

- [ABI](../glossary.md#abi) — the binary contract between the host and the native library.
- [Capability](../glossary.md#capability) — a bit a library declares to say which callbacks it provides.
- [Host](../glossary.md#host) — `crucible-server`, which loads the library.
- [Preset](../glossary.md#preset) — the round definitions the library hands over.

## See also

- [Presets and profiles](presets-and-profiles.md) — the 4 KiB preset budget.
- [Build, sign and install](build-sign-install.md) — the builder that compiles `station.c`.
- [Architecture](../03-architecture.md) — where the library sits in the loading path.
