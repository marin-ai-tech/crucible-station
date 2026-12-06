#ifndef CRUCIBLE_PLUGIN_ABI_LAB_H
#define CRUCIBLE_PLUGIN_ABI_LAB_H

/* Proposed experiment only: no stability or production guarantees. */
#include <stddef.h>
#include <stdint.h>

#define LAB_ABI_MAJOR UINT32_C(1)
#define LAB_HOST_MINOR UINT32_C(2)
#define LAB_PRESET_HOST_MINOR UINT32_C(3)
#define LAB_CAP_TICK UINT64_C(1)
#define LAB_CAP_ROUND_PRESET UINT64_C(2)
#define LAB_MAX_ROUND_PRESET UINT32_C(4096)

/* Caller owns out_value; callback may write it only during the call. No retention,
 * allocation transfer, threading, re-entry, World pointers, or Rust values. */
typedef int32_t (*lab_tick_fn)(uint64_t input, uint64_t *out_value);
struct lab_plugin_v1 {
    uint32_t size;
    uint32_t abi_major;
    uint32_t min_host_minor;
    uint32_t reserved;
    uint64_t required_capabilities;
    lab_tick_fn tick;
};

/* Plugin owns an immutable descriptor for the life of the loaded test library.
 * A production host must authenticate bytes before the system loader runs. */
typedef const struct lab_plugin_v1 *(*lab_entry_fn)(void);
/* Optional capability: write one UTF-8 YAML document into a caller-owned buffer. */
typedef int32_t (*lab_round_preset_fn)(uint8_t *buffer, uint32_t capacity, uint32_t *length);
const struct lab_plugin_v1 *crucible_lab_entry(void);
#endif
