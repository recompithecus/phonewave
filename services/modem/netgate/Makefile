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
	install -Dm755 $(BIN)/netgate $(DESTDIR)$(PREFIX)/bin/netgate
	install -Dm644 packaging/netgate.service $(DESTDIR)$(PREFIX)/lib/systemd/system/netgate.service
	sed -i 's|/usr/bin/netgate|$(PREFIX)/bin/netgate|g' $(DESTDIR)$(PREFIX)/lib/systemd/system/netgate.service
	install -Dm644 packaging/org.netgate.conf $(DESTDIR)$(PREFIX)/share/dbus-1/system.d/org.netgate.conf
	install -Dm644 packaging/org.netgate.policy $(DESTDIR)$(PREFIX)/share/polkit-1/actions/org.netgate.policy
	install -Dm644 packaging/netgate.sysusers $(DESTDIR)$(PREFIX)/lib/sysusers.d/netgate.conf
	install -Dm644 packaging/tail-units $(DESTDIR)$(PREFIX)/lib/phonewave/tail-units/netgate
	install -Dm644 LICENSE $(DESTDIR)$(PREFIX)/share/licenses/netgate/LICENSE
