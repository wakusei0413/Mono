#ifndef MONO_DSP_H
#define MONO_DSP_H

#include <stddef.h>
#include <stdint.h>

#ifdef __cplusplus
extern "C" {
#endif

typedef struct MonoStretcher MonoStretcher;

typedef struct MonoBiquadCoeffs {
    double b0;
    double b1;
    double b2;
    double a1;
    double a2;
} MonoBiquadCoeffs;

typedef struct MonoBiquadState {
    double z1;
    double z2;
} MonoBiquadState;

/* Returns 1 if the C++ DSP library was compiled with SSE2 SIMD correlation kernels. */
int mono_dsp_has_simd(void);

/* Creates a new pitch-preserving WSOLA time-stretcher for the given stream format. */
MonoStretcher* mono_stretch_create(uint32_t sample_rate, uint32_t channels);

/* Destroys a stretcher created by mono_stretch_create. Safe to pass NULL. */
void mono_stretch_destroy(MonoStretcher* handle);

/* Resets all internal buffers and sets the starting media frame index (e.g. on seek). */
void mono_stretch_reset(MonoStretcher* handle, uint64_t start_frame);

/* Updates the playback speed factor, clamped to [0.5, 3.0]. */
void mono_stretch_set_speed(MonoStretcher* handle, float speed);

/* Appends interleaved f32 input frames into the stretcher's contiguous ring buffer. */
void mono_stretch_push_input(MonoStretcher* handle, const float* interleaved, size_t frames);

/* Marks the upstream source as having reached EOF so remaining overlap frames can flush. */
void mono_stretch_mark_eof(MonoStretcher* handle);

/* Returns the number of additional input frames recommended before the next process call. */
size_t mono_stretch_input_needed(const MonoStretcher* handle);

/*
 * Processes up to `max_out_frames` interleaved f32 output frames.
 * Writes the current nominal media frame position into `*out_media_frame` (if non-NULL).
 * Returns the number of output frames written. Returns 0 when either more input is needed
 * or EOF has been fully drained.
 */
size_t mono_stretch_process(
    MonoStretcher* handle,
    float* out_interleaved,
    size_t max_out_frames,
    uint64_t* out_media_frame
);

/*
 * Returns the number of buffered input frames that have not yet been consumed when
 * transitioning back to 1.0x pass-through, and clears internal WSOLA state.
 */
uint64_t mono_stretch_input_end(const MonoStretcher* handle);

/*
 * Processes a block of interleaved f32 audio frames in-place through a cascade of
 * double-precision Direct Form II Transposed biquad filters.
 *
 * `states` layout: stage_idx * channels + ch_idx (length == stage_count * channels).
 */
void mono_biquad_process_block(
    float* interleaved,
    size_t frames,
    size_t channels,
    double preamp,
    const MonoBiquadCoeffs* stages,
    MonoBiquadState* states,
    size_t stage_count
);

#ifdef __cplusplus
}
#endif

#endif /* MONO_DSP_H */
