//! PipeWire delivers process, state and format events serially on the
//! private thread loop. Only the Rust consumer analyzes captured audio.
const std = @import("std");
const pw = @import("pw");
const c = pw.c;
pub const panic = std.debug.no_panic;
const alloc = std.heap.c_allocator;
const Atomic = std.atomic.Value;
const slots = 16;
const frames_per_slot = 8192;
const Slot = struct { pcm: []f32, rate: u32, epoch: u32 };

const Monitor = struct {
    loop: *c.struct_pw_thread_loop,
    stream: ?*c.struct_pw_stream = null,
    started: bool = false,
    requested: pw.Format = .{ .format = c.SPA_AUDIO_FORMAT_F32 },
    rate: u32 = 0,
    epoch: u32 = 0,
    next_tick: u64 = 0,
    storage: []f32 = &.{},
    queue: [slots]Slot = undefined,
    read: Atomic(u32) = .init(0),
    written: Atomic(u32) = .init(0),
    failure: Atomic(i32) = .init(0),
    preview: []const f32 = &.{},
    drained: Atomic(bool) = .init(false),

    fn create(name: [*:0]const u8) ?*Monitor {
        c.pw_init(null, null);
        const loop = c.pw_thread_loop_new(name, null) orelse return null;
        const m = alloc.create(Monitor) catch {
            c.pw_thread_loop_destroy(loop);
            return null;
        };
        m.* = .{ .loop = loop };
        return m;
    }

    fn start(m: *Monitor, name: [*:0]const u8, props: *c.struct_pw_properties, events: *const c.struct_pw_stream_events, direction: u32, pinned: bool) bool {
        const stream = c.pw_stream_new_simple(c.pw_thread_loop_get_loop(m.loop), name, props, events, m) orelse return false;
        m.stream = stream;
        var flags: u32 = c.PW_STREAM_FLAG_AUTOCONNECT | c.PW_STREAM_FLAG_MAP_BUFFERS;
        if (pinned) flags |= c.PW_STREAM_FLAG_DONT_RECONNECT;
        if (!pw.connect(stream, direction, flags, &m.requested) or c.pw_thread_loop_start(m.loop) < 0) return false;
        m.started = true;
        return true;
    }

    fn gap(m: *Monitor) void {
        m.epoch +%= 1;
        m.next_tick = 0;
    }

    fn state(data: ?*anyopaque, old: c_int, now: c_int, _: [*c]const u8) callconv(.c) void {
        const m = pw.userdata(Monitor, data);
        if (now == c.PW_STREAM_STATE_ERROR or (now == c.PW_STREAM_STATE_UNCONNECTED and old != now))
            m.failure.store(-c.ENODEV, .release);
        if (old == c.PW_STREAM_STATE_STREAMING and now != old) m.gap();
    }

    fn format(data: ?*anyopaque, id: u32, param: [*c]const c.struct_spa_pod) callconv(.c) void {
        if (id != c.SPA_PARAM_Format) return;
        const m = pw.userdata(Monitor, data);
        m.gap();
        m.rate = 0;
        if (param == null) return;
        const info = pw.parse(param) orelse return m.failure.store(-c.ENOTSUP, .release);
        if (info.format != c.SPA_AUDIO_FORMAT_F32 or info.rate < 44100 or info.rate > 192000 or
            info.channels != m.requested.channels or !std.mem.eql(u32, info.position[0..info.channels], m.requested.position[0..info.channels]))
            return m.failure.store(-c.ENOTSUP, .release);
        m.rate = info.rate;
        pw.requestHeader(m.stream.?);
    }

    fn capture(data: ?*anyopaque) callconv(.c) void {
        const m = pw.userdata(Monitor, data);
        const b = c.pw_stream_dequeue_buffer(m.stream);
        if (b == null) return;
        defer _ = c.pw_stream_queue_buffer(m.stream, b);
        const d = plane(b) orelse return m.gap();
        var time: c.struct_pw_time = .{};
        if (m.rate == 0 or c.pw_stream_get_time_n(m.stream, &time, @sizeOf(c.struct_pw_time)) < 0) return m.gap();
        // A resampled monitor cannot report the output's native true peak.
        if (time.rate.num != 1 or time.rate.denom != m.rate) return m.failure.store(-c.ERANGE, .release);

        const Header = c.struct_spa_meta_header;
        const h: ?*align(1) const Header = @ptrCast(c.spa_buffer_find_meta_data(b.*.buffer, c.SPA_META_Header, @sizeOf(Header)));
        const meta = if (h) |header| header.flags else 0;
        const chunk = d.chunk.*;
        const width = @sizeOf(f32) * m.requested.channels;
        if (meta & c.SPA_META_HEADER_FLAG_CORRUPTED != 0 or chunk.flags & c.SPA_CHUNK_FLAG_CORRUPTED != 0 or
            chunk.size == 0 or chunk.offset > d.maxsize or chunk.size > d.maxsize - chunk.offset or
            chunk.size % width != 0 or chunk.size / width > frames_per_slot or
            (chunk.stride > 0 and chunk.stride != width)) return m.gap();
        const w = m.written.load(.monotonic);
        if (w -% m.read.load(.acquire) >= slots) return m.gap();
        if ((m.next_tick != 0 and time.ticks != m.next_tick) or meta & c.SPA_META_HEADER_FLAG_DISCONT != 0) m.gap();
        m.next_tick = time.ticks +% (chunk.size / width);

        const index = w % slots;
        const offset = index * frames_per_slot * m.requested.channels;
        const out = m.storage[offset..][0 .. chunk.size / @sizeOf(f32)];
        if (chunk.flags & c.SPA_CHUNK_FLAG_EMPTY != 0 or meta & c.SPA_META_HEADER_FLAG_GAP != 0) {
            @memset(out, 0);
        } else {
            const bytes: [*]const u8 = @ptrCast(d.data.?);
            @memcpy(std.mem.sliceAsBytes(out), bytes[chunk.offset..][0..chunk.size]);
        }
        m.queue[index] = .{ .pcm = out, .rate = m.rate, .epoch = m.epoch };
        m.written.store(w +% 1, .release);
    }

    fn play(data: ?*anyopaque) callconv(.c) void {
        const m = pw.userdata(Monitor, data);
        if (m.preview.len == 0) return;
        const b = c.pw_stream_dequeue_buffer(m.stream);
        if (b == null) return;
        const stride = 2 * @sizeOf(f32);
        const d = plane(b);
        if (d == null or d.?.maxsize < stride) {
            _ = c.pw_stream_return_buffer(m.stream, b);
            return m.failure.store(-c.EIO, .release);
        }
        var frames: u32 = @intCast(@min(m.preview.len / 2, d.?.maxsize / stride));
        if (b.*.requested != 0 and b.*.requested < frames) frames = @intCast(b.*.requested);
        const dest: [*]u8 = @ptrCast(d.?.data.?);
        @memcpy(dest[0 .. frames * stride], std.mem.sliceAsBytes(m.preview[0 .. frames * 2]));
        d.?.chunk.* = .{ .stride = stride, .size = frames * stride };
        b.*.size = frames;
        m.preview = m.preview[frames * 2 ..];
        if (c.pw_stream_queue_buffer(m.stream, b) < 0 or (m.preview.len == 0 and c.pw_stream_flush(m.stream, true) < 0))
            m.failure.store(-c.EIO, .release);
    }

    fn done(data: ?*anyopaque) callconv(.c) void {
        pw.userdata(Monitor, data).drained.store(true, .release);
    }
};

