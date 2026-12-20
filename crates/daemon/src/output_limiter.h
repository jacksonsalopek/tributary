// All negotiated speaker planes share one instantaneous sample-peak gain.
// Recover 1.0 linear gain in 100 ms. No oversampling, buffering or lookahead.
#ifndef TRIBUTARY_OUTPUT_LIMITER_H
#define TRIBUTARY_OUTPUT_LIMITER_H
#include <math.h>

static inline double limit_output(float *const *planes, unsigned channels, unsigned frames,
                                unsigned rate, float ceiling, double *last_gain)
{
    double gain = *last_gain;
    if (ceiling == 0.f && gain == 1.) return 1.;
    double minimum = 1.;
    double release = 10. / (rate ? rate : 48000);
    for (unsigned i = 0; i < frames; i++) {
        gain = fmin(1., gain + release);
        if (ceiling > 0.f) {
            float peak = 0.f;
            for (unsigned ch = 0; ch < channels; ch++)
                if (planes[ch]) peak = fmaxf(peak, fabsf(planes[ch][i]));
            if (peak * gain > ceiling) gain = ceiling / (double)peak;
        }
        if (gain < minimum) minimum = gain;
        if (gain == 1.) {
            if (ceiling == 0.f) break;
        } else {
            for (unsigned ch = 0; ch < channels; ch++)
                if (planes[ch]) planes[ch][i] = (float)(planes[ch][i] * gain);
        }
    }
    *last_gain = gain;
    return minimum;
}
#endif
