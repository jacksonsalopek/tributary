// Build from the repository root: cc -O2 -std=c11 scripts/check-eq-dsp.c -lm -o /tmp/check-eq-dsp
// Run once for correctness, or pass --bench to also time the production DSP kernel.
#define _POSIX_C_SOURCE 200809L
#include "../crates/daemon/src/equalizer_phase.h"
#include "../crates/daemon/src/output_limiter.h"
#include <assert.h>
#include <stdint.h>
#include <stdio.h>
#include <stdlib.h>
#include <time.h>

enum { QUANTUM = 256, BLOCKS = 4096 };

static void check_limiter(void)
{
    float left[] = {2.f, -2.f, .1f}, right[] = {.4f, -.4f, .1f};
    float *planes[] = {left, right};
    double gain = 1.;
    assert(limit_output(planes, 2, 3, 48000, .5f, &gain) == .25);
    assert(left[0] == .5f && left[1] == -.5f);
    assert(right[0] == .1f && right[1] == -.1f);
    assert(left[2] > .025f && left[2] < .0251f);
    for (unsigned i = 0; i < 4800; i++) {
        float sample = .5f, *mono[] = {&sample};
        limit_output(mono, 1, 1, 48000, 0.f, &gain);
    }
    assert(gain == 1.);
}

static void check_bypass_and_invalid_input(void)
{
    struct eq_processor dsp = {0};
    eq_init(&dsp, 2);
    float input[] = {0.f, -0.f, 0.2f, -0.8f, FLT_MAX, INFINITY, -INFINITY, NAN};
    float output[8];
    eq_plane(&dsp, 1, input, output, 8);
    assert(memcmp(input, output, 5 * sizeof(float)) == 0);
    for (int i = 5; i < 8; i++) assert(output[i] == 0.f);

    // The last of 24 active sections has a one-sample tail. Invalid input
    // on L must neither poison its next sample nor enter the history on R.
    struct eq_bank bank = { .gain = 1., .rate = 48000, .count = EQ_MAX_BANDS };
    for (unsigned i = 0; i < bank.count; i++) bank.filters[i].b0 = 1.;
    bank.filters[EQ_MAX_BANDS - 1] = (struct biquad){.b0 = 0.5, .b1 = 0.5};
    eq_publish(&dsp, &bank);
    eq_begin(&dsp);
    eq_end(&dsp, QUANTUM);
    float left[] = {1.f, NAN, 0.f, 0.f, INFINITY, 1.f, 0.f, 0.f};
    float silent[8] = {0};
    eq_plane(&dsp, 0, left, output, 8);
    const float expected[] = {.5f, .5f, 0.f, 0.f, 0.f, .5f, .5f, 0.f};
    assert(memcmp(expected, output, sizeof(expected)) == 0);
    eq_plane(&dsp, 1, silent, output, 8);
    assert(memcmp(silent, output, sizeof(output)) == 0);

    bank.filters[0].b0 = 8.;
    eq_publish(&dsp, &bank);
    eq_begin(&dsp);
    eq_end(&dsp, QUANTUM);
    float extreme[] = { FLT_MAX, -FLT_MAX, 0, .25f, 0 };
    eq_plane(&dsp, 0, extreme, output, 5);
    for (int i = 0; i < 5; i++) assert(isfinite(output[i]));
    assert(output[4] == 1.f);
}

static void check_edits(unsigned rate)
{
    struct eq_processor dsp = {0};
    eq_init(&dsp, 1);
    struct eq_bank bank = { .gain = 1., .count = 1, .rate = rate, .filters = {{.b0 = .25}} };
    eq_publish(&dsp, &bank);
    float x = 1.f, previous = x, y = x;
    unsigned length = rate / 200;
    for (unsigned i = 0; i <= 2 * length; i++) {
        if (i == 1 || i == 2) {
            bank.filters[0].b0 = i == 1 ? .75 : .5;
            eq_publish(&dsp, &bank);
        }
        eq_begin(&dsp);
        eq_plane(&dsp, 0, &x, &y, 1);
        eq_end(&dsp, 1);
        assert(fabs(y - previous) <= .751 / length);
        if (i == 0) assert(y == 1.f);
        if (i == length) assert(y == .25f);
        previous = y;
    }
    assert(y == .5f);
    bank.rate = 192000;
    bank.count = 0;
    eq_publish(&dsp, &bank);
    eq_begin(&dsp);
    assert(dsp.fade_length == 960);
    eq_plane(&dsp, 0, &x, &y, 1);
    assert(y == .5f);
    eq_end(&dsp, 960);
    eq_plane(&dsp, 0, &x, &y, 1);
    assert(y == x);

    // A gain-only plan follows the same ramp as a filter edit.
    bank.gain = pow(10., -6. / 20.);
    eq_publish(&dsp, &bank);
    for (unsigned i = 0; i <= 960; i++) {
        eq_begin(&dsp);
        eq_plane(&dsp, 0, &x, &y, 1);
        eq_end(&dsp, 1);
        double expected = 1. + (bank.gain - 1.) * i / 960.;
        assert(fabs(y - expected) < 1e-6);
    }
}

