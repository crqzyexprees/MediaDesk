// The GTK 3 Rust bindings omit WebKitUserContentFilterStore and its boxed filter.
#include <webkit2/webkit2.h>

typedef struct {
    GMainLoop *loop;
    WebKitUserContentFilter *filter;
    GError *error;
} Compile;

static void compiled(GObject *store, GAsyncResult *result, gpointer data) {
    Compile *state = data;
    state->filter = webkit_user_content_filter_store_save_finish(
        WEBKIT_USER_CONTENT_FILTER_STORE(store), result, &state->error);
    g_main_loop_quit(state->loop);
}

WebKitUserContentFilter *mediadesk_compile(const char *directory, const char *id,
                                           const unsigned char *json,
                                           size_t length, GError **error) {
    g_autoptr(WebKitUserContentFilterStore) store = webkit_user_content_filter_store_new(directory);
    g_autoptr(GBytes) source = g_bytes_new(json, length);
    Compile state = { .loop = g_main_loop_new(NULL, FALSE) };
    webkit_user_content_filter_store_save(store, id, source, NULL, compiled, &state);
    g_main_loop_run(state.loop);
    g_main_loop_unref(state.loop);
    if (state.error) g_propagate_error(error, state.error);
    return state.filter;
}
