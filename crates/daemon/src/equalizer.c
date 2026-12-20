#include <math.h>
#include <pipewire/stream.h>
#include <pipewire/keys.h>
#include <spa/param/audio/format-utils.h>
#include <spa/param/audio/raw-types.h>
#include <stdatomic.h>
#include <stdlib.h>
#include <string.h>

#include "equalizer_dsp.h"
#include "output_limiter.h"

struct band {
    unsigned shape, channel, index;
    double frequency, gain_db, q;
    double threshold_db, range_db, attack_ms, release_ms;
};
extern double tributary_eq_prepare(const struct band *bands, unsigned count, unsigned rate, unsigned design,
                                   double preamp_db, bool auto_headroom, struct biquad *filters,
                                   struct eq_dynamic *dynamics);

extern void tributary_output_levels(const void *, unsigned, unsigned, unsigned, float *const *, double);
extern void tributary_eq_capture(const void *, unsigned, unsigned, const float *, const float *, unsigned);

struct equalizer {
    const void *tap;
    _Atomic unsigned capture_rate;
    struct pw_stream *capture, *playback;
    struct spa_hook capture_listener, playback_listener;
    struct eq_processor dsp;
    _Atomic unsigned ceiling_bits;
    double limit_gain;
    // Format negotiation and the control API both run on the PipeWire main loop.
    unsigned sample_rate, count, left, generation, design;
    double preamp_db;
    bool auto_headroom;
    struct band bands[EQ_MAX_BANDS];
};

void tributary_eq_limit(struct equalizer *eq, float ceiling)
{
    unsigned bits;
    _Static_assert(sizeof(bits) == sizeof(ceiling), "32-bit ceiling");
    memcpy(&bits, &ceiling, sizeof(bits));
    atomic_store_explicit(&eq->ceiling_bits, bits, memory_order_relaxed);
}

unsigned tributary_eq_rate(struct equalizer *eq)
{
    return eq->sample_rate;
}

static void prepare_filters(struct equalizer *eq)
{
    if (!eq->sample_rate) return;
    struct eq_bank bank = { .rate = eq->sample_rate, .count = eq->count, .generation = ++eq->generation };
    bank.gain = tributary_eq_prepare(eq->bands, bank.count, bank.rate, eq->design, eq->preamp_db,
                                     eq->auto_headroom, bank.filters, bank.dynamics);
    for (unsigned i = 0; i < bank.count; i++) {
        bank.target[i] = eq->bands[i].channel;
        bank.dynamic |= bank.dynamics[i].inverse_threshold != 0.;
        bank.paired |= bank.target[i] != EQ_LINKED || bank.dynamic;
    }
    eq_publish(&eq->dsp, &bank);
}

static void capture_ready(void *data)
{
    struct equalizer *eq = data;
    if (pw_stream_trigger_process(eq->playback) < 0) {
        struct pw_buffer *unused;
        if ((unused = pw_stream_dequeue_buffer(eq->capture)))
            pw_stream_queue_buffer(eq->capture, unused);
    }
}

static void format_changed(void *data, uint32_t id, const struct spa_pod *param)
{
    struct equalizer *eq = data;
    struct spa_audio_info_raw format = {0};
    if (id == SPA_PARAM_Format && param && spa_format_audio_raw_parse(param, &format) >= 0 &&
        format.rate && format.rate != eq->sample_rate) {
        eq->sample_rate = format.rate;
        atomic_store_explicit(&eq->capture_rate, format.rate, memory_order_relaxed);
        prepare_filters(eq);
    }
}

