// PipeWire monitoring and in-memory microphone preview. Only the consumer performs analysis.
#include <errno.h>
#include <stdatomic.h>
#include <stdlib.h>
#include <string.h>
#include <pipewire/pipewire.h>
#include <spa/param/audio/format-utils.h>
#include <spa/param/audio/raw-types.h>
#include <spa/param/buffers.h>

#define SLOTS 16u
#define FRAMES 8192u
#define CHANNELS 8u

struct block {
    uint32_t samples, rate, epoch;
    float pcm[];
};
struct monitor {
    struct pw_thread_loop *loop;
    struct pw_stream *stream;
    int started;
    struct spa_audio_info_raw requested;
    uint32_t rate, epoch;
    uint64_t next_tick;
    size_t stride;
    uint8_t *slots;
    atomic_uint written, read;
    atomic_int error;
    const float *preview;
    uint32_t remaining;
    atomic_bool drained;
};
_Static_assert(ATOMIC_INT_LOCK_FREE == 2, "monitor needs lock-free counters");

static struct block *slot(struct monitor *m, unsigned i) {
    return (struct block *)(m->slots + (i % SLOTS) * m->stride);
}
static void process(void *data) {
    struct monitor *m = data;
    struct pw_buffer *b = pw_stream_dequeue_buffer(m->stream);
    if (!b) return;
    struct spa_buffer *buf = b->buffer;
    struct spa_meta_header *h = spa_buffer_find_meta_data(buf, SPA_META_Header, sizeof(*h));
    struct pw_time time = {0};
    const unsigned width = sizeof(float) * m->requested.channels;
    if (buf->n_datas != 1 || !m->rate || !buf->datas[0].chunk ||
        !buf->datas[0].data || pw_stream_get_time_n(m->stream, &time, sizeof(time)) < 0)
        goto gap;
    struct spa_data *d = &buf->datas[0];
    struct spa_chunk *c = d->chunk;
    if (time.rate.num != 1 || time.rate.denom != m->rate) {
        // A resampled monitoring stream cannot provide the native output's true peak.
        atomic_store(&m->error, -ERANGE);
        goto done;
    }
    if ((h && (h->flags & SPA_META_HEADER_FLAG_CORRUPTED)) ||
        (c->flags & SPA_CHUNK_FLAG_CORRUPTED) || !c->size ||
        c->offset > d->maxsize || c->size > d->maxsize - c->offset ||
        c->size % width || c->size / width > FRAMES ||
        (c->stride > 0 && (unsigned)c->stride != width)) goto gap;
    unsigned w = atomic_load_explicit(&m->written, memory_order_relaxed);
    if (w - atomic_load_explicit(&m->read, memory_order_acquire) == SLOTS) goto gap;
    if ((m->next_tick && time.ticks != m->next_tick) ||
        (h && (h->flags & SPA_META_HEADER_FLAG_DISCONT))) m->epoch++;
    m->next_tick = time.ticks + c->size / width;
    struct block *out = slot(m, w);
    out->rate = m->rate;
    out->epoch = m->epoch;
    out->samples = c->size / sizeof(float);
    if ((c->flags & SPA_CHUNK_FLAG_EMPTY) || (h && (h->flags & SPA_META_HEADER_FLAG_GAP)))
        memset(out->pcm, 0, c->size);
    else
        memcpy(out->pcm, (const uint8_t *)d->data + c->offset, c->size);
    atomic_store_explicit(&m->written, w + 1, memory_order_release);
    goto done;
gap:
    m->epoch++;
    m->next_tick = 0;
done:
    pw_stream_queue_buffer(m->stream, b);
}

static void format(void *data, uint32_t id, const struct spa_pod *param) {
    struct monitor *m = data;
    if (id != SPA_PARAM_Format) return;
    m->epoch++;
    m->next_tick = 0;
    m->rate = 0;
    if (!param) return;
    struct spa_audio_info_raw info = {0};
    if (spa_format_audio_raw_parse(param, &info) < 0 || info.format != SPA_AUDIO_FORMAT_F32 ||
        info.rate < 44100 || info.rate > 192000 || info.channels != m->requested.channels ||
        memcmp(info.position, m->requested.position, sizeof(uint32_t) * info.channels)) {
        atomic_store(&m->error, -ENOTSUP);
        return;
    }
    m->rate = info.rate;
    uint8_t storage[128];
    struct spa_pod_builder b = SPA_POD_BUILDER_INIT(storage, sizeof(storage));
    const struct spa_pod *meta = spa_pod_builder_add_object(&b,
        SPA_TYPE_OBJECT_ParamMeta, SPA_PARAM_Meta,
        SPA_PARAM_META_type, SPA_POD_Id(SPA_META_Header),
        SPA_PARAM_META_size, SPA_POD_Int(sizeof(struct spa_meta_header)));
    pw_stream_update_params(m->stream, &meta, 1);
}