static void check_downstream_resonance(void)
{
    // A 50 Hz, Q 18 band-pass takes much longer to settle than a 5 ms fade.
    // A tiny edit in front of it must not interrupt the sustained note.
    struct eq_processor dsp = {0};
    eq_init(&dsp, 2);
    double w = 2. * acos(-1.) * 50. / 48000.;
    double alpha = sin(w) / 36.;
    struct biquad bass = {alpha / (1. + alpha), 0., -alpha / (1. + alpha),
                           -2. * cos(w) / (1. + alpha), (1. - alpha) / (1. + alpha)};
    struct eq_bank bank = {.gain = 1., .count = 2, .rate = 48000,
                           .filters = {{.b0 = 1.}, bass}};
    float input[QUANTUM], silent[QUANTUM] = {0}, l[QUANTUM], r[QUANTUM];
    eq_publish(&dsp, &bank);
    for (unsigned block = 0; block < 320; block++) {
        if (block == 300 || block == 304) {
            bank.count = 2;
            bank.filters[0] = (struct biquad){.b0 = .999};
            eq_publish(&dsp, &bank);
        } else if (block == 302) {
            bank.count = 1;
            bank.filters[0] = bass;
            eq_publish(&dsp, &bank);
        }
        for (unsigned i = 0; i < QUANTUM; i++) input[i] = sin(w * (block * QUANTUM + i));
        eq_begin(&dsp);
        eq_plane(&dsp, 0, input, l, QUANTUM);
        eq_plane(&dsp, 1, silent, r, QUANTUM);
        eq_end(&dsp, QUANTUM);
        if (block >= 299) for (unsigned i = 0; i < QUANTUM; i++) {
            assert(fabs(l[i] - input[i]) < .002);
            assert(r[i] == 0.f);
        }
    }
    // A changed channel target and a changed rate both invalidate old state.
    for (int change = 0; change < 2; change++) {
        assert(fabs(dsp.cascades[dsp.active].history[0][1].z1) > .01);
        if (change == 0) {
            bank.target[1] = EQ_LEFT;
            bank.paired = true;
        } else bank.rate = 96000;
        eq_publish(&dsp, &bank);
        eq_begin(&dsp);
        struct eq_history h = dsp.cascades[dsp.active].history[0][1];
        assert(h.z1 == 0. && h.z2 == 0.);
        eq_stereo(&dsp, 0, input, silent, l, r, QUANTUM);
        eq_end(&dsp, QUANTUM);
    }
}