static void playback_ready(void *data)
{
    struct equalizer *eq = data;
    struct pw_buffer *in = pw_stream_dequeue_buffer(eq->capture);
    struct pw_buffer *out = pw_stream_dequeue_buffer(eq->playback);
    if (!out) goto done;
    eq_begin(&eq->dsp);
    unsigned rate = atomic_load_explicit(&eq->capture_rate, memory_order_relaxed);

    // A plane contains one negotiated F32 channel. Limit all planes to the
    // same number of samples, accounting for short input and padded offsets.
    uint32_t n = out->requested ? SPA_MIN(out->requested, UINT32_MAX) : UINT32_MAX;
    for (uint32_t ch = 0; ch < out->buffer->n_datas; ch++)
        n = SPA_MIN(n, out->buffer->datas[ch].maxsize / sizeof(float));
    if (in) {
        for (uint32_t ch = 0; ch < in->buffer->n_datas; ch++) {
            const struct spa_data *d = &in->buffer->datas[ch];
            uint32_t offset = SPA_MIN(d->chunk->offset, d->maxsize);
            n = SPA_MIN(n, SPA_MIN(d->chunk->size, d->maxsize - offset) / sizeof(float));
        }
    } else if (!out->requested) {
        n = 0;
    }
    const float *inputs[EQ_MAX_CHANNELS] = {0};
    float *outputs[EQ_MAX_CHANNELS] = {0};
    for (uint32_t ch = 0; ch < out->buffer->n_datas; ch++) {
        struct spa_data *dst = &out->buffer->datas[ch];
        const struct spa_data *src = in && ch < in->buffer->n_datas ? &in->buffer->datas[ch] : NULL;
        float *output = dst->data;
        dst->chunk->offset = 0;
        dst->chunk->stride = sizeof(float);
        dst->chunk->size = output ? n * sizeof(float) : 0;
        if (ch >= eq->dsp.channels) {
            if (output) memset(output, 0, n * sizeof(float));
            continue;
        }
        outputs[ch] = output;
        if (src && src->data)
            inputs[ch] = SPA_PTROFF(src->data, SPA_MIN(src->chunk->offset, src->maxsize), const float);
    }
    if (eq_needs_pair(&eq->dsp)) {
        unsigned l = eq->left, r = l ^ 1;
        eq_stereo(&eq->dsp, l, inputs[l], inputs[r], outputs[l], outputs[r], n);
    } else {
        for (unsigned ch = 0; ch < eq->dsp.channels; ch++) {
            if (!outputs[ch]) continue;
            if (inputs[ch])
                eq_plane(&eq->dsp, ch, inputs[ch], outputs[ch], n);
            else
                memset(outputs[ch], 0, n * sizeof(float));
        }
    }
    unsigned bits = atomic_load_explicit(&eq->ceiling_bits, memory_order_relaxed);
    float ceiling;
    memcpy(&ceiling, &bits, sizeof(ceiling));
    double minimum_gain = limit_output(outputs, eq->dsp.channels, n, rate, ceiling, &eq->limit_gain);
    tributary_output_levels(eq->tap, eq->dsp.channels, rate, n, outputs, minimum_gain);
    for (unsigned ch = 0; ch < eq->dsp.channels; ch++)
        if (inputs[ch] && outputs[ch])
            tributary_eq_capture(eq->tap, ch, rate, inputs[ch], outputs[ch], n);
    eq_end(&eq->dsp, n);
    out->size = n;
    pw_stream_queue_buffer(eq->playback, out);
done:
    if (in) pw_stream_queue_buffer(eq->capture, in);
}

static const struct pw_stream_events capture_events = {
    PW_VERSION_STREAM_EVENTS, .process = capture_ready, .param_changed = format_changed,
};
static const struct pw_stream_events playback_events = {
    PW_VERSION_STREAM_EVENTS, .process = playback_ready,
};

void tributary_eq_set(struct equalizer *eq, const struct band *bands, unsigned count,
                      unsigned design, double preamp_db, bool auto_headroom)
{
    if (count > EQ_MAX_BANDS) return;
    eq->count = count;
    eq->design = design;
    eq->preamp_db = preamp_db;
    eq->auto_headroom = auto_headroom;
    memcpy(eq->bands, bands, count * sizeof(*bands));
    prepare_filters(eq);
}

