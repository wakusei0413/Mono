/*
 * In-process C11 bridge to FFmpeg shared libraries (libavformat, libavcodec,
 * libavutil, libswresample) with runtime dynamic loading and zero subprocess
 * overhead on playback or seek.
 *
 * Compatible with FFmpeg 6.x, 7.x, and 8.x shared libraries:
 *   - libavformat  major 60, 61, 62
 *   - libavcodec   major 60, 61, 62
 *   - libavutil    major 58, 59, 60
 *   - libswresample major 4, 5, 6
 *
 * When shared libraries are not present in the runtime environment,
 * mono_ff_bridge_available() returns 0 and Rust cleanly falls back to the
 * existing external ffmpeg helper process.
 */

#include "ffmpeg_bridge.h"

#include <errno.h>
#include <stdio.h>
#include <stdlib.h>
#include <string.h>

#ifdef _WIN32
#ifndef WIN32_LEAN_AND_MEAN
#define WIN32_LEAN_AND_MEAN
#endif
#include <windows.h>
typedef HMODULE MonoDynLib;
#else
#include <dlfcn.h>
#include <pthread.h>
typedef void* MonoDynLib;
#endif

/* ---- Stable FFmpeg constants (identical across FFmpeg 6.x / 7.x / 8.x) ---- */

#define MONO_AVMEDIA_TYPE_AUDIO 1
#define MONO_AV_SAMPLE_FMT_FLT  3
#define MONO_AV_TIME_BASE       1000000LL
#define MONO_AV_NOPTS_VALUE     ((int64_t)UINT64_C(0x8000000000000000))
#define MONO_AVSEEK_FLAG_BACKWARD 1
#define MONO_AVERROR_EOF        (-((int)('E') | ((int)('O') << 8) | ((int)('F') << 16) | ((int)(' ') << 24)))
#define MONO_AVERROR_EAGAIN     (-(EAGAIN))
#define MONO_AV_NUM_DATA_POINTERS 8

/*
 * Minimal ABI-verified leading fields of FFmpeg 6/7/8 structs.
 * All mutable options/resampler parameters are configured via AVOption APIs
 * rather than writing into internal struct offsets.
 */
typedef struct MonoAVRational {
    int num;
    int den;
} MonoAVRational;

typedef struct MonoAVDictionary MonoAVDictionary;
typedef struct MonoAVCodec MonoAVCodec;
typedef struct MonoAVCodecContext MonoAVCodecContext;
typedef struct MonoAVCodecParameters MonoAVCodecParameters;
typedef struct MonoAVPacket MonoAVPacket;
typedef struct MonoSwrContext MonoSwrContext;

typedef struct MonoAVInputFormatHead {
    const char* name;
    const char* long_name;
} MonoAVInputFormatHead;

typedef struct MonoAVStreamHead {
    const void* av_class;
    int index;
    int id;
    MonoAVCodecParameters* codecpar;
    void* priv_data;
    MonoAVRational time_base;
    int64_t start_time;
    int64_t duration;
} MonoAVStreamHead;

typedef struct MonoAVPacketHead {
    void* buf;
    int64_t pts;
    int64_t dts;
    uint8_t* data;
    int size;
    int stream_index;
} MonoAVPacketHead;

typedef struct MonoAVFormatContextHead {
    const void* av_class;
    const MonoAVInputFormatHead* iformat;
    const void* oformat;
    void* priv_data;
    void* pb;
    int ctx_flags;
    unsigned int nb_streams;
    MonoAVStreamHead** streams;
} MonoAVFormatContextHead;

typedef struct MonoAVFrameHead {
    uint8_t* data[MONO_AV_NUM_DATA_POINTERS];
    int linesize[MONO_AV_NUM_DATA_POINTERS];
    uint8_t** extended_data;
    int width;
    int height;
    int nb_samples;
    int format;
} MonoAVFrameHead;

