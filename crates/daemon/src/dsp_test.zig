//! Run with scripts/check-eq-dsp.sh. The timed interval covers the same
//! render entry point as the daemon and excludes plan preparation.
const std = @import("std");
const dsp = @import("dsp.zig");
const phase = dsp.phase;
const f = dsp.number;
const expect = std.testing.expect;
const quantum = 256;
const blocks = 4096;
const delays = [_]usize{ 0, 80, 88, 92 };
const factors = [_]usize{ 1, 2, 4, 8 };
const Edit = enum { steady, editing, trim };
const Mode = enum { linked, targeted, dynamic };

fn detector(db: f64) dsp.Dynamic {
    return .{
        .bandpass = .{ .b0 = 1.0 / 3.0, .b2 = -1.0 / 3.0, .a2 = 1.0 / 3.0 },
        .inverse_threshold = 100,
        .range_delta = std.math.pow(f64, 10, db / 20) - 1,
        .attack_step = -std.math.expm1(@as(f64, -1.0 / 48.0)),
        .release_step = -std.math.expm1(@as(f64, -1.0 / 960.0)),
    };
}

fn clock() u64 {
    var t: std.c.timespec = undefined;
    if (std.c.clock_gettime(.MONOTONIC, &t) != 0) @panic("monotonic clock unavailable");
    return @intCast(t.sec * 1000000000 + t.nsec);
}

fn bench(channels: usize, rate: u32, count: usize, edit: Edit, mode: Mode, idx: usize, reference: f64) !void {
    const factor = factors[idx];
    var d = dsp.Processor{ .channels = channels };
    defer d.deinit();
    var bank = dsp.Bank{ .rate = rate, .count = count, .delay = delays[idx] };
    for (0..count) |i| {
        if (mode == .dynamic) bank.dynamics[i] = detector(if (i % 2 != 0) -3 else 3);
        if (mode == .targeted) bank.target[i] = @fromBackingInt(@intCast(i % 5));
        const pole = 0.6 + 0.3 * f(i) / dsp.max_bands;
        const mid = -2 * pole * @cos(3 * f(i) / dsp.max_bands);
        bank.filters[i] = .{ .b0 = pole * pole, .b1 = mid, .b2 = 1, .a1 = mid, .a2 = pole * pole };
    }
    var input: [quantum]f32 = undefined;
    var rendered: [8][quantum]f32 = undefined;
    var outputs: [8]?[]f32 = undefined;
    const inputs: [8]?[]const f32 = @splat(&input);
    for (&outputs, &rendered) |*slot, *plane| slot.* = plane;
    for (&input, 0..) |*v, i| v.* = @floatCast(0.3 * @sin(f(i) * 0.15));
    var checksum: f64 = 0;
    var duration: [blocks]u64 = undefined;
    var misses: usize = 0;
    const deadline = @as(u64, quantum * 1000000000) / rate;
    for (0..blocks + 32) |k| {
        if (k == 0 or edit != .steady) {
            if (edit == .editing) bank.filters[0].b0 = 0.36 + f(k % 2) * (if (k < 32) @as(f64, -0.0001) else 0.0001);
            if (edit == .trim) bank.gain = if (k % 2 == 1) 0.25 else 1;
            bank.generation += 1;
            if (edit == .trim and k != 0) {
                d.publishTrim(bank.gain, bank.generation);
            } else {
                if (factor > 1) bank.plan = try phase.Plan.resample(channels, factor);
                d.publish(&bank);
            }
        }
        const start = clock();
        d.render(.{ .frames = quantum, .inputs = inputs[0..channels], .outputs = outputs[0..channels] });
        const elapsed = clock() - start;
        for (0..channels) |ch| checksum += rendered[ch][(k + ch) % quantum];
        if (k >= 32) {
            duration[k - 32] = elapsed;
            if (elapsed > deadline) misses += 1;
        }
    }
    // The old probe sampled one output per plane per block, including warmup.
    // Its printed sums have six decimal places. Allow for libm rounding.
    try std.testing.expectApproxEqAbs(reference, checksum, 1e-5);
    std.mem.sort(u64, &duration, {}, std.sort.asc(u64));
    std.debug.print("{d} Hz, {d}ch, {d} bands, {d}x {s} {s}: p50 {d:.2}, p95 {d:.2}, p99 {d:.2}, max {d:.2} us; misses {d}/{d}, checksum {d:.6}\n", .{
        rate,
        channels,
        count,
        factor,
        @tagName(mode),
        @tagName(edit),
        f(duration[blocks / 2]) / 1e3,
        f(duration[blocks * 95 / 100]) / 1e3,
        f(duration[blocks * 99 / 100]) / 1e3,
        f(duration[blocks - 1]) / 1e3,
        misses,
        blocks,
        checksum,
    });
}

