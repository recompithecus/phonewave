"""Recognition only, in the USB/IP media guest. Never initiate streaming."""

from pathlib import Path as P
import fcntl
import json
import os
import socket
import struct
import sys
import time

if (
    not __debug__
    or os.geteuid()
    or os.getppid() != 1
    or P(__file__) != P('/trial.py')
    or not P('/usbip-media-initramfs').is_file()
    or P('/usb-test-initramfs').exists()
    or 'usbip_trial' not in P('/proc/cmdline').read_text().split()
    or 'usb_dummy_test' in P('/proc/cmdline').read_text().split()
    or os.uname().release != '6.18.53'
    or os.listdir('/sys/class/net') != ['lo']
    or os.listdir('/sys/class/udc') != ['usbip-vudc.0']
    or any(not p.name.startswith(('ram', 'loop')) for p in P('/sys/block').iterdir())
):
    raise SystemExit('requires the dedicated diskless USB/IP guest')

sys.path.insert(0, '/')
import midi
from recognition import event, inventory, nodes, verify

udc = P('/sys/class/udc/usbip-vudc.0')
v = P('/sys/devices/platform') / udc.name
h = P('/sys/devices/platform/vhci_hcd.0')
usb = P('/sys/bus/usb/devices')
g = P('/sys/kernel/config/usb_gadget/test')
assert udc.resolve(strict=True).is_relative_to(v) and not list(g.parent.iterdir())
assert [p.name for p in h.parent.glob('vhci_hcd.*')] == [h.name]
initial_ports = (h / 'status').read_text()
print(udc, v, h, initial_ports)


def wait(check, fd=None):
    end = time.monotonic() + 6
    while time.monotonic() < end:
        if fd is not None:
            event(fd)
        if check():
            return True
        time.sleep(0.02)
    return False


def devices():
    return list(usb.glob('*-*/idProduct'))


c = g / 'configs/c.1'


def add(kind):
    f = g / 'functions' / (kind + '.test')
    f.mkdir()
    dirs = [g, c, f]
    links = []
    if kind == 'midi':
        for key in ('in_ports', 'out_ports'):
            (f / key).write_text('1')
            assert (f / key).read_text().strip() == '1'
    elif kind == 'uac2':
        for side in 'pc':
            for key, val in [('chmask', 1), ('srate', 48000), ('ssize', 2)]:
                (f / (side + '_' + key)).write_text(str(val))
    else:
        for name in [
            'streaming/uncompressed/yuyv',
            'streaming/uncompressed/yuyv/tiny',
            'streaming/header/h',
            'control/header/h',
        ]:
            d = f / name
            d.mkdir()
            dirs.append(d)
        for key, val in dict(
            wWidth=160,
            wHeight=120,
            dwMaxVideoFrameBufferSize=38400,
            dwMinBitRate=3072000,
            dwMaxBitRate=3072000,
            dwDefaultFrameInterval=1000000,
            dwFrameInterval=1000000,
        ).items():
            (dirs[4] / key).write_text(str(val))
        for dst, src in [
            ('streaming/header/h/yuyv', 3),
            ('streaming/class/fs/h', 5),
            ('streaming/class/hs/h', 5),
            ('control/class/fs/h', 6),
            ('control/class/ss/h', 6),
            ('streaming/class/ss/h', 5),
        ]:
            links.append(f / dst)
            links[-1].symlink_to(dirs[src])
    links.append(c / f.name)
    links[-1].symlink_to(f)
    return links, dirs[2:]


baseline = inventory()
initial_seq = midi.clients('baseline')
print('BASE', baseline)


def remove(parts, kind):
    links, dirs = parts.pop(kind)
    for link in reversed(links):
        link.unlink()
    for d in reversed(dirs):
        d.rmdir()
    assert {p.name for p in c.iterdir() if p.is_symlink()} == {k + '.test' for k in parts}
    print('REMOVED', kind, 'RETAINED', list(parts))


def exercise(parts):
    assert inventory() == baseline and not nodes() and not devices()
    print('BIND', list(parts))
    (g / 'UDC').write_text(udc.name)
    midi_only = list(parts) == ['midi']
    if midi_only:
        original = midi.inspect_port(v)
        gadget_seq = midi.clients('gadget')
        gadget_id = midi.added(initial_seq, gadget_seq, original)
    gadget = inventory()
    print('GADGET', gadget)
    assert len(nodes()) == len(parts)
    fd = None
    if 'uvc' in parts:
        [video] = [p for p in nodes() if p.name.startswith('video')]
        fd = os.open('/dev/' + video.name, os.O_RDWR | os.O_NONBLOCK)
        fcntl.ioctl(fd, 0x4020565A, struct.pack('<8I', 0x08000004, *([0] * 7)))
    a, b = socket.socketpair(socket.AF_UNIX, socket.SOCK_STREAM)
    (v / 'usbip_sockfd').write_text(str(a.fileno()))
    (h / 'attach').write_text(f'0 {b.fileno()} 65537 3')
    a.close()
    b.close()
    target = 2 * len(parts)

    def ready():
        if midi_only:
            return midi.ready(h)
        return (
            sum(
                p.resolve().is_relative_to(h)
                for pat in ('sound/pcm*', 'video4linux/video*')
                for p in P('/sys/class').glob(pat)
            )
            == target
        )

    assert wait(ready, fd), inventory()
    [product] = devices()
    dev = product.parent
    assert dev.resolve().is_relative_to(h)
    row = midi.verify(dev, v) if midi_only else verify(dev, parts)
    if midi_only:
        host_id = midi.added(gadget_seq, midi.clients('attached'), row['host'])
        assert host_id != gadget_id
        row.update(host_id=host_id, gadget_id=gadget_id)
    print('ATTACHED', inventory())
    (h / 'detach').write_text('0')
    assert wait(
        lambda: (
            not devices()
            and not list(usb.glob(dev.name + ':*'))
            and inventory() == gadget
            and (v / 'usbip_status').read_text().strip() == '1'
        ),
        fd,
    ), inventory()
    if midi_only:
        assert not midi.ready(h) and midi.inspect_port(v) == original == row['gadget']
        assert midi.clients('detached') == gadget_seq
    print('DETACHED', inventory())
    if fd is not None:
        os.close(fd)
    (g / 'UDC').write_text('\n')
    assert wait(lambda: inventory() == baseline and not nodes()), inventory()
    assert wait(lambda: (h / 'status').read_text() == initial_ports)
    assert not (g / 'UDC').read_text().strip()
    if midi_only:
        assert midi.clients('unbound') == initial_seq
    print('EMPTY', inventory())
    return row


def sequence(kinds, first):
    g.mkdir()
    (g / 'idVendor').write_text('0x1d6b')
    (g / 'idProduct').write_text('0x0104')
    c.mkdir()
    parts = {k: add(k) for k in kinds}
    rows = [exercise(parts)]
    remove(parts, first)
    if parts:
        rows.append(exercise(parts))
        remove(parts, next(iter(parts)))
    c.rmdir()
    g.rmdir()
    assert not list(g.parent.iterdir()) and inventory() == baseline and not devices()
    print('CLEAN', kinds, first)
    for row in rows:
        marker = 'MIDI' if kinds == ['midi'] else 'ROW'
        print(marker, json.dumps(dict(**row, removed_first=first, detached=True, stale=0)))


for k in ('uac2', 'uvc'):
    for i in range(2):
        sequence([k], k)
for k in ('uac2', 'uvc'):
    sequence(['uac2', 'uvc'], k)

sequence(['midi'], 'midi')
