/* speechd's sherpa-onnx shim: a small, stable C ABI over sherpa-onnx's
 * c-api.h. sherpa-onnx passes large config structs that grow between
 * releases, so speechd does not fill them from Rust. This file is compiled
 * against the c-api.h it links, and speechd opens it with dlopen.
 *
 * ABI version 1. Offline (whole-window) and online (streaming)
 * transducers: encoder, decoder, joiner, tokens.
 */
#include <stdlib.h>
#include <string.h>

#include <sherpa-onnx/c-api/c-api.h>

int ss_abi(void) { return 1; }

static char *copy(const char *text) {
    const char *t = text ? text : "";
    char *out = malloc(strlen(t) + 1);
    if (out) strcpy(out, t);
    return out;
}

void ss_free_text(char *text) { free(text); }

/* ---- offline: Parakeet TDT and other non-streaming transducers ---- */

void *ss_offline_new(const char *encoder, const char *decoder, const char *joiner, const char *tokens,
                     const char *model_type, int threads) {
    SherpaOnnxOfflineRecognizerConfig c;
    memset(&c, 0, sizeof(c));
    c.feat_config.sample_rate = 16000;
    c.feat_config.feature_dim = 80;
    c.model_config.transducer.encoder = encoder;
    c.model_config.transducer.decoder = decoder;
    c.model_config.transducer.joiner = joiner;
    c.model_config.tokens = tokens;
    c.model_config.num_threads = threads > 0 ? threads : 4;
    c.model_config.provider = "cpu";
    c.model_config.model_type = model_type ? model_type : "";
    c.decoding_method = "greedy_search";
    return (void *)SherpaOnnxCreateOfflineRecognizer(&c);
}

void ss_offline_free(void *rec) {
    if (rec) SherpaOnnxDestroyOfflineRecognizer((const SherpaOnnxOfflineRecognizer *)rec);
}

/* Decodes 16 kHz mono samples; returns malloc'd text or NULL. */
char *ss_offline_decode(void *rec, const float *pcm, int n) {
    if (!rec || !pcm || n <= 0) return NULL;
    const SherpaOnnxOfflineRecognizer *r = rec;
    const SherpaOnnxOfflineStream *s = SherpaOnnxCreateOfflineStream(r);
    if (!s) return NULL;
    SherpaOnnxAcceptWaveformOffline(s, 16000, pcm, n);
    SherpaOnnxDecodeOfflineStream(r, s);
    const SherpaOnnxOfflineRecognizerResult *res = SherpaOnnxGetOfflineStreamResult(s);
    char *out = copy(res ? res->text : "");
    if (res) SherpaOnnxDestroyOfflineRecognizerResult(res);
    SherpaOnnxDestroyOfflineStream(s);
    return out;
}

/* ---- online: streaming Zipformer, Nemotron ---- */

/* Endpoints: 2.4 s of silence before any word, 0.8 s after words, or a
 * 20 s utterance. */
void *ss_online_new(const char *encoder, const char *decoder, const char *joiner, const char *tokens,
                    const char *model_type, int threads) {
    SherpaOnnxOnlineRecognizerConfig c;
    memset(&c, 0, sizeof(c));
    c.feat_config.sample_rate = 16000;
    c.feat_config.feature_dim = 80;
    c.model_config.transducer.encoder = encoder;
    c.model_config.transducer.decoder = decoder;
    c.model_config.transducer.joiner = joiner;
    c.model_config.tokens = tokens;
    c.model_config.num_threads = threads > 0 ? threads : 4;
    c.model_config.provider = "cpu";
    c.model_config.model_type = model_type ? model_type : "";
    c.decoding_method = "greedy_search";
    c.enable_endpoint = 1;
    c.rule1_min_trailing_silence = 2.4f;
    c.rule2_min_trailing_silence = 0.8f;
    c.rule3_min_utterance_length = 20.0f;
    return (void *)SherpaOnnxCreateOnlineRecognizer(&c);
}

void ss_online_free(void *rec) {
    if (rec) SherpaOnnxDestroyOnlineRecognizer((const SherpaOnnxOnlineRecognizer *)rec);
}

void *ss_stream_new(void *rec) {
    return rec ? (void *)SherpaOnnxCreateOnlineStream((const SherpaOnnxOnlineRecognizer *)rec) : NULL;
}

void ss_stream_free(void *stream) {
    if (stream) SherpaOnnxDestroyOnlineStream((const SherpaOnnxOnlineStream *)stream);
}

static void drain(const SherpaOnnxOnlineRecognizer *r, const SherpaOnnxOnlineStream *s) {
    while (SherpaOnnxIsOnlineStreamReady(r, s)) SherpaOnnxDecodeOnlineStream(r, s);
}

/* Feeds samples and decodes what is ready. 1 at an endpoint. */
int ss_stream_feed(void *rec, void *stream, const float *pcm, int n) {
    if (!rec || !stream) return 0;
    const SherpaOnnxOnlineRecognizer *r = rec;
    const SherpaOnnxOnlineStream *s = stream;
    if (pcm && n > 0) SherpaOnnxOnlineStreamAcceptWaveform(s, 16000, pcm, n);
    drain(r, s);
    return SherpaOnnxOnlineStreamIsEndpoint(r, s) ? 1 : 0;
}

/* The words of the current utterance, malloc'd. */
char *ss_stream_text(void *rec, void *stream) {
    if (!rec || !stream) return NULL;
    const SherpaOnnxOnlineRecognizerResult *res =
        SherpaOnnxGetOnlineStreamResult((const SherpaOnnxOnlineRecognizer *)rec, (const SherpaOnnxOnlineStream *)stream);
    char *out = copy(res ? res->text : "");
    if (res) SherpaOnnxDestroyOnlineRecognizerResult(res);
    return out;
}

/* Starts the next utterance on the same stream. */
void ss_stream_reset(void *rec, void *stream) {
    if (rec && stream)
        SherpaOnnxOnlineStreamReset((const SherpaOnnxOnlineRecognizer *)rec, (const SherpaOnnxOnlineStream *)stream);
}

/* No more audio: decode what is left. 0.6 s of silence goes in first, so
 * a model with right context (Nemotron) decodes the last words too. */
void ss_stream_finish(void *rec, void *stream) {
    if (!rec || !stream) return;
    static const float tail[9600];
    SherpaOnnxOnlineStreamAcceptWaveform((const SherpaOnnxOnlineStream *)stream, 16000, tail, 9600);
    SherpaOnnxOnlineStreamInputFinished((const SherpaOnnxOnlineStream *)stream);
    drain((const SherpaOnnxOnlineRecognizer *)rec, (const SherpaOnnxOnlineStream *)stream);
}
