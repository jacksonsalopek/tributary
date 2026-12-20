// Control-thread preparation and bounded renderers for the two delayed EQs.
// Each bank owns its plan until the playback reader returns that bank slot.
// Both linear plans read the same input history during a crossfade.
#ifndef TRIBUTARY_EQUALIZER_PHASE_H
#define TRIBUTARY_EQUALIZER_PHASE_H
#include "equalizer_dsp.h"
#include <stdlib.h>

enum { HOP = 256, FFT = HOP * 2, BINS = HOP + 1, PARTS = 16384 / HOP, MAX_DELAY = (PARTS/2 + 1)*HOP };
struct bin { double re, im; };
struct spectrum { struct bin bins[BINS]; };
struct fir_input {
    double block[FFT];
    float dry[MAX_DELAY];
    struct spectrum past[PARTS];
};
struct fir_stream {
    unsigned frame, head, filled, dry_pos, dry_filled;
    struct bin twiddle[HOP];
    unsigned reverse[FFT];
    struct fir_input inputs[];
};

// Each half-band stage stores one ring for the odd polyphase branch and
// another for the aligned even samples. The center tap is exactly 0.5.
struct halfband {
    unsigned pos;
    double odd[80], even[80];
};
struct natural_channel {
    struct halfband up[2], down[2];
    double dry[88];
    unsigned pos;
};
struct eq_phase {
    struct natural_channel *natural;
    struct fir_stream *stream;
    unsigned parts, paths;
    struct spectrum *filters;
    double (*output)[HOP];
};

static void eq_phase_free(struct eq_phase *p)
{
    if (!p) return;
    free(p->natural);
    free(p->filters);
    free(p->output);
    free(p);
}

// First-touch history pages on the control loop before a real-time callback
// can write them. Large zero-initialized allocations can be demand-paged.
static void *phase_storage(size_t bytes)
{
    volatile unsigned char *data = calloc(1, bytes);
    if (data) for (size_t offset = 0; offset < bytes; offset += 4096) data[offset] = 0;
    return (void *)data;
}

static struct fir_stream *fir_create(unsigned channels)
{
    struct fir_stream *s = phase_storage(sizeof(*s) + channels * sizeof(struct fir_input));
    if (!s) return NULL;
    for (unsigned i = 0; i < HOP; i++) {
        double w = -2. * acos(-1.) * i / FFT;
        s->twiddle[i] = (struct bin){cos(w), sin(w)};
    }
    for (unsigned i = 0; i < FFT; i++)
        s->reverse[i] = s->reverse[i >> 1] / 2 + (i & 1) * HOP;
    return s;
}

// In-place, unnormalized radix-2 FFT. Inputs are bit-reversed on load.
static inline void fir_fft(const struct fir_stream *s, struct bin *x, bool inverse)
{
    for (unsigned span = 1; span < FFT; span *= 2)
        for (unsigned i = 0; i < FFT; i += 2 * span)
            for (unsigned j = 0; j < span; j++) {
                struct bin w = s->twiddle[j * HOP / span];
                if (inverse) w.im = -w.im;
                struct bin a = x[i+j], b = x[i+j+span];
                double r = w.re*b.re - w.im*b.im, t = w.im*b.re + w.re*b.im;
                x[i+j] = (struct bin){a.re + r, a.im + t};
                x[i+j+span] = (struct bin){a.re - r, a.im - t};
            }
}

static void fir_forward(const struct fir_stream *s, const double *input, struct spectrum *result)
{
    struct bin x[FFT];
    for (unsigned i = 0; i < FFT; i++)
        x[s->reverse[i]] = (struct bin){input[i], 0.};
    fir_fft(s, x, false);
    memcpy(result->bins, x, sizeof(result->bins));
}

