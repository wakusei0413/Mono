/*
 * Native C++17 COM ABI bridge for Steinberg ASIO on Windows x64.
 *
 * Uses a real C++ `IASIO : public IUnknown` abstract interface so MSVC
 * generates the exact COM vtable layout and `#pragma pack(push, 4)` ABI
 * structs with compile-time `static_assert` guarantees.
 */

#include "asio_bridge.h"

#if defined(_WIN32) && defined(_M_X64)

#ifndef NOMINMAX
#define NOMINMAX
#endif
#ifndef WIN32_LEAN_AND_MEAN
#define WIN32_LEAN_AND_MEAN
#endif
#include <objbase.h>
#include <windows.h>

#include <algorithm>
#include <cmath>
#include <cstddef>
#include <cstring>

namespace {

// Exact compile-time verification of Steinberg ASIO x64 pack(4) ABI.
static_assert(sizeof(MonoAsioBufferInfo) == 24, "ASIOBufferInfo size mismatch");
static_assert(offsetof(MonoAsioBufferInfo, is_input) == 0, "is_input offset mismatch");
static_assert(offsetof(MonoAsioBufferInfo, channel_num) == 4, "channel_num offset mismatch");
static_assert(offsetof(MonoAsioBufferInfo, buffers) == 8, "buffers offset mismatch");

static_assert(sizeof(MonoAsioChannelInfo) == 52, "ASIOChannelInfo size mismatch");
static_assert(offsetof(MonoAsioChannelInfo, sample_type) == 16, "sample_type offset mismatch");
static_assert(offsetof(MonoAsioChannelInfo, name) == 20, "name offset mismatch");

static_assert(sizeof(MonoAsioCallbacks) == 32, "ASIOCallbacks size mismatch");

// Binary-exact Steinberg IASIO COM interface (inherits IUnknown).
struct IASIO : public IUnknown {
    virtual int32_t __stdcall init(void* sysHandle) = 0;
    virtual void __stdcall getDriverName(char* name) = 0;
    virtual int32_t __stdcall getDriverVersion() = 0;
    virtual void __stdcall getErrorMessage(char* string) = 0;
    virtual int32_t __stdcall start() = 0;
    virtual int32_t __stdcall stop() = 0;
    virtual int32_t __stdcall getChannels(int32_t* numInputChannels, int32_t* numOutputChannels) = 0;
    virtual int32_t __stdcall getLatencies(int32_t* inputLatency, int32_t* outputLatency) = 0;
    virtual int32_t __stdcall getBufferSize(
        int32_t* minSize,
        int32_t* maxSize,
        int32_t* preferredSize,
        int32_t* granularity
    ) = 0;
    virtual int32_t __stdcall canSampleRate(double sampleRate) = 0;
    virtual int32_t __stdcall getSampleRate(double* sampleRate) = 0;
    virtual int32_t __stdcall setSampleRate(double sampleRate) = 0;
    virtual int32_t __stdcall getClockSources(void* clocks, int32_t* numSources) = 0;
    virtual int32_t __stdcall setClockSource(int32_t reference) = 0;
    virtual int32_t __stdcall getSamplePosition(int64_t* sPos, int64_t* tStamp) = 0;
    virtual int32_t __stdcall getChannelInfo(MonoAsioChannelInfo* info) = 0;
    virtual int32_t __stdcall createBuffers(
        MonoAsioBufferInfo* bufferInfos,
        int32_t numChannels,
        int32_t bufferSize,
        const MonoAsioCallbacks* callbacks
    ) = 0;
    virtual int32_t __stdcall disposeBuffers() = 0;
    virtual int32_t __stdcall controlPanel() = 0;
    virtual int32_t __stdcall future(int32_t selector, void* opt) = 0;
    virtual int32_t __stdcall outputReady() = 0;
};

inline IASIO* as_iasio(MonoAsioDriver* driver) {
    return reinterpret_cast<IASIO*>(driver);
}

inline int32_t quantize_pcm(double sample, uint8_t bits) {
    if (!std::isfinite(sample)) {
        return 0;
    }
    const double clamped = std::clamp(sample, -1.0, 1.0);
    const double scale = static_cast<double>(uint64_t{1} << (bits - 1));
    const double rounded = std::round(clamped * scale);
    return static_cast<int32_t>(std::clamp(rounded, -scale, scale - 1.0));
}

inline void store_be16(uint8_t* p, int16_t v) {
    const uint16_t u = static_cast<uint16_t>(v);
    p[0] = static_cast<uint8_t>(u >> 8);
    p[1] = static_cast<uint8_t>(u & 0xFF);
}

inline void store_le32(uint8_t* p, uint32_t u) {
    p[0] = static_cast<uint8_t>(u & 0xFF);
    p[1] = static_cast<uint8_t>((u >> 8) & 0xFF);
    p[2] = static_cast<uint8_t>((u >> 16) & 0xFF);
    p[3] = static_cast<uint8_t>((u >> 24) & 0xFF);
}

inline void store_be32(uint8_t* p, uint32_t u) {
    p[0] = static_cast<uint8_t>((u >> 24) & 0xFF);
    p[1] = static_cast<uint8_t>((u >> 16) & 0xFF);
    p[2] = static_cast<uint8_t>((u >> 8) & 0xFF);
    p[3] = static_cast<uint8_t>(u & 0xFF);
}

inline void store_be64(uint8_t* p, uint64_t u) {
    for (int i = 0; i < 8; ++i) {
        p[i] = static_cast<uint8_t>((u >> (56 - i * 8)) & 0xFF);
    }
}

}  // namespace