fn plane(b: *c.struct_pw_buffer) ?*c.struct_spa_data {
    const buf = b.buffer;
    if (buf == null or buf.*.n_datas != 1 or buf.*.datas == null) return null;
    const d = &buf.*.datas[0];
    if (d.chunk == null or d.data == null) return null;
    return d;
}

const recording = c.struct_pw_stream_events{ .version = c.PW_VERSION_STREAM_EVENTS, .state_changed = Monitor.state, .param_changed = Monitor.format, .process = Monitor.capture };
const playback = c.struct_pw_stream_events{ .version = c.PW_VERSION_STREAM_EVENTS, .state_changed = Monitor.state, .process = Monitor.play, .drained = Monitor.done };

export fn monitor_close(m: *Monitor) void {
    if (m.started) c.pw_thread_loop_stop(m.loop);
    if (m.stream) |stream| c.pw_stream_destroy(stream);
    c.pw_thread_loop_destroy(m.loop);
    alloc.free(m.storage);
    alloc.destroy(m);
}

export fn monitor_open(target: [*:0]const u8, labels: [*]const [*:0]const u8, n: u32, passive: bool, input: bool) ?*Monitor {
    if (n == 0 or n > 8) return null;
    const m = Monitor.create("tributary-monitor") orelse return null;
    defer if (!m.started) monitor_close(m);
    m.storage = alloc.alloc(f32, slots * frames_per_slot * n) catch return null;
    m.requested.channels = n;
    for (labels[0..n], 0..) |label, i| m.requested.position[i] = c.spa_type_audio_channel_from_short_name(label);
    const props = pw.properties(&.{
        .{ c.PW_KEY_TARGET_OBJECT, target },                                                                                                          .{ c.PW_KEY_MEDIA_TYPE, "Audio" },
        .{ c.PW_KEY_NODE_NAME, if (input) "tributary.microphone-test" else if (passive) "tributary.meter.analyzer" else "tributary.meter.loudness" }, .{ c.PW_KEY_MEDIA_CATEGORY, "Capture" },
        .{ c.PW_KEY_STREAM_CAPTURE_SINK, if (input) "false" else "true" },                                                                            .{ c.PW_KEY_NODE_PASSIVE, if (passive) "true" else "false" },
        .{ c.PW_KEY_STREAM_DONT_REMIX, "true" },                                                                                                      .{ c.PW_KEY_NODE_DONT_RECONNECT, "true" },
        .{ "node.dont-fallback", "true" },                                                                                                            .{ "node.dont-move", "true" },
    }) orelse return null;
    const name = if (input) "Tributary microphone test" else if (passive) "Tributary analyzer" else "Tributary loudness";
    return if (m.start(name, props, &recording, c.PW_DIRECTION_INPUT, true)) m else null;
}

