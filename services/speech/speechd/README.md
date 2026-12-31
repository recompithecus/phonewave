# speechd

Session D-Bus dictation service for Denial. A keyboard calls `Start`;
speechd opens the microphone, turns speech into text, and sends each phrase
back as signals. The keyboard types the text into the app through the normal
input-method path, so dictation works in every app.

`speechd` owns `org.denialwm.Speech` on the session bus at
`/org/denialwm/Speech` and implements `org.denialwm.Speech1`, Denial's
speech contract (`docs/protocol/speech-v1.md` in denial;
[`packaging/org.denialwm.Speech1.xml`](packaging/org.denialwm.Speech1.xml) is
its introspection). It starts on demand through D-Bus activation and exits
after 10 idle minutes (`SPEECHD_IDLE_EXIT_SECS`, `0` keeps it running), which
frees the model.

## The microphone

speechd opens the default PipeWire source with `pw-record` (16 kHz, mono,
`f32`) only between `Start` and the end of the session. A session ends on
`Stop`, `Cancel`, 8 s without new words, the first sentence (`one-sentence`
mode), a lost microphone, or when the caller leaves the bus.

## Interface (`org.denialwm.Speech1`)

The contract document is the reference. What speechd offers of it:

| Part | speechd |
|---|---|
| `Start` options | `mode` (`automatic`, `manual`, `one-sentence`), `language` (`en`), `model` (an engine entry's `name`), `partials`, `silence_timeout_ms`, `punctuation` (Moonshine and Whisper punctuate already); its own `partial_interval_ms` (default 200) |
| `Stop`, `Cancel`, `Configure` | yes |
| `TranscribeFile`, `DownloadModel`, `RemoveModel` | `NotSupported` |
| `Capabilities` | `listen-automatic`, `listen-manual`, `listen-one-sentence`, `partials`, `level`, `punctuation`, `languages`, `models` |
| `Languages` | `en` |
| `Models` | one per engine entry that can serve now, all `ready` |
| `Partial`, `Final` `details` | `engine` and `model` (the entry's `name`), `language` |
| Error codes | all of the contract's; `no-language` for another language or an unknown model |

## Replacing with a custom provider

Any program that owns `org.denialwm.Speech` on the session bus and serves
`/org/denialwm/Speech` (`org.denialwm.Speech1`) can replace `speechd`. Drop
a D-Bus activation file in
`~/.local/share/dbus-1/services/org.denialwm.Speech.service`, or mask
`speechd.service` and run your own user service.

## Engines

`~/.config/speechd/engines.toml` lists engines in fallback order. Without
it, speechd reads `speechd/engines.toml` in each `XDG_CONFIG_DIRS` folder
(`/etc/xdg` when unset), where the system sets the stack; without either,
the stack is Moonshine Medium. `type = "model"` with `model_dir` names a
folder that holds its own `model.toml` (how the system ships its default
models).
 Any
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

## Downloading models

`DownloadModel(id)` fetches a model from speechd's pinned catalogue
(`src/catalogue.rs`: Moonshine Small, Whisper Tiny, Base and Small; one
SHA-256 per file) into `~/.local/share/speechd/models/<id>/`, and
`RemoveModel(id)` deletes it. `Models` lists catalogue models as
`available`, then `downloading` with `progress`, then `ready` (or `failed`).
A file that does not match its hash is thrown away. Only Moonshine Medium
is part of the system.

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
