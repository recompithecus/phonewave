PREFIX ?= /usr
DESTDIR ?=
CARGO ?= cargo
# The Rust target of a cross build, such as aarch64-unknown-linux-gnu.
TARGET ?=
BIN = target/$(if $(TARGET),$(TARGET)/)release

.PHONY: all check install
all:
	$(CARGO) build --release --locked $(if $(TARGET),--target $(TARGET))
check:
	$(CARGO) fmt --check
	$(CARGO) clippy --locked --all-targets -- -D warnings
	$(CARGO) test --locked
install:
	install -Dm755 $(BIN)/speechd $(DESTDIR)$(PREFIX)/bin/speechd
	install -Dm755 $(BIN)/speechd-bench $(DESTDIR)$(PREFIX)/bin/speechd-bench
	install -Dm755 $(BIN)/speechd-try $(DESTDIR)$(PREFIX)/bin/speechd-try
	install -Dm644 packaging/org.denialwm.Speech1.xml $(DESTDIR)$(PREFIX)/share/dbus-1/interfaces/org.denialwm.Speech1.xml
	install -Dm644 packaging/speechd.service $(DESTDIR)$(PREFIX)/lib/systemd/user/speechd.service
	install -Dm644 packaging/org.denialwm.Speech.service $(DESTDIR)$(PREFIX)/share/dbus-1/services/org.denialwm.Speech.service
	sed -i 's|/usr/bin/speechd|$(PREFIX)/bin/speechd|g' $(DESTDIR)$(PREFIX)/lib/systemd/user/speechd.service $(DESTDIR)$(PREFIX)/share/dbus-1/services/org.denialwm.Speech.service
	install -Dm644 LICENSE $(DESTDIR)$(PREFIX)/share/licenses/speechd/LICENSE

# The whisper.cpp shim (shim/whisper-shim.c), linked against the system's
# libwhisper. speechd opens it with dlopen (SPEECHD_WHISPER_LIB).
WHISPER_CFLAGS ?= $(shell pkg-config --cflags --libs whisper 2>/dev/null || echo -lwhisper) -DSW_GGML_DIR=\"$(shell pkg-config --variable=libdir whisper)\"
.PHONY: shim install-shim
shim:
	$(CC) -O2 -Wall -Wextra -shared -fPIC shim/whisper-shim.c -o target/libspeechd-whisper.so $(WHISPER_CFLAGS)
install-shim: shim
	install -Dm755 target/libspeechd-whisper.so $(DESTDIR)$(PREFIX)/lib/speechd/libspeechd-whisper.so

# The sherpa-onnx shim (shim/sherpa-shim.c). SHERPA_ONNX is its prefix.
SHERPA_ONNX ?= /usr
.PHONY: sherpa-shim
sherpa-shim:
	$(CC) -O2 -Wall -Wextra -shared -fPIC shim/sherpa-shim.c -o target/libspeechd-sherpa.so -I$(SHERPA_ONNX)/include -L$(SHERPA_ONNX)/lib -lsherpa-onnx-c-api