unsigned tributary_eq_activity(struct equalizer *eq, float *gains)
{
    if (atomic_load_explicit(&eq->dsp.activity_generation, memory_order_acquire) != eq->generation)
        return 0;
    unsigned mask = 0;
    for (unsigned i = 0; i < eq->count; i++) {
        const struct band *b = &eq->bands[i];
        if (b->range_db == 0. || b->index >= EQ_MAX_BANDS) continue;
        unsigned bits = atomic_load_explicit(&eq->dsp.activity[i], memory_order_relaxed);
        memcpy(&gains[b->index], &bits, sizeof(bits));
        if (gains[b->index] > 0.f) mask |= 1u << b->index;
    }
    return mask;
}

void tributary_eq_destroy(struct equalizer *eq)
{
    // Stop input triggers before releasing the playback stream.
    if (eq->capture) pw_stream_disconnect(eq->capture);
    if (eq->playback) pw_stream_destroy(eq->playback);
    if (eq->capture) pw_stream_destroy(eq->capture);
    free(eq);
}

struct equalizer *tributary_eq_create(struct pw_core *core, const char *input_name,
                                      const char *playback_name, const char *group,
                                      const char *target, unsigned channels,
                                      const char *const *positions, const void *tap)
{
    if (!channels || channels > SPA_AUDIO_MAX_CHANNELS || channels > EQ_MAX_CHANNELS) return NULL;
    struct equalizer *eq = calloc(1, sizeof(*eq));
    if (!eq) return NULL;
    eq->tap = tap;
    atomic_init(&eq->capture_rate, 0);
    atomic_init(&eq->ceiling_bits, 0);
    eq->limit_gain = 1.;
    eq_init(&eq->dsp, channels);
    eq->left = channels == 2 && strcmp(positions[1], "FL") == 0;
    struct spa_audio_info_raw format = { .format = SPA_AUDIO_FORMAT_F32P, .channels = channels };
    for (unsigned i = 0; i < channels; i++)
        format.position[i] = spa_type_audio_channel_from_short_name(positions[i]);
    eq->capture = pw_stream_new(core, input_name, pw_properties_new(
        PW_KEY_NODE_NAME, input_name, PW_KEY_NODE_DESCRIPTION, "Tributary Equalizer",
        PW_KEY_MEDIA_CLASS, "Audio/Sink", PW_KEY_NODE_LINK_GROUP, group, PW_KEY_NODE_GROUP, group,
        "filter.smart", "true", "filter.smart.target", target, PW_KEY_PRIORITY_SESSION, "0", NULL));
    eq->playback = pw_stream_new(core, playback_name, pw_properties_new(
        PW_KEY_NODE_NAME, playback_name, PW_KEY_NODE_DESCRIPTION, "Tributary Equalizer",
        PW_KEY_NODE_LINK_GROUP, group, PW_KEY_NODE_GROUP, group, PW_KEY_NODE_PASSIVE, "true",
        "node.dont-fallback", "true", "node.linger", "true", NULL));
    if (!eq->capture || !eq->playback) goto failed;
    pw_stream_add_listener(eq->capture, &eq->capture_listener, &capture_events, eq);
    pw_stream_add_listener(eq->playback, &eq->playback_listener, &playback_events, eq);
    uint8_t buffer[1024];
    struct spa_pod_builder builder = SPA_POD_BUILDER_INIT(buffer, sizeof(buffer));
    const struct spa_pod *params[] = { spa_format_audio_raw_build(&builder, SPA_PARAM_EnumFormat, &format) };
    enum pw_stream_flags common = PW_STREAM_FLAG_AUTOCONNECT | PW_STREAM_FLAG_MAP_BUFFERS | PW_STREAM_FLAG_RT_PROCESS;
    if (pw_stream_connect(eq->playback, PW_DIRECTION_OUTPUT, PW_ID_ANY,
                          common | PW_STREAM_FLAG_TRIGGER, params, 1) < 0 ||
        pw_stream_connect(eq->capture, PW_DIRECTION_INPUT, PW_ID_ANY,
                          common | PW_STREAM_FLAG_ASYNC, params, 1) < 0) goto failed;
    return eq;
failed:
    tributary_eq_destroy(eq);
    return NULL;
}
