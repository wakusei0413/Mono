#include "mono_dsp.h"

#include <algorithm>
#include <cmath>
#include <cstring>
#include <limits>
#include <new>
#include <vector>

#if defined(__SSE2__) || defined(_M_X64) || (defined(_M_IX86_FP) && _M_IX86_FP >= 2)
#define MONO_DSP_SSE2 1
#include <emmintrin.h>
#else
#define MONO_DSP_SSE2 0
#endif

namespace {

constexpr double kPi = 3.14159265358979323846;
constexpr double kWindowSecs = 0.030;
constexpr double kSearchSecs = 0.012;
constexpr size_t kCoarseStride = 4;
constexpr float kMinSpeed = 0.5f;
constexpr float kMaxSpeed = 3.0f;

// Normalized cross-correlation over a contiguous mono energy envelope.
// Using contiguous memory + SSE2 avoids repeated per-sample multi-channel sums
// and ring-buffer wrap checks inside the hot search loop.
inline float correlate_mono_stride1(const float* a, const float* b, size_t len) {
    float xy = 0.0f;
    float xx = 1e-9f;
    size_t i = 0;

#if MONO_DSP_SSE2
    __m128 vxy = _mm_setzero_ps();
    __m128 vxx = _mm_setzero_ps();
    for (; i + 4 <= len; i += 4) {
        __m128 va = _mm_loadu_ps(a + i);
        __m128 vb = _mm_loadu_ps(b + i);
        vxy = _mm_add_ps(vxy, _mm_mul_ps(va, vb));
        vxx = _mm_add_ps(vxx, _mm_mul_ps(va, va));
    }
    alignas(16) float tmp_xy[4];
    alignas(16) float tmp_xx[4];
    _mm_store_ps(tmp_xy, vxy);
    _mm_store_ps(tmp_xx, vxx);
    xy = (tmp_xy[0] + tmp_xy[1]) + (tmp_xy[2] + tmp_xy[3]);
    xx += (tmp_xx[0] + tmp_xx[1]) + (tmp_xx[2] + tmp_xx[3]);
#endif

    for (; i < len; ++i) {
        const float x = a[i];
        const float y = b[i];
        xy += x * y;
        xx += x * x;
    }
    return xy / std::sqrt(xx);
}

inline float correlate_mono_strided(const float* a, const float* b, size_t len, size_t stride) {
    if (stride <= 1) {
        return correlate_mono_stride1(a, b, len);
    }
    float xy = 0.0f;
    float xx = 1e-9f;
    for (size_t i = 0; i < len; i += stride) {
        const float x = a[i];
        const float y = b[i];
        xy += x * y;
        xx += x * x;
    }
    return xy / std::sqrt(xx);
}

}  // namespace

struct MonoStretcher {
    uint32_t sample_rate = 44100;
    uint32_t channels = 2;
    size_t window = 1024;
    size_t hop = 512;
    size_t search = 512;
    float speed = 1.0f;

    std::vector<float> hann;

    // Contiguous sliding input buffers (interleaved samples and pre-summed mono).
    // `input_offset` is the head frame index inside the vectors to amortize compaction.
    std::vector<float> input;
    std::vector<float> mono;
    size_t input_offset = 0;
    uint64_t input_start = 0;
    bool eof = false;

    double next_pos = 0.0;
    bool has_natural = false;
    uint64_t natural = 0;
    uint64_t last_media_frame = 0;

    // Overlap-add accumulator (size == window * channels when active).
    std::vector<float> ola;
    bool ola_initialized = false;

    // Contiguous output FIFO buffer (`out_offset` in frames).
    std::vector<float> out_buf;
    size_t out_offset = 0;