pub fn main() !void {
    std.debug.print("{d} frames/block, processor {d} bytes, resampler {d} bytes/channel\n", .{ quantum, @sizeOf(dsp.Processor), @sizeOf(@import("resample.zig").Channel) });
    // Regression values recorded from the pre-port C renderer with GCC -O3.
    try bench(2, 48000, 0, .steady, .linked, 0, 15.606094);
    try bench(2, 48000, 24, .editing, .targeted, 0, 5.038196);
    try bench(2, 48000, 24, .editing, .dynamic, 0, 14.309911);
    try bench(2, 48000, 24, .trim, .dynamic, 0, 9.564835);
    try bench(8, 192000, 24, .editing, .linked, 0, 54.886694);
    const linked = [factors.len][3]f64{
        .{ 15.829545, 15.133786, 9.836884 },
        .{ 13.253862, 7.446612, 8.233537 },
        .{ 16.067098, 15.136925, 9.933208 },
        .{ 17.046717, 17.049141, 10.527810 },
    };
    for (linked, 0..) |checksums, idx| {
        for ([_]Edit{ .steady, .editing, .trim }, checksums) |edit, sum|
            try bench(2, 48000, 24, edit, .linked, idx, sum);
    }
}

fn stereo(d: *dsp.Processor, a: []const f32, b: []const f32, x: []f32, y: []f32) void {
    d.render(.{ .frames = a.len, .inputs = &.{ a, b }, .outputs = &.{ x[0..a.len], y[0..a.len] } });
}

fn settle(d: *dsp.Processor) void {
    const silence: [quantum]f32 = @splat(0);
    var x: [quantum]f32 = undefined;
    var y: [quantum]f32 = undefined;
    stereo(d, &silence, &silence, &x, &y);
}

test "limiter links channels and releases after disabling" {
    var l = [_]f32{ 2, -2, 0.1 };
    var r = [_]f32{ 0.4, -0.4, 0.1 };
    var g: f64 = 1;
    try expect(dsp.limitOutput(.{ .frames = 3, .inputs = &.{}, .outputs = &.{ &l, &r } }, 48000, 0.5, &g) == 0.25);
    try expect(l[0] == 0.5 and l[1] == -0.5 and r[0] == 0.1 and r[1] == -0.1);
    try expect(l[2] > 0.025 and l[2] < 0.0251);
    var mono: [4800]f32 = @splat(0.5);
    _ = dsp.limitOutput(.{ .frames = 4800, .inputs = &.{}, .outputs = &.{&mono} }, 48000, 0, &g);
    try expect(g == 1);
}