// Zero-pad each partition and absorb inverse normalization into the filters.
static void fir_prepare(struct eq_phase *plan, const double *const *taps)
{
    double block[FFT] = {0};
    for (unsigned part = 0; part < plan->paths * plan->parts; part++) {
        for (unsigned j = 0; j < HOP; j++) block[j] = taps[part / plan->parts][(part % plan->parts) * HOP + j] / FFT;
        fir_forward(plan->stream, block, &plan->filters[part]);
    }
}

static inline void fir_sum(const struct fir_stream *s, const struct eq_phase *p,
                           unsigned path, unsigned channel, struct spectrum *sum)
{
    unsigned count = s->filled < p->parts ? s->filled : p->parts;
    for (unsigned part = 0; part < count; part++) {
        const struct bin *x = s->inputs[channel].past[(s->head + PARTS - part) % PARTS].bins;
        const struct bin *h = p->filters[path*p->parts + part].bins;
        for (unsigned i = 0; i < BINS; i++) {
            sum->bins[i].re += h[i].re*x[i].re - h[i].im*x[i].im;
            sum->bins[i].im += h[i].im*x[i].re + h[i].re*x[i].im;
        }
    }
}

static void fir_render(struct eq_phase *p, unsigned channels, unsigned left)
{
    if (!p || !p->filters) return;
    const struct fir_stream *s = p->stream;
    for (unsigned ch = 0; ch < channels; ch++) {
        struct spectrum sum = {0};
        if (p->paths == 1) fir_sum(s, p, 0, ch, &sum);
        else {
            unsigned row = ch == left ? 0 : 2;
            fir_sum(s, p, row, left, &sum);
            fir_sum(s, p, row+1, left ^ 1, &sum);
        }
        struct bin x[FFT];
        for (unsigned i = 0; i < BINS; i++) x[s->reverse[i]] = sum.bins[i];
        for (unsigned i = 1; i < HOP; i++) {
            struct bin value = sum.bins[i];
            x[s->reverse[FFT-i]] = (struct bin){value.re, -value.im};
        }
        fir_fft(s, x, true);
        for (unsigned i = 0; i < HOP; i++) p->output[ch][i] = x[HOP+i].re;
    }
}

static void fir_push(struct fir_stream *s, const double *input, unsigned channels,
                     unsigned left, struct eq_phase *a, struct eq_phase *b)
{
    for (unsigned ch = 0; ch < channels; ch++) {
        s->inputs[ch].block[HOP+s->frame] = input[ch];
        s->inputs[ch].dry[s->dry_pos] = (float)input[ch];
    }
    s->dry_pos = (s->dry_pos + 1) % MAX_DELAY;
    if (s->dry_filled < MAX_DELAY) s->dry_filled++;
    if (++s->frame < HOP) return;
    s->frame = 0;
    s->head = (s->head+1) % PARTS;
    if (s->filled < PARTS) s->filled++;
    for (unsigned ch = 0; ch < channels; ch++) {
        struct fir_input *in = &s->inputs[ch];
        fir_forward(s, in->block, &in->past[s->head]);
        memcpy(in->block, in->block+HOP, HOP*sizeof(double));
    }
    fir_render(a, channels, left);
    fir_render(b, channels, left);
}

// Odd taps of two Kaiser-windowed half-band sinc filters, beta 10.5.
// Normalize the odd branch to unity for interpolation. Only the first
// half is stored. At 4x the two round trips delay 80 + 8 graph samples.
static const double half80[] = {
    -3.223953240973352e-06, 7.8904551443423021e-06, -1.5753414569813381e-05, 2.8137991002076511e-05,
    -4.6713378100435684e-05, 7.3541243816028747e-05, -0.00011112455454629436, 0.00016245598705208407,
    -0.00023106523742531056, 0.00032106473486923521, -0.00043719357841854125, 0.00058485995972032737,
    -0.00077018294335047619, 0.0010000352861031603, -0.0012820900415351057, 0.0016248750926157738,
    -0.0020378415974201185, 0.002531454792256894, -0.0031173189372108814, 0.0038083528216211128,
    -0.00461903882115212, 0.0055657780581719668, -0.0066673984734785521, 0.0079458844310166914,
    -0.0094274307503507838, 0.011143979426285351, -0.013135489426761807, 0.015453348337969786,
    -0.018165616932507532, 0.021365322089121896, -0.025184034774567664, 0.029815072737443639,
    -0.035555294478782341, 0.042885485101098533, -0.052638425208250038, 0.066391006844673958,
    -0.08752845055989307, 0.12486245417143094, -0.21072154244362409, 0.63612422994377216,
};
static const double half16[] = {
    -7.8766219040164761e-05, 0.00081227113041577295, -0.0038508729741161801, 0.012657136760639658,
    -0.033336631005470511, 0.077265904144038125, -0.17777454535601078, 0.62430550351954406,
};

