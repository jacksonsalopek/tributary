//! Plans belong to their published banks. Linear plans borrow one shared
//! input stream, so a crossfade can use the same recent spectra on both sides.
const std = @import("std");
const dsp = @import("dsp.zig");
const Resampler = @import("resample.zig").Channel;
const alloc = if (@import("builtin").is_test) std.testing.allocator else std.heap.c_allocator;
pub const hop = 256;
const fft_size = hop * 2;
const parts_max = 16384 / hop;
const max_delay = (parts_max / 2 + 1) * hop;

pub fn validLength(length: usize) bool {
    return switch (length) {
        1024, 2048, 4096, 8192, 16384 => true,
        else => false,
    };
}

const Bin = struct { re: f64 = 0, im: f64 = 0 };
const Spectrum = [hop + 1]Bin;
const Input = struct {
    block: [fft_size]f64,
    dry: [max_delay]f32,
    past: [parts_max]Spectrum,
};

// Force first writes to the control thread, including demand-zero pages.
fn storage(comptime T: type, count: usize) ![]T {
    const buf = try alloc.alloc(T, count);
    const bytes = std.mem.sliceAsBytes(buf);
    @memset(bytes, 0);
    const touch: [*]volatile u8 = bytes.ptr;
    var offset: usize = 0;
    while (offset < bytes.len) : (offset += 4096) touch[offset] = 0;
    return buf;
}

pub const Stream = struct {
    inputs: []Input,
    frame: usize = 0,
    head: usize = 0,
    filled: usize = 0,
    dry_pos: usize = 0,
    dry_filled: usize = 0,
    twiddle: [hop]Bin = undefined,
    reverse: [fft_size]usize = undefined,

    pub fn create(channels: usize) !*Stream {
        const s = try alloc.create(Stream);
        errdefer alloc.destroy(s);
        s.* = .{ .inputs = try storage(Input, channels) };
        for (&s.twiddle, 0..) |*w, i| {
            const angle = -2 * std.math.pi * dsp.number(i) / fft_size;
            w.* = .{ .re = @cos(angle), .im = @sin(angle) };
        }
        for (&s.reverse, 0..) |*rev, i| rev.* = @bitReverse(@as(u9, @intCast(i)));
        return s;
    }

    pub fn destroy(s: *Stream) void {
        alloc.free(s.inputs);
        alloc.destroy(s);
    }

    fn reset(s: *Stream) void {
        s.frame = 0;
        s.filled = 0;
        s.dry_filled = 0;
        for (s.inputs) |*in| @memset(in.block[0..hop], 0);
    }

    // In-place radix-2 FFT, bit reversed on load. Normalization is in the taps.
    fn fft(s: *const Stream, x: *[fft_size]Bin, comptime inverse: bool) void {
        var span: usize = 1;
        while (span < fft_size) : (span *= 2) {
            var i: usize = 0;
            while (i < fft_size) : (i += 2 * span) {
                for (0..span) |j| {
                    var w = s.twiddle[j * hop / span];
                    if (inverse) w.im = -w.im;
                    const a = x[i + j];
                    const b = x[i + j + span];
                    const r = w.re * b.re - w.im * b.im;
                    const t = w.im * b.re + w.re * b.im;
                    x[i + j] = .{ .re = a.re + r, .im = a.im + t };
                    x[i + j + span] = .{ .re = a.re - r, .im = a.im - t };
                }
            }
        }
    }

    fn forward(s: *const Stream, in: *const [fft_size]f64, result: *Spectrum) void {
        var x: [fft_size]Bin = undefined;
        for (in, s.reverse) |v, i| x[i] = .{ .re = v };
        s.fft(&x, false);
        result.* = x[0 .. hop + 1].*;
    }

    fn push(s: *Stream, input: []const f64, left: usize, a: ?*Linear, b: ?*Linear) void {
        for (s.inputs, input) |*in, v| {
            in.block[hop + s.frame] = v;
            in.dry[s.dry_pos] = @floatCast(v);
        }
        s.dry_pos = (s.dry_pos + 1) % max_delay;
        s.dry_filled = @min(s.dry_filled + 1, max_delay);
        s.frame += 1;
        if (s.frame < hop) return;
        s.frame = 0;
        s.head = (s.head + 1) % parts_max;
        s.filled = @min(s.filled + 1, parts_max);
        for (s.inputs) |*in| {
            s.forward(&in.block, &in.past[s.head]);
            @memcpy(in.block[0..hop], in.block[hop..]);
        }
        if (a) |p| p.convolve(left);
        if (b) |p| p.convolve(left);
    }
};

