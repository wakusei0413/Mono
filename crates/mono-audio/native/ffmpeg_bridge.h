#ifndef MONO_FFMPEG_BRIDGE_H
#define MONO_FFMPEG_BRIDGE_H

#include <stddef.h>
#include <stdint.h>

#ifdef __cplusplus
extern "C" {
#endif

typedef struct MonoFfmpegDecoder MonoFfmpegDecoder;

typedef struct MonoFfmpegAudioInfo {
    uint32_t sample_rate;
    uint16_t channels;
    uint8_t bit_depth;
    uint8_t _pad;
    int64_t duration_us;   /* <= 0 if unknown */
    int64_t bitrate;       /* <= 0 if unknown */
    char demuxer[64];
} MonoFfmpegAudioInfo;

/*
 * Checks whether compatible shared FFmpeg libraries (avformat/avcodec/avutil/swresample)
 * can be loaded from `search_dir` (UTF-8, optional), MONO_FFMPEG_LIB_DIR, or system library paths.
 * Returns 1 if the in-process C decoder is available, 0 otherwise.
 */
int mono_ff_bridge_available(const char* search_dir);

/*
 * Writes a short human-readable version string (e.g. "libavformat 61.7.100 ...") into `buf`
 * when the in-process bridge is available. Returns 1 on success, 0 if unavailable.
 */
int mono_ff_bridge_version(const char* search_dir, char* buf, size_t buf_cap);

/*
 * Computes the ID3v2 prefix byte count to skip for packed formats (APE/MPC) that expect
 * their sync word at byte 0. Pure C helper usable by both in-process and fallback paths.
 */
uint64_t mono_ff_id3v2_prefix_bytes(const uint8_t* header10, size_t len);

/*
 * Opens a local audio file for in-process decoding via libavformat/libavcodec/libswresample.
 * `demuxer_whitelist` restricts allowed demuxers (e.g. "ape,wv,dsf,...").
 * Returns 0 on success, non-zero on failure (writing a diagnostic into `err_buf`).
 */
int mono_ff_open(
    const char* search_dir,
    const char* utf8_path,
    const char* demuxer_whitelist,
    uint64_t skip_initial_bytes,
    MonoFfmpegDecoder** out_handle,
    MonoFfmpegAudioInfo* out_info,
    char* err_buf,
    size_t err_cap
);

/*
 * Reads up to `max_frames` of interleaved f32 PCM samples into `dst`.
 * Sets `*out_frames` to the number of frames written (0 on EOF).
 * Returns 0 on success (including clean EOF), non-zero on hard error.
 */
int mono_ff_read_f32(
    MonoFfmpegDecoder* handle,
    float* dst,
    size_t max_frames,
    size_t* out_frames
);

/*
 * Seeks in-process without spawning any external binary.
 * If `trim_pcm` is non-zero (for formats whose demuxer seek is imprecise, e.g. asf/mpc8),
 * rewinds to 0 and trims decoded samples accurately in-process.
 * Returns 0 on success, non-zero on error.
 */
int mono_ff_seek(
    MonoFfmpegDecoder* handle,
    int64_t position_us,
    int trim_pcm
);

/* Closes and frees all FFmpeg contexts. Safe to pass NULL. */
void mono_ff_close(MonoFfmpegDecoder* handle);

#ifdef __cplusplus
}
#endif

#endif /* MONO_FFMPEG_BRIDGE_H */
