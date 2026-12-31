"""Inspect only the dummy host's descriptor bytes. Never open a MIDI endpoint."""
from pathlib import Path
import sys


def require(ok, message):
    if not ok:
        raise ValueError(message)


def interfaces(data):
    require(data[:2] == b'\x12\x01' and data[18:20] == b'\x09\x02', 'device/config')
    require(int.from_bytes(data[20:22], 'little') == len(data) - 18, 'total length')
    groups = []
    pos = 27
    while pos < len(data):
        length = data[pos]
        require(length >= 2 and pos + length <= len(data), 'descriptor length')
        item = data[pos:pos + length]
        if item[1] == 4:
            require(item[2] == len(groups), 'interface order')
            groups.append([])
        if groups:
            groups[-1].append(item)
        pos += length
    require(len(groups) == data[22], 'interface count')
    return groups


def midi(control, stream):
    require(control[0][4] == 0 and control[1][:8] == bytes.fromhex('09 24 01 00 01 09 00 01'),
            'AudioControl header')
    require(control[1][8] == stream[0][2] and stream[0][4] == 2 and stream[0][7] == 0,
            'stream interface reference')
    require(stream[1][:5] == bytes.fromhex('07 24 01 00 01'), 'MIDIStreaming 1.0')
    jacks = {d[4]: (d[2], d[3]) for d in stream if d[1] == 36 and d[2] in (2, 3)}
    require(len(jacks) == 4 and set(jacks.values()) == {(2, 1), (2, 2), (3, 1), (3, 2)}, 'jacks')
    endpoints = []
    for index, desc in enumerate(stream):
        if desc[1] != 5:
            continue
        incoming = bool(desc[2] & 128)
        require(desc[2] & 15 and desc[3] & 3 == 2 and int.from_bytes(desc[4:6], 'little') == 512,
                'high-speed bulk endpoint')
        cs = stream[index + 1]
        require(cs[:4] == bytes.fromhex('05 25 01 01') and
                jacks[cs[4]] == (3 if incoming else 2, 1), 'embedded jack association')
        endpoints.append(incoming)
    require(sorted(endpoints) == [False, True], 'one bulk endpoint per direction')


host = Path('/sys/bus/usb/devices/1-1').resolve(strict=True)
require(Path('/usb-test-initramfs').is_file() and 'dummy_hcd.0' in host.parts, 'dummy host only')
mode = sys.argv[1]
groups = interfaces((host / 'descriptors').read_bytes())
expected = [] if mode == 'solo' else [(8, 6), (3, 1), (3, 0), (3, 0)]
if mode != 'restored':
    expected += [(1, 1), (1, 3)]
    midi(*groups[-2:])
    for group in groups[-2:]:
        require(not (host / f'1-1:1.{group[0][2]}/driver').is_symlink(), 'host MIDI driver')
require([tuple(group[0][5:7]) for group in groups] == expected, 'unexpected USB composition')
print(f'PASS MIDI descriptors {mode}: host={int((host / "devnum").read_text())} interfaces={len(groups)}')
