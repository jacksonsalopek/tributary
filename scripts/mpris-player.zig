//! Exercise a browser-style MPRIS parent with a separate audio subprocess.
const std = @import("std");
const c = @import("c");
const String = [*c]const u8;
const xml =
    "<node><interface name='org.mpris.MediaPlayer2.Player'>" ++
    "<method name='Pause'/><property name='CanControl' type='b' access='read'/>" ++
    "<property name='CanPause' type='b' access='read'/>" ++
    "<property name='PlaybackStatus' type='s' access='read'/></interface></node>";

var playback: *c.GSubprocess = undefined;
var paused = false;

fn pause(_: ?*c.GDBusConnection, _: String, _: String, _: String, method: String, _: ?*c.GVariant, request: ?*c.GDBusMethodInvocation, _: ?*anyopaque) callconv(.c) void {
    paused = true;
    c.g_subprocess_send_signal(playback, c.SIGSTOP);
    _ = c.puts(method);
    _ = c.fflush(c.stdout);
    c.g_dbus_method_invocation_return_value(request, null);
}

fn property(_: ?*c.GDBusConnection, _: String, _: String, _: String, name: String, _: [*c][*c]c.GError, _: ?*anyopaque) callconv(.c) ?*c.GVariant {
    if (std.mem.eql(u8, std.mem.span(name), "PlaybackStatus"))
        return c.g_variant_new_string(if (paused) "Paused" else "Playing");
    return c.g_variant_new_boolean(1);
}

fn stop(data: ?*anyopaque) callconv(.c) c_int {
    c.g_main_loop_quit(@ptrCast(data));
    return 0;
}

pub export fn main(argc: c_int, argv: [*]String) c_int {
    if (argc < 2) return 2;
    var err: [*c]c.GError = null;
    defer if (err != null) {
        std.debug.print("{s}\n", .{err.*.message});
        c.g_error_free(err);
    };
    const info = c.g_dbus_node_info_new_for_xml(xml, &err);
    if (info == null) return 1;
    defer c.g_dbus_node_info_unref(info);
    const bus = c.g_bus_get_sync(c.G_BUS_TYPE_SESSION, null, &err) orelse return 1;
    defer c.g_object_unref(bus);
    const actions = c.GDBusInterfaceVTable{ .method_call = pause, .get_property = property };
    const id = c.g_dbus_connection_register_object(bus, "/org/mpris/MediaPlayer2", info.*.interfaces[0], &actions, null, null, &err);
    if (id == 0) return 1;
    defer _ = c.g_dbus_connection_unregister_object(bus, id);
    const owner = c.g_bus_own_name_on_connection(bus, "org.mpris.MediaPlayer2.tributaryprobe", c.G_BUS_NAME_OWNER_FLAGS_NONE, null, null, null, null);
    defer c.g_bus_unown_name(owner);
    playback = c.g_subprocess_newv(argv + 1, c.G_SUBPROCESS_FLAGS_STDIN_INHERIT, &err) orelse return 1;
    defer c.g_object_unref(playback);
    const loop = c.g_main_loop_new(null, 0);
    defer c.g_main_loop_unref(loop);
    _ = c.g_unix_signal_add(c.SIGTERM, stop, loop);
    c.g_main_loop_run(loop);
    c.g_subprocess_force_exit(playback);
    _ = c.g_subprocess_wait(playback, null, null);
    return 0;
}
