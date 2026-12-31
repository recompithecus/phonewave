"""Answer UVC setup requests and verify the virtual host's descriptors and nodes."""

import fcntl
import os
from pathlib import Path as P
import select
import struct


def event(fd):
    if not select.select([], [], [fd], 0)[2]:
        return
    ev = fcntl.ioctl(fd, 0x80885659, bytes(136))
    req = ev[8:16]
    typ, op, val, idx, n = struct.unpack('<BBHHH', req)
    print('CONTROL', req.hex())
    # f_uvc normalizes wIndex to 0 and 1 before sending setup events.
    data = struct.pack('<HBBIHHHHHII', 1, 1, 1, 1000000, 0, 0, 0, 0, 0, 38400, 1024) + struct.pack(
        '<IBBBB', 48000000, 3, 1, 1, 1
    )
    size = -32
    if idx in (256, 512) and op == 134:
        size, data = 1, bytes([3])
    elif idx == 1 and val in (256, 512):
        if op == 1:
            size = n
        elif op in (129, 130, 131, 135):
            size = min(n, len(data))
        elif op == 134:
            size, data = 1, b'\3'
        elif op == 133:
            size, data = 2, b'\x22\0'
    fcntl.ioctl(fd, 0x40405501, struct.pack('<i60s', size, data))


def nodes():
    return [
        p.resolve() for c in ('sound/card*', 'video4linux/video*') for p in P('/sys/class').glob(c)
    ]


def inventory():
    return sorted(
        str(p)
        for pattern in (
            '/dev/video*',
            '/dev/snd/*',
            '/proc/asound/card*/midi*',
            '/sys/class/sound/*',
            '/sys/class/video4linux/*',
            '/dev/media*',
            '/sys/class/media/*',
        )
        for p in P('/').glob(pattern[1:])
    )


def verify(dev, parts):
    usb = dev.parent
    raw = (dev / 'descriptors').read_bytes()
    print('HOST', dev.resolve(), raw.hex())
    assert (
        len(raw) == 18 + int.from_bytes(raw[20:22], 'little')
        and (dev / 'speed').read_text().strip() == '480'
    )
    endpoints = []
    offset = 18
    streams = []
    addresses = set()
    while offset < len(raw):
        length, typ = raw[offset : offset + 2]
        assert length >= 2
        d = raw[offset : offset + length]
        offset += length
        if typ == 4:
            intf, alt, _, cls, subclass = d[2:7]
        if typ == 5:
            assert d[2] not in addresses
            addresses.add(d[2])
            # Use the host VideoStreaming interface, never a guessed endpoint
            # or an offset added to the gadget's normalized control index.
            if (cls, subclass) == (14, 2):
                assert alt and d[2] & 128 and (d[3] & 3) == 1
                streams.append((intf, d[2]))
            endpoints.append(
                f'{intf}.{alt}:{d[2]:02x}/{d[3]:02x}/{int.from_bytes(d[4:6], "little")}/{d[6]}'
            )
    assert offset == len(raw)
    drivers = sorted((p / 'driver').resolve(strict=True).name for p in usb.glob(dev.name + ':*'))
    audio = 'uac2' in parts
    video = 'uvc' in parts
    assert (
        drivers == ['snd-usb-audio'] * (3 * audio) + ['uvcvideo'] * (2 * video)
        and len(drivers) == raw[22]
    )
    assert len(streams) == int(video)
    roles = {}
    for pattern in ('sound/pcm*', 'video4linux/video*'):
        for p in P('/sys/class').glob(pattern):
            if not p.resolve().is_relative_to(dev.resolve()):
                continue
            node = P('/dev') / ('snd' if p.name.startswith('pcm') else '') / p.name
            assert node.is_char_device()
            stat = node.stat()
            assert (
                p / 'dev'
            ).read_text().strip() == f'{os.major(stat.st_rdev)}:{os.minor(stat.st_rdev)}'
            if p.name.startswith('pcm'):
                role = {'p': 'playback', 'c': 'capture'}[p.name[-1]]
                card = p.name.split('D')[0][4:]
                num = p.name.split('D')[1][:-1]
                info = P(f'/proc/asound/card{card}/pcm{num}{p.name[-1]}/info').read_text()
                print('PCM', node, info.splitlines()[:5])
                assert 'stream: ' + role.upper() in info
            else:
                with node.open('rb', buffering=0) as file:
                    caps = fcntl.ioctl(file, 0x80685600, bytes(104))
                flags, device_caps = struct.unpack_from('<II', caps, 84)
                print('CAPS', node, hex(flags), hex(device_caps))
                assert flags & 0x80000000
                role = {1: 'video', 0x800000: 'metadata'}[device_caps & 0x800001]
            assert role not in roles
            roles[role] = node.name
    assert set(roles) == set(['playback', 'capture'] * audio + ['video', 'metadata'] * video)
    return dict(
        functions='+'.join(parts),
        number=int((dev / 'devnum').read_text()),
        interfaces=len(drivers),
        config=len(raw) - 18,
        endpoints=','.join(endpoints),
        **roles,
    )
