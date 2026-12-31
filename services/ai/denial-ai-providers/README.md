# Shared AI providers

`Registry::load()` reads `$XDG_CONFIG_HOME/denial/ai-providers.toml`
(default `~/.config/denial/ai-providers.toml`). Only `Ok(None)` permits
migration from an older file. A bad policy must stop the request. Never
fall back to an unfiltered engine list. Use the same limits on legacy
routes. The crate has no dependency on a service or an app.

```toml
version = 1
[[provider]]
id = "gpu"
name = "GPU server"
kind = "openai-compatible"
base_url = "http://gpu.example.ts.net:8000/v1"
key = "secret-service:denial-ai/gpu"
reach = "devices"
offers.speech = ["whisper"]

[[provider]]
id = "phone-cpu"
kind = "on-device"
runtime = "cpu"

[capability.speech]
ceiling = "devices"
contexts = { password-field = "phone" }
routes = [
  { provider = "gpu", model = "whisper", timeout_ms = 8000 },
  { provider = "phone-cpu", model = "moonshine-medium-streaming" },
]
```

Declare offers to seed a built-in runtime (`phone-cpu` or `phone-npu`). Omit
`routes` to suggest an order from offers. An empty list disables the task.
Only Tailscale IPv4 addresses and `.ts.net` names qualify as devices.
This checks the configured URL, not DNS, ownership or redirects. Clients
must disable redirects and enforce transport security for remote requests.

1. Resolve at request start. Supply network state, a model-fit check and
   a Secret Service adapter. Fit must use local metadata only. The adapter
   looks up `service` and `account` attributes via `org.freedesktop.secrets`.
   Never prompt without a window ID. On cancel or three wrong passwords,
   return `Declined`. Clear that marker with `reset_decline()` on screen
   unlock or explicit Unlock. Resolve before recording audio or starting
   the route timer. This implementation checks all eligible keyed routes
   up front, even if an earlier route might answer.
2. Try `plan.routes().first()`. Call `failed` before advancing after an
   attempt fails. When a route serves or the list runs out, call `report`
   once with total elapsed milliseconds. Do not report a cancelled request
   as served. A history error must not replay a request.
3. Settings reads `history` and `health` from `$XDG_RUNTIME_DIR/denial-ai/`.
   Times and retry deadlines are Unix seconds. The last success survives
   ten later failures. History accepts configured route IDs and typed
   outcomes, never input, output, a key or provider error text. Do not
   derive IDs from user content.

A cloud key alone grants no access. Both the task and the named context
must permit a remote route. Services must reject unknown context strings
instead of turning them into `None`. Context names are `password-field`
for `speech` and `markup-redact` for `ocr`. When there is no ready route,
the first eligible metered or cooling route can still run. A soft retry
never overrides a hard skip.

`secrets::SecretService.resolve(key, window)` is a blocking adapter for a
worker thread. Keep a successful value in request memory and return
`Access::Ready` to the planner. On failure return `error.access()`. No
window means no Unlock call. The adapter searches the default collection
only and rejects ambiguous matches. Readers and writers use `session::Session`
with `dh-ietf1024-sha256-aes128-cbc-pkcs7`. There is no plain fallback.

Use `doc::Doc::load` and `Doc::save` to edit the policy. Save validates the
policy, then replaces the file atomically with mode 0600. Unknown fields
stop the save. An unchanged document retains comments. An edit rewrites
the TOML and removes comments.

Run `bash tests/isolated.sh target/debug/deps/keyring-<hash>` after a test
build. The fixture creates a private bus and data folder, then dismisses
the unlock request. GNOME Keyring 50.0 receives the `Prompt` window ID but
sends an empty `caller-window` on to the prompter. Use generic wording.
