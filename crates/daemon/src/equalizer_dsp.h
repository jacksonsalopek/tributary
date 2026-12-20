// The control loop publishes complete, normalized cascades. Only the playback
// callback reads/writes histories and changes the active cascade.
#ifndef TRIBUTARY_EQUALIZER_DSP_H
#define TRIBUTARY_EQUALIZER_DSP_H
#include <float.h>
#include <math.h>
#include <stdatomic.h>
#include <stdbool.h>
#include <string.h>

#define EQ_MAX_BANDS 24
#define EQ_MAX_CHANNELS 64
#define EQ_FRESH 4u
_Static_assert(ATOMIC_INT_LOCK_FREE == 2, "EQ controls must be lock-free");

enum eq_channel { EQ_LINKED, EQ_LEFT, EQ_RIGHT, EQ_MID, EQ_SIDE };
struct biquad { double b0, b1, b2, a1, a2; };
struct eq_dynamic {
    struct biquad bandpass;
    double inverse_threshold, range_delta, attack_step, release_step;
};
struct eq_bank {
    unsigned rate, count, generation, delay;
    struct eq_phase *phase;
    double gain;
    bool paired, dynamic;
    unsigned target[EQ_MAX_BANDS];
    struct biquad filters[EQ_MAX_BANDS];
    struct eq_dynamic dynamics[EQ_MAX_BANDS];
};
struct eq_history { double z1, z2; };
struct eq_detector {
    struct eq_history left, right;
    double level, gain_delta;
};
struct eq_cascade {
    struct eq_bank bank;
    struct eq_history history[EQ_MAX_CHANNELS][EQ_MAX_BANDS];
    struct eq_detector detector[EQ_MAX_BANDS];
};
struct eq_processor {
    // The reader, writer and atomic spare each own one of three bank slots.
    struct eq_bank banks[3];
    unsigned reader, writer;
    _Atomic unsigned spare;
    _Atomic unsigned activity_generation, activity[EQ_MAX_BANDS];
    unsigned channels, active, fade_left, fade_length;
    struct eq_cascade cascades[2];
};

static inline void eq_init(struct eq_processor *dsp, unsigned channels)
{
    // The enclosing storage is zero-initialized at creation.
    dsp->channels = channels;
    dsp->cascades[0].bank.gain = 1.;
    dsp->writer = 1;
    atomic_init(&dsp->spare, 2);
    atomic_init(&dsp->activity_generation, 0);
    for (unsigned i = 0; i < EQ_MAX_BANDS; i++) atomic_init(&dsp->activity[i], 0);
}

static inline void eq_publish(struct eq_processor *dsp, const struct eq_bank *bank)
{
    dsp->banks[dsp->writer] = *bank;
    dsp->writer = atomic_exchange_explicit(&dsp->spare, dsp->writer | EQ_FRESH,
                                            memory_order_acq_rel) & ~EQ_FRESH;
}

static inline bool eq_same_section(const struct eq_bank *a, unsigned i, const struct eq_bank *b, unsigned j)
{
    return a->target[i] == b->target[j] &&
           memcmp(&a->dynamics[i], &b->dynamics[j], sizeof(struct eq_dynamic)) == 0 &&
           memcmp(&a->filters[i], &b->filters[j], sizeof(struct biquad)) == 0;
}

static inline void eq_begin(struct eq_processor *dsp)
{
    // Finish the current ramp before accepting the newest available edit.
    if (dsp->fade_left || !(atomic_load_explicit(&dsp->spare, memory_order_acquire) & EQ_FRESH))
        return;
    dsp->reader = atomic_exchange_explicit(&dsp->spare, dsp->reader, memory_order_acq_rel) & ~EQ_FRESH;
    struct eq_bank *bank = &dsp->banks[dsp->reader];
    const struct eq_cascade *previous = &dsp->cascades[dsp->active];
    const struct eq_bank *old = &previous->bank;
    dsp->active ^= 1;
    struct eq_cascade *current = &dsp->cascades[dsp->active];

    // A change upstream does not erase the input a downstream filter has
    // already heard. Match by position for parameter edits. When the active
    // count changes (e.g. a bell crosses 0 dB), align the unchanged ends.
    unsigned prefix = 0, suffix = 0;
    if (old->rate == bank->rate && old->delay == bank->delay && old->count != bank->count) {
        unsigned limit = old->count < bank->count ? old->count : bank->count;
        while (prefix < limit && eq_same_section(old, prefix, bank, prefix)) prefix++;
        while (suffix < limit - prefix &&
               eq_same_section(old, old->count - 1 - suffix, bank, bank->count - 1 - suffix))
            suffix++;
    }
    for (unsigned i = 0; i < bank->count; i++) {
        bool aligned = old->rate == bank->rate && old->delay == bank->delay && old->count == bank->count;
        bool tail = i >= bank->count - suffix;
        unsigned j = tail ? old->count - (bank->count - i) : i;
        bool keep = i < prefix || tail || (aligned && eq_same_section(old, j, bank, i));
        for (unsigned ch = 0; ch < dsp->channels; ch++)
            current->history[ch][i] = keep ? previous->history[ch][j] : (struct eq_history){0};
        if (bank->dynamics[i].inverse_threshold != 0.) {
            // Static gain edits leave the detector and its release envelope intact.
            bool same = keep || (aligned && old->target[j] == bank->target[i] &&
                                  memcmp(&old->dynamics[j], &bank->dynamics[i], sizeof(struct eq_dynamic)) == 0);
            current->detector[i] = same ? previous->detector[j] : (struct eq_detector){0};
        }
    }
    // Send the retired plan back through the reader slot. Only the control
    // thread frees it after reclaiming that slot as its writer.
    struct eq_phase *retired = current->bank.phase;
    current->bank = *bank;
    bank->phase = retired;
    dsp->fade_length = bank->rate / 200;
    if (!dsp->fade_length) dsp->fade_length = 1;
    dsp->fade_left = dsp->fade_length;
}