const Linear = struct {
    stream: *Stream,
    parts: usize,
    paths: usize,
    filters: [4][]Spectrum,
    output: [][hop]f64,

    fn sum(p: *const Linear, path: usize, channel: usize, result: *Spectrum) void {
        const s = p.stream;
        const filters = p.filters[path];
        for (filters[0..@min(s.filled, filters.len)], 0..) |*h, part| {
            const x = &s.inputs[channel].past[(s.head + parts_max - part) % parts_max];
            for (result, x, h) |*v, a, b| {
                v.re += b.re * a.re - b.im * a.im;
                v.im += b.im * a.re + b.re * a.im;
            }
        }
    }

    fn convolve(p: *Linear, left: usize) void {
        for (p.output, 0..) |*out, ch| {
            var bins: Spectrum = @splat(.{});
            if (p.paths == 1) {
                p.sum(0, ch, &bins);
            } else {
                const row: usize = if (ch == left) 0 else 2;
                p.sum(row, left, &bins);
                p.sum(row + 1, left ^ 1, &bins);
            }
            const s = p.stream;
            var x: [fft_size]Bin = undefined;
            for (bins, 0..) |v, i| x[s.reverse[i]] = v;
            for (1..hop) |i| x[s.reverse[fft_size - i]] = .{ .re = bins[i].re, .im = -bins[i].im };
            s.fft(&x, true);
            for (out, x[hop..]) |*v, y| v.* = y.re;
        }
    }
};

pub const Plan = union(enum) {
    oversampled: struct { factor: usize, channels: []Resampler },
    linear: Linear,

    pub fn resample(channels: usize, factor: usize) !*Plan {
        if (factor != 2 and factor != 4 and factor != 8) return error.InvalidMultiplier;
        const p = try alloc.create(Plan);
        errdefer alloc.destroy(p);
        p.* = .{ .oversampled = .{ .factor = factor, .channels = try storage(Resampler, channels) } };
        return p;
    }

    // An empty matrix selects exact delayed bypass. Never retain Rust tap pointers.
    pub fn fir(stream: *Stream, length: usize, taps: []const []const f64) !*Plan {
        if (!validLength(length)) return error.InvalidLength;
        if (taps.len != 0 and taps.len != 1 and !(stream.inputs.len == 2 and taps.len == 4)) return error.InvalidPaths;
        const parts = length / hop;
        const p = try alloc.create(Plan);
        errdefer alloc.destroy(p);
        var filters: [4][]Spectrum = @splat(&.{});
        errdefer for (filters) |path| alloc.free(path);
        var block: [fft_size]f64 = @splat(0);
        for (taps, 0..) |path, k| {
            if (path.len != length) return error.InvalidLength;
            // Independent L/R filters have no crossfeed. An empty path
            // contributes zero, while an empty matrix selects delayed dry.
            if (std.mem.allEqual(f64, path, 0)) continue;
            filters[k] = try alloc.alloc(Spectrum, parts);
            for (0..parts) |part| {
                for (0..hop) |j| block[j] = path[part * hop + j] / fft_size;
                stream.forward(&block, &filters[k][part]);
            }
        }
        p.* = .{ .linear = .{
            .stream = stream,
            .parts = parts,
            .paths = taps.len,
            .filters = filters,
            .output = try storage([hop]f64, if (taps.len == 0) 0 else stream.inputs.len),
        } };
        return p;
    }

    // Rust reports latency independently. Reject a mismatch before the
    // renderer uses it to index the dry ring or inherit another plan.
    pub fn delayFrames(p: *const Plan) usize {
        return switch (p.*) {
            .oversampled => |o| switch (o.factor) {
                2 => 80,
                4 => 88,
                8 => 92,
                else => unreachable,
            },
            .linear => |l| (l.parts / 2 + 1) * hop,
        };
    }

    pub fn destroy(p: *Plan) void {
        switch (p.*) {
            .oversampled => |o| alloc.free(o.channels),
            .linear => |l| {
                for (l.filters) |path| alloc.free(path);
                alloc.free(l.output);
            },
        }
        alloc.destroy(p);
    }
};

