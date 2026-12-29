//! Kaiser-windowed half-band sinc stages. The even branch is a delay.
//! Mirror each odd ring to keep the symmetric dot product contiguous.
const half80 = [_]f64{
    -3.223953240973352e-06,  7.8904551443423021e-06, -1.5753414569813381e-05, 2.8137991002076511e-05,
    -4.6713378100435684e-05, 7.3541243816028747e-05, -0.00011112455454629436, 0.00016245598705208407,
    -0.00023106523742531056, 0.00032106473486923521, -0.00043719357841854125, 0.00058485995972032737,
    -0.00077018294335047619, 0.0010000352861031603,  -0.0012820900415351057,  0.0016248750926157738,
    -0.0020378415974201185,  0.002531454792256894,   -0.0031173189372108814,  0.0038083528216211128,
    -0.00461903882115212,    0.0055657780581719668,  -0.0066673984734785521,  0.0079458844310166914,
    -0.0094274307503507838,  0.011143979426285351,   -0.013135489426761807,   0.015453348337969786,
    -0.018165616932507532,   0.021365322089121896,   -0.025184034774567664,   0.029815072737443639,
    -0.035555294478782341,   0.042885485101098533,   -0.052638425208250038,   0.066391006844673958,
    -0.08752845055989307,    0.12486245417143094,    -0.21072154244362409,    0.63612422994377216,
};
const half16 = [_]f64{
    -7.8766219040164761e-05, 0.00081227113041577295, -0.0038508729741161801, 0.012657136760639658,
    -0.033336631005470511,   0.077265904144038125,   -0.17777454535601078,   0.62430550351954406,
};

fn Stage(comptime coeff: []const f64) type {
    const n = coeff.len * 2;
    return struct {
        up: [2 * n]f64,
        down: [2 * n]f64,
        even: [n / 2]f64,
        up_pos: usize,
        down_pos: usize,

        inline fn odd(window: *const [n]f64) f64 {
            var y: f64 = 0;
            for (coeff, 0..) |c, i| y += c * (window[n - 1 - i] + window[i]);
            return y;
        }

        inline fn interpolate(s: *@This(), value: f64, out: *[2]f64) void {
            const pos = s.up_pos;
            s.up[pos] = value;
            s.up[pos + n] = value;
            out.* = .{ s.up[pos + n / 2], odd(s.up[pos + 1 ..][0..n]) };
            s.up_pos = (pos + 1) % n;
        }

        inline fn decimate(s: *@This(), pair: *const [2]f64) f64 {
            // The odd branch ends at the preceding pair.
            const y = odd(s.down[s.down_pos + 1 ..][0..n]);
            const pos = (s.down_pos + 1) % n;
            s.down_pos = pos;
            const delayed = s.even[pos % (n / 2)];
            s.even[pos % (n / 2)] = pair[0];
            s.down[pos] = pair[1];
            s.down[pos + n] = pair[1];
            return 0.5 * (delayed + y);
        }
    };
}

pub const Channel = struct {
    first: Stage(&half80),
    second: Stage(&half16),
    third: Stage(&half16),
    dry: [92]f64,
    pos: usize,

    pub inline fn upsample(s: *Channel, factor: usize, input: f64, out: *[8]f64) void {
        var pair: [2]f64 = undefined;
        s.first.interpolate(input, &pair);
        if (factor == 2) {
            out[0..2].* = pair;
            return;
        }
        var quad: [4]f64 = undefined;
        for (0..2) |i| s.second.interpolate(pair[i], quad[2 * i ..][0..2]);
        if (factor == 4) {
            out[0..4].* = quad;
            return;
        }
        for (0..4) |i| s.third.interpolate(quad[i], out[2 * i ..][0..2]);
    }

    pub inline fn downsample(s: *Channel, factor: usize, x: *[8]f64) f64 {
        // Consume each pair before overwriting its space.
        if (factor == 8) {
            for (0..4) |i| x[i] = s.third.decimate(x[2 * i ..][0..2]);
        }
        if (factor >= 4) {
            for (0..2) |i| x[i] = s.second.decimate(x[2 * i ..][0..2]);
        }
        return s.first.decimate(x[0..2]);
    }
};
