#!/usr/bin/env bash
# Pass the compiled keyring test executable. Requires dbus, gnome-keyring,
# secret-tool and python3 with libgcr-base-3.so on the library path.
set -eu
export HOME=$(mktemp -d)
trap 'rm -rf "$HOME"' EXIT
export XDG_RUNTIME_DIR="$HOME/run" XDG_DATA_HOME="$HOME/data" XDG_CONFIG_HOME="$HOME/config" XDG_CACHE_HOME="$HOME/cache" XDG_DATA_DIRS="$HOME/data" XDG_STATE_HOME="$HOME/state"
unset GNOME_KEYRING_CONTROL DISPLAY WAYLAND_DISPLAY
mkdir -pm700 "$XDG_RUNTIME_DIR" "$XDG_DATA_HOME"
export TEST_BUS_HOME=$HOME
# Only the public opening message is needed. The test prompter dismisses.
TEST_EXCHANGE=$(python3 - <<'PY'
import ctypes as c
lib=c.CDLL('libgcr-base-3.so')
lib.gcr_secret_exchange_new.restype=c.c_void_p
lib.gcr_secret_exchange_begin.restype=c.c_char_p
print(lib.gcr_secret_exchange_begin(c.c_void_p(lib.gcr_secret_exchange_new(None))).decode())
PY
)
export TEST_EXCHANGE
timeout 20 dbus-run-session -- bash -ec '
printf fixture-password | gnome-keyring-daemon --unlock --components=secrets
printf test-key | secret-tool store --label=test service denial-ai account fixture
timeout 12 dbus-monitor --session "interface=org.freedesktop.Secret.Prompt" "member=OpenSession" > "$HOME/calls" &
monitor=$!
sleep 0.25
"$1" --ignored --nocapture
sleep 0.15
kill "$monitor" || :
test "$(grep -c "member=OpenSession$" "$HOME/calls")" = 1
grep -F "dh-ietf1024-sha256-aes128-cbc-pkcs7" "$HOME/calls"
test "$(grep -c "member=Prompt$" "$HOME/calls")" = 1
grep -F "denial:app=dev.denial.Markup;for=Fixture" "$HOME/calls"
' _ "$1"
