//! PipeWire owns the planes for one callback. Rust owns the meter tap until
//! the sink and playback stream have disconnected. Only the control loop prepares new banks.
const std = @import("std");
// Trap on a checked-build violation without locking stderr on the audio thread.
pub const panic = std.debug.no_panic;
const pw = @import("pw");
const c = pw.c;
const dsp = @import("dsp");
const phase = dsp.phase;
const alloc = std.heap.c_allocator;
const Atomic = std.atomic.Value(u32);
const Stream = c.struct_pw_stream;
comptime {
    _ = @import("gain_filter.zig");
}

const Band = extern struct {
    shape: u32,
    channel: u32,
    index: u32,
    frequency: f64,
    gain_db: f64,
    q: f64,
    threshold_db: f64,
    range_db: f64,
    attack_ms: f64,
    release_ms: f64,
};

// Match Rust's Band, Biquad and PreparedDetector in engine/equalizer.rs.
comptime {
    if (@sizeOf(Band) != 72 or @offsetOf(Band, "threshold_db") != 40 or
        @sizeOf(dsp.Biquad) != 40 or @sizeOf(dsp.Dynamic) != 72 or
        @offsetOf(dsp.Dynamic, "inverse_threshold") != 40)
        @compileError("unexpected EQ ABI layout");
}

extern fn tributary_eq_prepare(
    bands: [*]const Band,
    count: u32,
    rate: u32,
    design: u32,
    oversampling: u32,
    auto_headroom: bool,
    filters: [*]dsp.Biquad,
    dynamics: [*]dsp.Dynamic,
    handle: *Equalizer,
    plan: *?*phase.Plan,
    delay: *u32,
) f64;
extern fn pow(base: f64, exponent: f64) f64;
extern fn tributary_output_levels(tap: *const anyopaque, channels: u32, rate: u32, n: u32, outputs: [*]const ?[*]const f32, minimum: f64) void;
extern fn tributary_eq_capture(tap: *const anyopaque, ch: u32, rate: u32, input: [*]const f32, output: [*]const f32, n: u32) void;