static inline double odd_phase(const struct halfband *s, unsigned n, const double *coeff)
{
    double y = 0.;
    unsigned j = s->pos;
    for (unsigned i = 0; i < n/2; i++)
        y += coeff[i] * (s->odd[(j+n-i)%n] + s->odd[(j+1+i)%n]);
    return y;
}

static inline void interpolate(struct halfband *s, unsigned n, const double *coeff,
                               double value, double *out)
{
    s->odd[s->pos] = value;
    out[0] = s->odd[(s->pos+n/2)%n];
    out[1] = odd_phase(s, n, coeff);
    s->pos = (s->pos+1)%n;
}

static inline double decimate(struct halfband *s, unsigned n, const double *coeff,
                              const double *input)
{
    double odd = odd_phase(s, n, coeff);
    s->pos = (s->pos+1)%n;
    s->even[s->pos] = input[0];
    s->odd[s->pos] = input[1];
    return .5 * (s->even[(s->pos+n/2)%n] + odd);
}

static inline void upsample(struct natural_channel *s, double input, double *x)
{
    double pair[2];
    interpolate(&s->up[0], 80, half80, input, pair);
    interpolate(&s->up[1], 16, half16, pair[0], x);
    interpolate(&s->up[1], 16, half16, pair[1], x+2);
}

static inline double downsample(struct natural_channel *s, const double *x)
{
    double pair[2];
    pair[0] = decimate(&s->down[1], 16, half16, x);
    pair[1] = decimate(&s->down[1], 16, half16, x+2);
    return decimate(&s->down[0], 80, half80, pair);
}

static inline void phase_sample(struct eq_cascade *chain, unsigned channels, unsigned left,
                                const double *input, double *output)
{
    struct eq_phase *p = chain->bank.phase;
    if (p && p->stream) {
        const struct fir_stream *s = p->stream;
        unsigned delay = chain->bank.delay;
        unsigned dry = (s->dry_pos + MAX_DELAY - delay) % MAX_DELAY;
        for (unsigned ch = 0; ch < channels; ch++) {
            double value = p->filters ? p->output[ch][s->frame] :
                           (s->dry_filled >= delay ? s->inputs[ch].dry[dry] : 0.);
            output[ch] = chain->bank.gain * value;
        }
        return;
    }
    if (!p) {
        if (chain->bank.paired) {
            struct eq_pair y = eq_run_pair(chain, left, (struct eq_pair){input[left], input[left^1]});
            output[left] = y.l;
            output[left^1] = y.r;
        } else for (unsigned ch = 0; ch < channels; ch++) output[ch] = eq_run(chain, ch, input[ch]);
        return;
    }
    // Keep the exact delayed dry path and resampler histories warm through bypass.
    double x[EQ_MAX_CHANNELS][4];
    for (unsigned ch = 0; ch < channels; ch++) {
        struct natural_channel *s = &p->natural[ch];
        output[ch] = chain->bank.gain * s->dry[s->pos];
        s->dry[s->pos] = input[ch];
        s->pos = (s->pos+1)%88;
        upsample(s, input[ch], x[ch]);
    }
    if (chain->bank.paired) {
        for (unsigned i = 0; i < 4; i++) {
            struct eq_pair y = eq_run_pair(chain, left, (struct eq_pair){x[left][i], x[left^1][i]});
            x[left][i] = y.l;
            x[left^1][i] = y.r;
        }
    } else for (unsigned ch = 0; ch < channels; ch++)
        for (unsigned i = 0; i < 4; i++) x[ch][i] = eq_run(chain, ch, x[ch][i]);
    for (unsigned ch = 0; ch < channels; ch++) {
        double y = downsample(&p->natural[ch], x[ch]);
        if (chain->bank.count) output[ch] = y;
    }
}

