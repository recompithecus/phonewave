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
	install -Dm755 $(BIN)/divergence $(DESTDIR)$(PREFIX)/bin/divergence
	install -Dm644 packaging/divergence.service $(DESTDIR)$(PREFIX)/lib/systemd/system/divergence.service
	sed -i 's|/usr/bin/divergence|$(PREFIX)/bin/divergence|g' $(DESTDIR)$(PREFIX)/lib/systemd/system/divergence.service
	install -Dm644 packaging/org.divergence.conf $(DESTDIR)$(PREFIX)/share/dbus-1/system.d/org.divergence.conf
	install -Dm644 packaging/org.divergence.policy $(DESTDIR)$(PREFIX)/share/polkit-1/actions/org.divergence.policy
	install -Dm644 packaging/divergence.sysusers $(DESTDIR)$(PREFIX)/lib/sysusers.d/divergence.conf
	install -Dm644 packaging/tail-units $(DESTDIR)$(PREFIX)/lib/phonewave/tail-units/divergence
	install -Dm644 LICENSE $(DESTDIR)$(PREFIX)/share/licenses/divergence/LICENSE
