//! Measure X11 presentations during a real EQ drag in the private test display.
const std = @import("std");
const c = @import("c");
extern fn printf(fmt: [*:0]const u8, ...) c_int;

fn now() f64 {
    var ts: std.c.timespec = undefined;
    if (std.c.clock_gettime(.MONOTONIC, &ts) != 0) @panic("clock unavailable");
    return @as(f64, @floatFromInt(ts.sec)) + @as(f64, @floatFromInt(ts.nsec)) * 1e-9;
}

pub export fn main(argc: c_int, argv: [*][*:0]const u8) c_int {
    if (argc != 4) return 2;
    const window = std.fmt.parseInt(c.Window, std.mem.span(argv[1]), 0) catch return 2;
    const dx = std.fmt.parseInt(c_int, std.mem.span(argv[2]), 10) catch return 2;
    const dy = std.fmt.parseInt(c_int, std.mem.span(argv[3]), 10) catch return 2;
    const display = c.XOpenDisplay(null) orelse return 1;
    defer _ = c.XCloseDisplay(display);
    var extension: c_int = undefined;
    var event_base: c_int = undefined;
    var error_base: c_int = undefined;
    if (c.XPresentQueryExtension(display, &extension, &event_base, &error_base) == 0) {
        std.debug.print("X11 Present is unavailable\n", .{});
        return 1;
    }
    const screen = c.XDefaultScreen(display);
    var x: c_int = undefined;
    var y: c_int = undefined;
    var child: c.Window = undefined;
    if (c.XTranslateCoordinates(display, window, c.XRootWindow(display, screen), dx, dy, &x, &y, &child) == 0) return 1;
    var damage_event: c_int = undefined;
    if (c.XDamageQueryExtension(display, &damage_event, &error_base) == 0) return 1;
    const damage = c.XDamageCreate(display, window, c.XDamageReportNonEmpty);
    defer c.XDamageDestroy(display, damage);
    _ = c.XPresentSelectInput(display, window, c.PresentCompleteNotifyMask);
    _ = c.XTestFakeMotionEvent(display, screen, x, y, 0);
    _ = c.XTestFakeButtonEvent(display, 1, 1, 0);
    _ = c.XSync(display, 0);
    defer {
        _ = c.XTestFakeButtonEvent(display, 1, 0, 0);
        _ = c.XSync(display, 0);
    }

    // Request motion at ~125 Hz and discard the initial half second.
    const start = now();
    while (true) {
        const t = now() - start;
        if (t >= 3.5) break;
        const mx = x + @as(c_int, @intFromFloat(@round(55 * @sin(3 * t))));
        const my = y + @as(c_int, @intFromFloat(@round(16 * @sin(5 * t))));
        _ = c.XTestFakeMotionEvent(display, screen, mx, my, 0);
        _ = c.XFlush(display);
        while (c.XPending(display) != 0) {
            var event: c.XEvent = undefined;
            _ = c.XNextEvent(display, &event);
            if (event.type == damage_event + c.XDamageNotify) {
                const update: *const c.XDamageNotifyEvent = @ptrCast(&event);
                if (t >= 0.5) _ = printf("damage %llu\n", @as(c_ulonglong, update.timestamp) * 1000);
                c.XDamageSubtract(display, damage, 0, 0);
                continue;
            }
            if (event.type != c.GenericEvent or event.xcookie.extension != extension or c.XGetEventData(display, &event.xcookie) == 0) continue;
            defer c.XFreeEventData(display, &event.xcookie);
            if (event.xcookie.evtype == c.PresentCompleteNotify and t >= 0.5) {
                const present: *const c.XPresentCompleteNotifyEvent = @ptrCast(@alignCast(event.xcookie.data orelse continue));
                if (present.window == window and present.kind == c.PresentCompleteKindPixmap and present.mode != c.PresentCompleteModeSkip)
                    _ = printf("present %llu\n", @as(c_ulonglong, present.ust));
            }
        }
        _ = std.c.nanosleep(&.{ .sec = 0, .nsec = 8000000 }, null);
    }
    return 0;
}
