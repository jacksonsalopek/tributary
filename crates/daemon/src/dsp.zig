//! The control loop prepares banks. Playback exclusively owns the live
//! cascades, and returns retired plans through the three-slot exchange.
const std = @import("std");
const Atomic = std.atomic.Value(u32);
pub const phase = @import("phase.zig");
pub const max_bands = 24;
pub const max_channels = 64;
const fresh: u32 = 4;
pub const Channel = enum(u32) { linked, left, right, mid, side };

// The only DSP records shared with the Rust coefficient designer.
pub const Biquad = extern struct {
    b0: f64 = 0,
    b1: f64 = 0,
    b2: f64 = 0,
    a1: f64 = 0,
    a2: f64 = 0,
};
pub const Dynamic = extern struct {
    bandpass: Biquad = .{},
    inverse_threshold: f64 = 0,
    range_delta: f64 = 0,
    attack_step: f64 = 0,
    release_step: f64 = 0,
};

pub const Bank = struct {
    rate: u32 = 0,
    design: u32 = 0,
    count: usize = 0,
    generation: u32 = 0,
    delay: usize = 0,
    plan: ?*phase.Plan = null,
    gain: f64 = 1,
    target: [max_bands]Channel = @splat(.linked),
    filters: [max_bands]Biquad = @splat(.{}),
    dynamics: [max_bands]Dynamic = @splat(.{}),
    paired: bool = false,
    dynamic: bool = false,
    trim_only: bool = false,

    fn sameDetector(a: *const Bank, i: usize, b: *const Bank, j: usize) bool {
        return a.target[i] == b.target[j] and std.mem.eql(u8, std.mem.asBytes(&a.dynamics[i]), std.mem.asBytes(&b.dynamics[j]));
    }

    fn sameSection(a: *const Bank, i: usize, b: *const Bank, j: usize) bool {
        return a.sameDetector(i, b, j) and std.mem.eql(u8, std.mem.asBytes(&a.filters[i]), std.mem.asBytes(&b.filters[j]));
    }

    // At 96 kHz, Medium and the original Linear both have 4096 taps.
    // Same delay and biquads do not imply the same window.
    fn sameProcessing(a: *const Bank, b: *const Bank) bool {
        if (a.design != b.design or a.rate != b.rate or a.delay != b.delay or a.count != b.count) return false;
        for (0..a.count) |i| if (!a.sameSection(i, b, i)) return false;
        return true;
    }
};

const History = struct {
    z1: f64 = 0,
    z2: f64 = 0,

    inline fn section(h: *History, f: *const Biquad, x: f64) f64 {
        const y = f.b0 * x + h.z1;
        h.z1 = f.b1 * x - f.a1 * y + h.z2;
        h.z2 = f.b2 * x - f.a2 * y;
        return y;
    }
    fn flush(h: *History) void {
        if (@abs(h.z1) < 1e-28) h.z1 = 0;
        if (@abs(h.z2) < 1e-28) h.z2 = 0;
    }
};

pub const Pair = struct { l: f64, r: f64 };
const Detector = struct {
    left: History = .{},
    right: History = .{},
    level: f64 = 0,
    gain_delta: f64 = 0,

    inline fn apply(s: *Detector, d: *const Dynamic, p: *Pair) void {
        const l = s.left.section(&d.bandpass, p.l);
        const r = s.right.section(&d.bandpass, p.r);
        const peak = if (@abs(l) > @abs(r)) @abs(l) else @abs(r);
        const step = if (peak > s.level) d.attack_step else d.release_step;
        s.level += step * (peak - s.level);
        var amount = s.level * d.inverse_threshold - 1;
        if (amount < 0) amount = 0;
        if (amount > 1) amount = 1;
        s.gain_delta = d.range_delta * amount;
        p.l += s.gain_delta * l;
        p.r += s.gain_delta * r;
    }
};