static void state(void *data, enum pw_stream_state old, enum pw_stream_state now, const char *err) {
    (void)err;
    struct monitor *m = data;
    if (now == PW_STREAM_STATE_ERROR || (now == PW_STREAM_STATE_UNCONNECTED &&
        old != PW_STREAM_STATE_UNCONNECTED)) atomic_store(&m->error, -ENODEV);
    if (old == PW_STREAM_STATE_STREAMING && now != old) {
        m->epoch++;
        m->next_tick = 0;
    }
}
static const struct pw_stream_events events = {
    PW_VERSION_STREAM_EVENTS, .state_changed = state, .param_changed = format, .process = process,
};

void monitor_close(struct monitor *m) {
    if (!m) return;
    if (m->started) pw_thread_loop_stop(m->loop);
    if (m->stream) pw_stream_destroy(m->stream);
    if (m->loop) pw_thread_loop_destroy(m->loop);
    free(m->slots);
    free(m);
}
struct monitor *monitor_open(const char *target, const char *const *labels, uint32_t n,
                             bool passive, bool input) {
    pw_init(NULL, NULL);
    if (n == 0 || n > CHANNELS) return NULL;
    struct monitor *m = calloc(1, sizeof(*m));
    if (!m) return NULL;
    atomic_init(&m->read, 0);
    atomic_init(&m->written, 0);
    atomic_init(&m->error, 0);
    m->stride = sizeof(struct block) + sizeof(float) * FRAMES * n;
    m->slots = calloc(SLOTS, m->stride);
    m->requested.format = SPA_AUDIO_FORMAT_F32;
    m->requested.channels = n;
    for (uint32_t i = 0; i < n; i++)
        m->requested.position[i] = spa_type_audio_channel_from_short_name(labels[i]);
    m->loop = pw_thread_loop_new("tributary-monitor", NULL);
    if (!m->slots || !m->loop) goto fail;
    m->stream = pw_stream_new_simple(pw_thread_loop_get_loop(m->loop),
        input ? "Tributary microphone test" : passive ? "Tributary analyzer" : "Tributary loudness",
        pw_properties_new(PW_KEY_TARGET_OBJECT, target, PW_KEY_MEDIA_TYPE, "Audio",
            PW_KEY_NODE_NAME, input ? "tributary.microphone-test" :
                              passive ? "tributary.meter.analyzer" : "tributary.meter.loudness",
            PW_KEY_MEDIA_CATEGORY, "Capture", PW_KEY_STREAM_CAPTURE_SINK, input ? "false" : "true",
            PW_KEY_NODE_PASSIVE, passive ? "true" : "false",
            PW_KEY_STREAM_DONT_REMIX, "true", PW_KEY_NODE_DONT_RECONNECT, "true",
            "node.dont-fallback", "true", "node.dont-move", "true", NULL), &events, m);
    if (!m->stream) goto fail;
    uint8_t storage[512];
    struct spa_pod_builder b = SPA_POD_BUILDER_INIT(storage, sizeof(storage));
    const struct spa_pod *fmt = spa_format_audio_raw_build(&b, SPA_PARAM_EnumFormat, &m->requested);
    // Default process delivery is on this private main loop. It serializes state and format events.
    if (pw_stream_connect(m->stream, PW_DIRECTION_INPUT, PW_ID_ANY,
        PW_STREAM_FLAG_AUTOCONNECT | PW_STREAM_FLAG_MAP_BUFFERS | PW_STREAM_FLAG_DONT_RECONNECT,
        &fmt, 1) < 0 || pw_thread_loop_start(m->loop) < 0) goto fail;
    m->started = 1;
    return m;
fail:
    monitor_close(m);
    return NULL;
}

// The consumer owns the returned slot until it calls monitor_release.
int monitor_read(struct monitor *m, const float **pcm, uint32_t *rate, uint32_t *epoch) {
    int error = atomic_load(&m->error);
    if (error) return error;
    unsigned r = atomic_load_explicit(&m->read, memory_order_relaxed);
    if (r == atomic_load_explicit(&m->written, memory_order_acquire)) return 0;
    struct block *out = slot(m, r);
    *pcm = out->pcm;
    *rate = out->rate;
    *epoch = out->epoch;
    return (int)out->samples;
}
void monitor_release(struct monitor *m) {
    atomic_fetch_add_explicit(&m->read, 1, memory_order_release);
}

