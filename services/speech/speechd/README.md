# speechd

Session D-Bus dictation service for Denial. A keyboard calls `Start`;
speechd opens the microphone, turns speech into text, and sends each phrase
back as signals. The keyboard types the text into the app through the normal
input-method path, so dictation works in every app.

`speechd` owns `org.denialwm.Speech` on the session bus at
`/org/denialwm/Speech` and implements `org.denialwm.Speech1`
([`packaging/org.denialwm.Speech1.xml`](packaging/org.denialwm.Speech1.xml)).
It starts on demand through D-Bus activation and exits after 10 idle minutes
(`SPEECHD_IDLE_EXIT_SECS`, `0` keeps it running), which frees the model.

## The microphone

speechd opens the default PipeWire source with `pw-record` (16 kHz, mono,
`f32`) only between `Start` and the end of the session. A session ends on
`Stop`, `Cancel`, 8 s without new words, a lost microphone, or when the
caller leaves the bus.

## Interface (`org.denialwm.Speech1`)

| Member | Kind | What |
|---|---|---|
| `Start(a{sv} options) → u session` | method | `silence_timeout_ms` (default 8000), `partial_interval_ms` (default 200) |
| `Stop()` | method | Closes the mic; every phrase heard arrives as `Final` |
| `Cancel()` | method | Closes the mic; drops the phrase still open |
| `State` (`s`) | property | `idle`, `starting`, `listening`, `finishing` |
| `Session` (`u`), `ActiveEngine` (`s`), `Engines` (`as`) | properties | The running session, the entry serving it, the stack |
| `Partial(u session, u phrase, s text, s engine)` | signal | Words the engine may still change |
| `Final(u session, u phrase, s text, s engine)` | signal | A finished phrase, once |
| `Level(u session, d level)` | signal | Mic RMS, one per 60 ms |
| `EngineChanged(u session, s from, s to, s code, s message)` | signal | An entry failed; the next took over with the same audio |
| `Error(u session, s code, s message)` | signal | `mic-unavailable`, or every entry failed |
| `Stopped(u session, s reason)` | signal | `stopped`, `cancelled`, `silence`, `error` |

## Engines

`~/.config/speechd/engines.toml` lists engines in fallback order. Any
number, the same type more than once. speechd reads it at every `Start`.
Without the file the stack is Moonshine Medium on the CPU.

```toml
[[engine]]
name = "gpu-host"                # label sent as `engine` in the signals
type = "remote"                  # OpenAI-compatible POST /v1/audio/transcriptions
url = "http://gpu-host:8000/v1/audio/transcriptions"
model = "whisper-large-v3-turbo" # optional
key = "secret-service:speechd/gpu-host"  # a secret store reference, never the key
timeout_ms = 8000                # optional, default 8000

[[engine]]
name = "phone"
type = "moonshine"               # on device
size = "medium"                  # or "small"
# model_dir = "/path"            # optional
```

When the serving entry fails, speechd moves to the next entry and sends it the audio of every
phrase not yet finished, so no words are lost. Phrases already sent as
`Final` stay. `Error` comes only when every entry failed.

A remote entry sends the whole dictation at Stop as one request: a 16 kHz
mono WAV in a multipart form (`file`, `model`, `response_format=json`), the
key as a bearer token, `timeout_ms` for the whole request. Its failures,
sent as `code` in `EngineChanged` and `Error`:

| Code | When |
|---|---|
| `engine-unreachable` | DNS, refused, reset, no route |
| `engine-timeout` | no full reply within `timeout_ms` |
| `engine-auth` | HTTP 401 or 403, or the key cannot be read |
| `engine-rate-limited` | HTTP 429 |
| `engine-server-error` | HTTP 5xx |
| `engine-failed` | another 4xx, or a reply without `text` |
| `no-model` | on-device: no runtime or model files |

Keys come through `keys::KeyResolver`. speechd uses `SecretService`: the
standard `org.freedesktop.secrets` API, whatever provider owns it, never
prompting. With no provider on the session bus, an entry with a `key`
fails with `engine-auth` and the stack moves on. A remote engine sends no
words until Stop, so while it serves, a mic level above 0.015 RMS counts
as speech for the 8 s silence stop.

`SPEECHD_PW_RECORD` replaces `pw-record` with any program that prints raw
16 kHz mono f32 (the tests use a scripted mic).

## Moonshine

The on-device engine opens `libmoonshine.so` at run time
(`SPEECHD_MOONSHINE_LIB`) and loads models from `SPEECHD_MODELS`, a folder
with `medium-streaming-en/` and `small-streaming-en/` as Moonshine's
catalog publishes them. Without them, the entry fails with `no-model`.

`speechd-bench --wav clip.wav --size medium` measures a model as speechd
drives it: load time, real-time factor, first-partial and final latency,
peak memory.

## Build and check

```sh
make
make check
```
