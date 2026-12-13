/* A real playback process with an MPRIS parent, like a browser audio subprocess.
 * Log Pause requests and suspend playback so the test can detect the interruption. */
#include <gio/gio.h>
#include <glib-unix.h>
#include <signal.h>
#include <stdio.h>

static GSubprocess *playback;
static gboolean paused;
static const gchar xml[] =
    "<node><interface name='org.mpris.MediaPlayer2.Player'>"
    "<method name='Pause'/><property name='CanControl' type='b' access='read'/>"
    "<property name='CanPause' type='b' access='read'/>"
    "<property name='PlaybackStatus' type='s' access='read'/></interface></node>";

static void method_call(GDBusConnection *bus, const gchar *sender, const gchar *path,
                        const gchar *iface, const gchar *method, GVariant *args,
                        GDBusMethodInvocation *request, gpointer data) {
    paused = TRUE;
    g_subprocess_send_signal(playback, SIGSTOP);
    puts(method);
    fflush(stdout);
    g_dbus_method_invocation_return_value(request, NULL);
}

static GVariant *property(GDBusConnection *bus, const gchar *sender, const gchar *path,
                          const gchar *iface, const gchar *name, GError **error, gpointer data) {
    if (g_str_equal(name, "PlaybackStatus"))
        return g_variant_new_string(paused ? "Paused" : "Playing");
    return g_variant_new_boolean(TRUE);
}

static gboolean stop(gpointer loop) {
    g_main_loop_quit(loop);
    return G_SOURCE_REMOVE;
}

int main(int argc, char **argv) {
    if (argc < 2) return 2;
    g_autoptr(GError) error = NULL;
    g_autoptr(GDBusNodeInfo) info = g_dbus_node_info_new_for_xml(xml, &error);
    g_autoptr(GDBusConnection) bus = g_bus_get_sync(G_BUS_TYPE_SESSION, NULL, &error);
    if (!bus) g_error("%s", error->message);
    const GDBusInterfaceVTable actions = { .method_call = method_call, .get_property = property };
    if (!g_dbus_connection_register_object(bus, "/org/mpris/MediaPlayer2", info->interfaces[0],
                                           &actions, NULL, NULL, &error))
        g_error("%s", error->message);
    guint owner = g_bus_own_name_on_connection(bus, "org.mpris.MediaPlayer2.tributaryprobe",
                                               G_BUS_NAME_OWNER_FLAGS_NONE, NULL, NULL, NULL, NULL);
    playback = g_subprocess_newv((const gchar *const *)(argv + 1),
                                 G_SUBPROCESS_FLAGS_STDIN_INHERIT, &error);
    if (!playback) g_error("%s", error->message);
    g_autoptr(GMainLoop) loop = g_main_loop_new(NULL, FALSE);
    g_unix_signal_add(SIGTERM, stop, loop);
    g_main_loop_run(loop);
    g_subprocess_force_exit(playback);
    g_subprocess_wait(playback, NULL, NULL);
    g_object_unref(playback);
    g_bus_unown_name(owner);
    return 0;
}