fn linear(plan: ?*Plan) ?*Linear {
    const p = plan orelse return null;
    return if (p.* == .linear) &p.linear else null;
}

pub fn begin(d: *dsp.Processor, now: *const dsp.Bank, old: *const dsp.Bank) void {
    if (old.rate == 0) {
        d.fade_left = 0;
        return;
    }
    if (now.delay != old.delay or now.rate != old.rate) {
        // Prime the new path, then fade through zero to avoid comb filtering.
        d.fade_left = now.delay + 2 * d.fade_length;
        if (linear(now.plan)) |p| {
            if (linear(old.plan) == null or old.rate != now.rate) p.stream.reset();
            if (old.rate != now.rate) d.fade_left = 0;
        }
    } else if (now.plan) |p| switch (p.*) {
        .oversampled => |o| @memcpy(o.channels, old.plan.?.oversampled.channels),
        .linear => |l| d.fade_left += hop - l.stream.frame,
    };
}

fn process(chain: *dsp.Cascade, left: usize, input: []const f64, out: []f64, gain: f64) void {
    const plan = chain.bank.plan orelse {
        if (chain.bank.paired) {
            const y = chain.pair(left, .{ .l = input[left], .r = input[left ^ 1] });
            out[left] = gain * y.l;
            out[left ^ 1] = gain * y.r;
        } else for (input, out, 0..) |v, *y, ch| {
            y.* = gain * chain.mono(ch, v);
        }
        return;
    };
    if (plan.* == .linear) {
        const p = &plan.linear;
        const s = p.stream;
        const delay = chain.bank.delay;
        const dry = (s.dry_pos + max_delay - delay) % max_delay;
        for (out, 0..) |*v, ch| {
            const value = if (p.paths != 0) p.output[ch][s.frame] else if (s.dry_filled >= delay) s.inputs[ch].dry[dry] else 0;
            v.* = gain * value;
        }
        return;
    }
    const o = &plan.oversampled;
    // Keep the dry path and resampler history warm through bypass.
    var x: [dsp.max_channels][8]f64 = undefined;
    for (o.channels, input, out, 0..) |*s, v, *y, ch| {
        y.* = s.dry[s.pos];
        s.dry[s.pos] = v;
        s.pos = (s.pos + 1) % chain.bank.delay;
        s.upsample(o.factor, v, &x[ch]);
    }
    var ch: usize = 0;
    while (ch + 1 < input.len) : (ch += 2) {
        const l = if (chain.bank.paired) left else ch;
        const r = l ^ 1;
        for (0..o.factor) |i| {
            const y = chain.pair(l, .{ .l = x[l][i], .r = x[r][i] });
            x[l][i] = y.l;
            x[r][i] = y.r;
        }
    }
    if (ch < input.len) for (x[ch][0..o.factor]) |*v| {
        v.* = chain.mono(ch, v.*);
    };
    for (o.channels, out, 0..) |*s, *v, k| {
        const y = s.downsample(o.factor, &x[k]);
        v.* = gain * (if (chain.bank.count != 0) y else v.*);
    }
}

pub fn render(d: *dsp.Processor, block: dsp.Block, cur: *dsp.Cascade, prev: *dsp.Cascade) void {
    const retime = cur.bank.delay != prev.bank.delay or cur.bank.rate != prev.bank.rate;
    const p = linear(cur.bank.plan);
    const q = linear(prev.bank.plan);
    var x: [dsp.max_channels]f64 = undefined;
    var a: [dsp.max_channels]f64 = undefined;
    var b: [dsp.max_channels]f64 = undefined;
    const input = x[0..d.channels];
    const output = b[0..d.channels];
    for (0..block.frames) |i| {
        for (input, 0..) |*v, ch| v.* = block.read(ch, i);
        process(cur, d.left, input, output, d.gain(i));
        const blend = i < d.fade_left;
        if (blend) {
            process(prev, d.left, input, a[0..d.channels], prev.bank.gain);
            const t = dsp.number(d.fade_left - i) / dsp.number(d.fade_length);
            const old = if (retime) std.math.clamp(t - 1, 0, 1) else @min(1, t);
            const next = @max(0, 1 - t);
            for (output, 0..) |*v, ch| v.* = old * a[ch] + next * v.*;
        }
        const other = if (blend) q else null;
        if (p orelse other) |l| l.stream.push(input, d.left, p, other);
        for (output, 0..) |v, ch| block.write(ch, i, v);
    }
}