// The returned slice is borrowed until the consumer releases this slot.
export fn monitor_read(m: *Monitor, pcm: *[*]const f32, rate: *u32, epoch: *u32) c_int {
    const failure = m.failure.load(.acquire);
    if (failure != 0) return failure;
    const r = m.read.load(.monotonic);
    if (r == m.written.load(.acquire)) return 0;
    const block = m.queue[r % slots];
    pcm.* = block.pcm.ptr;
    rate.* = block.rate;
    epoch.* = block.epoch;
    return @intCast(block.pcm.len);
}

export fn monitor_release(m: *Monitor) void {
    _ = m.read.fetchAdd(1, .release);
}

// Rust keeps this stereo clip alive until monitor_close stops the loop.
// Only alert previews follow default notification routing.
export fn preview_open(target: ?[*:0]const u8, pcm: [*]const f32, frames: u32, rate: u32) ?*Monitor {
    if (frames == 0 or rate < 8000 or rate > 192000 or frames > std.math.maxInt(usize) / 2) return null;
    const m = Monitor.create("tributary-preview") orelse return null;
    defer if (!m.started) monitor_close(m);
    m.preview = pcm[0 .. @as(usize, frames) * 2];
    m.requested.rate = rate;
    m.requested.channels = 2;
    m.requested.position[0] = c.SPA_AUDIO_CHANNEL_FL;
    m.requested.position[1] = c.SPA_AUDIO_CHANNEL_FR;
    const props = if (target) |id| pw.properties(&.{
        .{ c.PW_KEY_TARGET_OBJECT, id },                         .{ c.PW_KEY_MEDIA_TYPE, "Audio" },
        .{ c.PW_KEY_NODE_NAME, "tributary.microphone-preview" }, .{ c.PW_KEY_MEDIA_CATEGORY, "Playback" },
        .{ c.PW_KEY_NODE_DONT_RECONNECT, "true" },               .{ "node.dont-fallback", "true" },
        .{ "node.dont-move", "true" },
    }) else pw.properties(&.{
        .{ c.PW_KEY_MEDIA_TYPE, "Audio" },                  .{ c.PW_KEY_MEDIA_CATEGORY, "Playback" },
        .{ c.PW_KEY_NODE_NAME, "tributary-alert-preview" }, .{ c.PW_KEY_MEDIA_ROLE, "Notification" },
        .{ c.PW_KEY_MEDIA_NAME, "Alert preview" },
    });
    const name = if (target != null) "Tributary microphone preview" else "Tributary alert preview";
    return if (m.start(name, props orelse return null, &playback, c.PW_DIRECTION_OUTPUT, target != null)) m else null;
}

export fn preview_status(m: *Monitor) c_int {
    return if (m.drained.load(.acquire)) 1 else m.failure.load(.acquire);
}