/* Function pointer table bound dynamically at runtime. */
typedef struct MonoFfmpegApi {
    int loaded;
    int attempted;
    unsigned int ver_avformat;
    unsigned int ver_avcodec;
    unsigned int ver_avutil;
    unsigned int ver_swresample;

    MonoDynLib lib_avutil;
    MonoDynLib lib_swresample;
    MonoDynLib lib_avcodec;
    MonoDynLib lib_avformat;

    /* libavutil */
    unsigned int (*avutil_version)(void);
    int (*av_dict_set)(MonoAVDictionary** pm, const char* key, const char* value, int flags);
    void (*av_dict_free)(MonoAVDictionary** m);
    void* (*av_frame_alloc)(void);
    void (*av_frame_free)(void** frame);
    void (*av_frame_unref)(void* frame);
    int (*av_opt_get_int)(void* obj, const char* name, int search_flags, int64_t* out_val);
    int (*av_opt_get_sample_fmt)(void* obj, const char* name, int search_flags, int* out_fmt);
    int (*av_opt_set_int)(void* obj, const char* name, int64_t val, int search_flags);
    int (*av_opt_set_sample_fmt)(void* obj, const char* name, int fmt, int search_flags);
    int (*av_opt_set_chlayout)(void* obj, const char* name, const void* layout, int search_flags);
    int (*av_opt_get_chlayout)(void* obj, const char* name, int search_flags, void* out_layout);
    void (*av_channel_layout_default)(void* ch_layout, int nb_channels);
    void (*av_channel_layout_uninit)(void* ch_layout);
    int (*av_strerror)(int errnum, char* errbuf, size_t errbuf_size);
    void (*av_log_set_level)(int level);

    /* libavformat */
    unsigned int (*avformat_version)(void);
    MonoAVFormatContextHead* (*avformat_alloc_context)(void);
    int (*avformat_open_input)(
        MonoAVFormatContextHead** ps,
        const char* url,
        const void* fmt,
        MonoAVDictionary** options
    );
    int (*avformat_find_stream_info)(MonoAVFormatContextHead* ic, MonoAVDictionary** options);
    void (*avformat_close_input)(MonoAVFormatContextHead** s);
    int (*av_find_best_stream)(
        MonoAVFormatContextHead* ic,
        int type,
        int wanted_stream_nb,
        int related_stream,
        const MonoAVCodec** decoder_ret,
        int flags
    );
    int (*av_read_frame)(MonoAVFormatContextHead* s, MonoAVPacket* pkt);
    int (*av_seek_frame)(MonoAVFormatContextHead* s, int stream_index, int64_t timestamp, int flags);

    /* libavcodec */
    unsigned int (*avcodec_version)(void);
    MonoAVCodecContext* (*avcodec_alloc_context3)(const MonoAVCodec* codec);
    void (*avcodec_free_context)(MonoAVCodecContext** avctx);
    int (*avcodec_parameters_to_context)(MonoAVCodecContext* codec, const MonoAVCodecParameters* par);
    int (*avcodec_open2)(MonoAVCodecContext* avctx, const MonoAVCodec* codec, MonoAVDictionary** options);
    int (*avcodec_send_packet)(MonoAVCodecContext* avctx, const MonoAVPacket* avpkt);
    int (*avcodec_receive_frame)(MonoAVCodecContext* avctx, void* frame);
    void (*avcodec_flush_buffers)(MonoAVCodecContext* avctx);
    MonoAVPacket* (*av_packet_alloc)(void);
    void (*av_packet_free)(MonoAVPacket** pkt);
    void (*av_packet_unref)(MonoAVPacket* pkt);
    int (*av_get_bits_per_sample)(int codec_id);

    /* libswresample */
    unsigned int (*swresample_version)(void);
    MonoSwrContext* (*swr_alloc)(void);
    int (*swr_init)(MonoSwrContext* s);
    void (*swr_free)(MonoSwrContext** s);
    int (*swr_convert)(
        MonoSwrContext* s,
        uint8_t** out,
        int out_count,
        const uint8_t** in,
        int in_count
    );
    int64_t (*swr_get_delay)(MonoSwrContext* s, int64_t base);
} MonoFfmpegApi;

static MonoFfmpegApi g_api = {0};

#ifdef _WIN32
static SRWLOCK g_init_lock = SRWLOCK_INIT;
#else
static pthread_mutex_t g_init_mutex = PTHREAD_MUTEX_INITIALIZER;
#endif

static void set_err(char* err_buf, size_t err_cap, const char* msg) {
    if (!err_buf || err_cap == 0) {
        return;
    }
    if (!msg) {
        err_buf[0] = '\0';
        return;
    }
    snprintf(err_buf, err_cap, "%s", msg);
}

static void set_av_err(char* err_buf, size_t err_cap, const char* prefix, int av_err) {
    if (!err_buf || err_cap == 0) {
        return;
    }
    char detail[128] = {0};
    if (g_api.av_strerror) {
        g_api.av_strerror(av_err, detail, sizeof(detail));
    } else {
        snprintf(detail, sizeof(detail), "code %d", av_err);
    }
    snprintf(err_buf, err_cap, "%s: %s", prefix, detail);
}