static void phase_begin(struct eq_processor *dsp)
{
    const struct eq_bank *now = &dsp->cascades[dsp->active].bank;
    const struct eq_bank *old = &dsp->cascades[dsp->active^1].bank;
    struct eq_phase *p = now->phase, *q = old->phase;
    if (!old->rate) {
        dsp->fade_left = 0;
        return;
    }
    if (now->delay != old->delay || now->rate != old->rate) {
        // A direct crossfade of different delays comb-filters steady playback.
        // Prime the new path, then fade the two sides separately through zero.
        dsp->fade_left = now->delay + 2*dsp->fade_length;
        if (p && p->stream && (!q || !q->stream || old->rate != now->rate)) {
            p->stream->frame = p->stream->filled = p->stream->dry_filled = 0;
            for (unsigned ch = 0; ch < dsp->channels; ch++)
                memset(p->stream->inputs[ch].block, 0, HOP * sizeof(double));
            // Samples of the previous clock must not enter the new history.
            if (old->rate != now->rate) dsp->fade_left = 0;
        }
    } else if (p && p->natural && q && q->natural) {
        memcpy(p->natural, q->natural, dsp->channels * sizeof(*p->natural));
    } else if (p && p->stream) {
        // Reuse the input spectra. Wait for the next partition before blending.
        dsp->fade_left += HOP - p->stream->frame;
    }
}

static void phase_render(struct eq_processor *dsp, unsigned left, const float *const *inputs,
                         float *const *outputs, unsigned n)
{
    struct eq_cascade *current = &dsp->cascades[dsp->active];
    struct eq_cascade *previous = &dsp->cascades[dsp->active^1];
    struct eq_phase *p = current->bank.phase, *q = previous->bank.phase;
    bool retime = current->bank.delay != previous->bank.delay || current->bank.rate != previous->bank.rate;
    unsigned channels = dsp->channels;
    for (unsigned i = 0; i < n; i++) {
        double x[EQ_MAX_CHANNELS], a[EQ_MAX_CHANNELS], b[EQ_MAX_CHANNELS];
        for (unsigned ch = 0; ch < channels; ch++)
            x[ch] = inputs[ch] && isfinite(inputs[ch][i]) ? inputs[ch][i] : 0.;
        phase_sample(current, channels, left, x, b);
        bool blend = i < dsp->fade_left;
        if (blend) {
            phase_sample(previous, channels, left, x, a);
            double t = (double)(dsp->fade_left-i) / dsp->fade_length;
            double old = retime ? fmin(1., fmax(0., t-1.)) : fmin(1., t);
            double next = fmax(0., 1.-t);
            for (unsigned ch = 0; ch < channels; ch++) b[ch] = old*a[ch] + next*b[ch];
        }
        struct fir_stream *s = p && p->stream ? p->stream : (blend && q ? q->stream : NULL);
        if (s) fir_push(s, x, channels, left, p, blend ? q : NULL);
        for (unsigned ch = 0; ch < channels; ch++)
            if (outputs[ch]) outputs[ch][i] = eq_sample(b[ch]);
    }
    for (unsigned ch = 0; ch < channels; ch++) {
        eq_flush_history(current, ch);
        if (dsp->fade_left) eq_flush_history(previous, ch);
    }
}
#endif
