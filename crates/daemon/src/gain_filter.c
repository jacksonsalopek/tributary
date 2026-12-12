#include <pipewire/filter.h>
#include <pipewire/keys.h>

#include <stdatomic.h>
#include <stdint.h>
#include <stdio.h>
#include <stdlib.h>
#include <string.h>

#define MAX_CHANNELS 64

struct gain_filter {
    struct pw_filter *filter;
    struct spa_hook listener;
    void *inputs[MAX_CHANNELS];
    void *outputs[MAX_CHANNELS];
    unsigned channels;
    _Atomic uint32_t requested;
    float gain;
    float target;
    float step;
    uint32_t remaining;
};

_Static_assert(sizeof(float) == sizeof(uint32_t), "The filter requires 32-bit floats");
_Static_assert(ATOMIC_INT_LOCK_FREE == 2, "The gain target must be lock-free");

static uint32_t gain_bits(float value)
{
    uint32_t bits;
    memcpy(&bits, &value, sizeof(bits));
    return bits;
}

static void process(void *userdata, struct spa_io_position *position)
{
    struct gain_filter *route = userdata;
    uint32_t frames = position->clock.duration;
    uint32_t bits = atomic_load_explicit(&route->requested, memory_order_relaxed);
    float target;
    memcpy(&target, &bits, sizeof(target));

    if (target != route->target) {
        route->target = target;
        uint32_t rate = position->clock.rate.denom;
        if (position->clock.rate.num > 1)
            rate /= position->clock.rate.num;
        route->remaining = rate > 1000 ? (uint32_t)((uint64_t)rate * 15 / 1000) : 1;
        route->step = (target - route->gain) / route->remaining;
    }
    uint32_t ramp = route->remaining < frames ? route->remaining : frames;
    for (unsigned channel = 0; channel < route->channels; channel++) {
        const float *input = pw_filter_get_dsp_buffer(route->inputs[channel], frames);
        float *output = pw_filter_get_dsp_buffer(route->outputs[channel], frames);
        if (!output)
            continue;
        if (!input) {
            memset(output, 0, frames * sizeof(*output));
            continue;
        }
        for (uint32_t frame = 0; frame < ramp; frame++)
            output[frame] = input[frame] * (route->gain + route->step * (frame + 1));
        for (uint32_t frame = ramp; frame < frames; frame++)
            output[frame] = input[frame] * target;
    }
    route->remaining -= ramp;
    route->gain = route->remaining ? route->gain + route->step * ramp : target;
}

static const struct pw_filter_events events = {
    PW_VERSION_FILTER_EVENTS,
    .process = process,
};

static void *add_port(struct pw_filter *filter, enum pw_direction direction, const char *position)
{
    char name[32];
    snprintf(name, sizeof(name), "%s_%s", direction == PW_DIRECTION_INPUT ? "input" : "output", position);
    return pw_filter_add_port(
        filter, direction, PW_FILTER_PORT_FLAG_MAP_BUFFERS, 0,
        pw_properties_new(
            PW_KEY_PORT_NAME, name,
            PW_KEY_FORMAT_DSP, "32 bit float mono audio",
            PW_KEY_AUDIO_CHANNEL, position,
            NULL),
        NULL, 0);
}

struct gain_filter *tributary_gain_create(struct pw_core *core, const char *name,
                                         unsigned channels, float gain)
{
    if (channels == 0 || channels > MAX_CHANNELS)
        return NULL;
    struct gain_filter *route = calloc(1, sizeof(*route));
    if (!route)
        return NULL;
    route->channels = channels;
    route->gain = route->target = gain;
    atomic_init(&route->requested, gain_bits(gain));
    route->filter = pw_filter_new(
        core, name,
        pw_properties_new(
            PW_KEY_NODE_NAME, name,
            PW_KEY_MEDIA_CLASS, "Audio/Filter",
            PW_KEY_MEDIA_TYPE, "Audio",
            PW_KEY_NODE_AUTOCONNECT, "false",
            PW_KEY_NODE_PASSIVE, "true",
            NULL));
    if (!route->filter)
        goto failed;
    pw_filter_add_listener(route->filter, &route->listener, &events, route);
    for (unsigned index = 0; index < channels; index++) {
        char auxiliary[12];
        snprintf(auxiliary, sizeof(auxiliary), "AUX%u", index);
        const char *position = channels == 2 ? (index == 0 ? "FL" : "FR") : auxiliary;
        route->inputs[index] = add_port(route->filter, PW_DIRECTION_INPUT, position);
        route->outputs[index] = add_port(route->filter, PW_DIRECTION_OUTPUT, position);
        if (!route->inputs[index] || !route->outputs[index])
            goto failed;
    }
    if (pw_filter_connect(route->filter, PW_FILTER_FLAG_RT_PROCESS, NULL, 0) < 0)
        goto failed;
    return route;

failed:
    if (route->filter)
        pw_filter_destroy(route->filter);
    free(route);
    return NULL;
}

void tributary_gain_set(struct gain_filter *route, float gain)
{
    atomic_store_explicit(&route->requested, gain_bits(gain), memory_order_relaxed);
}

void tributary_gain_destroy(struct gain_filter *route)
{
    pw_filter_destroy(route->filter);
    free(route);
}
