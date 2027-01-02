from pathlib import Path
import os
import struct
import sys
import time
from guest_publication import GuestUSB
from mtp_host import Host, DATA, OK, RD_BUFFER

if not __debug__ or not all(
    Path('/' + marker).is_file()
    for marker in ('usb-test-initramfs', 'retained-base', 'retained-switch')
):
    raise SystemExit('switch guest only')
flags = Path('/proc/cmdline').read_text().split()
assert {'usb_dummy_test', 'retained_base', 'retained_switch'} <= set(flags)
assert 'retained_mtp' not in flags and not Path('/retained-mtp').exists()
assert os.listdir('/sys/class/udc') == ['dummy_udc.0']
mode = sys.argv[1]
assert mode in ('finish', 'cut', 'private', 'retained')
payload = bytes(range(256)) * 40
prefix = payload[: RD_BUFFER - 12]


def private(base):
    stage = base / 'staging'
    (part,) = stage.iterdir()
    assert part.is_file() and not part.is_symlink()
    assert part.name.endswith('.partial') and part.read_bytes() == prefix
    assert part.stat().st_mode & 0o777 == 0o600 and stage.stat().st_mode & 0o777 == 0o700
    assert not list((base / 'export').iterdir())
    print('PRIVATE', base, len(prefix), oct(part.stat().st_mode & 0o777), part.stat().st_ino)
    return part.stat().st_ino


def upload(usb):
    host = Host(usb)
    assert host.open_session() == OK
    (storage,) = host.storage_ids()
    code, handle = host.send_object_info(storage, 'synthetic.bin', len(payload))
    assert code == OK
    host.send_command(0x100D)
    usb.bulk_out(struct.pack('<IHHI', 12 + len(payload), DATA, 0x100D, host.tx) + prefix)
    base = Path('/data')
    while not any(p.stat().st_size == len(prefix) for p in (base / 'staging').iterdir()):
        time.sleep(0.02)
    inode = private(base)
    ready = Path('/run/' + mode + '-ready')
    tmp = ready.with_suffix('.tmp')
    tmp.write_text(str(inode))
    tmp.replace(ready)
    if mode == 'cut':
        while Path('/sys/bus/usb/devices/1-1').exists():
            time.sleep(0.02)
        return
    while not Path('/run/finish-resume').exists():
        time.sleep(0.02)
    assert private(base) == inode
    usb.bulk_out(payload[len(prefix) :])
    assert host.receive()[0] == OK
    assert (base / 'export/synthetic.bin').read_bytes() == payload
    assert not list((base / 'staging').iterdir())
    assert host.download(handle) == (OK, payload)
    assert host.close_session() == OK
    print('PASS resumed upload and download', len(payload))


if mode in ('finish', 'cut'):
    usb = GuestUSB()
    try:
        upload(usb)
    finally:
        os.close(usb.fd)
else:
    base = Path('/data')
    if mode == 'retained':
        base = Path('/retained-lease-4')
        assert base.stat().st_uid == 0 and base.stat().st_mode & 0o777 == 0o700
        assert Path('/retained-lease-2/export/synthetic.bin').read_bytes() == payload
    assert private(base) == int(Path('/run/cut-ready').read_text())