pub const Cascade = struct {
    bank: Bank = .{},
    history: [max_channels][max_bands]History = @splat(@splat(.{})),
    detector: [max_bands]Detector = @splat(.{}),

    fn inherit(self: *Cascade, before: *const Cascade, bank: *const Bank, channels: usize) void {
        const old = &before.bank;
        const same_clock = old.rate == bank.rate and old.delay == bank.delay;
        const aligned = same_clock and old.count == bank.count;
        // Match unchanged ends after an insertion/removal. Never reuse a
        // history twice or reset a resonator just because its input changed.
        var prefix: usize = 0;
        var suffix: usize = 0;
        if (same_clock and !aligned) {
            const limit = @min(old.count, bank.count);
            while (prefix < limit and old.sameSection(prefix, bank, prefix)) prefix += 1;
            while (suffix < limit - prefix and old.sameSection(old.count - 1 - suffix, bank, bank.count - 1 - suffix)) suffix += 1;
        }
        for (0..bank.count) |i| {
            const tail = i >= bank.count - suffix;
            const j = if (tail) old.count - (bank.count - i) else i;
            const keep = i < prefix or tail or (aligned and old.sameSection(j, bank, i));
            for (0..channels) |ch| self.history[ch][i] = if (keep) before.history[ch][j] else .{};
            if (bank.dynamics[i].inverse_threshold != 0) {
                const same = keep or (aligned and old.sameDetector(j, bank, i));
                self.detector[i] = if (same) before.detector[j] else .{};
            }
        }
    }

    pub inline fn mono(self: *Cascade, ch: usize, input: f64) f64 {
        var x = input;
        for (0..self.bank.count) |i| x = self.history[ch][i].section(&self.bank.filters[i], x);
        return x;
    }

    pub inline fn pair(self: *Cascade, left: usize, input: Pair) Pair {
        var p = input;
        const right = left ^ 1;
        if (!self.bank.paired) {
            for (0..self.bank.count) |i| {
                const f = &self.bank.filters[i];
                p.l = self.history[left][i].section(f, p.l);
                p.r = self.history[right][i].section(f, p.r);
            }
            return p;
        }
        return if (self.bank.dynamic) self.targeted(left, p, true) else self.targeted(left, p, false);
    }

    inline fn targeted(self: *Cascade, left: usize, input: Pair, comptime dynamic: bool) Pair {
        var p = input;
        const right = left ^ 1;
        for (0..self.bank.count) |i| {
            const f = &self.bank.filters[i];
            const l = &self.history[left][i];
            const r = &self.history[right][i];
            const d = &self.bank.dynamics[i];
            if (dynamic and d.inverse_threshold != 0) self.detector[i].apply(d, &p);
            switch (self.bank.target[i]) {
                .linked => {
                    p.l = l.section(f, p.l);
                    p.r = r.section(f, p.r);
                },
                .left => p.l = l.section(f, p.l),
                .right => p.r = r.section(f, p.r),
                .mid => {
                    const mid = 0.5 * (p.l + p.r);
                    const change = l.section(f, mid) - mid;
                    p.l += change;
                    p.r += change;
                },
                .side => {
                    const side = 0.5 * (p.l - p.r);
                    const change = r.section(f, side) - side;
                    p.l += change;
                    p.r -= change;
                },
            }
        }
        return p;
    }

    fn tidy(self: *Cascade, channels: usize) void {
        for (self.history[0..channels]) |*plane| {
            for (plane[0..self.bank.count]) |*h| h.flush();
        }
        if (self.bank.dynamic) for (self.detector[0..self.bank.count]) |*d| {
            d.left.flush();
            d.right.flush();
            if (d.level < 1e-28) d.level = 0;
        };
    }
};

pub inline fn number(i: usize) f64 {
    return @floatFromInt(i);
}
pub inline fn sample(x: f64) f32 {
    const limit = std.math.floatMax(f32);
    return @floatCast(std.math.clamp(x, -limit, limit));
}
pub const Block = struct {
    frames: usize,
    inputs: []const ?[]const f32,
    outputs: []const ?[]f32,

    pub inline fn read(b: Block, ch: usize, i: usize) f64 {
        const plane = b.inputs[ch] orelse return 0;
        return if (std.math.isFinite(plane[i])) plane[i] else 0;
    }
    pub inline fn write(b: Block, ch: usize, i: usize, value: f64) void {
        if (b.outputs[ch]) |plane| plane[i] = sample(value);
    }
};