    MonoStretcher(uint32_t sr, uint32_t ch)
        : sample_rate(sr > 0 ? sr : 1), channels(ch > 0 ? std::min<uint32_t>(ch, 32) : 1) {
        size_t w = static_cast<size_t>(std::min<double>(
            static_cast<double>(sample_rate) * kWindowSecs,
            16384.0
        ));
        if (w < 64) {
            w = 64;
        }
        w &= ~static_cast<size_t>(1);
        window = w;
        hop = window / 2;
        search = static_cast<size_t>(std::min<double>(
            static_cast<double>(sample_rate) * kSearchSecs,
            8192.0
        ));

        hann.resize(window);
        for (size_t i = 0; i < window; ++i) {
            hann[i] = static_cast<float>(
                0.5 - 0.5 * std::cos(2.0 * kPi * static_cast<double>(i) / static_cast<double>(window))
            );
        }
        ola.assign(window * channels, 0.0f);
        ola_initialized = true;
    }

    size_t available_input_frames() const {
        return mono.size() - input_offset;
    }

    uint64_t input_end() const {
        return input_start + static_cast<uint64_t>(available_input_frames());
    }

    size_t available_output_frames() const {
        return (out_buf.size() / channels) - out_offset;
    }

    void reset(uint64_t start_frame) {
        input.clear();
        mono.clear();
        input_offset = 0;
        input_start = start_frame;
        eof = false;
        next_pos = static_cast<double>(start_frame);
        has_natural = false;
        natural = 0;
        last_media_frame = start_frame;
        ola.assign(window * channels, 0.0f);
        ola_initialized = true;
        out_buf.clear();
        out_offset = 0;
    }

    void compact_input_if_needed() {
        const size_t threshold = std::max<size_t>(window * 4, 4096);
        if (input_offset >= threshold) {
            const size_t remaining = mono.size() - input_offset;
            if (remaining > 0) {
                std::memmove(mono.data(), mono.data() + input_offset, remaining * sizeof(float));
                std::memmove(
                    input.data(),
                    input.data() + input_offset * channels,
                    remaining * channels * sizeof(float)
                );
            }
            mono.resize(remaining);
            input.resize(remaining * channels);
            input_offset = 0;
        }
    }

    void drop_input_frames(size_t count) {
        const size_t avail = available_input_frames();
        const size_t n = std::min(count, avail);
        if (n == 0) {
            return;
        }
        input_offset += n;
        input_start += static_cast<uint64_t>(n);
        compact_input_if_needed();
    }

    void push_input(const float* interleaved, size_t frames) {
        if (!interleaved || frames == 0) {
            return;
        }
        const size_t old_samples = input.size();
        const size_t add_samples = frames * channels;
        input.resize(old_samples + add_samples);
        std::memcpy(input.data() + old_samples, interleaved, add_samples * sizeof(float));

        const size_t old_mono = mono.size();
        mono.resize(old_mono + frames);
        const float* src = interleaved;
        float* dst = mono.data() + old_mono;
        if (channels == 1) {
            std::memcpy(dst, src, frames * sizeof(float));
        } else if (channels == 2) {
            for (size_t f = 0; f < frames; ++f) {
                dst[f] = src[f * 2] + src[f * 2 + 1];
            }
        } else {
            for (size_t f = 0; f < frames; ++f) {
                float sum = 0.0f;
                const float* frame_ptr = src + f * channels;
                for (uint32_t c = 0; c < channels; ++c) {
                    sum += frame_ptr[c];
                }
                dst[f] = sum;
            }
        }
    }

    size_t input_needed() const {
        if (eof || !std::isfinite(next_pos) || next_pos < 0.0) {
            return 0;
        }
        const uint64_t nominal = static_cast<uint64_t>(std::llround(next_pos));
        const uint64_t required_end = nominal + static_cast<uint64_t>(search + window);
        const uint64_t end = input_end();
        if (end >= required_end) {
            return 0;
        }
        return static_cast<size_t>(std::min<uint64_t>(required_end - end, 65536));
    }

    void append_output(const float* samples, size_t sample_count) {
        if (out_offset > 0 && out_offset * channels >= out_buf.size()) {
            out_buf.clear();
            out_offset = 0;
        }
        const size_t old = out_buf.size();
        out_buf.resize(old + sample_count);
        std::memcpy(out_buf.data() + old, samples, sample_count * sizeof(float));
    }