test "bypass preserves bits, invalid PCM and overload never poison the last section" {
    const max = std.math.floatMax(f32);
    const inf = std.math.inf(f32);
    const nan = std.math.nan(f32);
    const input = [_]f32{ 0, -0.0, 0.2, -0.8, max, inf, -inf, nan };
    var d = dsp.Processor{ .channels = 2 };
    var x: [8]f32 = undefined;
    var y: [8]f32 = undefined;
    const silent: [8]f32 = @splat(0);
    stereo(&d, &input, &silent, &x, &y);
    try std.testing.expectEqualSlices(u8, std.mem.sliceAsBytes(input[0..5]), std.mem.sliceAsBytes(x[0..5]));
    try std.testing.expectEqualSlices(f32, &.{ 0, 0, 0 }, x[5..]);
    var bank = dsp.Bank{ .rate = 48000, .count = dsp.max_bands, .filters = @splat(.{ .b0 = 1 }) };
    bank.filters[dsp.max_bands - 1] = .{ .b0 = 0.5, .b1 = 0.5 };
    d.publish(&bank);
    settle(&d);
    stereo(&d, &.{ 1, nan, 0, 0, inf, 1, 0, 0 }, &silent, &x, &y);
    try std.testing.expectEqualSlices(f32, &.{ 0.5, 0.5, 0, 0, 0, 0.5, 0.5, 0 }, &x);
    try std.testing.expectEqualSlices(f32, &silent, &y);
    bank.filters[0].b0 = 8;
    d.publish(&bank);
    settle(&d);
    stereo(&d, &.{ max, -max, 0, 0.25, 0 }, silent[0..5], &x, &y);
    for (x[0..5]) |v| try expect(std.math.isFinite(v));
    try expect(x[4] == 1);
}

test "coalesced coefficient edits and trims advance once per graph frame" {
    for ([_]u32{ 44100, 48000, 96000, 192000 }) |rate| {
        var d = dsp.Processor{ .channels = 1 };
        var bank = dsp.Bank{ .rate = rate, .count = 1 };
        bank.filters[0].b0 = 0.25;
        d.publish(&bank);
        var y: [1]f32 = undefined;
        const block = dsp.Block{ .frames = 1, .inputs = &.{&.{1}}, .outputs = &.{&y} };
        var last: f32 = 1;
        const length = rate / 200;
        for (0..2 * length + 1) |i| {
            if (i == 1 or i == 2) {
                bank.filters[0].b0 = if (i == 1) 0.75 else 0.5;
                d.publish(&bank);
            }
            d.render(block);
            try expect(@abs(y[0] - last) <= 0.751 / f(length));
            if (i == 0) try expect(y[0] == 1);
            if (i == length) try expect(y[0] == 0.25);
            last = y[0];
        }
        try expect(last == 0.5);
        bank.rate = 192000;
        bank.count = 0;
        d.publish(&bank);
        for (0..961) |i| {
            d.render(block);
            try expect(d.fade_length == 960 and @abs(y[0] - (0.5 + 0.5 * f(i) / 960)) < 1e-6);
        }
        bank.gain = std.math.pow(f64, 10, -6.0 / 20.0);
        d.publish(&bank);
        for (0..961) |i| {
            d.render(block);
            try expect(@abs(y[0] - (1 + (bank.gain - 1) * f(i) / 960)) < 1e-6);
        }
    }
}

test "50 Hz Q18 resonance survives upstream insertion and removal, resets on retarget or rate change" {
    var d = dsp.Processor{ .channels = 2 };
    const w = 2 * std.math.pi * 50 / 48000.0;
    const alpha = @sin(w) / 36.0;
    const bass = dsp.Biquad{ .b0 = alpha / (1 + alpha), .b2 = -alpha / (1 + alpha), .a1 = -2 * @cos(w) / (1 + alpha), .a2 = (1 - alpha) / (1 + alpha) };
    var bank = dsp.Bank{ .rate = 48000, .count = 2 };
    bank.filters[0].b0 = 1;
    bank.filters[1] = bass;
    d.publish(&bank);
    var input: [quantum]f32 = undefined;
    const silence: [quantum]f32 = @splat(0);
    var x: [quantum]f32 = undefined;
    var y: [quantum]f32 = undefined;
    for (0..320) |k| {
        if (k == 300 or k == 302 or k == 304) {
            bank.count = if (k == 302) 1 else 2;
            bank.filters[0] = if (k == 302) bass else .{ .b0 = 0.999 };
            d.publish(&bank);
        }
        for (&input, 0..) |*v, i| v.* = @floatCast(@sin(w * f(k * quantum + i)));
        stereo(&d, &input, &silence, &x, &y);
        if (k >= 299) for (input, x, y) |v, l, r| try expect(@abs(l - v) < 0.002 and r == 0);
    }
    for (0..2) |i| {
        try expect(@abs(d.cascades[d.active].history[0][1].z1) > 0.01);
        if (i == 0) bank.target[1] = .left else bank.rate = 96000;
        d.publish(&bank);
        stereo(&d, &.{}, &.{}, &x, &y);
        const h = d.cascades[d.active].history[0][1];
        try expect(h.z1 == 0 and h.z2 == 0);
        stereo(&d, &input, &silence, &x, &y);
    }
}