// Preserve signed zero and subnormals. An all-ones exponent marks
// both NaNs and infinities. Handle the short final group without padding.
fn copyFinite(input: []const f32, out: []f32) void {
    const V = @Vector(4, u32);
    const exponent: V = @splat(0x7f800000);
    const end = input.len - input.len % 4;
    var i: usize = 0;
    while (i < end) : (i += 4) {
        const bits: V = @bitCast(input[i..][0..4].*);
        out[i..][0..4].* = @bitCast(@select(u32, bits & exponent == exponent, @as(V, @splat(0)), bits));
    }
    for (input[end..], out[end..]) |x, *y| y.* = if (std.math.isFinite(x)) x else 0;
}

pub const Processor = struct {
    banks: [3]Bank = @splat(.{}),
    reader: u32 = 0,
    writer: u32 = 1,
    spare: Atomic = .init(2),
    activity_generation: Atomic = .init(0),
    activity: [max_bands]Atomic = @splat(.init(0)),
    channels: usize,
    left: usize = 0,
    active: usize = 0,
    fade_left: usize = 0,
    fade_length: usize = 0,
    trim_left: usize = 0,
    trim_start: f64 = 0,
    cascades: [2]Cascade = @splat(.{}),

    pub fn deinit(self: *Processor) void {
        for (&self.banks) |*b| if (b.plan) |p| p.destroy();
        for (&self.cascades) |*c| if (c.bank.plan) |p| p.destroy();
    }

    // Single control-loop writer. Ownership of the plan moves into the slot.
    pub fn publish(self: *Processor, bank: *const Bank) void {
        const slot = &self.banks[self.writer];
        if (slot.plan) |p| p.destroy();
        slot.* = bank.*;
        slot.dynamic = false;
        slot.paired = false;
        for (0..bank.count) |i| {
            slot.dynamic = slot.dynamic or bank.dynamics[i].inverse_threshold != 0;
            slot.paired = slot.paired or bank.target[i] != .linked or slot.dynamic;
        }
        self.writer = self.spare.swap(self.writer | fresh, .acq_rel) & ~fresh;
    }

    // Only the control loop writes. Withdraw the spare while editing it.
    // A pending bank still owns its new plan, even behind a long fade. If
    // playback already took that bank, only its gain and generation change.
    // Leave any retired plan in the slot for normal writer reclamation.
    pub fn publishTrim(self: *Processor, value: f64, generation: u32) void {
        const token = self.spare.fetchAnd(~fresh, .acq_rel);
        const slot = &self.banks[token & ~fresh];
        if (token & fresh == 0) slot.trim_only = true;
        slot.gain = value;
        slot.generation = generation;
        self.spare.store(token | fresh, .release);
    }

    fn begin(self: *Processor) void {
        if (self.fade_left != 0 or self.trim_left != 0) return;
        const token = self.spare.load(.acquire);
        if (token & fresh == 0) return;
        // Never read a withdrawn slot. If publication overlaps this claim,
        // try again next block without spinning on the audio thread.
        if (self.spare.cmpxchgStrong(token, self.reader, .acq_rel, .monotonic) != null) return;
        self.reader = token & ~fresh;
        const bank = &self.banks[self.reader];
        const prev = &self.cascades[self.active];
        const rate = if (bank.trim_only) prev.bank.rate else bank.rate;
        self.fade_length = @max(1, rate / 200);
        // Compare against what is playing. The exchange can skip publications.
        if (bank.trim_only or (prev.bank.gain != bank.gain and prev.bank.sameProcessing(bank))) {
            self.trim_start = prev.bank.gain;
            self.trim_left = self.fade_length;
            prev.bank.gain = bank.gain;
            prev.bank.generation = bank.generation;
            return;
        }
        self.active ^= 1;
        const next = &self.cascades[self.active];
        next.inherit(prev, bank, self.channels);
        const retired = next.bank.plan;
        next.bank = bank.*;
        bank.plan = retired;
        self.fade_left = self.fade_length;
        if (next.bank.plan != null or prev.bank.plan != null) phase.begin(self, &next.bank, &prev.bank);
    }

    pub inline fn gain(self: *const Processor, i: usize) f64 {
        const target = self.cascades[self.active].bank.gain;
        if (i >= self.trim_left) return target;
        const mix = number(self.trim_left - i) / number(self.fade_length);
        return mix * self.trim_start + (1 - mix) * target;
    }

    fn renderPair(self: *Processor, b: Block, left: usize) void {
        const cur = &self.cascades[self.active];
        const prev = &self.cascades[self.active ^ 1];
        const right = left ^ 1;
        for (0..b.frames) |i| {
            const in = Pair{ .l = b.read(left, i), .r = b.read(right, i) };
            var wet = cur.pair(left, in);
            const g = self.gain(i);
            wet.l *= g;
            wet.r *= g;
            if (i < self.fade_left) {
                const dry = prev.pair(left, in);
                const mix = number(self.fade_left - i) / number(self.fade_length);
                wet.l = mix * (dry.l * prev.bank.gain) + (1 - mix) * wet.l;
                wet.r = mix * (dry.r * prev.bank.gain) + (1 - mix) * wet.r;
            }
            b.write(left, i, wet.l);
            b.write(right, i, wet.r);
        }
    }

    fn renderPlanes(self: *Processor, b: Block, cur: *Cascade, prev: *Cascade) void {
        if (cur.bank.paired or (self.fade_left != 0 and prev.bank.paired)) return self.renderPair(b, self.left);
        const filtered = cur.bank.count != 0 or (self.fade_left != 0 and prev.bank.count != 0);
        var ch: usize = 0;
        while (ch < self.channels) : (ch += 1) {
            const out = b.outputs[ch] orelse continue;
            const input = b.inputs[ch] orelse {
                @memset(out, 0);
                continue;
            };
            if (filtered and ch & 1 == 0 and ch + 1 < self.channels and b.inputs[ch + 1] != null and b.outputs[ch + 1] != null) {
                self.renderPair(b, ch);
                ch += 1;
                continue;
            }
            if (!filtered and cur.bank.gain == 1 and self.trim_left == 0 and self.fade_left == 0) {
                copyFinite(input, out);
                continue;
            }
            for (out, 0..) |*y, i| {
                const x = b.read(ch, i);
                var wet = self.gain(i) * cur.mono(ch, x);
                if (i < self.fade_left) {
                    const dry = prev.bank.gain * prev.mono(ch, x);
                    const mix = number(self.fade_left - i) / number(self.fade_length);
                    wet = mix * dry + (1 - mix) * wet;
                }
                y.* = sample(wet);
            }
        }
    }

    pub fn render(self: *Processor, b: Block) void {
        self.begin();
        const cur = &self.cascades[self.active];
        const prev = &self.cascades[self.active ^ 1];
        if (cur.bank.plan != null or (self.fade_left != 0 and prev.bank.plan != null)) {
            phase.render(self, b, cur, prev);
        } else self.renderPlanes(b, cur, prev);
        cur.tidy(self.channels);
        if (self.fade_left != 0) prev.tidy(self.channels);
        if (b.frames != 0 and cur.bank.dynamic) {
            for (0..cur.bank.count) |i| {
                if (cur.bank.dynamics[i].inverse_threshold == 0) continue;
                const g: f32 = @floatCast(1 + cur.detector[i].gain_delta);
                self.activity[i].store(@bitCast(g), .monotonic);
            }
            self.activity_generation.store(cur.bank.generation, .release);
        }
        self.fade_left -|= b.frames;
        self.trim_left -|= b.frames;
    }
};

/// Recover unity gain in 100 ms. All planes share the same peak constraint.
pub fn limitOutput(b: Block, rate: u32, ceiling: f32, last: *f64) f64 {
    var g = last.*;
    if (ceiling == 0 and g == 1) return 1;
    const release = 10 / number(if (rate == 0) 48000 else rate);
    var minimum: f64 = 1;
    for (0..b.frames) |i| {
        g = @min(1, g + release);
        if (ceiling > 0) {
            var peak: f32 = 0;
            for (b.outputs) |plane| if (plane) |p| {
                peak = @max(peak, @abs(p[i]));
            };
            if (peak * g > ceiling) g = ceiling / @as(f64, peak);
        }
        minimum = @min(minimum, g);
        if (g != 1) {
            for (b.outputs) |plane| if (plane) |p| {
                p[i] = @floatCast(p[i] * g);
            };
        } else if (ceiling == 0) break;
    }
    last.* = g;
    return minimum;
}