static inline double eq_section(const struct biquad *f, struct eq_history *h, double x)
{
    double y = f->b0 * x + h->z1;
    h->z1 = f->b1 * x - f->a1 * y + h->z2;
    h->z2 = f->b2 * x - f->a2 * y;
    return y;
}

static inline double eq_run(struct eq_cascade *chain, unsigned ch, double x)
{
    for (unsigned i = 0; i < chain->bank.count; i++)
        x = eq_section(&chain->bank.filters[i], &chain->history[ch][i], x);
    return chain->bank.gain * x;
}

struct eq_pair { double l, r; };

static inline struct eq_pair eq_dynamic_pair(const struct eq_dynamic *d, struct eq_detector *state,
                                             struct eq_pair p)
{
    double l = eq_section(&d->bandpass, &state->left, p.l);
    double r = eq_section(&d->bandpass, &state->right, p.r);
    double peak = fabs(l) > fabs(r) ? fabs(l) : fabs(r);
    double step = peak > state->level ? d->attack_step : d->release_step;
    state->level += step * (peak - state->level);
    // The control law interpolates amplitude from unity at threshold to the
    // configured gain at twice threshold. All transcendentals are precomputed.
    double amount = state->level * d->inverse_threshold - 1.;
    if (amount < 0.) amount = 0.;
    if (amount > 1.) amount = 1.;
    state->gain_delta = d->range_delta * amount;
    p.l += state->gain_delta * l;
    p.r += state->gain_delta * r;
    return p;
}

static inline struct eq_pair eq_run_pair(struct eq_cascade *chain, unsigned left, struct eq_pair p)
{
    for (unsigned i = 0; i < chain->bank.count; i++) {
        const struct biquad *f = &chain->bank.filters[i];
        struct eq_history *lh = &chain->history[left][i], *rh = &chain->history[left ^ 1][i];
        if (chain->bank.dynamics[i].inverse_threshold != 0.)
            p = eq_dynamic_pair(&chain->bank.dynamics[i], &chain->detector[i], p);
        switch (chain->bank.target[i]) {
        case EQ_LINKED:
            p.l = eq_section(f, lh, p.l);
            p.r = eq_section(f, rh, p.r);
            break;
        case EQ_LEFT:
            p.l = eq_section(f, lh, p.l);
            break;
        case EQ_RIGHT:
            p.r = eq_section(f, rh, p.r);
            break;
        case EQ_MID: {
            double mid = .5 * (p.l + p.r);
            double change = eq_section(f, lh, mid) - mid;
            p.l += change;
            p.r += change;
            break;
        }
        case EQ_SIDE: {
            double side = .5 * (p.l - p.r);
            double change = eq_section(f, rh, side) - side;
            p.l += change;
            p.r -= change;
            break;
        }
        }
    }
    p.l *= chain->bank.gain;
    p.r *= chain->bank.gain;
    return p;
}

static inline void eq_flush_history(struct eq_cascade *chain, unsigned ch)
{
    for (unsigned i = 0; i < chain->bank.count; i++) {
        struct eq_history *h = &chain->history[ch][i];
        if (fabs(h->z1) < 1e-28) h->z1 = 0.;
        if (fabs(h->z2) < 1e-28) h->z2 = 0.;
    }
}