static void check_stereo_targets(void)
{
    const struct { unsigned target; float ll, rl, lr, rr; } cases[] = {
        {EQ_LINKED, 2, 0, 0, 2}, {EQ_LEFT, 2, 0, 0, 1}, {EQ_RIGHT, 1, 0, 0, 2},
        {EQ_MID, 1.5f, .5f, .5f, 1.5f}, {EQ_SIDE, 1.5f, -.5f, -.5f, 1.5f}
    };
    const float l[4] = {1, 0, 1, 1}, r[4] = {0, 1, 1, -1};
    float out_l[4], out_r[4];
    for (unsigned left = 0; left < 2; left++) {
        struct eq_processor dsp = {0};
        eq_init(&dsp, 2);
        struct eq_bank bank = {.gain = 1., .rate = 48000, .count = 1, .filters = {{.b0 = 2.}}};
        for (unsigned i = 0; i < sizeof(cases) / sizeof(cases[0]); i++) {
            bank.target[0] = cases[i].target;
            bank.paired = bank.target[0] != EQ_LINKED;
            eq_publish(&dsp, &bank);
            eq_begin(&dsp);
            eq_end(&dsp, QUANTUM);
            eq_stereo(&dsp, left, l, r, out_l, out_r, 4);
            for (unsigned k = 0; k < 4; k++) {
                assert(out_l[k] == l[k] * cases[i].ll + r[k] * cases[i].lr);
                assert(out_r[k] == l[k] * cases[i].rl + r[k] * cases[i].rr);
            }
        }
        // Follow a left-only FIR by a mid cut. Its delayed tap reaches both
        // speakers, while an isolated right-channel impulse never excites the FIR.
        bank.count = 2;
        bank.target[0] = EQ_LEFT;
        bank.target[1] = EQ_MID;
        bank.filters[0] = (struct biquad){.b0 = 1., .b1 = .5};
        bank.filters[1] = (struct biquad){.b0 = 0.};
        eq_publish(&dsp, &bank);
        eq_begin(&dsp);
        eq_end(&dsp, QUANTUM);
        const float il[] = {1, 0, 0, 0}, ir[] = {0, 0, 1, 0};
        const float expected[] = {.5f, .25f, -.5f, 0};
        eq_stereo(&dsp, left, il, ir, out_l, out_r, 4);
        for (unsigned k = 0; k < 4; k++) {
            assert(out_l[k] == expected[k] && out_r[k] == -expected[k]);
        }
    }
}

// A unity-peak 12 kHz detector at 48 kHz has a zero cosine term.
static struct eq_dynamic test_detector(double range_db)
{
    double alpha = .5;
    return (struct eq_dynamic){
        .bandpass = {.b0 = alpha / (1. + alpha), .b2 = -alpha / (1. + alpha),
                     .a2 = (1. - alpha) / (1. + alpha)},
        .inverse_threshold = 100., // -40 dBFS
        .range_delta = pow(10., range_db / 20.) - 1.,
        .attack_step = -expm1(-1. / 48.),
        .release_step = -expm1(-1. / 960.)
    };
}

static void check_dynamics(double range_db)
{
    struct eq_processor dsp = {0};
    eq_init(&dsp, 2);
    struct eq_bank bank = {.rate = 48000, .count = 1, .gain = 1.,
                           .filters = {{.b0 = 1.}}, .paired = true, .dynamic = true, .generation = 7};
    bank.dynamics[0] = test_detector(range_db);
    eq_publish(&dsp, &bank);
    eq_begin(&dsp);
    eq_end(&dsp, QUANTUM);
    float l[QUANTUM], r[QUANTUM], out_l[QUANTUM], out_r[QUANTUM];
    const double scale = 1. + bank.dynamics[0].range_delta;
    for (int block = 0; block < 4; block++) {
        for (unsigned i = 0; i < QUANTUM; i++) {
            float phase = (float[]){1, 0, -1, 0}[i % 4];
            l[i] = .2f * phase;
            r[i] = .001f * phase; // Below threshold, but shares the L detector.
        }
        eq_stereo(&dsp, 0, l, r, out_l, out_r, QUANTUM);
        eq_end(&dsp, QUANTUM);
        if (!block) assert(fabs(out_l[0] - l[0]) < 1e-6);
    }
    for (unsigned i = 0; i < QUANTUM; i++) {
        assert(fabs(out_l[i] - scale * l[i]) < 1e-6);
        assert(fabs(out_r[i] - scale * r[i]) < 1e-7);
    }
    double level = dsp.cascades[dsp.active].detector[0].level;
    assert(level > 0.);
    bank.filters[0].b0 = .999;
    eq_publish(&dsp, &bank);
    eq_begin(&dsp);
    assert(dsp.cascades[dsp.active].detector[0].level == level);
    bank.filters[0].b0 = 1.;
    eq_end(&dsp, QUANTUM);
    eq_publish(&dsp, &bank);
    eq_begin(&dsp);
    eq_end(&dsp, QUANTUM);
    unsigned bits = atomic_load(&dsp.activity[0]);
    float reported;
    memcpy(&reported, &bits, sizeof(bits));
    assert(atomic_load(&dsp.activity_generation) == 7 && fabs(reported - scale) < 1e-6);
    for (unsigned i = 0; i < QUANTUM; i++) {
        l[i] *= .01f;
        r[i] = .25f; // A constant out-of-band signal eventually passes at unity.
    }
    for (unsigned block = 0; block < 48; block++) {
        eq_stereo(&dsp, 0, l, r, out_l, out_r, QUANTUM);
        eq_end(&dsp, QUANTUM);
        if (!block) assert(fabs(out_l[QUANTUM - 4] - scale * l[QUANTUM - 4]) < 1e-6);
    }
    assert(memcmp(l, out_l, sizeof(l)) == 0);
    assert(memcmp(r, out_r, sizeof(r)) == 0);
    bank.dynamic = false;
    bank.paired = false;
    bank.count = 0;
    eq_publish(&dsp, &bank);
    eq_begin(&dsp);
    assert(eq_needs_pair(&dsp));
    eq_stereo(&dsp, 0, l, r, out_l, out_r, QUANTUM);
    eq_end(&dsp, QUANTUM);
    assert(!eq_needs_pair(&dsp) && out_l[QUANTUM-4] == l[QUANTUM-4]);
}

