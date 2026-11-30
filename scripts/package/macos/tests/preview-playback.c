// No development headers required: exercise the actual packaged GTK/GLib ABI.
#include <stdint.h>
#include <stdio.h>
#include <unistd.h>
#include <time.h>
extern void gtk_init(void);
extern void *gtk_window_new(void);
extern void gtk_window_set_title(void *, const char *);
extern void gtk_window_set_default_size(void *, int, int);
extern void gtk_window_set_child(void *, void *);
extern void gtk_window_present(void *);
extern void gtk_window_destroy(void *);
extern void *gtk_picture_new_for_paintable(void *);
extern void *gtk_media_file_new_for_filename(const char *);
extern int gtk_media_stream_is_prepared(void *);
extern int gtk_media_stream_has_video(void *);
extern int gtk_media_stream_has_audio(void *);
extern const void *gtk_media_stream_get_error(void *);
extern int64_t gtk_media_stream_get_timestamp(void *);
extern void gtk_media_stream_play(void *);
extern void gtk_media_stream_pause(void *);
extern void gtk_media_stream_seek(void *, int64_t);
extern void gtk_media_file_clear(void *);
extern int g_main_context_iteration(void *, int);
extern void g_object_unref(void *);
extern int snapx_preview_begin_accessory(void);
extern int snapx_preview_accessory_ok(void);

int main(int argc, char **argv) {
    if (argc != 2) return 2;
    alarm(90); // Includes cold plugin discovery during gtk_init().
    gtk_init();
    if (!snapx_preview_begin_accessory()) return 1;
    void *stream = gtk_media_file_new_for_filename(argv[1]);
    void *window = gtk_window_new();
    gtk_window_set_title(window, "Snapx packaged preview QA");
    gtk_window_set_default_size(window, 480, 270);
    gtk_window_set_child(window, gtk_picture_new_for_paintable(stream));
    gtk_window_present(window);
    time_t deadline = time(NULL) + 15;
    while (!gtk_media_stream_is_prepared(stream) && time(NULL) < deadline) {
        for (int i = 0; i < 32 && g_main_context_iteration(NULL, 0); i++) {}
        if (gtk_media_stream_get_error(stream)) { fputs("media preparation failed\n", stderr); return 1; }
        usleep(10000);
    }
    if (!gtk_media_stream_is_prepared(stream) || !gtk_media_stream_has_video(stream)) return 1;
    gtk_media_stream_seek(stream, 500000);
    gtk_media_stream_play(stream);
    deadline = time(NULL) + 8;
    while (gtk_media_stream_get_timestamp(stream) < 900000 && time(NULL) < deadline) {
        for (int i = 0; i < 32 && g_main_context_iteration(NULL, 0); i++) {}
        if (gtk_media_stream_get_error(stream)) return 1;
        usleep(10000);
    }
    int ok = gtk_media_stream_get_timestamp(stream) >= 900000 && snapx_preview_accessory_ok();
    printf("prepared=%d video=%d audio=%d timestamp=%lld\n", gtk_media_stream_is_prepared(stream),
        gtk_media_stream_has_video(stream), gtk_media_stream_has_audio(stream), (long long)gtk_media_stream_get_timestamp(stream));
    gtk_media_stream_pause(stream);
    gtk_media_file_clear(stream);
    gtk_window_destroy(window);
    g_object_unref(stream);
    return ok ? 0 : 1;
}
