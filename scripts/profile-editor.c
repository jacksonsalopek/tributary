// Measure X11 presentations during a real EQ edit. Run via check-eq-editor.py.
#define _POSIX_C_SOURCE 200809L
#include <X11/Xlib.h>
#include <X11/extensions/XTest.h>
#include <X11/extensions/Xdamage.h>
#include <X11/extensions/Xpresent.h>
#include <math.h>
#include <stdint.h>
#include <stdio.h>
#include <stdlib.h>
#include <time.h>

static double now(void) {
    struct timespec ts;
    clock_gettime(CLOCK_MONOTONIC, &ts);
    return ts.tv_sec + ts.tv_nsec * 1e-9;
}

int main(int argc, char **argv) {
    if (argc != 4) return 2;
    Display *display = XOpenDisplay(NULL);
    int extension, event_base, error_base;
    if (!display || !XPresentQueryExtension(display, &extension, &event_base, &error_base)) {
        fputs("X11 Present is unavailable\n", stderr);
        return 1;
    }
    Window window = strtoul(argv[1], NULL, 0), child;
    int screen = DefaultScreen(display), x, y;
    if (!XTranslateCoordinates(display, window, RootWindow(display, screen),
                               atoi(argv[2]), atoi(argv[3]), &x, &y, &child)) return 1;
    int damage_event;
    if (!XDamageQueryExtension(display, &damage_event, &error_base)) return 1;
    Damage damage = XDamageCreate(display, window, XDamageReportNonEmpty);
    XPresentSelectInput(display, window, PresentCompleteNotifyMask);
    XTestFakeMotionEvent(display, screen, x, y, CurrentTime);
    XTestFakeButtonEvent(display, 1, True, CurrentTime);
    XSync(display, False);

    // Request motion at ~125 Hz. The 0.5 s warm-up excludes startup frames.
    const double start = now();
    for (;;) {
        const double t = now() - start;
        if (t >= 3.5) break;
        XTestFakeMotionEvent(display, screen, x + lround(55. * sin(3. * t)),
                             y + lround(16. * sin(5. * t)), CurrentTime);
        XFlush(display);
        while (XPending(display)) {
            XEvent event;
            XNextEvent(display, &event);
            if (event.type == damage_event + XDamageNotify) {
                XDamageNotifyEvent *update = (XDamageNotifyEvent *)&event;
                if (t >= 0.5)
                    printf("damage %llu\n", (unsigned long long)update->timestamp * 1000);
                XDamageSubtract(display, damage, None, None);
                continue;
            }
            if (event.type != GenericEvent || event.xcookie.extension != extension ||
                !XGetEventData(display, &event.xcookie)) continue;
            if (event.xcookie.evtype == PresentCompleteNotify && t >= 0.5) {
                XPresentCompleteNotifyEvent *present = event.xcookie.data;
                if (present->window == window && present->kind == PresentCompleteKindPixmap &&
                    present->mode != PresentCompleteModeSkip)
                    printf("present %llu\n", (unsigned long long)present->ust);
            }
            XFreeEventData(display, &event.xcookie);
        }
        nanosleep(&(struct timespec){ .tv_nsec = 8000000 }, NULL);
    }
    XTestFakeButtonEvent(display, 1, False, CurrentTime);
    XSync(display, False);
    XCloseDisplay(display);
    return 0;
}