test "logical stereo targets and ordered cascades in either physical order" {
    const matrices = [_][4]f32{ .{ 2, 0, 0, 2 }, .{ 2, 0, 0, 1 }, .{ 1, 0, 0, 2 }, .{ 1.5, 0.5, 0.5, 1.5 }, .{ 1.5, -0.5, -0.5, 1.5 } };
    for (0..2) |left| {
        var d = dsp.Processor{ .channels = 2, .left = left };
        var bank = dsp.Bank{ .rate = 48000, .count = 1 };
        bank.filters[0].b0 = 2;
        var input = [2][4]f32{ .{ 1, 0, 1, 1 }, .{ 0, 1, 1, -1 } };
        var out: [2][4]f32 = undefined;
        for (matrices, 0..) |m, i| {
            bank.target[0] = @fromBackingInt(@intCast(i));
            d.publish(&bank);
            settle(&d);
            stereo(&d, &input[left], &input[left ^ 1], &out[left], &out[left ^ 1]);
            for (input[0], input[1], out[0], out[1]) |l, r, x, y| try expect(x == l * m[0] + r * m[2] and y == l * m[1] + r * m[3]);
        }
        bank.count = 2;
        bank.target[0] = .left;
        bank.target[1] = .mid;
        bank.filters[0] = .{ .b0 = 1, .b1 = 0.5 };
        d.publish(&bank);
        settle(&d);
        input = .{ .{ 1, 0, 0, 0 }, .{ 0, 0, 1, 0 } };
        stereo(&d, &input[left], &input[left ^ 1], &out[left], &out[left ^ 1]);
        for ([_]f32{ 0.5, 0.25, -0.5, 0 }, out[0], out[1]) |v, x, y| try expect(x == v and y == -v);
    }
}

test "dynamic boost and cut share detection, report accepted edits and release to unity" {
    for ([_]f64{ -12, 6 }) |db| {
        var d = dsp.Processor{ .channels = 2 };
        var bank = dsp.Bank{ .rate = 48000, .count = 1, .generation = 7 };
        bank.filters[0].b0 = 1;
        bank.dynamics[0] = detector(db);
        const scale = 1 + bank.dynamics[0].range_delta;
        d.publish(&bank);
        settle(&d);
        var l: [quantum]f32 = undefined;
        var r: [quantum]f32 = undefined;
        var x: [quantum]f32 = undefined;
        var y: [quantum]f32 = undefined;
        for (&l, &r, 0..) |*a, *b, i| {
            const v = ([_]f32{ 1, 0, -1, 0 })[i % 4];
            a.* = 0.2 * v;
            b.* = 0.001 * v;
        }
        for (0..4) |i| {
            stereo(&d, &l, &r, &x, &y);
            if (i == 0) try expect(@abs(x[0] - l[0]) < 1e-6);
        }
        for (l, r, x, y) |a, b, u, v| try expect(@abs(u - scale * a) < 1e-6 and @abs(v - scale * b) < 1e-7);
        const level0 = d.cascades[d.active].detector[0].level;
        try expect(level0 > 0);
        for ([_]f64{ 0.999, 1 }) |b| {
            const level = d.cascades[d.active].detector[0].level;
            bank.filters[0].b0 = b;
            d.publish(&bank);
            stereo(&d, &.{}, &.{}, &x, &y);
            try expect(d.cascades[d.active].detector[0].level == level);
            stereo(&d, &l, &r, &x, &y);
        }
        const reported: f32 = @bitCast(d.activity[0].load(.monotonic));
        try expect(d.activity_generation.load(.acquire) == 7 and @abs(reported - scale) < 1e-6);
        const active = d.active;
        for ([_]f64{ 0.5, 1 }) |g| {
            bank.generation += 1;
            d.publishTrim(g, bank.generation);
            stereo(&d, &l, &r, &x, &y);
            try expect(d.active == active and d.activity_generation.load(.acquire) == bank.generation);
            try expect(@abs(x[0] - (1.5 - g) * scale * l[0]) < 1e-6 and @abs(x[240] - g * scale * l[240]) < 1e-6);
        }
        for (&l) |*a| a.* *= 0.01;
        @memset(&r, 0.25);
        for (0..48) |i| {
            stereo(&d, &l, &r, &x, &y);
            if (i == 0) try expect(@abs(x[252] - scale * l[252]) < 1e-6);
        }
        try std.testing.expectEqualSlices(f32, &l, &x);
        try std.testing.expectEqualSlices(f32, &r, &y);
        bank.count = 0;
        d.publish(&bank);
        stereo(&d, &l, &r, &x, &y);
        try expect(!d.cascades[d.active].bank.paired and d.fade_left == 0 and x[252] == l[252]);
    }
}