// The input has already closed. Copy a finite stereo clip on the private
// loop and signal completion only when the server drains the last buffer.
static void preview_process(void *data) {
    struct monitor *m = data;
    if (!m->remaining) return;
    struct pw_buffer *b = pw_stream_dequeue_buffer(m->stream);
    if (!b) return;
    struct spa_buffer *buf = b->buffer;
    const uint32_t stride = 2 * sizeof(float);
    if (buf->n_datas != 1 || !buf->datas[0].data || !buf->datas[0].chunk ||
        buf->datas[0].maxsize < stride) {
        atomic_store(&m->error, -EIO);
        pw_stream_return_buffer(m->stream, b);
        return;
    }
    struct spa_data *d = &buf->datas[0];
    uint32_t frames = SPA_MIN(m->remaining, d->maxsize / stride);
    if (b->requested && b->requested < frames) frames = b->requested;
    memcpy(d->data, m->preview, frames * stride);
    *d->chunk = (struct spa_chunk){ .stride = stride, .size = frames * stride };
    b->size = frames;
    m->remaining -= frames;
    m->preview += frames * 2;
    if (pw_stream_queue_buffer(m->stream, b) < 0 ||
        (!m->remaining && pw_stream_flush(m->stream, true) < 0))
        atomic_store(&m->error, -EIO);
}

static void preview_drained(void *data) {
    struct monitor *m = data;
    atomic_store(&m->drained, true);
}

static const struct pw_stream_events playback_events = {
    PW_VERSION_STREAM_EVENTS, .state_changed = state, .process = preview_process,
    .drained = preview_drained,
};

struct monitor *preview_open(const char *target, const float *pcm, uint32_t frames, uint32_t rate) {
    pw_init(NULL, NULL);
    struct monitor *m = calloc(1, sizeof(*m));
    if (!m) return NULL;
    atomic_init(&m->error, 0);
    atomic_init(&m->drained, false);
    m->preview = pcm;
    m->remaining = frames;
    m->loop = pw_thread_loop_new("tributary-preview", NULL);
    if (!m->loop) goto fail;
    // Only the notification preview should follow the user's normal
    // notification routing. Microphone tests stay pinned to one output.
    struct pw_properties *props = target
        ? pw_properties_new(PW_KEY_TARGET_OBJECT, target, PW_KEY_MEDIA_TYPE, "Audio",
            PW_KEY_NODE_NAME, "tributary.microphone-preview", PW_KEY_MEDIA_CATEGORY, "Playback",
            PW_KEY_NODE_DONT_RECONNECT, "true", "node.dont-fallback", "true",
            "node.dont-move", "true", NULL)
        : pw_properties_new(PW_KEY_MEDIA_TYPE, "Audio", PW_KEY_MEDIA_CATEGORY, "Playback",
            PW_KEY_NODE_NAME, "tributary-alert-preview", PW_KEY_MEDIA_ROLE, "Notification",
            PW_KEY_MEDIA_NAME, "Alert preview", NULL);
    if (!props) goto fail;
    m->stream = pw_stream_new_simple(pw_thread_loop_get_loop(m->loop),
        target ? "Tributary microphone preview" : "Tributary alert preview", props,
        &playback_events, m);
    if (!m->stream) goto fail;
    uint8_t storage[512];
    struct spa_pod_builder b = SPA_POD_BUILDER_INIT(storage, sizeof(storage));
    struct spa_audio_info_raw info = SPA_AUDIO_INFO_RAW_INIT(.format = SPA_AUDIO_FORMAT_F32,
        .rate = rate, .channels = 2, .position = { SPA_AUDIO_CHANNEL_FL, SPA_AUDIO_CHANNEL_FR });
    const struct spa_pod *fmt = spa_format_audio_raw_build(&b, SPA_PARAM_EnumFormat, &info);
    if (pw_stream_connect(m->stream, PW_DIRECTION_OUTPUT, PW_ID_ANY,
        PW_STREAM_FLAG_AUTOCONNECT | PW_STREAM_FLAG_MAP_BUFFERS |
            (target ? PW_STREAM_FLAG_DONT_RECONNECT : 0),
        &fmt, 1) < 0 || pw_thread_loop_start(m->loop) < 0) goto fail;
    m->started = 1;
    return m;
fail:
    monitor_close(m);
    return NULL;
}

int preview_status(struct monitor *m) {
    return atomic_load(&m->drained) ? 1 : atomic_load(&m->error);
}
