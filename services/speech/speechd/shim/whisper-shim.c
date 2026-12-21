/* speechd's whisper.cpp shim: a small, stable C ABI over whisper.h.
 *
 * whisper.cpp passes `struct whisper_full_params` by value and changes it
 * between releases, so speechd does not call it from Rust. This file is
 * compiled against the whisper.h it links (`make shim`, or the Nix
 * package), and speechd opens the result with dlopen, as it opens
 * libmoonshine. Without it, whisper entries fail with `no-model`.
 *
 * ABI version 1. Every function is safe to call with a NULL context.
 */
#include <stdlib.h>
#include <string.h>

#include <ggml-backend.h>
#include <whisper.h>

#define SW_ABI 1

int sw_abi(void) { return SW_ABI; }

static void sw_quiet(enum ggml_log_level level, const char *text, void *data) {
    (void)level;
    (void)text;
    (void)data;
}

/* ggml loads its CPU backend as a plugin (libggml-cpu*.so). Find it
 * next to the program first, then in libwhisper's own folder. */
static void sw_backends(void) {
    if (ggml_backend_dev_count() > 0) return;
    ggml_backend_load_all();
#ifdef SW_GGML_DIR
    if (ggml_backend_dev_count() == 0) ggml_backend_load_all_from_path(SW_GGML_DIR);
#endif
}

/* Loads a ggml model on the CPU. NULL on failure. */
void *sw_load(const char *model_path) {
    whisper_log_set(sw_quiet, NULL);
    sw_backends();
    if (ggml_backend_dev_count() == 0) return NULL;
    struct whisper_context_params cparams = whisper_context_default_params();
    cparams.use_gpu = false;
    return whisper_init_from_file_with_params(model_path, cparams);
}

void sw_free(void *ctx) {
    if (ctx) whisper_free((struct whisper_context *)ctx);
}

int sw_is_multilingual(void *ctx) {
    return ctx ? whisper_is_multilingual((struct whisper_context *)ctx) : 0;
}

int sw_lang_max_id(void) { return whisper_lang_max_id(); }

const char *sw_lang_str(int id) { return whisper_lang_str(id); }

/* Transcribes 16 kHz mono samples. `lang` is a code ("en", "de") or
 * "auto". Returns the segments joined, malloc'd (free with sw_free_text),
 * or NULL on failure. The detected or used language code is copied into
 * `lang_out` (at least 8 bytes) when it is not NULL. */
char *sw_transcribe(void *ctx, const float *pcm, int n, const char *lang, int n_threads, char *lang_out) {
    if (!ctx || !pcm || n <= 0) return NULL;
    struct whisper_context *wctx = (struct whisper_context *)ctx;
    struct whisper_full_params p = whisper_full_default_params(WHISPER_SAMPLING_GREEDY);
    p.n_threads = n_threads > 0 ? n_threads : 4;
    p.language = (lang && *lang) ? lang : "auto";
    p.translate = false;
    p.no_context = true;
    p.no_timestamps = true;
    p.single_segment = false;
    p.print_special = false;
    p.print_progress = false;
    p.print_realtime = false;
    p.print_timestamps = false;
    p.suppress_blank = true;
    /* Whisper pads every input to a 30 s window (1500 encoder positions,
     * one per 320 samples). A phrase of a few seconds needs only its own
     * length: encode that plus a margin, but at least 768 positions; below
     * that the small models start to repeat themselves. On asama, 768
     * halves base's cost on a 30 s clip (RTF 0.98 -> 0.53) with the same
     * text (2026-12-21). SPEECHD_WHISPER_CTX_MIN and
     * SPEECHD_WHISPER_TEMP_INC tune it. */
    int actx = (n + 319) / 320 + 64;
    actx = (actx + 63) / 64 * 64;
    const char *floor_env = getenv("SPEECHD_WHISPER_CTX_MIN");
    int floor = floor_env ? atoi(floor_env) : 768;
    if (actx < floor) actx = floor;
    p.audio_ctx = actx < 1500 ? actx : 0;
    const char *inc_env = getenv("SPEECHD_WHISPER_TEMP_INC");
    if (inc_env) p.temperature_inc = (float)atof(inc_env);
    if (whisper_full(wctx, p, pcm, n) != 0) return NULL;

    int segments = whisper_full_n_segments(wctx);
    size_t len = 1;
    for (int i = 0; i < segments; i++) len += strlen(whisper_full_get_segment_text(wctx, i)) + 1;
    char *out = malloc(len);
    if (!out) return NULL;
    out[0] = '\0';
    for (int i = 0; i < segments; i++) {
        if (i > 0) strcat(out, " ");
        strcat(out, whisper_full_get_segment_text(wctx, i));
    }
    if (lang_out) {
        const char *used = whisper_lang_str(whisper_full_lang_id(wctx));
        strncpy(lang_out, used ? used : "", 7);
        lang_out[7] = '\0';
    }
    return out;
}

void sw_free_text(char *text) { free(text); }