    bool produce_hop() {
        if (!std::isfinite(next_pos) || next_pos < 0.0 || !std::isfinite(speed)) {
            return false;
        }
        const uint64_t n = static_cast<uint64_t>(window);
        const uint64_t nominal = static_cast<uint64_t>(std::llround(next_pos));
        const uint64_t end = input_end();

        if (!eof && end < nominal + static_cast<uint64_t>(search) + n) {
            return false;
        }

        if (nominal >= end) {
            if (!ola_initialized || ola.empty()) {
                return false;
            }
            const size_t tail = ola.size() - hop * channels;
            bool non_zero = false;
            for (size_t i = 0; i < tail; ++i) {
                if (ola[i] != 0.0f) {
                    non_zero = true;
                    break;
                }
            }
            ola_initialized = false;
            if (non_zero) {
                append_output(ola.data(), tail);
                ola.clear();
                return true;
            }
            ola.clear();
            return false;
        }

        const uint64_t lo = std::max(
            nominal > static_cast<uint64_t>(search) ? nominal - static_cast<uint64_t>(search) : 0,
            input_start
        );
        const uint64_t max_start = end > n ? end - n : lo;
        const uint64_t hi = std::min(nominal + static_cast<uint64_t>(search), std::max(max_start, lo));

        uint64_t pos = std::clamp(nominal, lo, std::max(end > 0 ? end - 1 : lo, lo));
        if (has_natural && natural >= input_start && natural + static_cast<uint64_t>(hop) <= end && hi > lo) {
            const size_t len = hop;
            const float* mono_base = mono.data() + input_offset;
            const float* target_ptr = mono_base + static_cast<size_t>(natural - input_start);

            float best_score = -std::numeric_limits<float>::infinity();
            uint64_t best_pos = std::clamp(nominal, lo, hi);

            // Stage 1: coarse search (step = 2 frames, stride = 4 samples).
            for (uint64_t c = lo; c <= hi; c += 2) {
                const float* cand_ptr = mono_base + static_cast<size_t>(c - input_start);
                const float score = correlate_mono_strided(cand_ptr, target_ptr, len, kCoarseStride);
                if (score > best_score) {
                    best_score = score;
                    best_pos = c;
                }
            }

            // Stage 2: exact SSE2 fine refinement around coarse optimum.
            const uint64_t refine_lo = best_pos > 2 ? std::max(best_pos - 2, lo) : lo;
            const uint64_t refine_hi = std::min(best_pos + 2, hi);
            for (uint64_t c = refine_lo; c <= refine_hi; ++c) {
                const float* cand_ptr = mono_base + static_cast<size_t>(c - input_start);
                const float score = correlate_mono_stride1(cand_ptr, target_ptr, len);
                if (score > best_score) {
                    best_score = score;
                    best_pos = c;
                }
            }
            pos = best_pos;
        }

        // Overlap-add windowed segment into contiguous accumulator.
        const size_t avail = available_input_frames();
        const size_t rel_pos = static_cast<size_t>(pos - input_start);
        const size_t copy_frames = (rel_pos < avail) ? std::min(window, avail - rel_pos) : 0;
        const float* in_ptr = input.data() + (input_offset + rel_pos) * channels;
        const float* win_ptr = hann.data();
        float* ola_ptr = ola.data();

        if (channels == 2) {
            for (size_t i = 0; i < copy_frames; ++i) {
                const float w = win_ptr[i];
                ola_ptr[i * 2] += w * in_ptr[i * 2];
                ola_ptr[i * 2 + 1] += w * in_ptr[i * 2 + 1];
            }
        } else {
            for (size_t i = 0; i < copy_frames; ++i) {
                const float w = win_ptr[i];
                const float* src = in_ptr + i * channels;
                float* dst = ola_ptr + i * channels;
                for (uint32_t c = 0; c < channels; ++c) {
                    dst[c] += w * src[c];
                }
            }
        }

        const size_t emit_samples = hop * channels;
        append_output(ola.data(), emit_samples);

        const size_t remain_samples = ola.size() - emit_samples;
        std::memmove(ola.data(), ola.data() + emit_samples, remain_samples * sizeof(float));
        std::memset(ola.data() + remain_samples, 0, emit_samples * sizeof(float));

        last_media_frame = nominal;
        natural = pos + static_cast<uint64_t>(hop);
        has_natural = true;
        next_pos += static_cast<double>(hop) * static_cast<double>(speed);

        uint64_t keep_from = static_cast<uint64_t>(std::max(0.0, next_pos));
        keep_from = keep_from > static_cast<uint64_t>(search) ? keep_from - static_cast<uint64_t>(search) : 0;
        if (has_natural) {
            keep_from = std::min(keep_from, natural);
        }
        keep_from = std::min(keep_from, pos);
        if (keep_from > input_start) {
            drop_input_frames(static_cast<size_t>(keep_from - input_start));
        }
        return true;
    }
};