static inline float eq_sample(double sample)
{
    // Preserve floating-point headroom. The representable f32 limit is many
    // orders of magnitude above full scale and is not a physical-output limiter.
    if (sample > FLT_MAX) return FLT_MAX;
    if (sample < -FLT_MAX) return -FLT_MAX;
    return (float)sample;
}

static inline void eq_plane(struct eq_processor *dsp, unsigned ch, const float *input,
                            float *output, unsigned n)
{
    struct eq_cascade *current = &dsp->cascades[dsp->active];
    struct eq_cascade *previous = &dsp->cascades[dsp->active ^ 1];
    unsigned blended = dsp->fade_left < n ? dsp->fade_left : n;
    for (unsigned i = 0; i < blended; i++) {
        double x = isfinite(input[i]) ? input[i] : 0.;
        double a = eq_run(previous, ch, x);
        double b = eq_run(current, ch, x);
        double mix = (double)(dsp->fade_left - i) / dsp->fade_length;
        output[i] = eq_sample(mix * a + (1. - mix) * b);
    }
    if (blended) eq_flush_history(previous, ch);
    if (!current->bank.count && current->bank.gain == 1.) {
        for (unsigned i = blended; i < n; i++)
            output[i] = isfinite(input[i]) ? input[i] : 0.f;
    } else {
        for (unsigned i = blended; i < n; i++) {
            double x = isfinite(input[i]) ? input[i] : 0.;
            output[i] = eq_sample(eq_run(current, ch, x));
        }
        eq_flush_history(current, ch);
    }
}

static inline bool eq_needs_pair(const struct eq_processor *dsp)
{
    return dsp->cascades[dsp->active].bank.paired ||
           (dsp->fade_left && dsp->cascades[dsp->active ^ 1].bank.paired);
}

static inline void eq_stereo(struct eq_processor *dsp, unsigned left, const float *l, const float *r,
                             float *out_l, float *out_r, unsigned n)
{
    struct eq_cascade *current = &dsp->cascades[dsp->active];
    struct eq_cascade *previous = &dsp->cascades[dsp->active ^ 1];
    unsigned blended = dsp->fade_left < n ? dsp->fade_left : n;
    for (unsigned i = 0; i < n; i++) {
        struct eq_pair in = { l && isfinite(l[i]) ? l[i] : 0., r && isfinite(r[i]) ? r[i] : 0. };
        struct eq_pair wet = eq_run_pair(current, left, in);
        if (i < blended) {
            struct eq_pair dry = eq_run_pair(previous, left, in);
            double mix = (double)(dsp->fade_left - i) / dsp->fade_length;
            wet.l = mix * dry.l + (1. - mix) * wet.l;
            wet.r = mix * dry.r + (1. - mix) * wet.r;
        }
        if (out_l) out_l[i] = eq_sample(wet.l);
        if (out_r) out_r[i] = eq_sample(wet.r);
    }
    for (unsigned ch = 0; ch < 2; ch++) {
        if (blended) eq_flush_history(previous, ch);
        eq_flush_history(current, ch);
    }
}

static inline void eq_tidy_detectors(struct eq_cascade *chain)
{
    for (unsigned i = 0; i < chain->bank.count; i++) {
        struct eq_detector *d = &chain->detector[i];
        if (fabs(d->left.z1) < 1e-28) d->left.z1 = 0.;
        if (fabs(d->left.z2) < 1e-28) d->left.z2 = 0.;
        if (fabs(d->right.z1) < 1e-28) d->right.z1 = 0.;
        if (fabs(d->right.z2) < 1e-28) d->right.z2 = 0.;
        if (d->level < 1e-28) d->level = 0.;
    }
}

static inline void eq_end(struct eq_processor *dsp, unsigned n)
{
    struct eq_cascade *current = &dsp->cascades[dsp->active];
    struct eq_cascade *previous = &dsp->cascades[dsp->active ^ 1];
    if (dsp->fade_left && previous->bank.dynamic) eq_tidy_detectors(previous);
    if (n && current->bank.dynamic) {
        _Static_assert(sizeof(float) == sizeof(unsigned), "gain telemetry needs 32-bit floats");
        eq_tidy_detectors(current);
        for (unsigned i = 0; i < current->bank.count; i++) {
            if (!current->bank.dynamics[i].inverse_threshold) continue;
            float gain = (float)(1. + current->detector[i].gain_delta);
            unsigned bits;
            memcpy(&bits, &gain, sizeof(bits));
            atomic_store_explicit(&dsp->activity[i], bits, memory_order_relaxed);
        }
        atomic_store_explicit(&dsp->activity_generation, current->bank.generation, memory_order_release);
    }
    dsp->fade_left = dsp->fade_left > n ? dsp->fade_left - n : 0;
}
#endif
