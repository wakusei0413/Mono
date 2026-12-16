#ifndef MONO_ASIO_BRIDGE_H
#define MONO_ASIO_BRIDGE_H

#include <stddef.h>
#include <stdint.h>

#ifdef __cplusplus
extern "C" {
#endif

typedef struct MonoAsioDriver MonoAsioDriver;

#pragma pack(push, 4)

typedef struct MonoAsioBufferInfo {
    int32_t is_input;
    int32_t channel_num;
    void* buffers[2];
} MonoAsioBufferInfo;

typedef struct MonoAsioChannelInfo {
    int32_t channel;
    int32_t is_input;
    int32_t is_active;
    int32_t channel_group;
    int32_t sample_type;
    char name[32];
} MonoAsioChannelInfo;

typedef struct MonoAsioCallbacks {
    void (*buffer_switch)(int32_t double_buffer_index, int32_t direct_process);
    void (*sample_rate_changed)(double sample_rate);
    int32_t (*asio_message)(int32_t selector, int32_t value, void* message, double* opt);
    void* (*buffer_switch_time_info)(
        void* params,
        int32_t double_buffer_index,
        int32_t direct_process
    );
} MonoAsioCallbacks;

#pragma pack(pop)

/* Verifies compile-time C++ ASIO ABI struct sizes and offsets (returns 1 on match). */
int mono_asio_verify_abi(
    size_t* out_buffer_info_size,
    size_t* out_channel_info_size,
    size_t* out_callbacks_size
);

/* Instantiates an in-process ASIO COM driver using its CLSID (16-byte GUID layout). */
int32_t mono_asio_create(const uint8_t clsid_bytes[16], MonoAsioDriver** out_driver);

void mono_asio_release(MonoAsioDriver* driver);
int32_t mono_asio_init(MonoAsioDriver* driver, void* sys_handle);
void mono_asio_get_error_message(MonoAsioDriver* driver, char* buf, size_t cap);
int32_t mono_asio_start(MonoAsioDriver* driver);
int32_t mono_asio_stop(MonoAsioDriver* driver);
int32_t mono_asio_get_channels(MonoAsioDriver* driver, int32_t* num_input, int32_t* num_output);
int32_t mono_asio_get_buffer_size(
    MonoAsioDriver* driver,
    int32_t* min_size,
    int32_t* max_size,
    int32_t* preferred_size,
    int32_t* granularity
);
int32_t mono_asio_can_sample_rate(MonoAsioDriver* driver, double sample_rate);
int32_t mono_asio_get_sample_rate(MonoAsioDriver* driver, double* sample_rate);
int32_t mono_asio_set_sample_rate(MonoAsioDriver* driver, double sample_rate);
int32_t mono_asio_get_channel_info(MonoAsioDriver* driver, MonoAsioChannelInfo* info);
int32_t mono_asio_create_buffers(
    MonoAsioDriver* driver,
    MonoAsioBufferInfo* buffer_infos,
    int32_t num_channels,
    int32_t buffer_size,
    const MonoAsioCallbacks* callbacks
);
int32_t mono_asio_dispose_buffers(MonoAsioDriver* driver);
int32_t mono_asio_control_panel(MonoAsioDriver* driver);
int32_t mono_asio_output_ready(MonoAsioDriver* driver);

/*
 * Real-time deinterleaving sample encoder supporting all 14 ASIO wire formats
 * (Int16/Int24/Int32/Int32Lsb16..24/Float32/Float64, LSB & MSB).
 * Zero heap allocations; safe to invoke directly inside ASIO bufferSwitch.
 */
void mono_asio_encode_channel(
    void* dst,
    int32_t sample_type_code,
    const float* interleaved,
    size_t num_channels,
    size_t ch,
    size_t frames
);

#ifdef __cplusplus
}
#endif

#endif /* MONO_ASIO_BRIDGE_H */