const Equalizer = struct {
    tap: *const anyopaque,
    render_rate: Atomic = .init(0),
    capture: *c.struct_pw_filter,
    positions: [c.SPA_AUDIO_MAX_CHANNELS]u32,
    inputs: [dsp.max_channels]*anyopaque = undefined,
    monitors: [dsp.max_channels]*anyopaque = undefined,
    playback: *Stream,
    capture_listener: c.struct_spa_hook = .{},
    playback_listener: c.struct_spa_hook = .{},
    processor: dsp.Processor,
    fir: ?*phase.Stream = null,
    reported_delay: u32 = 0,
    ceiling: Atomic = .init(0),
    limit_gain: f64 = 1,
    sample_rate: u32 = 0,
    count: u32 = 0,
    generation: u32 = 0,
    design: u32 = 0,
    oversampling: u32 = 1,
    preamp_db: f64 = 0,
    auto_headroom: bool = false,
    compensation_db: ?f64 = null,
    bands: [dsp.max_bands]Band = undefined,

    fn gain(eq: *const Equalizer, compensation: f64) f64 {
        return pow(10, (eq.preamp_db + compensation) / 20);
    }

    fn sameCurve(eq: *const Equalizer, bands: []const Band, design: u32, factor: u32, auto_headroom: bool) bool {
        if (eq.design != design or eq.oversampling != factor or eq.auto_headroom != auto_headroom or
            eq.count != bands.len) return false;
        // Compare the actual published bands, including audition and detector
        // settings. Rust's repr(C) padding is not part of the key.
        for (eq.bands[0..eq.count], bands) |old, new| {
            if (!std.meta.eql(old, new)) return false;
        }
        return true;
    }

    fn prepare(eq: *Equalizer) void {
        // Negotiation always takes this path, even with unchanged bands.
        // A failed preparation cannot authorize later gain-only updates.
        eq.compensation_db = null;
        if (eq.sample_rate == 0) return;
        eq.generation +%= 1;
        var bank = dsp.Bank{ .rate = eq.sample_rate, .count = eq.count, .generation = eq.generation, .design = eq.design };
        var delay: u32 = 0;
        const compensation = tributary_eq_prepare(
            &eq.bands,
            eq.count,
            bank.rate,
            eq.design,
            eq.oversampling,
            eq.auto_headroom,
            &bank.filters,
            &bank.dynamics,
            eq,
            &bank.plan,
            &delay,
        );
        bank.gain = eq.gain(compensation);
        bank.delay = delay;
        if (delay != 0 and bank.plan == null) {
            _ = c.pw_stream_set_error(eq.playback, -c.ENOMEM, "Cannot allocate EQ processing plan");
            return;
        }
        if (bank.plan) |plan| {
            if (delay != plan.delayFrames()) {
                plan.destroy();
                _ = c.pw_stream_set_error(eq.playback, -c.EINVAL, "Unexpected EQ plan delay");
                return;
            }
        }
        if (delay != eq.reported_delay and pw.latency(eq.playback, delay)) eq.reported_delay = delay;
        for (eq.bands[0..eq.count], 0..) |b, i| bank.target[i] = @fromBackingInt(@intCast(b.channel));
        eq.processor.publish(&bank);
        if (delay == eq.reported_delay) eq.compensation_db = compensation;
    }

    // The sink has fixed DSP ports. Confirm their layout when WirePlumber
    // configures the sink, including after a policy service restart.
    fn sinkParam(data: ?*anyopaque, port_data: ?*anyopaque, id: u32, param: [*c]const c.struct_spa_pod) callconv(.c) void {
        if (port_data != null or param == null or id != c.SPA_PARAM_Format) return;
        const eq = pw.userdata(Equalizer, data);
        pw.notifyPortsConfigured(eq.capture, eq.positions[0..eq.processor.channels]);
    }

    fn formatChanged(data: ?*anyopaque, id: u32, param: [*c]const c.struct_spa_pod) callconv(.c) void {
        const eq = pw.userdata(Equalizer, data);
        if (id != c.SPA_PARAM_Format or param == null) return;
        const info = pw.parse(param) orelse return;
        if (info.format != c.SPA_AUDIO_FORMAT_F32P or info.channels != eq.processor.channels) {
            _ = c.pw_stream_set_error(eq.playback, -c.ENOTSUP, "Unexpected EQ playback format");
            return;
        }
        if (eq.sample_rate != info.rate) {
            eq.sample_rate = info.rate;
            eq.render_rate.store(info.rate, .monotonic);
            eq.prepare();
        }
    }

    // The smart sink must supply its own monitor ports. An adapter's automatic
    // monitors expose the dry mix to clients recording the destination sink.
    fn process(data: ?*anyopaque, position: [*c]c.struct_spa_io_position) callconv(.c) void {
        const eq = pw.userdata(Equalizer, data);
        if (position == null or position.*.clock.duration > std.math.maxInt(u32)) return;
        const frames: u32 = @intCast(position.*.clock.duration);
        defer _ = c.pw_stream_trigger_process(eq.playback);
        const out = c.pw_stream_dequeue_buffer(eq.playback);
        if (out == null) return;
        // A malformed or undersized block must never publish stale samples.
        var ready = false;
        defer {
            if (ready) {
                _ = c.pw_stream_queue_buffer(eq.playback, out);
            } else {
                _ = c.pw_stream_return_buffer(eq.playback, out);
            }
        }
        const dest = planes(out);
        const channels = eq.processor.channels;
        if (dest.len != channels) return;
        var inputs: [dsp.max_channels]?[]const f32 = @splat(null);
        var outputs: [dsp.max_channels]?[]f32 = @splat(null);
        var meters: [dsp.max_channels]?[*]const f32 = @splat(null);
        for (dest, 0..) |*d, ch| {
            if (d.chunk == null or frames > d.maxsize / @sizeOf(f32)) return;
            const ptr = d.data orelse return;
            if (@intFromPtr(ptr) % @alignOf(f32) != 0) return;
            d.chunk.* = .{ .stride = @sizeOf(f32), .size = frames * @sizeOf(f32) };
            const buf = @as([*]f32, @ptrCast(@alignCast(ptr)))[0..frames];
            outputs[ch] = buf;
            meters[ch] = buf.ptr;
            if (c.pw_filter_get_dsp_buffer(eq.inputs[ch], frames)) |src| {
                if (@intFromPtr(src) % @alignOf(f32) != 0) continue;
                inputs[ch] = @as([*]const f32, @ptrCast(@alignCast(src)))[0..frames];
            }
        }
        const rate = eq.render_rate.load(.monotonic);
        const block = dsp.Block{ .frames = frames, .inputs = inputs[0..channels], .outputs = outputs[0..channels] };
        eq.processor.render(block);
        const minimum = dsp.limitOutput(block, rate, @bitCast(eq.ceiling.load(.monotonic)), &eq.limit_gain);
        tributary_output_levels(eq.tap, @intCast(channels), rate, frames, &meters, minimum);
        for (0..channels) |ch| {
            const y = outputs[ch] orelse continue;
            if (c.pw_filter_get_dsp_buffer(eq.monitors[ch], frames)) |ptr| {
                @memcpy(@as([*]align(1) f32, @ptrCast(ptr))[0..frames], y);
            }
            const x = inputs[ch] orelse continue;
            tributary_eq_capture(eq.tap, @intCast(ch), rate, x.ptr, y.ptr, frames);
        }
        out.*.size = frames;
        ready = true;
    }
};