// Exercise the production state exchange and irregular callback boundaries.
// A change between two equal-latency plans must retain the exact input history.
static void phase_block(struct eq_processor *dsp, unsigned left, const float *a, const float *b,
                        float *x, float *y, unsigned n)
{
    unsigned old = dsp->active;
    eq_begin(dsp);
    if (old != dsp->active) phase_begin(dsp);
    const float *in[] = {a,b};
    float *out[] = {x,y};
    phase_render(dsp, left, in, out, n);
    eq_end(dsp, n);
}

static void check_phase(unsigned length)
{
    struct eq_processor dsp = {0};
    eq_init(&dsp, 2);
    struct fir_stream *s = length ? fir_create(2) : NULL;
    unsigned delay = length ? length/2 + HOP : 88;
    struct eq_phase *plans[3];
    for (unsigned i = 0; i < 3; i++) {
        struct eq_phase *p = plans[i] = calloc(1, sizeof(*p));
        if (!length) p->natural = calloc(2, sizeof(*p->natural));
        else {
            p->stream = s;
            p->parts = length/HOP;
            if (i == 2) {
                // Reversed physical planes. Route left into right and
                // keep half of the left impulse on the original channel.
                p->paths = 4;
                p->filters = calloc(4*p->parts, sizeof(*p->filters));
                p->output = calloc(2, sizeof(*p->output));
                double *taps = calloc(length*4, sizeof(double));
                taps[length/2] = .5;
                taps[2*length + length/2] = 1.;
                const double *matrix[] = {taps, taps+length, taps+2*length, taps+3*length};
                fir_prepare(p, matrix);
                free(taps);
            }
        }
    }
    struct eq_bank bank = {.gain = 1., .rate = 48000, .delay = delay, .phase = plans[0]};
    eq_publish(&dsp, &bank);
    float a[511] = {0}, b[511], x[511], y[511];
    unsigned pos = 0;
    for (unsigned k = 0; k < 110; k++) {
        if (k == 47 || k == 72) {
            bank.phase = plans[k == 47 ? 1 : 2];
            if (k == 72) {
                bank.count = 1;
                bank.filters[0].b0 = 1.;
            }
            eq_publish(&dsp, &bank);
        }
        unsigned n = (unsigned[]){37,511,64,401}[k%4];
        for (unsigned i = 0; i < n; i++) b[i] = .25f * cos(.04 * (pos+i));
        phase_block(&dsp, 1, a, b, x, y, n);
        for (unsigned i = 0; i < n; i++) {
            float dry = pos+i < delay ? 0 : .25f * cos(.04 * (pos+i-delay));
            if (k < 72) assert(y[i] == dry && x[i] == 0.f);
            if (k > 77 && length) assert(fabs(y[i] - dry*.5) < 1e-6 && fabs(x[i] - dry) < 1e-6);
            if (k > 77 && !length) assert(fabs(y[i] - dry) < 1e-5 && x[i] == 0.f);
        }
        pos += n;
    }
    // Latency changes fade through zero instead of adding differently
    // delayed copies. The final sample must be back on the undelayed path.
    eq_publish(&dsp, &(struct eq_bank){.gain=1., .rate=48000});
    for (unsigned i = 0; i < 511; i++) b[i] = .5;
    phase_block(&dsp, 1, a, b, x, y, 511);
    assert(x[240] == 0 && y[240] == 0 && y[510] == .5);
    for (unsigned i = 0; i < 3; i++) eq_phase_free(plans[i]);
    free(s);
}