extern "C" {

int mono_dsp_has_simd(void) {
    return MONO_DSP_SSE2;
}

MonoStretcher* mono_stretch_create(uint32_t sample_rate, uint32_t channels) {
    try {
        return new (std::nothrow) MonoStretcher(sample_rate, channels);
    } catch (...) {
        return nullptr;
    }
}

void mono_stretch_destroy(MonoStretcher* handle) {
    delete handle;
}

void mono_stretch_reset(MonoStretcher* handle, uint64_t start_frame) {
    if (!handle) {
        return;
    }
    try {
        handle->reset(start_frame);
    } catch (...) {
        // Never allow C++ exceptions to cross extern "C".
    }
}

void mono_stretch_set_speed(MonoStretcher* handle, float speed) {
    if (!handle) {
        return;
    }
    if (!std::isfinite(speed)) {
        handle->speed = 1.0f;
        return;
    }
    handle->speed = std::clamp(speed, kMinSpeed, kMaxSpeed);
}

void mono_stretch_push_input(MonoStretcher* handle, const float* interleaved, size_t frames) {
    if (!handle) {
        return;
    }
    try {
        handle->push_input(interleaved, frames);
    } catch (...) {
        // Drop chunk on allocation failure rather than aborting via std::terminate.
    }
}

void mono_stretch_mark_eof(MonoStretcher* handle) {
    if (!handle) {
        return;
    }
    handle->eof = true;
}

size_t mono_stretch_input_needed(const MonoStretcher* handle) {
    if (!handle) {
        return 0;
    }
    return handle->input_needed();
}

size_t mono_stretch_process(
    MonoStretcher* handle,
    float* out_interleaved,
    size_t max_out_frames,
    uint64_t* out_media_frame
) {
    if (!handle || !out_interleaved || max_out_frames == 0) {
        return 0;
    }

    size_t written = 0;
    try {
        while (written < max_out_frames) {
            size_t avail = handle->available_output_frames();
            if (avail == 0) {
                if (!handle->produce_hop()) {
                    break;
                }
                avail = handle->available_output_frames();
                if (avail == 0) {
                    break;
                }
            }
            const size_t take = std::min(avail, max_out_frames - written);
            std::memcpy(
                out_interleaved + written * handle->channels,
                handle->out_buf.data() + handle->out_offset * handle->channels,
                take * handle->channels * sizeof(float)
            );
            handle->out_offset += take;
            written += take;
            if (handle->out_offset * handle->channels >= handle->out_buf.size()) {
                handle->out_buf.clear();
                handle->out_offset = 0;
            }
        }
    } catch (...) {
        // Return frames written so far instead of terminating across extern "C".
    }

    if (out_media_frame) {
        *out_media_frame = handle->last_media_frame;
    }
    return written;
}

uint64_t mono_stretch_input_end(const MonoStretcher* handle) {
    if (!handle) {
        return 0;
    }
    return handle->input_end();
}

void mono_biquad_process_block(
    float* interleaved,
    size_t frames,
    size_t channels,
    double preamp,
    const MonoBiquadCoeffs* stages,
    MonoBiquadState* states,
    size_t stage_count
) {
    if (!interleaved || frames == 0 || channels == 0) {
        return;
    }
    const double safe_preamp = std::isfinite(preamp) ? std::clamp(preamp, 0.0, 16.0) : 1.0;
    if (!stages || !states || stage_count == 0) {
        if (safe_preamp != 1.0) {
            const size_t total = frames * channels;
            for (size_t i = 0; i < total; ++i) {
                const double y = static_cast<double>(interleaved[i]) * safe_preamp;
                interleaved[i] = std::isfinite(y)
                    ? static_cast<float>(std::clamp(y, -1.0, 1.0))
                    : 0.0f;
            }
        }
        return;
    }

    if (channels == 2) {
        for (size_t f = 0; f < frames; ++f) {
            double x0 = static_cast<double>(interleaved[f * 2]) * safe_preamp;
            double x1 = static_cast<double>(interleaved[f * 2 + 1]) * safe_preamp;
            if (!std::isfinite(x0)) x0 = 0.0;
            if (!std::isfinite(x1)) x1 = 0.0;
            for (size_t s = 0; s < stage_count; ++s) {
                const MonoBiquadCoeffs& c = stages[s];
                MonoBiquadState& st0 = states[s * 2];
                MonoBiquadState& st1 = states[s * 2 + 1];

                const double y0 = c.b0 * x0 + st0.z1;
                const double z1_0 = c.b1 * x0 - c.a1 * y0 + st0.z2;
                const double z2_0 = c.b2 * x0 - c.a2 * y0;
                if (std::isfinite(y0) && std::isfinite(z1_0) && std::isfinite(z2_0)) {
                    st0.z1 = z1_0;
                    st0.z2 = z2_0;
                    x0 = y0;
                } else {
                    st0.z1 = 0.0;
                    st0.z2 = 0.0;
                    x0 = 0.0;
                }

                const double y1 = c.b0 * x1 + st1.z1;
                const double z1_1 = c.b1 * x1 - c.a1 * y1 + st1.z2;
                const double z2_1 = c.b2 * x1 - c.a2 * y1;
                if (std::isfinite(y1) && std::isfinite(z1_1) && std::isfinite(z2_1)) {
                    st1.z1 = z1_1;
                    st1.z2 = z2_1;
                    x1 = y1;
                } else {
                    st1.z1 = 0.0;
                    st1.z2 = 0.0;
                    x1 = 0.0;
                }
            }
            interleaved[f * 2] = std::isfinite(x0)
                ? static_cast<float>(std::clamp(x0, -1.0, 1.0))
                : 0.0f;
            interleaved[f * 2 + 1] = std::isfinite(x1)
                ? static_cast<float>(std::clamp(x1, -1.0, 1.0))
                : 0.0f;
        }
        return;
    }

    for (size_t f = 0; f < frames; ++f) {
        float* frame = interleaved + f * channels;
        for (size_t ch = 0; ch < channels; ++ch) {
            double x = static_cast<double>(frame[ch]) * safe_preamp;
            if (!std::isfinite(x)) x = 0.0;
            for (size_t s = 0; s < stage_count; ++s) {
                const MonoBiquadCoeffs& c = stages[s];
                MonoBiquadState& st = states[s * channels + ch];
                const double y = c.b0 * x + st.z1;
                const double z1 = c.b1 * x - c.a1 * y + st.z2;
                const double z2 = c.b2 * x - c.a2 * y;
                if (std::isfinite(y) && std::isfinite(z1) && std::isfinite(z2)) {
                    st.z1 = z1;
                    st.z2 = z2;
                    x = y;
                } else {
                    st.z1 = 0.0;
                    st.z2 = 0.0;
                    x = 0.0;
                }
            }
            frame[ch] = std::isfinite(x)
                ? static_cast<float>(std::clamp(x, -1.0, 1.0))
                : 0.0f;
        }
    }
}

}  // extern "C"