fn planes(buffer: [*c]c.struct_pw_buffer) []c.struct_spa_data {
    if (buffer == null or buffer.*.buffer == null) return &.{};
    const b = buffer.*.buffer;
    if (b.*.datas == null or b.*.n_datas > dsp.max_channels) return &.{};
    return b.*.datas[0..b.*.n_datas];
}

fn port(filter: *c.struct_pw_filter, pos: [*:0]const u8, monitor: bool) ?*anyopaque {
    var buf: [48]u8 = undefined;
    const prefix: []const u8 = if (monitor) "monitor" else "playback";
    const name = std.fmt.bufPrintSentinel(&buf, "{s}_{s}", .{ prefix, pos }, 0) catch return null;
    const props = pw.properties(&.{
        .{ c.PW_KEY_PORT_NAME, name.ptr },
        .{ c.PW_KEY_PORT_GROUP, "stream.0" },
        .{ c.PW_KEY_FORMAT_DSP, "32 bit float mono audio" },
        .{ c.PW_KEY_AUDIO_CHANNEL, pos },
        .{ c.PW_KEY_PORT_MONITOR, if (monitor) "true" else "false" },
    }) orelse return null;
    return c.pw_filter_add_port(filter, if (monitor) c.PW_DIRECTION_OUTPUT else c.PW_DIRECTION_INPUT, c.PW_FILTER_PORT_FLAG_MAP_BUFFERS, 0, props, null, 0);
}

const capture_events = c.struct_pw_filter_events{ .version = c.PW_VERSION_FILTER_EVENTS, .process = Equalizer.process, .param_changed = Equalizer.sinkParam };
const playback_events = c.struct_pw_stream_events{ .version = c.PW_VERSION_STREAM_EVENTS, .param_changed = Equalizer.formatChanged };

export fn tributary_eq_create(core: *c.struct_pw_core, input_name: [*:0]const u8, playback_name: [*:0]const u8, group: [*:0]const u8, target: [*:0]const u8, channels: u32, positions: [*]const [*:0]const u8, tap: *const anyopaque) ?*Equalizer {
    if (channels == 0 or channels > dsp.max_channels or channels > c.SPA_AUDIO_MAX_CHANNELS) return null;
    var info = pw.Format{ .format = c.SPA_AUDIO_FORMAT_F32P, .channels = channels };
    for (positions[0..channels], 0..) |pos, i| info.position[i] = c.spa_type_audio_channel_from_short_name(pos);
    const capture = c.pw_filter_new(core, input_name, pw.properties(&.{
        .{ c.PW_KEY_NODE_NAME, input_name },     .{ c.PW_KEY_NODE_DESCRIPTION, "Tributary Equalizer" },
        .{ c.PW_KEY_MEDIA_CLASS, "Audio/Sink" }, .{ c.PW_KEY_NODE_LINK_GROUP, group },
        .{ c.PW_KEY_NODE_GROUP, group },         .{ "filter.smart", "true" },
        .{ "filter.smart.target", target },      .{ c.PW_KEY_PRIORITY_SESSION, "0" },
    }) orelse return null) orelse return null;
    var keep = false;
    defer if (!keep) c.pw_filter_destroy(capture);
    const playback = c.pw_stream_new(core, playback_name, pw.properties(&.{
        .{ c.PW_KEY_NODE_NAME, playback_name }, .{ c.PW_KEY_NODE_DESCRIPTION, "Tributary Equalizer" },
        .{ c.PW_KEY_NODE_LINK_GROUP, group },   .{ c.PW_KEY_NODE_GROUP, group },
        .{ c.PW_KEY_NODE_PASSIVE, "true" },     .{ "node.dont-fallback", "true" },
        .{ "node.linger", "true" },
    }) orelse return null) orelse return null;
    defer if (!keep) c.pw_stream_destroy(playback);
    const eq = alloc.create(Equalizer) catch return null;
    eq.* = .{ .tap = tap, .positions = info.position, .capture = capture, .playback = playback, .processor = .{ .channels = channels, .left = @intFromBool(channels == 2 and info.position[1] == c.SPA_AUDIO_CHANNEL_FL) } };
    defer if (!keep) alloc.destroy(eq);
    for (positions[0..channels], 0..) |pos, i| {
        eq.inputs[i] = port(capture, pos, false) orelse return null;
        eq.monitors[i] = port(capture, pos, true) orelse return null;
    }
    c.pw_filter_add_listener(capture, &eq.capture_listener, &capture_events, eq);
    c.pw_stream_add_listener(playback, &eq.playback_listener, &playback_events, eq);
    keep = true;
    // The sink callback queues a complete block before triggering playback.
    // ASYNC lets it borrow the next buffer while the previous one is in use.
    const flags = c.PW_STREAM_FLAG_AUTOCONNECT | c.PW_STREAM_FLAG_MAP_BUFFERS | c.PW_STREAM_FLAG_RT_PROCESS |
        c.PW_STREAM_FLAG_TRIGGER | c.PW_STREAM_FLAG_ASYNC;
    if (!pw.connect(playback, c.PW_DIRECTION_OUTPUT, flags, &info) or
        !pw.connectFilter(capture, c.PW_FILTER_FLAG_RT_PROCESS, &info))
    {
        tributary_eq_destroy(eq);
        return null;
    }
    return eq;
}