test "five linked planes match independent mono processors through gaps and queued edits" {
    for (factors, delays) |factor, delay| {
        var group = dsp.Processor{ .channels = 5 };
        defer group.deinit();
        var mono: [5]dsp.Processor = @splat(.{ .channels = 1 });
        defer for (&mono) |*d| d.deinit();
        var bank = dsp.Bank{ .rate = 48000, .count = 2, .delay = delay };
        bank.filters[0] = .{ .b0 = 0.7, .b1 = -0.2, .b2 = 0.1, .a1 = -0.6, .a2 = 0.2 };
        bank.filters[1] = .{ .b0 = 0.4, .b1 = 0.1, .b2 = 0.2, .a1 = -0.5, .a2 = 0.2 };
        var input: [5][511]f32 = undefined;
        var output: [5][511]f32 = undefined;
        var expected: [511]f32 = undefined;
        for (0..20) |k| {
            if (k == 0 or (k >= 4 and k <= 6)) {
                if (k == 4) bank.gain = 0.25;
                if (k >= 5) {
                    bank.gain = 0.75;
                    bank.filters[1].b0 = 0.1 * f(k);
                }
                bank.generation += 1;
                for (0..6) |j| {
                    const d = if (j == 5) &group else &mono[j];
                    if (factor > 1) bank.plan = try phase.Plan.resample(d.channels, factor);
                    d.publish(&bank);
                }
            }
            const n = ([_]usize{ 37, 64, 511, 129 })[k % 4];
            var ins: [5]?[]const f32 = undefined;
            var outs: [5]?[]f32 = undefined;
            for (0..5) |ch| {
                for (input[ch][0..n], 0..) |*v, i| v.* = @floatCast(0.4 * @sin((0.03 + 0.5 * f(ch)) * f(i + k * 511)));
                ins[ch] = if (k == 11 and ch == 1) null else input[ch][0..n];
                outs[ch] = if (k == 13 and ch == 2) null else output[ch][0..n];
            }
            input[3][13] = std.math.nan(f32);
            group.render(.{ .frames = n, .inputs = &ins, .outputs = &outs });
            const playing = &group.cascades[group.active].bank;
            if (k == 6) try expect(playing.generation == 2 and playing.gain == 0.25);
            if (k == 7) try expect(playing.generation == 4 and playing.filters[1].b0 == bank.filters[1].b0);
            for (&mono, 0..) |*d, ch| {
                d.render(.{ .frames = n, .inputs = &.{ins[ch]}, .outputs = &.{if (outs[ch] != null) expected[0..n] else null} });
                if (outs[ch]) |out| try std.testing.expectEqualSlices(u8, std.mem.sliceAsBytes(expected[0..n]), std.mem.sliceAsBytes(out));
            }
        }
        try expect(group.cascades[group.active].bank.generation == bank.generation);
    }
}