static MonoDynLib load_lib_candidate(const char* dir, const char* filename) {
    if (!filename || !filename[0]) {
        return NULL;
    }
#ifdef _WIN32
    char full_utf8[1024];
    if (dir && dir[0]) {
        snprintf(full_utf8, sizeof(full_utf8), "%s\\%s", dir, filename);
    } else {
        snprintf(full_utf8, sizeof(full_utf8), "%s", filename);
    }
    int wlen = MultiByteToWideChar(CP_UTF8, 0, full_utf8, -1, NULL, 0);
    if (wlen <= 0 || wlen > 1024) {
        return NULL;
    }
    wchar_t wpath[1024];
    if (MultiByteToWideChar(CP_UTF8, 0, full_utf8, -1, wpath, wlen) <= 0) {
        return NULL;
    }
    if (dir && dir[0]) {
        return LoadLibraryExW(wpath, NULL, LOAD_WITH_ALTERED_SEARCH_PATH);
    }
    return LoadLibraryW(wpath);
#else
    char full[1024];
    if (dir && dir[0]) {
        snprintf(full, sizeof(full), "%s/%s", dir, filename);
        return dlopen(full, RTLD_NOW | RTLD_LOCAL);
    }
    return dlopen(filename, RTLD_NOW | RTLD_LOCAL);
#endif
}

static MonoDynLib load_lib_versions(const char* search_dir, const char* const* names, size_t count) {
    const char* env_dir = getenv("MONO_FFMPEG_LIB_DIR");
    const char* dirs[3] = {env_dir, search_dir, NULL};
    for (int d = 0; d < 3; ++d) {
        if (d < 2 && (!dirs[d] || !dirs[d][0])) {
            continue;
        }
        for (size_t i = 0; i < count; ++i) {
            MonoDynLib lib = load_lib_candidate(dirs[d], names[i]);
            if (lib) {
                return lib;
            }
        }
    }
    return NULL;
}

static void close_lib(MonoDynLib lib) {
    if (!lib) {
        return;
    }
#ifdef _WIN32
    FreeLibrary(lib);
#else
    dlclose(lib);
#endif
}

static void* load_sym(MonoDynLib lib, const char* name) {
    if (!lib) {
        return NULL;
    }
#ifdef _WIN32
    return (void*)GetProcAddress(lib, name);
#else
    return dlsym(lib, name);
#endif
}

