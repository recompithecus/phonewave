SYSROOT ?= /mnt/development/denial-os/cross/alarm-sysroot
QAIRT_ROOT ?= $(HOME)/.cache/denial-gaming/qairt/qairt/2.44.0.260225
CROSS_CC ?= clang --target=aarch64-unknown-linux-gnu --sysroot=$(SYSROOT) -fuse-ld=lld
NPUD_CFLAGS := -O2 -Wall -Wextra -std=gnu11 -pthread -I$(QAIRT_ROOT)/include/QNN
NPUD_LDFLAGS := -ldl -lm -lpthread -Wl,--enable-new-dtags

all: npud npud-test npud-ctx-test

npud: npud.c npud-util.c npud-qnn.c npud-session.c npud-fsr4.c npud-fg.c npud-ctx.c npud-ctx.h npud-ctx-path.c npud-ctx-path.h npud-core.h npud-io.h npud-listen.c npud-listen.h fsr4-graph.c fsr4-graph.h fg-graph.c fg-graph.h npud-proto.h
	$(CROSS_CC) $(NPUD_CFLAGS) -o $@ npud.c npud-util.c npud-qnn.c npud-session.c npud-fsr4.c npud-fg.c npud-ctx.c npud-ctx-path.c npud-listen.c fsr4-graph.c fg-graph.c $(NPUD_LDFLAGS)

npud-test: npud-test.c npud-proto.h
	$(CROSS_CC) $(NPUD_CFLAGS) -o $@ npud-test.c $(NPUD_LDFLAGS)

npud-ctx-test: npud-ctx-test.c npud-proto.h
	$(CROSS_CC) $(NPUD_CFLAGS) -o $@ npud-ctx-test.c $(NPUD_LDFLAGS)

# Host tests: no QNN headers, no NPU.
tests/test_listen: tests/test_listen.c npud-listen.c npud-listen.h
	$(CC) -O2 -Wall -Wextra -Werror -std=gnu11 -o $@ tests/test_listen.c npud-listen.c

tests/test_ctx: tests/test_ctx.c npud-ctx-path.c npud-ctx-path.h npud-util.c npud-io.h npud-proto.h
	$(CC) -O2 -Wall -Wextra -Werror -std=gnu11 -o $@ tests/test_ctx.c npud-ctx-path.c npud-util.c

check: tests/test_listen tests/test_ctx
	./tests/test_listen
	./tests/test_ctx

install: npud
	install -Dm755 npud "$(DESTDIR)/usr/bin/npud"
	install -Dm644 npud.service "$(DESTDIR)/usr/lib/systemd/system/npud.service"

clean:
	rm -f npud npud-test npud-ctx-test tests/test_listen tests/test_ctx

.PHONY: all check install clean