const Path = struct {
    factor: usize = 1,
    length: usize = 0,
    delay: usize,
    fn create(p: Path) !?*phase.Stream {
        return if (p.length == 0) null else try phase.Stream.create(2);
    }
    fn plan(p: Path, s: ?*phase.Stream, taps: []const []const f64) !?*phase.Plan {
        if (s) |stream| return try phase.Plan.fir(stream, p.length, taps);
        if (p.factor > 1) return try phase.Plan.resample(2, p.factor);
        return null;
    }
};
const paths = [_]Path{
    .{ .delay = 0 },
    .{ .factor = 2, .delay = 80 },
    .{ .factor = 4, .delay = 88 },
    .{ .factor = 8, .delay = 92 },
    .{ .length = 1024, .delay = 512 + phase.hop },
    .{ .length = 2048, .delay = 1024 + phase.hop },
    .{ .length = 4096, .delay = 2048 + phase.hop },
    .{ .length = 8192, .delay = 4096 + phase.hop },
    .{ .length = 16384, .delay = 8192 + phase.hop },
};

test "trim follows a 240-frame ramp, even with buffered resampler history or a partial FIR hop" {
    for (paths) |path| for ([_]bool{ false, true }) |paired| {
        if (paired and path.length != 0) continue;
        const s = try path.create();
        defer if (s) |stream| stream.destroy();
        var d = dsp.Processor{ .channels = 2 };
        defer d.deinit();
        var bank = dsp.Bank{ .rate = 48000, .count = 1, .delay = path.delay };
        bank.filters[0] = .{ .b0 = 0.5, .b1 = 0.5 };
        if (paired) bank.target[0] = .mid;
        var taps: [16384]f64 = @splat(0);
        taps[path.length / 2] = 1;
        const l: [511]f32 = @splat(0.5);
        const r: [511]f32 = @splat(-0.25);
        var x: [511]f32 = undefined;
        var y: [511]f32 = undefined;
        for ([_]f64{ 1, 0.25, 1 }, 0..) |gain, edit| {
            const start = bank.gain;
            bank.gain = gain;
            bank.generation += 1;
            if (edit == 0) {
                bank.plan = try path.plan(s, &.{taps[0..path.length]});
                d.publish(&bank);
                for (0..20) |_| stereo(&d, &l, &r, &x, &y);
                continue;
            }
            d.publishTrim(gain, bank.generation);
            var pos: usize = 0;
            for ([_]usize{ 37, 133, 211 }) |n| {
                stereo(&d, l[0..n], r[0..n], &x, &y);
                for (0..n) |i| {
                    const g = start + (gain - start) * @min(1, f(pos + i) / 240);
                    try expect(@abs(x[i] - 0.5 * g) <= 1e-7 and @abs(y[i] + 0.25 * g) <= 1e-7);
                }
                pos += n;
            }
        }
    };
}

test "irregular quanta, internal sample delay, reversed FIR matrix and return to zero latency" {
    for (paths[1..]) |path| {
        const s = try path.create();
        defer if (s) |stream| stream.destroy();
        var d = dsp.Processor{ .channels = 2, .left = 1 };
        defer d.deinit();
        var bank = dsp.Bank{ .rate = 48000, .delay = path.delay };
        const a: [511]f32 = @splat(0);
        var b: [511]f32 = undefined;
        var x: [511]f32 = undefined;
        var y: [511]f32 = undefined;
        var pos: usize = 0;
        for (0..110) |k| {
            if (k == 0 or k == 47) {
                bank.plan = try path.plan(s, &.{});
                d.publish(&bank);
            } else if (k == 72) {
                bank.count = 1;
                bank.target[0] = .left;
                bank.filters[0].b1 = 1;
                var taps: [3][16384]f64 = @splat(@splat(0));
                const n = path.length;
                taps[0][n / 2] = 0.5;
                taps[2][n / 2] = 1;
                bank.plan = try path.plan(s, &.{ taps[0][0..n], taps[1][0..n], taps[2][0..n], taps[1][0..n] });
                d.publish(&bank);
            }
            const n = ([_]usize{ 37, 511, 64, 401 })[k % 4];
            for (b[0..n], 0..) |*v, i| v.* = @floatCast(0.25 * @cos(0.04 * f(pos + i)));
            stereo(&d, a[0..n], b[0..n], &x, &y);
            for (0..n) |i| {
                const dry: f32 = if (pos + i < path.delay) 0 else @floatCast(0.25 * @cos(0.04 * f(pos + i - path.delay)));
                if (k < 72) try expect(y[i] == dry and x[i] == 0);
                if (k > 77 and s != null) try expect(@abs(y[i] - dry * 0.5) < 1e-6 and @abs(x[i] - dry) < 1e-6);
                if (k > 77 and s == null) {
                    const shifted = 0.25 * @cos(0.04 * (f(pos + i - path.delay) - 1 / f(path.factor)));
                    try expect(@abs(y[i] - shifted) < 1e-5 and x[i] == 0);
                }
            }
            pos += n;
        }
        d.publish(&.{ .rate = 48000 });
        @memset(&b, 0.5);
        stereo(&d, &a, &b, &x, &y);
        try expect(x[240] == 0 and y[240] == 0 and y[510] == 0.5);
    }
}