#define BIND_SYM(lib, field)                                     \
    do {                                                         \
        void* p__ = load_sym((lib), #field);                     \
        if (!p__) {                                              \
            goto fail;                                           \
        }                                                        \
        memcpy(&g_api.field, &p__, sizeof(void*));               \
    } while (0)

static void init_api_locked(const char* search_dir) {
    if (g_api.loaded) {
        return;
    }

#ifdef _WIN32
    static const char* const kAvUtil[] = {"avutil-60.dll", "avutil-59.dll", "avutil-58.dll", "avutil.dll"};
    static const char* const kSwResample[] = {"swresample-6.dll", "swresample-5.dll", "swresample-4.dll", "swresample.dll"};
    static const char* const kAvCodec[] = {"avcodec-62.dll", "avcodec-61.dll", "avcodec-60.dll", "avcodec.dll"};
    static const char* const kAvFormat[] = {"avformat-62.dll", "avformat-61.dll", "avformat-60.dll", "avformat.dll"};
#elif defined(__APPLE__)
    static const char* const kAvUtil[] = {"libavutil.60.dylib", "libavutil.59.dylib", "libavutil.58.dylib", "libavutil.dylib"};
    static const char* const kSwResample[] = {"libswresample.6.dylib", "libswresample.5.dylib", "libswresample.4.dylib", "libswresample.dylib"};
    static const char* const kAvCodec[] = {"libavcodec.62.dylib", "libavcodec.61.dylib", "libavcodec.60.dylib", "libavcodec.dylib"};
    static const char* const kAvFormat[] = {"libavformat.62.dylib", "libavformat.61.dylib", "libavformat.60.dylib", "libavformat.dylib"};
#else
    static const char* const kAvUtil[] = {"libavutil.so.60", "libavutil.so.59", "libavutil.so.58", "libavutil.so"};
    static const char* const kSwResample[] = {"libswresample.so.6", "libswresample.so.5", "libswresample.so.4", "libswresample.so"};
    static const char* const kAvCodec[] = {"libavcodec.so.62", "libavcodec.so.61", "libavcodec.so.60", "libavcodec.so"};
    static const char* const kAvFormat[] = {"libavformat.so.62", "libavformat.so.61", "libavformat.so.60", "libavformat.so"};
#endif

    g_api.lib_avutil = load_lib_versions(search_dir, kAvUtil, sizeof(kAvUtil) / sizeof(kAvUtil[0]));
    if (!g_api.lib_avutil) {
        goto fail;
    }
    g_api.lib_swresample = load_lib_versions(search_dir, kSwResample, sizeof(kSwResample) / sizeof(kSwResample[0]));
    if (!g_api.lib_swresample) {
        goto fail;
    }
    g_api.lib_avcodec = load_lib_versions(search_dir, kAvCodec, sizeof(kAvCodec) / sizeof(kAvCodec[0]));
    if (!g_api.lib_avcodec) {
        goto fail;
    }
    g_api.lib_avformat = load_lib_versions(search_dir, kAvFormat, sizeof(kAvFormat) / sizeof(kAvFormat[0]));
    if (!g_api.lib_avformat) {
        goto fail;
    }

    BIND_SYM(g_api.lib_avutil, avutil_version);
    BIND_SYM(g_api.lib_avutil, av_dict_set);
    BIND_SYM(g_api.lib_avutil, av_dict_free);
    BIND_SYM(g_api.lib_avutil, av_frame_alloc);
    BIND_SYM(g_api.lib_avutil, av_frame_free);
    BIND_SYM(g_api.lib_avutil, av_frame_unref);
    BIND_SYM(g_api.lib_avutil, av_opt_get_int);
    BIND_SYM(g_api.lib_avutil, av_opt_get_sample_fmt);
    BIND_SYM(g_api.lib_avutil, av_opt_set_int);
    BIND_SYM(g_api.lib_avutil, av_opt_set_sample_fmt);
    BIND_SYM(g_api.lib_avutil, av_opt_set_chlayout);
    BIND_SYM(g_api.lib_avutil, av_opt_get_chlayout);
    BIND_SYM(g_api.lib_avutil, av_channel_layout_default);
    BIND_SYM(g_api.lib_avutil, av_channel_layout_uninit);
    BIND_SYM(g_api.lib_avutil, av_strerror);
    BIND_SYM(g_api.lib_avutil, av_log_set_level);

    BIND_SYM(g_api.lib_avformat, avformat_version);
    BIND_SYM(g_api.lib_avformat, avformat_alloc_context);
    BIND_SYM(g_api.lib_avformat, avformat_open_input);
    BIND_SYM(g_api.lib_avformat, avformat_find_stream_info);
    BIND_SYM(g_api.lib_avformat, avformat_close_input);
    BIND_SYM(g_api.lib_avformat, av_find_best_stream);
    BIND_SYM(g_api.lib_avformat, av_read_frame);
    BIND_SYM(g_api.lib_avformat, av_seek_frame);

    BIND_SYM(g_api.lib_avcodec, avcodec_version);
    BIND_SYM(g_api.lib_avcodec, avcodec_alloc_context3);
    BIND_SYM(g_api.lib_avcodec, avcodec_free_context);
    BIND_SYM(g_api.lib_avcodec, avcodec_parameters_to_context);
    BIND_SYM(g_api.lib_avcodec, avcodec_open2);
    BIND_SYM(g_api.lib_avcodec, avcodec_send_packet);
    BIND_SYM(g_api.lib_avcodec, avcodec_receive_frame);
    BIND_SYM(g_api.lib_avcodec, avcodec_flush_buffers);
    BIND_SYM(g_api.lib_avcodec, av_packet_alloc);
    BIND_SYM(g_api.lib_avcodec, av_packet_free);
    BIND_SYM(g_api.lib_avcodec, av_packet_unref);
    BIND_SYM(g_api.lib_avcodec, av_get_bits_per_sample);

    BIND_SYM(g_api.lib_swresample, swresample_version);
    BIND_SYM(g_api.lib_swresample, swr_alloc);
    BIND_SYM(g_api.lib_swresample, swr_init);
    BIND_SYM(g_api.lib_swresample, swr_free);
    BIND_SYM(g_api.lib_swresample, swr_convert);
    BIND_SYM(g_api.lib_swresample, swr_get_delay);

    g_api.ver_avutil = g_api.avutil_version();
    g_api.ver_swresample = g_api.swresample_version();
    g_api.ver_avcodec = g_api.avcodec_version();
    g_api.ver_avformat = g_api.avformat_version();

    /* Strict ABI major version gating for FFmpeg 6 / 7 / 8. */
    const unsigned int maj_u = (g_api.ver_avutil >> 16) & 0xFF;
    const unsigned int maj_s = (g_api.ver_swresample >> 16) & 0xFF;
    const unsigned int maj_c = (g_api.ver_avcodec >> 16) & 0xFF;
    const unsigned int maj_f = (g_api.ver_avformat >> 16) & 0xFF;
    if (maj_u < 58 || maj_u > 60 || maj_s < 4 || maj_s > 6 || maj_c < 60 || maj_c > 62 ||
        maj_f < 60 || maj_f > 62) {
        goto fail;
    }

    /* Silence noisy stderr spam (AV_LOG_ERROR = 16). */
    g_api.av_log_set_level(16);
    g_api.loaded = 1;
    return;

fail:
    close_lib(g_api.lib_avformat);
    close_lib(g_api.lib_avcodec);
    close_lib(g_api.lib_swresample);
    close_lib(g_api.lib_avutil);
    memset(&g_api, 0, sizeof(g_api));
    g_api.attempted = 1;
}

static int ensure_api(const char* search_dir) {
#ifdef _WIN32
    AcquireSRWLockExclusive(&g_init_lock);
    init_api_locked(search_dir);
    int ok = g_api.loaded;
    ReleaseSRWLockExclusive(&g_init_lock);
    return ok;
#else
    pthread_mutex_lock(&g_init_mutex);
    init_api_locked(search_dir);
    int ok = g_api.loaded;
    pthread_mutex_unlock(&g_init_mutex);
    return ok;
#endif
}

/* ---- Decoder instance ---- */

struct MonoFfmpegDecoder {
    MonoAVFormatContextHead* fmt;
    MonoAVCodecContext* codec;
    MonoSwrContext* swr;
    MonoAVPacket* pkt;
    MonoAVFrameHead* frame;

    int stream_index;
    MonoAVRational time_base;
    uint32_t sample_rate;
    uint16_t channels;

    int eof_demux;
    int eof_codec;
    int drained_swr;

    /* Scratch interleaved f32 buffer for frames decoded beyond caller's request. */
    float* pcm_buf;
    size_t pcm_cap_frames;
    size_t pcm_head_frame;
    size_t pcm_len_frames;
};

static int ensure_pcm_capacity(MonoFfmpegDecoder* dec, size_t need_frames) {
    if (need_frames <= dec->pcm_cap_frames) {
        return 0;
    }
    size_t new_cap = dec->pcm_cap_frames ? dec->pcm_cap_frames * 2 : 4096;
    while (new_cap < need_frames) {
        new_cap *= 2;
    }
    float* next = (float*)realloc(dec->pcm_buf, new_cap * (size_t)dec->channels * sizeof(float));
    if (!next) {
        return -1;
    }
    dec->pcm_buf = next;
    dec->pcm_cap_frames = new_cap;
    return 0;
}

static int decode_next_frame_into_buffer(MonoFfmpegDecoder* dec) {
    dec->pcm_head_frame = 0;
    dec->pcm_len_frames = 0;

    for (;;) {
        if (!dec->eof_codec) {
            int ret = g_api.avcodec_receive_frame(dec->codec, dec->frame);
            if (ret == 0) {
                int64_t delay = g_api.swr_get_delay(dec->swr, (int64_t)dec->sample_rate);
                int max_out = dec->frame->nb_samples + (int)delay + 64;
                if (max_out <= 0) {
                    g_api.av_frame_unref(dec->frame);
                    continue;
                }
                if (ensure_pcm_capacity(dec, (size_t)max_out) != 0) {
                    g_api.av_frame_unref(dec->frame);
                    return -1;
                }
                uint8_t* out_planes[1] = {(uint8_t*)dec->pcm_buf};
                const uint8_t** in_planes = (const uint8_t**)(dec->frame->extended_data
                                                                  ? dec->frame->extended_data
                                                                  : dec->frame->data);
                int converted = g_api.swr_convert(
                    dec->swr,
                    out_planes,
                    max_out,
                    in_planes,
                    dec->frame->nb_samples
                );
                g_api.av_frame_unref(dec->frame);
                if (converted < 0) {
                    return -1;
                }
                if (converted > 0) {
                    dec->pcm_len_frames = (size_t)converted;
                    return 1;
                }
                continue;
            }
            if (ret == MONO_AVERROR_EOF) {
                dec->eof_codec = 1;
            } else if (ret != MONO_AVERROR_EAGAIN) {
                return -1;
            }
        }

        if (dec->eof_codec) {
            if (dec->drained_swr) {
                return 0;
            }
            dec->drained_swr = 1;
            if (ensure_pcm_capacity(dec, 1024) != 0) {
                return -1;
            }
            uint8_t* out_planes[1] = {(uint8_t*)dec->pcm_buf};
            int flushed = g_api.swr_convert(dec->swr, out_planes, 1024, NULL, 0);
            if (flushed > 0) {
                dec->pcm_len_frames = (size_t)flushed;
                return 1;
            }
            return 0;
        }

        if (!dec->eof_demux) {
            int r = g_api.av_read_frame(dec->fmt, dec->pkt);
            if (r < 0) {
                dec->eof_demux = 1;
                g_api.avcodec_send_packet(dec->codec, NULL);
            } else {
                const MonoAVPacketHead* pkt_head = (const MonoAVPacketHead*)dec->pkt;
                if (pkt_head->stream_index == dec->stream_index) {
                    int sret = g_api.avcodec_send_packet(dec->codec, dec->pkt);
                    g_api.av_packet_unref(dec->pkt);
                    if (sret < 0 && sret != MONO_AVERROR_EAGAIN && sret != MONO_AVERROR_EOF) {
                        /* Skip corrupt packet and continue decoding. */
                        continue;
                    }
                } else {
                    g_api.av_packet_unref(dec->pkt);
                }
            }
        }
    }
}

/* ---- Public C API ---- */

int mono_ff_bridge_available(const char* search_dir) {
    return ensure_api(search_dir);
}

int mono_ff_bridge_version(const char* search_dir, char* buf, size_t buf_cap) {
    if (!ensure_api(search_dir) || !buf || buf_cap == 0) {
        return 0;
    }
    snprintf(
        buf,
        buf_cap,
        "avformat %u.%u.%u / avcodec %u.%u.%u / avutil %u.%u.%u / swresample %u.%u.%u",
        (g_api.ver_avformat >> 16) & 0xFF,
        (g_api.ver_avformat >> 8) & 0xFF,
        g_api.ver_avformat & 0xFF,
        (g_api.ver_avcodec >> 16) & 0xFF,
        (g_api.ver_avcodec >> 8) & 0xFF,
        g_api.ver_avcodec & 0xFF,
        (g_api.ver_avutil >> 16) & 0xFF,
        (g_api.ver_avutil >> 8) & 0xFF,
        g_api.ver_avutil & 0xFF,
        (g_api.ver_swresample >> 16) & 0xFF,
        (g_api.ver_swresample >> 8) & 0xFF,
        g_api.ver_swresample & 0xFF
    );
    return 1;
}

uint64_t mono_ff_id3v2_prefix_bytes(const uint8_t* header10, size_t len) {
    if (!header10 || len < 10) {
        return 0;
    }
    if (header10[0] != 'I' || header10[1] != 'D' || header10[2] != '3') {
        return 0;
    }
    if (header10[3] < 2 || header10[3] > 4) {
        return 0;
    }
    for (int i = 6; i < 10; ++i) {
        if (header10[i] >= 128) {
            return 0;
        }
    }
    uint64_t tag_size = ((uint64_t)header10[6] << 21) | ((uint64_t)header10[7] << 14) |
                        ((uint64_t)header10[8] << 7) | (uint64_t)header10[9];
    uint64_t footer_size = (header10[3] == 4 && (header10[5] & 0x10) != 0) ? 10 : 0;
    return 10 + tag_size + footer_size;
}

int mono_ff_open(
    const char* search_dir,
    const char* utf8_path,
    const char* demuxer_whitelist,
    uint64_t skip_initial_bytes,
    MonoFfmpegDecoder** out_handle,
    MonoFfmpegAudioInfo* out_info,
    char* err_buf,
    size_t err_cap
) {
    if (!out_handle || !out_info || !utf8_path || !utf8_path[0]) {
        set_err(err_buf, err_cap, "invalid arguments to mono_ff_open");
        return -1;
    }
    *out_handle = NULL;
    memset(out_info, 0, sizeof(*out_info));

    if (!ensure_api(search_dir)) {
        set_err(err_buf, err_cap, "in-process FFmpeg shared libraries not available");
        return -2;
    }

    MonoFfmpegDecoder* dec = (MonoFfmpegDecoder*)calloc(1, sizeof(MonoFfmpegDecoder));
    if (!dec) {
        set_err(err_buf, err_cap, "out of memory allocating decoder");
        return -1;
    }

    MonoAVDictionary* opts = NULL;
    g_api.av_dict_set(&opts, "protocol_whitelist", "file", 0);
    if (demuxer_whitelist && demuxer_whitelist[0]) {
        g_api.av_dict_set(&opts, "format_whitelist", demuxer_whitelist, 0);
    }
    if (skip_initial_bytes > 0) {
        char skip_str[32];
        snprintf(skip_str, sizeof(skip_str), "%llu", (unsigned long long)skip_initial_bytes);
        g_api.av_dict_set(&opts, "skip_initial_bytes", skip_str, 0);
    }

    dec->fmt = g_api.avformat_alloc_context();
    if (!dec->fmt) {
        g_api.av_dict_free(&opts);
        mono_ff_close(dec);
        set_err(err_buf, err_cap, "avformat_alloc_context failed");
        return -1;
    }

    int ret = g_api.avformat_open_input(&dec->fmt, utf8_path, NULL, &opts);
    g_api.av_dict_free(&opts);
    if (ret < 0) {
        set_av_err(err_buf, err_cap, "avformat_open_input failed", ret);
        mono_ff_close(dec);
        return -1;
    }

    ret = g_api.avformat_find_stream_info(dec->fmt, NULL);
    if (ret < 0) {
        set_av_err(err_buf, err_cap, "avformat_find_stream_info failed", ret);
        mono_ff_close(dec);
        return -1;
    }

    const MonoAVCodec* codec = NULL;
    int stream_idx = g_api.av_find_best_stream(dec->fmt, MONO_AVMEDIA_TYPE_AUDIO, -1, -1, &codec, 0);
    if (stream_idx < 0 || !codec || (unsigned int)stream_idx >= dec->fmt->nb_streams) {
        set_err(err_buf, err_cap, "no decodable audio stream found");
        mono_ff_close(dec);
        return -1;
    }

    dec->stream_index = stream_idx;
    MonoAVStreamHead* stream = dec->fmt->streams[stream_idx];
    dec->time_base = stream->time_base;

    dec->codec = g_api.avcodec_alloc_context3(codec);
    if (!dec->codec) {
        set_err(err_buf, err_cap, "avcodec_alloc_context3 failed");
        mono_ff_close(dec);
        return -1;
    }

    ret = g_api.avcodec_parameters_to_context(dec->codec, stream->codecpar);
    if (ret < 0) {
        set_av_err(err_buf, err_cap, "avcodec_parameters_to_context failed", ret);
        mono_ff_close(dec);
        return -1;
    }

    ret = g_api.avcodec_open2(dec->codec, codec, NULL);
    if (ret < 0) {
        set_av_err(err_buf, err_cap, "avcodec_open2 failed", ret);
        mono_ff_close(dec);
        return -1;
    }

    int64_t sr = 0;
    int64_t ch = 0;
    int64_t bit_rate = 0;
    int64_t bits_raw = 0;
    int in_fmt = -1;
    g_api.av_opt_get_int(dec->codec, "ar", 0, &sr);
    g_api.av_opt_get_int(dec->codec, "ac", 0, &ch);
    g_api.av_opt_get_int(dec->codec, "b", 0, &bit_rate);
    g_api.av_opt_get_int(dec->codec, "bits_per_raw_sample", 0, &bits_raw);
    g_api.av_opt_get_sample_fmt(dec->codec, "sample_fmt", 0, &in_fmt);

    /* Read AVChannelLayout via AVOption (opaque 64-byte scratch buffer covers sizeof(AVChannelLayout) == 24). */
    uint8_t in_chlayout[64];
    uint8_t out_chlayout[64];
    memset(in_chlayout, 0, sizeof(in_chlayout));
    memset(out_chlayout, 0, sizeof(out_chlayout));
    int has_chlayout = (g_api.av_opt_get_chlayout(dec->codec, "ch_layout", 0, in_chlayout) >= 0);
    if (ch <= 0 && has_chlayout) {
        /* AVChannelLayout: { enum AVChannelOrder order (int); int nb_channels; ... } */
        int nb = 0;
        memcpy(&nb, in_chlayout + sizeof(int), sizeof(int));
        if (nb > 0) {
            ch = nb;
        }
    }

    if (sr <= 0 || ch <= 0 || ch > 32 || in_fmt < 0) {
        if (has_chlayout) {
            g_api.av_channel_layout_uninit(in_chlayout);
        }
        set_err(err_buf, err_cap, "invalid decoded audio stream parameters");
        mono_ff_close(dec);
        return -1;
    }

    dec->sample_rate = (uint32_t)sr;
    dec->channels = (uint16_t)ch;

    dec->swr = g_api.swr_alloc();
    if (!dec->swr) {
        if (has_chlayout) {
            g_api.av_channel_layout_uninit(in_chlayout);
        }
        set_err(err_buf, err_cap, "swr_alloc failed");
        mono_ff_close(dec);
        return -1;
    }

    if (!has_chlayout) {
        g_api.av_channel_layout_default(in_chlayout, (int)ch);
    }
    g_api.av_channel_layout_default(out_chlayout, (int)ch);

    g_api.av_opt_set_chlayout(dec->swr, "in_chlayout", in_chlayout, 0);
    g_api.av_opt_set_chlayout(dec->swr, "out_chlayout", out_chlayout, 0);
    g_api.av_opt_set_int(dec->swr, "in_sample_rate", sr, 0);
    g_api.av_opt_set_int(dec->swr, "out_sample_rate", sr, 0);
    g_api.av_opt_set_sample_fmt(dec->swr, "in_sample_fmt", in_fmt, 0);
    g_api.av_opt_set_sample_fmt(dec->swr, "out_sample_fmt", MONO_AV_SAMPLE_FMT_FLT, 0);

    g_api.av_channel_layout_uninit(in_chlayout);
    g_api.av_channel_layout_uninit(out_chlayout);

    ret = g_api.swr_init(dec->swr);
    if (ret < 0) {
        set_av_err(err_buf, err_cap, "swr_init failed", ret);
        mono_ff_close(dec);
        return -1;
    }

    dec->pkt = g_api.av_packet_alloc();
    dec->frame = (MonoAVFrameHead*)g_api.av_frame_alloc();
    if (!dec->pkt || !dec->frame) {
        set_err(err_buf, err_cap, "failed to allocate AVPacket/AVFrame");
        mono_ff_close(dec);
        return -1;
    }

    out_info->sample_rate = dec->sample_rate;
    out_info->channels = dec->channels;
    out_info->bitrate = bit_rate > 0 ? bit_rate : 0;
    out_info->bit_depth = (bits_raw > 0 && bits_raw <= 64) ? (uint8_t)bits_raw : 0;
    if (stream->duration != MONO_AV_NOPTS_VALUE && stream->duration > 0 && stream->time_base.den > 0) {
        out_info->duration_us =
            (int64_t)(((double)stream->duration * (double)stream->time_base.num /
                       (double)stream->time_base.den) *
                      (double)MONO_AV_TIME_BASE);
    } else {
        int64_t fmt_dur = 0;
        if (g_api.av_opt_get_int(dec->fmt, "duration", 0, &fmt_dur) >= 0 && fmt_dur > 0) {
            out_info->duration_us = fmt_dur;
        }
    }
    if (dec->fmt->iformat && dec->fmt->iformat->name) {
        snprintf(out_info->demuxer, sizeof(out_info->demuxer), "%s", dec->fmt->iformat->name);
    }

    *out_handle = dec;
    return 0;
}

int mono_ff_read_f32(
    MonoFfmpegDecoder* dec,
    float* dst,
    size_t max_frames,
    size_t* out_frames
) {
    if (!dec || !dst || !out_frames) {
        return -1;
    }
    *out_frames = 0;
    if (max_frames == 0) {
        return 0;
    }

    size_t written = 0;
    while (written < max_frames) {
        if (dec->pcm_head_frame < dec->pcm_len_frames) {
            size_t avail = dec->pcm_len_frames - dec->pcm_head_frame;
            size_t take = avail < (max_frames - written) ? avail : (max_frames - written);
            memcpy(
                dst + written * dec->channels,
                dec->pcm_buf + dec->pcm_head_frame * dec->channels,
                take * dec->channels * sizeof(float)
            );
            dec->pcm_head_frame += take;
            written += take;
            continue;
        }
        int status = decode_next_frame_into_buffer(dec);
        if (status < 0) {
            *out_frames = written;
            return written > 0 ? 0 : -1;
        }
        if (status == 0) {
            break;
        }
    }

    *out_frames = written;
    return 0;
}

int mono_ff_seek(MonoFfmpegDecoder* dec, int64_t position_us, int trim_pcm) {
    if (!dec) {
        return -1;
    }
    if (position_us < 0) {
        position_us = 0;
    }

    int64_t seek_ts = 0;
    int seek_stream = -1;
    if (!trim_pcm) {
        if (dec->time_base.num > 0 && dec->time_base.den > 0) {
            seek_stream = dec->stream_index;
            seek_ts = (int64_t)(((double)position_us / (double)MONO_AV_TIME_BASE) *
                                ((double)dec->time_base.den / (double)dec->time_base.num));
        } else {
            seek_ts = position_us;
        }
    }

    int ret = g_api.av_seek_frame(dec->fmt, seek_stream, seek_ts, MONO_AVSEEK_FLAG_BACKWARD);
    if (ret < 0 && seek_stream != -1) {
        ret = g_api.av_seek_frame(dec->fmt, -1, position_us, MONO_AVSEEK_FLAG_BACKWARD);
    }
    if (ret < 0) {
        return -1;
    }

    g_api.avcodec_flush_buffers(dec->codec);
    dec->eof_demux = 0;
    dec->eof_codec = 0;
    dec->drained_swr = 0;
    dec->pcm_head_frame = 0;
    dec->pcm_len_frames = 0;

    if (trim_pcm && position_us > 0) {
        uint64_t to_skip =
            (uint64_t)(((double)position_us / (double)MONO_AV_TIME_BASE) * (double)dec->sample_rate);
        float discard[2048];
        const size_t chunk_frames = 2048 / (dec->channels ? dec->channels : 1);
        while (to_skip > 0) {
            size_t want = to_skip < chunk_frames ? (size_t)to_skip : chunk_frames;
            size_t got = 0;
            if (mono_ff_read_f32(dec, discard, want, &got) != 0 || got == 0) {
                break;
            }
            to_skip -= got;
        }
    }

    return 0;
}

void mono_ff_close(MonoFfmpegDecoder* dec) {
    if (!dec) {
        return;
    }
    if (dec->swr && g_api.swr_free) {
        g_api.swr_free(&dec->swr);
    }
    if (dec->frame && g_api.av_frame_free) {
        void* f = dec->frame;
        g_api.av_frame_free(&f);
        dec->frame = NULL;
    }
    if (dec->pkt && g_api.av_packet_free) {
        g_api.av_packet_free(&dec->pkt);
    }
    if (dec->codec && g_api.avcodec_free_context) {
        g_api.avcodec_free_context(&dec->codec);
    }
    if (dec->fmt && g_api.avformat_close_input) {
        g_api.avformat_close_input(&dec->fmt);
    }
    free(dec->pcm_buf);
    free(dec);
}
