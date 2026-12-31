# Offline USB controls

From this directory, run `timeout 60 tests/offline` on
Linux with Python 3 and procfs. Run it as an ordinary user. This exercises the
adapters together on disposable directories. It does not test USB enumeration,
access from another computer, or a running service.

`usb-controls enable|disable GADGET CAPABILITY` locks the gadget directory for
one change. Use only a private fixture with `USB_CONTROLS_OFFLINE=1`. The
harness shows the required layout and environment. A disk needs a read-only,
whole-sector image. MTP needs an empty private `export` directory beside the
gadget on first prepare. PTP fails explicitly. No command binds a controller.

The offline CLI serializes fixture requests. Do not run
as a privileged service or let another writer change the fixture or its parent
during a request. Checks on paths cannot protect against concurrent renames.
Discard the fixture if a process dies mid-change.

## Opt-in fixture service

`packaging/usb-controls-fixture.service` is an uninstalled systemd unit template. It
requires an unprivileged `usb-controls` user and group and the package files
at `/usr/lib/usb-controls` with Python 3 and `sh` in PATH. It has no install
target or restart policy. It creates synthetic files in a private runtime
directory. It does not mount FunctionFS, run a responder or access USB devices.

A same-UID client sends one ASCII packet to `/run/usb-controls-fixture/control`
(`AF_UNIX`, `SOCK_SEQPACKET`). Send `status`, `enable NAME` or `disable NAME`.
Valid names: `disk`, `keyboard`, `trackpad`, `gamepad`, `mtp`. No file paths or
other arguments are accepted. Replies are `ok off`, `ok` followed by the active
names, `invalid`, `denied` or `failed`. Stop the service with SIGTERM. Never
put real data in this disposable runtime directory.

## Full trial

Run `make test` as an ordinary user on x86-64 Linux with Bash, GNU coreutils,
GNU tar and Nix with `nix-command` and `flakes` enabled. `tests/guest.nix` pins
the test dependencies. The harness requires a cached kernel and QEMU. It
allows a local build of the pinned responder, including its native tests.
It runs the offline and socket tests before booting a disposable QEMU guest.
No systemd installation, host USB device, network or host file share is needed
by the guest.

Only the guest initramfs writes USB configfs. Its dummy controller serves a
read-only synthetic disk, keyboard, trackpad, gamepad and MTP together.
A separate unprivileged process handles MTP. It can copy in either direction
but cannot replace existing files through MTP. Each grant gets a fresh tmpfs;
private staging and export share its 4 MiB and 128 inodes. The tests check
collision, capacity failures, cleanup, expiry and virtual host loss. The
virtual device number is not a physical host identity. The test does not
cover a rapid physical reconnect, production authorization or real files.
There is no install target or image integration.

## Source and licenses

Ported from `simonwjackson/nixos-nx809j`, `pkgs/usb-controls` at
`07219f083258d6196a6e5e7810ab97bd3b08aa6d`. The MIT notice is in `LICENSE`.
The guest dependency pin comes from that revision's `flake.lock`.

The test build fetches [uMTP Responder](https://github.com/viveris/uMTP-Responder/tree/c79faa212108cce4909ab28dfafe6abca82d2d1c),
Copyright (c) 2018–2026 Viveris Technologies. The responder, both patches in
`adapters/` and the replacement `transfer-upload.c` use GPL-3.0-or-later;
see `adapters/COPYING`. The trial changes upload publication, cancellation
and download completion. The test build also instruments a separate copy
and its simulated endpoints for fault injection. It does not ship those
instrumented binaries.

The guest socket also accepts `enable midi` and `disable midi`. The fixture
socket does not. The guest checks MIDI 1.0 descriptors on the dummy host
without sending MIDI data. It tests removal alongside disk and HID, and
revokes access on a test deadline, virtual disconnect or listener death.
The owner rejects both MIDI requests during an MTP grant.

## Guest-only camera trial

The guest owner grants `enable ptp` only when the controller is free. It
selects one synthetic JPEG, mounts the album read-only and runs the camera
without privileges. `disable ptp` ends the grant. The installed fixture
still rejects PTP. No client can supply an album path.

The harness uses Pillow on the build host to generate the JPEGs and the
pinned libgphoto2 inside the guest to import them. Neither library ships
in the fixture. The responder implements only the read operations needed
for this synthetic album, not a general camera service.

## USB networking in a disposable VM

From this directory on x86-64 Linux with KVM, run:

```sh
timeout 60 nix build --dry-run --no-link --impure -f tests/network
timeout 240 nix build -L --no-link --print-out-paths --impure -f tests/network
```

The NixOS test starts a phone VM without a network adapter. It creates
virtual Ethernet pairs, network namespaces and temporary SSH keys inside
the VM. The scenarios run separately. They do not grant two roles at once.

The forward scenario keeps USB SSH closed. The phone's networkd server
supplies IPv4 gateway and DNS options. A BusyBox client applies the lease
in its own namespace. The test checks translated traffic, stale leases and
queued bytes after revocation. IPv6 uses a static test route. Only the
synthetic uplink and its test DNS service are in scope. This adapts the
isolated client trials `fb28c39` and `abb0c5d` by Simon W. Jackson.

The SSH scenario keeps blanket USB trust, global SSH acceptance
and an established-flow accept rule in place. It checks both IP families,
key authentication, queued traffic, fresh sessions and revocation after
explicit disable, expiry, listener death and simulated disconnect.

The reverse scenario checks explicit enable and disable, listener death,
expiry under polling and persistent firewall failure. Carrier loss alone
cannot release isolation. The result contains `cases.json`.

This tests the shared guest owner, not a USB gadget, physical cable or
real VPN. `tests/network/pins` verifies the guest controls before use.
The network test adapts Simon W. Jackson's isolated USB networking trial
`f9cf7b563e4484cdccb26259d4f1a4b4bd88ee0a` under this directory's MIT license.