test "reject invalid plan sizes and matrices, verify delays at the ABI boundary" {
    const stream = try phase.Stream.create(1);
    defer stream.destroy();
    try std.testing.expectError(error.InvalidMultiplier, phase.Plan.resample(2, 3));
    try std.testing.expectError(error.InvalidLength, phase.Plan.fir(stream, 256, &.{}));
    try std.testing.expectError(error.InvalidLength, phase.Plan.fir(stream, 4096, &.{&.{1}}));
    try std.testing.expectError(error.InvalidPaths, phase.Plan.fir(stream, 4096, &.{ &.{}, &.{}, &.{}, &.{} }));
    for (paths[1..]) |path| {
        const p = if (path.length == 0) try phase.Plan.resample(1, path.factor) else try phase.Plan.fir(stream, path.length, &.{});
        defer p.destroy();
        try std.testing.expectEqual(path.delay, p.delayFrames());
    }
}

test "a simultaneous trim and window change at equal delay replaces the FIR" {
    const stream = try phase.Stream.create(2);
    defer stream.destroy();
    var d = dsp.Processor{ .channels = 2 };
    defer d.deinit();
    const ones: [quantum]f32 = @splat(1);
    var x: [quantum]f32 = undefined;
    var y: [quantum]f32 = undefined;
    var taps: [4096]f64 = @splat(0);
    for ([_]u32{ 3, 6 }, 0..) |design, i| {
        taps[2048] = if (i == 0) 1 else 0.5;
        const plan = try phase.Plan.fir(stream, taps.len, &.{&taps});
        d.publish(&.{ .rate = 96000, .design = design, .delay = plan.delayFrames(), .plan = plan, .gain = if (i == 0) 1 else 0.25 });
        for (0..12) |_| stereo(&d, &ones, &ones, &x, &y);
        try expect(d.cascades[d.active].bank.plan == plan);
    }
    for (x) |v| try std.testing.expectApproxEqAbs(@as(f32, 0.125), v, 1e-6);
}

