//! Generated declarations come from the installed headers. Use the typed
//! SPA functions because the C convenience macros rely on C variadic inlines.
const std = @import("std");
pub const c = @import("c");
pub const Format = c.struct_spa_audio_info_raw;
const Pod = c.struct_spa_pod;
const Stream = c.struct_pw_stream;

pub fn userdata(comptime T: type, data: ?*anyopaque) *T {
    // Callers register the owner as listener data, and stop the stream
    // before releasing it.
    return @ptrCast(@alignCast(data.?));
}

pub fn properties(pairs: []const [2][*:0]const u8) ?*c.struct_pw_properties {
    const props = c.pw_properties_new(null);
    if (props == null) return null;
    for (pairs) |item| {
        if (c.pw_properties_set(props, item[0], item[1]) < 0) {
            c.pw_properties_free(props);
            return null;
        }
    }
    return props;
}

const Builder = struct {
    bytes: [1024]u8 align(8) = undefined,
    b: c.struct_spa_pod_builder = .{},
    frame: c.struct_spa_pod_frame = .{},

    fn start(self: *Builder, kind: u32, id: u32) void {
        c.spa_pod_builder_init(&self.b, &self.bytes, self.bytes.len);
        _ = c.spa_pod_builder_push_object(&self.b, &self.frame, kind, id);
    }
    fn idProp(self: *Builder, key: u32, value: u32) void {
        _ = c.spa_pod_builder_prop(&self.b, key, 0);
        _ = c.spa_pod_builder_id(&self.b, value);
    }
    fn intProp(self: *Builder, key: u32, value: u32) void {
        _ = c.spa_pod_builder_prop(&self.b, key, 0);
        _ = c.spa_pod_builder_int(&self.b, @intCast(value));
    }
    fn finish(self: *Builder) ?*const Pod {
        return @ptrCast(@alignCast(c.spa_pod_builder_pop(&self.b, &self.frame)));
    }
};

fn audioFormat(builder: *Builder, info: *const Format) ?*const Pod {
    if (info.channels == 0 or info.channels > info.position.len) return null;
    builder.start(c.SPA_TYPE_OBJECT_Format, c.SPA_PARAM_EnumFormat);
    builder.idProp(c.SPA_FORMAT_mediaType, c.SPA_MEDIA_TYPE_audio);
    builder.idProp(c.SPA_FORMAT_mediaSubtype, c.SPA_MEDIA_SUBTYPE_raw);
    builder.idProp(c.SPA_FORMAT_AUDIO_format, info.format);
    if (info.rate != 0) builder.intProp(c.SPA_FORMAT_AUDIO_rate, info.rate);
    builder.intProp(c.SPA_FORMAT_AUDIO_channels, info.channels);
    _ = c.spa_pod_builder_prop(&builder.b, c.SPA_FORMAT_AUDIO_position, 0);
    _ = c.spa_pod_builder_array(&builder.b, @sizeOf(u32), c.SPA_TYPE_Id, info.channels, &info.position);
    return builder.finish();
}

fn channelMap(builder: *Builder, positions: []const u32) ?*const Pod {
    builder.start(c.SPA_TYPE_OBJECT_Props, c.SPA_PARAM_Props);
    _ = c.spa_pod_builder_prop(&builder.b, c.SPA_PROP_channelMap, 0);
    _ = c.spa_pod_builder_array(&builder.b, @sizeOf(u32), c.SPA_TYPE_Id, @intCast(positions.len), positions.ptr);
    return builder.finish();
}

// A sink with existing ports acknowledges its layout by republishing the
// channel map. WirePlumber can then link it without recreating the ports.
pub fn notifyPortsConfigured(filter: *c.struct_pw_filter, positions: []const u32) void {
    var builder: Builder = .{};
    var param: [*c]const Pod = channelMap(&builder, positions) orelse return;
    _ = c.pw_filter_update_params(filter, null, &param, 1);
}

pub fn connectFilter(filter: *c.struct_pw_filter, flags: u32, info: *const Format) bool {
    var builder: Builder = .{};
    var props: Builder = .{};
    var desc: Builder = .{};
    desc.start(c.SPA_TYPE_OBJECT_PropInfo, c.SPA_PARAM_PropInfo);
    desc.idProp(c.SPA_PROP_INFO_id, c.SPA_PROP_channelMap);
    desc.idProp(c.SPA_PROP_INFO_container, c.SPA_TYPE_Array);
    desc.idProp(c.SPA_PROP_INFO_type, c.SPA_AUDIO_CHANNEL_UNKNOWN);
    var params = [_][*c]const Pod{
        audioFormat(&builder, info) orelse return false,
        desc.finish() orelse return false,
        channelMap(&props, info.position[0..info.channels]) orelse return false,
    };
    return c.pw_filter_connect(filter, flags, &params, params.len) >= 0;
}

