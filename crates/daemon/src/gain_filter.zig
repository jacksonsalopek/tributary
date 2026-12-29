//! Linked 15 ms gain ramp for a route. Only requested crosses threads.
const std = @import("std");
const pw = @import("pw");
const c = pw.c;
const alloc = std.heap.c_allocator;
const max_channels = @import("dsp").max_channels;
const Route = struct {
    filter: *c.struct_pw_filter,
    listener: c.struct_spa_hook = .{},
    inputs: [max_channels]*anyopaque = undefined,
    outputs: [max_channels]*anyopaque = undefined,
    channels: usize,
    requested: std.atomic.Value(u32),
    gain: f32,
    target: f32,
    step: f32 = 0,
    remaining: u32 = 0,

    fn process(data: ?*anyopaque, position: [*c]c.struct_spa_io_position) callconv(.c) void {
        const self = pw.userdata(Route, data);
        if (position == null or position.*.clock.duration > std.math.maxInt(u32)) return;
        const frames: u32 = @intCast(position.*.clock.duration);
        const target: f32 = @bitCast(self.requested.load(.monotonic));
        if (target != self.target) {
            self.target = target;
            const clock = position.*.clock.rate;
            const rate = clock.denom / @max(clock.num, 1);
            self.remaining = if (rate > 1000) @intCast(@as(u64, rate) * 15 / 1000) else 1;
            self.step = (target - self.gain) / @as(f32, @floatFromInt(self.remaining));
        }
        const ramp = @min(self.remaining, frames);
        for (0..self.channels) |ch| {
            const source = c.pw_filter_get_dsp_buffer(self.inputs[ch], frames);
            const dest = c.pw_filter_get_dsp_buffer(self.outputs[ch], frames) orelse continue;
            const out = @as([*]align(1) f32, @ptrCast(dest))[0..frames];
            const input = @as([*]align(1) const f32, @ptrCast(source orelse {
                @memset(out, 0);
                continue;
            }))[0..frames];
            for (0..ramp) |i| out[i] = input[i] * (self.gain + self.step * @as(f32, @floatFromInt(i + 1)));
            for (ramp..frames) |i| out[i] = input[i] * target;
        }
        self.remaining -= ramp;
        self.gain = if (self.remaining == 0) target else self.gain + self.step * @as(f32, @floatFromInt(ramp));
    }

    fn port(self: *Route, direction: u32, position: [*:0]const u8) ?*anyopaque {
        var buf: [32]u8 = undefined;
        const prefix: []const u8 = if (direction == c.PW_DIRECTION_INPUT) "input" else "output";
        const name = std.fmt.bufPrintSentinel(&buf, "{s}_{s}", .{ prefix, position }, 0) catch return null;
        const props = pw.properties(&.{
            .{ c.PW_KEY_PORT_NAME, name.ptr },
            .{ c.PW_KEY_FORMAT_DSP, "32 bit float mono audio" },
            .{ c.PW_KEY_AUDIO_CHANNEL, position },
        }) orelse return null;
        return c.pw_filter_add_port(self.filter, direction, c.PW_FILTER_PORT_FLAG_MAP_BUFFERS, 0, props, null, 0);
    }
};
const events = c.struct_pw_filter_events{ .version = c.PW_VERSION_FILTER_EVENTS, .process = Route.process };

export fn tributary_gain_create(core: *c.struct_pw_core, name: [*:0]const u8, channels: u32, gain: f32) ?*Route {
    if (channels == 0 or channels > max_channels) return null;
    const route = alloc.create(Route) catch return null;
    var keep = false;
    defer if (!keep) alloc.destroy(route);
    const props = pw.properties(&.{
        .{ c.PW_KEY_NODE_NAME, name },      .{ c.PW_KEY_MEDIA_CLASS, "DSP/Audio" },
        .{ c.PW_KEY_MEDIA_TYPE, "Audio" },  .{ c.PW_KEY_NODE_AUTOCONNECT, "false" },
        .{ c.PW_KEY_NODE_PASSIVE, "true" },
    }) orelse return null;
    const filter = c.pw_filter_new(core, name, props) orelse return null;
    defer if (!keep) c.pw_filter_destroy(filter);
    route.* = .{ .filter = filter, .channels = channels, .gain = gain, .target = gain, .requested = .init(@bitCast(gain)) };
    c.pw_filter_add_listener(filter, &route.listener, &events, route);
    for (0..channels) |i| {
        var buf: [12]u8 = undefined;
        const label: [*:0]const u8 = if (channels == 2) (if (i == 0) "FL" else "FR") else (std.fmt.bufPrintSentinel(&buf, "AUX{d}", .{i}, 0) catch return null).ptr;
        route.inputs[i] = route.port(c.PW_DIRECTION_INPUT, label) orelse return null;
        route.outputs[i] = route.port(c.PW_DIRECTION_OUTPUT, label) orelse return null;
    }
    if (c.pw_filter_connect(filter, c.PW_FILTER_FLAG_RT_PROCESS, null, 0) < 0) return null;
    keep = true;
    return route;
}

export fn tributary_gain_set(route: *Route, gain: f32) void {
    route.requested.store(@bitCast(gain), .monotonic);
}

export fn tributary_gain_destroy(route: *Route) void {
    c.pw_filter_destroy(route.filter);
    alloc.destroy(route);
}