test "trim coalesces into a queued FIR, follows a rate change and retires on shutdown" {
    const stream = try phase.Stream.create(2);
    defer stream.destroy();
    var d = dsp.Processor{ .channels = 2 };
    defer d.deinit();
    const ones: [quantum]f32 = @splat(1);
    var x: [quantum]f32 = undefined;
    var y: [quantum]f32 = undefined;
    d.publish(&.{ .rate = 48000, .generation = 1 });
    stereo(&d, ones[0..1], ones[0..1], &x, &y);
    try expect(d.fade_left != 0);

    var taps: [4096]f64 = @splat(0);
    taps[2048] = 0.5;
    const plan = try phase.Plan.fir(stream, taps.len, &.{&taps});
    d.publish(&.{ .rate = 48000, .generation = 2, .delay = plan.delayFrames(), .plan = plan });
    d.publishTrim(0.125, 3);
    d.publishTrim(0.75, 4);
    stereo(&d, &ones, &ones, &x, &y);
    try expect(d.cascades[d.active].bank.generation == 1);
    for (0..14) |_| stereo(&d, &ones, &ones, &x, &y);
    try expect(d.cascades[d.active].bank.plan == plan and d.cascades[d.active].bank.generation == 4);
    for (x) |sample| try expect(@abs(sample - 0.375) < 1e-6);

    // A full publication supersedes an unclaimed trim. The next trim
    // belongs to the new rate, even before its first callback.
    d.publishTrim(0.25, 5);
    d.publish(&.{ .rate = 96000, .generation = 6 });
    d.publishTrim(0.5, 7);
    for (0..5) |_| stereo(&d, &ones, &ones, &x, &y);
    try expect(d.cascades[d.active].bank.generation == 7 and x[255] == 0.5);
    d.publishTrim(1, 8);
    stereo(&d, &ones, &ones, &x, &y);
    try expect(d.trim_left == 480 - quantum and x[0] == 0.5);

    // Shut down with a live fade, a retired plan and an unclaimed plan.
    d.publish(&.{ .rate = 96000, .generation = 9, .delay = 80, .plan = try phase.Plan.resample(2, 2) });
    d.publishTrim(0.75, 10);
}

test "a racing reader always sees a gain and coefficients from the same publication" {
    const Writer = struct {
        const last = 40003;
        fn run(d: *dsp.Processor, done: *std.atomic.Value(bool)) void {
            var bank = dsp.Bank{ .rate = 48000, .count = 1 };
            for (1..last + 1) |i| {
                if (i % 4 == 0) {
                    bank.generation = @intCast(i);
                    bank.filters[0].b0 = f(i / 4 + 1);
                    d.publish(&bank);
                } else d.publishTrim(f(i % 4 + 1), @intCast(i));
            }
            done.store(true, .release);
        }
    };
    var d = dsp.Processor{ .channels = 2 };
    d.publish(&.{ .rate = 48000 });
    var done = std.atomic.Value(bool).init(false);
    const worker = try std.Thread.spawn(.{}, Writer.run, .{ &d, &done });
    defer worker.join();
    const ones: [quantum]f32 = @splat(1);
    var x: [quantum]f32 = undefined;
    var y: [quantum]f32 = undefined;
    var previous: u32 = 0;
    while (true) {
        const final = done.load(.acquire);
        stereo(&d, &ones, &ones, &x, &y);
        const i = d.cascades[d.active].bank.generation;
        try expect(i >= previous);
        try expect(x[255] == f(i / 4 + 1) * f(i % 4 + 1));
        previous = i;
        if (final) break;
    }
    try expect(previous == Writer.last);
}

test "a silent FIR path never becomes dry and tiny crossfeed survives" {
    const stream = try phase.Stream.create(2);
    defer stream.destroy();
    var d = dsp.Processor{ .channels = 2 };
    defer d.deinit();
    const silence: [4096]f64 = @splat(0);
    var cross = silence;
    cross[2048] = 1e-20;
    const plan = try phase.Plan.fir(stream, silence.len, &.{ &silence, &cross, &silence, &silence });
    try expect(plan.linear.filters[0].len == 0);
    try expect(plan.linear.filters[1].len == silence.len / phase.hop);
    d.publish(&.{ .rate = 48000, .delay = plan.delayFrames(), .plan = plan });
    const ones: [quantum]f32 = @splat(1);
    var x: [quantum]f32 = undefined;
    var y: [quantum]f32 = undefined;
    for (0..12) |_| stereo(&d, &ones, &ones, &x, &y);
    for (x, y) |l, r| {
        try std.testing.expectApproxEqAbs(@as(f32, 1e-20), l, 1e-26);
        try expect(r == 0);
    }
    // A malformed fourth path must also release the spectra already prepared.
    try std.testing.expectError(error.InvalidLength, phase.Plan.fir(stream, silence.len, &.{ &cross, &silence, &cross, &.{} }));
}