extern "C" {

int mono_asio_verify_abi(
    size_t* out_buffer_info_size,
    size_t* out_channel_info_size,
    size_t* out_callbacks_size
) {
    if (out_buffer_info_size) {
        *out_buffer_info_size = sizeof(MonoAsioBufferInfo);
    }
    if (out_channel_info_size) {
        *out_channel_info_size = sizeof(MonoAsioChannelInfo);
    }
    if (out_callbacks_size) {
        *out_callbacks_size = sizeof(MonoAsioCallbacks);
    }
    return (sizeof(MonoAsioBufferInfo) == 24 && sizeof(MonoAsioChannelInfo) == 52 &&
            sizeof(MonoAsioCallbacks) == 32)
        ? 1
        : 0;
}

int32_t mono_asio_create(const uint8_t clsid_bytes[16], MonoAsioDriver** out_driver) {
    if (!clsid_bytes || !out_driver) {
        return static_cast<int32_t>(E_INVALIDARG);
    }
    *out_driver = nullptr;
    CLSID clsid;
    std::memcpy(&clsid, clsid_bytes, sizeof(CLSID));

    void* ppv = nullptr;
    // ASIO COM drivers register their CLSID as their own interface IID.
    HRESULT hr = CoCreateInstance(clsid, nullptr, CLSCTX_INPROC_SERVER, clsid, &ppv);
    if (SUCCEEDED(hr) && ppv != nullptr) {
        *out_driver = reinterpret_cast<MonoAsioDriver*>(ppv);
    }
    return static_cast<int32_t>(hr);
}

void mono_asio_release(MonoAsioDriver* driver) {
    if (driver) {
        as_iasio(driver)->Release();
    }
}

int32_t mono_asio_init(MonoAsioDriver* driver, void* sys_handle) {
    return driver ? as_iasio(driver)->init(sys_handle) : 0;
}

void mono_asio_get_error_message(MonoAsioDriver* driver, char* buf, size_t cap) {
    if (!buf || cap == 0) {
        return;
    }
    std::memset(buf, 0, cap);
    if (!driver) {
        return;
    }
    char raw[128];
    std::memset(raw, 0, sizeof(raw));
    as_iasio(driver)->getErrorMessage(raw);
    const size_t copy_len = std::min(cap - 1, sizeof(raw) - 1);
    std::memcpy(buf, raw, copy_len);
    buf[copy_len] = '\0';
}

int32_t mono_asio_start(MonoAsioDriver* driver) {
    return driver ? as_iasio(driver)->start() : -1000;
}

int32_t mono_asio_stop(MonoAsioDriver* driver) {
    return driver ? as_iasio(driver)->stop() : -1000;
}

int32_t mono_asio_get_channels(MonoAsioDriver* driver, int32_t* num_input, int32_t* num_output) {
    return driver ? as_iasio(driver)->getChannels(num_input, num_output) : -1000;
}

int32_t mono_asio_get_buffer_size(
    MonoAsioDriver* driver,
    int32_t* min_size,
    int32_t* max_size,
    int32_t* preferred_size,
    int32_t* granularity
) {
    return driver
        ? as_iasio(driver)->getBufferSize(min_size, max_size, preferred_size, granularity)
        : -1000;
}

int32_t mono_asio_can_sample_rate(MonoAsioDriver* driver, double sample_rate) {
    return driver ? as_iasio(driver)->canSampleRate(sample_rate) : -1000;
}

int32_t mono_asio_get_sample_rate(MonoAsioDriver* driver, double* sample_rate) {
    return driver ? as_iasio(driver)->getSampleRate(sample_rate) : -1000;
}

int32_t mono_asio_set_sample_rate(MonoAsioDriver* driver, double sample_rate) {
    return driver ? as_iasio(driver)->setSampleRate(sample_rate) : -1000;
}

int32_t mono_asio_get_channel_info(MonoAsioDriver* driver, MonoAsioChannelInfo* info) {
    return driver ? as_iasio(driver)->getChannelInfo(info) : -1000;
}

int32_t mono_asio_create_buffers(
    MonoAsioDriver* driver,
    MonoAsioBufferInfo* buffer_infos,
    int32_t num_channels,
    int32_t buffer_size,
    const MonoAsioCallbacks* callbacks
) {
    return driver
        ? as_iasio(driver)->createBuffers(buffer_infos, num_channels, buffer_size, callbacks)
        : -1000;
}

int32_t mono_asio_dispose_buffers(MonoAsioDriver* driver) {
    return driver ? as_iasio(driver)->disposeBuffers() : -1000;
}

int32_t mono_asio_control_panel(MonoAsioDriver* driver) {
    return driver ? as_iasio(driver)->controlPanel() : -1000;
}

int32_t mono_asio_output_ready(MonoAsioDriver* driver) {
    return driver ? as_iasio(driver)->outputReady() : -1000;
}

void mono_asio_encode_channel(
    void* dst,
    int32_t sample_type_code,
    const float* interleaved,
    size_t num_channels,
    size_t ch,
    size_t frames
) {
    if (!dst || !interleaved || num_channels == 0 || ch >= num_channels || frames == 0) {
        return;
    }
    auto* out = static_cast<uint8_t*>(dst);

    switch (sample_type_code) {
        case 16:  // Int16Lsb
            for (size_t i = 0; i < frames; ++i) {
                const int16_t v = static_cast<int16_t>(
                    quantize_pcm(static_cast<double>(interleaved[i * num_channels + ch]), 16)
                );
                std::memcpy(out + i * 2, &v, 2);
            }
            break;
        case 0:  // Int16Msb
            for (size_t i = 0; i < frames; ++i) {
                const int16_t v = static_cast<int16_t>(
                    quantize_pcm(static_cast<double>(interleaved[i * num_channels + ch]), 16)
                );
                store_be16(out + i * 2, v);
            }
            break;
        case 17:  // Int24Lsb
            for (size_t i = 0; i < frames; ++i) {
                const uint32_t u = static_cast<uint32_t>(
                    quantize_pcm(static_cast<double>(interleaved[i * num_channels + ch]), 24)
                );
                out[i * 3] = static_cast<uint8_t>(u & 0xFF);
                out[i * 3 + 1] = static_cast<uint8_t>((u >> 8) & 0xFF);
                out[i * 3 + 2] = static_cast<uint8_t>((u >> 16) & 0xFF);
            }
            break;
        case 1:  // Int24Msb
            for (size_t i = 0; i < frames; ++i) {
                const uint32_t u = static_cast<uint32_t>(
                    quantize_pcm(static_cast<double>(interleaved[i * num_channels + ch]), 24)
                );
                out[i * 3] = static_cast<uint8_t>((u >> 16) & 0xFF);
                out[i * 3 + 1] = static_cast<uint8_t>((u >> 8) & 0xFF);
                out[i * 3 + 2] = static_cast<uint8_t>(u & 0xFF);
            }
            break;
        case 18:  // Int32Lsb
            for (size_t i = 0; i < frames; ++i) {
                const uint32_t u = static_cast<uint32_t>(
                    quantize_pcm(static_cast<double>(interleaved[i * num_channels + ch]), 32)
                );
                store_le32(out + i * 4, u);
            }
            break;
        case 2:  // Int32Msb
            for (size_t i = 0; i < frames; ++i) {
                const uint32_t u = static_cast<uint32_t>(
                    quantize_pcm(static_cast<double>(interleaved[i * num_channels + ch]), 32)
                );
                store_be32(out + i * 4, u);
            }
            break;
        case 24:  // Int32Lsb16
            for (size_t i = 0; i < frames; ++i) {
                const uint32_t u = static_cast<uint32_t>(
                    quantize_pcm(static_cast<double>(interleaved[i * num_channels + ch]), 16)
                );
                store_le32(out + i * 4, u);
            }
            break;
        case 25:  // Int32Lsb18
            for (size_t i = 0; i < frames; ++i) {
                const uint32_t u = static_cast<uint32_t>(
                    quantize_pcm(static_cast<double>(interleaved[i * num_channels + ch]), 18)
                );
                store_le32(out + i * 4, u);
            }
            break;
        case 26:  // Int32Lsb20
            for (size_t i = 0; i < frames; ++i) {
                const uint32_t u = static_cast<uint32_t>(
                    quantize_pcm(static_cast<double>(interleaved[i * num_channels + ch]), 20)
                );
                store_le32(out + i * 4, u);
            }
            break;
        case 27:  // Int32Lsb24
            for (size_t i = 0; i < frames; ++i) {
                const uint32_t u = static_cast<uint32_t>(
                    quantize_pcm(static_cast<double>(interleaved[i * num_channels + ch]), 24)
                );
                store_le32(out + i * 4, u);
            }
            break;
        case 19:  // Float32Lsb
            for (size_t i = 0; i < frames; ++i) {
                const float s = std::clamp(interleaved[i * num_channels + ch], -1.0f, 1.0f);
                std::memcpy(out + i * 4, &s, 4);
            }
            break;
        case 3:  // Float32Msb
            for (size_t i = 0; i < frames; ++i) {
                const float s = std::clamp(interleaved[i * num_channels + ch], -1.0f, 1.0f);
                uint32_t u = 0;
                std::memcpy(&u, &s, 4);
                store_be32(out + i * 4, u);
            }
            break;
        case 20:  // Float64Lsb
            for (size_t i = 0; i < frames; ++i) {
                const double s = static_cast<double>(
                    std::clamp(interleaved[i * num_channels + ch], -1.0f, 1.0f)
                );
                std::memcpy(out + i * 8, &s, 8);
            }
            break;
        case 4:  // Float64Msb
            for (size_t i = 0; i < frames; ++i) {
                const double s = static_cast<double>(
                    std::clamp(interleaved[i * num_channels + ch], -1.0f, 1.0f)
                );
                uint64_t u = 0;
                std::memcpy(&u, &s, 8);
                store_be64(out + i * 8, u);
            }
            break;
        default:
            break;
    }
}

}  // extern "C"

#endif  // defined(_WIN32) && defined(_M_X64)