export fn tributary_eq_destroy(eq: *Equalizer) void {
    c.pw_filter_destroy(eq.capture);
    c.pw_stream_destroy(eq.playback);
    eq.processor.deinit();
    if (eq.fir) |s| s.destroy();
    alloc.destroy(eq);
}

export fn tributary_eq_rate(eq: *const Equalizer) u32 {
    return eq.sample_rate;
}
export fn tributary_eq_limit(eq: *Equalizer, ceiling: f32) void {
    eq.ceiling.store(@bitCast(ceiling), .monotonic);
}

export fn tributary_eq_set(eq: *Equalizer, bands: [*]const Band, count: u32, design: u32, factor: u32, preamp_db: f64, auto_headroom: bool) void {
    if (count > dsp.max_bands or design > 6 or (factor != 1 and factor != 2 and factor != 4 and factor != 8)) return;
    for (bands[0..count]) |b| {
        if (b.channel > @backingInt(dsp.Channel.side) or (eq.processor.channels != 2 and (b.channel != 0 or b.range_db != 0))) return;
    }
    if (eq.compensation_db) |compensation| {
        if (preamp_db != eq.preamp_db and eq.sameCurve(bands[0..count], design, factor, auto_headroom)) {
            eq.preamp_db = preamp_db;
            eq.generation +%= 1;
            eq.processor.publishTrim(eq.gain(compensation), eq.generation);
            return;
        }
    }
    eq.count = count;
    eq.design = design;
    eq.oversampling = factor;
    eq.preamp_db = preamp_db;
    eq.auto_headroom = auto_headroom;
    @memcpy(eq.bands[0..count], bands[0..count]);
    eq.prepare();
}

export fn tributary_phase_plan(eq: *Equalizer, taps: ?[*]const [*]const f64, length: u32, paths: u32, hop: u32) ?*phase.Plan {
    if (length == 0) return phase.Plan.resample(eq.processor.channels, eq.oversampling) catch null;
    if (hop != phase.hop or !phase.validLength(length) or paths > 4) return null;
    if (eq.fir == null) eq.fir = phase.Stream.create(eq.processor.channels) catch return null;
    var rows: [4][]const f64 = undefined;
    for (0..paths) |i| rows[i] = (taps orelse return null)[i][0..length];
    return phase.Plan.fir(eq.fir.?, length, rows[0..paths]) catch null;
}

export fn tributary_eq_activity(eq: *const Equalizer, gains: [*]f32) u32 {
    if (eq.processor.activity_generation.load(.acquire) != eq.generation) return 0;
    var mask: u32 = 0;
    for (eq.bands[0..eq.count], 0..) |b, i| {
        if (b.range_db == 0 or b.index >= dsp.max_bands) continue;
        gains[b.index] = @bitCast(eq.processor.activity[i].load(.monotonic));
        if (gains[b.index] > 0) mask |= @as(u32, 1) << @intCast(b.index);
    }
    return mask;
}