pub fn connect(stream: *Stream, direction: u32, flags: u32, info: *const Format) bool {
    var builder: Builder = .{};
    var param: [*c]const Pod = audioFormat(&builder, info) orelse return false;
    return c.pw_stream_connect(stream, direction, c.PW_ID_ANY, flags, &param, 1) >= 0;
}

pub fn latency(stream: *Stream, frames: u32) bool {
    var builder: Builder = .{};
    builder.start(c.SPA_TYPE_OBJECT_ParamProcessLatency, c.SPA_PARAM_ProcessLatency);
    _ = c.spa_pod_builder_prop(&builder.b, c.SPA_PARAM_PROCESS_LATENCY_quantum, 0);
    _ = c.spa_pod_builder_float(&builder.b, 0);
    builder.intProp(c.SPA_PARAM_PROCESS_LATENCY_rate, frames);
    _ = c.spa_pod_builder_prop(&builder.b, c.SPA_PARAM_PROCESS_LATENCY_ns, 0);
    _ = c.spa_pod_builder_long(&builder.b, 0);
    var param: [*c]const Pod = builder.finish() orelse return false;
    return c.pw_stream_update_params(stream, &param, 1) >= 0;
}

pub fn requestHeader(stream: *Stream) void {
    var builder: Builder = .{};
    builder.start(c.SPA_TYPE_OBJECT_ParamMeta, c.SPA_PARAM_Meta);
    builder.idProp(c.SPA_PARAM_META_type, c.SPA_META_Header);
    builder.intProp(c.SPA_PARAM_META_size, @sizeOf(c.struct_spa_meta_header));
    var param: [*c]const Pod = builder.finish() orelse return;
    _ = c.pw_stream_update_params(stream, &param, 1);
}

fn property(pod: *const Pod, key: u32) ?*const Pod {
    const prop = c.spa_pod_find_prop(pod, null, key);
    if (prop == null) return null;
    // PipeWire can fix a choice in place, retaining the original
    // alternatives after the selected value. Only consume fixed choices.
    const v = &prop.*.value;
    if (v.type != c.SPA_TYPE_Choice) return v;
    const header = @sizeOf(c.struct_spa_pod_choice_body);
    if (v.size < header) return null;
    const choice: *const c.struct_spa_pod_choice = @ptrCast(v);
    if (choice.body.type != c.SPA_CHOICE_None or choice.body.child.size > v.size - header) return null;
    return &choice.body.child;
}

// A fixed, negotiated format contains scalar properties and an optional
// array of channel IDs. Check the SPA type and payload before reading either.
fn scalar(pod: *const Pod, key: u32, kind: u32) ?u32 {
    const v = property(pod, key) orelse return null;
    if (v.type != kind or v.size != @sizeOf(u32)) return null;
    const bytes: [*]const u8 = @ptrCast(v);
    return std.mem.bytesToValue(u32, bytes[@sizeOf(Pod)..][0..4]);
}

pub fn parse(pod: *const Pod) ?Format {
    if (!c.spa_pod_is_object_type(pod, c.SPA_TYPE_OBJECT_Format)) return null;
    var info = Format{
        .format = scalar(pod, c.SPA_FORMAT_AUDIO_format, c.SPA_TYPE_Id) orelse return null,
        .rate = scalar(pod, c.SPA_FORMAT_AUDIO_rate, c.SPA_TYPE_Int) orelse return null,
        .channels = scalar(pod, c.SPA_FORMAT_AUDIO_channels, c.SPA_TYPE_Int) orelse return null,
    };
    if (info.rate == 0 or info.rate > std.math.maxInt(i32) or info.channels == 0 or info.channels > info.position.len) return null;
    if (property(pod, c.SPA_FORMAT_AUDIO_position)) |pos| {
        const dest = std.mem.sliceAsBytes(info.position[0..info.channels]);
        if (pos.type != c.SPA_TYPE_Array or pos.size != @sizeOf(Pod) + dest.len) return null;
        const array: *const c.struct_spa_pod_array = @ptrCast(pos);
        if (array.body.child.size != @sizeOf(u32) or array.body.child.type != c.SPA_TYPE_Id) return null;
        const bytes: [*]const u8 = @ptrCast(pos);
        @memcpy(dest, bytes[@sizeOf(c.struct_spa_pod_array)..][0..dest.len]);
    }
    return info;
}
