#include "lab_abi.h"

static const uint8_t PRESETS[] = {
#include "station_presets.inc"
};

_Static_assert(sizeof(PRESETS) <= LAB_MAX_ROUND_PRESET, "Station presets exceed the ABI buffer");

static int32_t on_tick(uint64_t input, uint64_t *output) {
    if (output == NULL || input == UINT64_MAX) {
        return -1;
    }
    *output = input + 1;
    return 0;
}

static const struct lab_plugin_v1 STATION = {
    .size = sizeof(STATION),
    .abi_major = LAB_ABI_MAJOR,
    .min_host_minor = LAB_PRESET_HOST_MINOR,
    .reserved = 0,
    .required_capabilities = LAB_CAP_TICK | LAB_CAP_ROUND_PRESET,
    .tick = on_tick,
};

const struct lab_plugin_v1 *crucible_lab_entry(void) {
    return &STATION;
}

int32_t crucible_lab_round_preset(uint8_t *buffer, uint32_t capacity, uint32_t *length) {
    if (buffer == NULL || length == NULL || capacity < sizeof(PRESETS)) {
        return -1;
    }
    for (uint32_t index = 0; index < sizeof(PRESETS); ++index) {
        buffer[index] = PRESETS[index];
    }
    *length = sizeof(PRESETS);
    return 0;
}