static uint64_t clock_ns(void)
{
    struct timespec t;
    clock_gettime(CLOCK_MONOTONIC, &t);
    return (uint64_t)t.tv_sec * 1000000000 + t.tv_nsec;
}

static int compare_ns(const void *a, const void *b)
{
    uint64_t x = *(const uint64_t *)a, y = *(const uint64_t *)b;
    return (x > y) - (x < y);
}

static void benchmark(unsigned channels, unsigned rate, unsigned count, int edit, bool paired, bool dynamic)
{
    struct eq_processor dsp = {0};
    struct eq_bank bank = { .gain = 1., .rate = rate, .count = count, .paired = paired, .dynamic = dynamic};
    for (unsigned i = 0; i < count; i++) {
        if (dynamic) bank.dynamics[i] = test_detector(i % 2 ? -3. : 3.);
        bank.target[i] = paired && !dynamic ? (i % 5) : EQ_LINKED;
        double pole = .6 + .3 * i / EQ_MAX_BANDS;
        double mid = -2. * pole * cos(3. * i / EQ_MAX_BANDS);
        bank.filters[i] = (struct biquad){pole * pole, mid, 1., mid, pole * pole};
    }
    eq_init(&dsp, channels);
    eq_publish(&dsp, &bank);
    float input[QUANTUM], output[QUANTUM], right[QUANTUM];
    for (int i = 0; i < QUANTUM; i++) input[i] = .3 * sin(i * 0.15);
    double checksum = 0.;
    uint64_t duration[BLOCKS], misses = 0;
    uint64_t deadline = (uint64_t)QUANTUM * 1000000000 / rate;
    for (int block = -32; block < BLOCKS; block++) {
        if (edit) {
            bank.filters[0].b0 = .36 + (block % 2) * .0001;
            eq_publish(&dsp, &bank);
        }
        uint64_t start = clock_ns();
        eq_begin(&dsp);
        if (paired) {
            eq_stereo(&dsp, 0, input, input, output, right, QUANTUM);
            checksum += output[(block + 32) % QUANTUM] + right[(block + 33) % QUANTUM];
        } else for (unsigned ch = 0; ch < channels; ch++) {
            eq_plane(&dsp, ch, input, output, QUANTUM);
            checksum += output[(block + 32 + ch) % QUANTUM];
        }
        eq_end(&dsp, QUANTUM);
        uint64_t elapsed = clock_ns() - start;
        if (block >= 0) {
            duration[block] = elapsed;
            if (elapsed > deadline) misses++;
        }
    }
    assert(isfinite(checksum));
    qsort(duration, BLOCKS, sizeof(*duration), compare_ns);
    printf("%u Hz, %uch, %u bands, %s %s: p50 %.2f, p95 %.2f, p99 %.2f, max %.2f us; "
           "misses %llu/%u, checksum %.6f\n", rate, channels, count, dynamic ? "dynamic" : paired ? "targeted" : "linked", edit ? "editing" : "steady",
           duration[BLOCKS/2] / 1e3, duration[BLOCKS*95/100] / 1e3,
           duration[BLOCKS*99/100] / 1e3, duration[BLOCKS-1] / 1e3,
           (unsigned long long)misses, BLOCKS, checksum);
}

int main(int argc, char **argv)
{
    check_limiter();
    check_phase(0);
    check_phase(4096);
    check_phase(16384);
    check_bypass_and_invalid_input();
    check_stereo_targets();
    check_downstream_resonance();
    check_dynamics(-12.);
    check_dynamics(6.);
    for (unsigned i = 0; i < 4; i++) check_edits((unsigned[]){44100, 48000, 96000, 192000}[i]);
    puts("EQ kernel passed bypass, invalid PCM, channel isolation, capacity and transition checks.");
    if (argc == 2 && strcmp(argv[1], "--bench") == 0) {
        printf("%u frames/block, processor state %zu bytes\n", QUANTUM, sizeof(struct eq_processor));
        benchmark(2, 48000, 0, 0, false, false);
        benchmark(2, 48000, 24, 0, false, false);
        benchmark(2, 48000, 24, 1, false, false);
        benchmark(2, 48000, 24, 1, true, false);
        benchmark(2, 48000, 24, 1, true, true);
        benchmark(8, 192000, 24, 1, false, false);
    } else if (argc != 1) {
        return 2;
    }
}
