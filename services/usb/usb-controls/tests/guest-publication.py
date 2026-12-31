"""Use the pinned MTP initiator over guest usbfs for split-phase uploads."""
import ctypes
import errno
import fcntl
import os
from pathlib import Path
import struct

from mtp_host import Host, OK


def check(value, description):
    if not value:
        raise AssertionError(description)


class GuestUSB:
    def __init__(self):
        check(Path('/usb-test-initramfs').is_file() and
              os.listdir('/sys/class/udc') == ['dummy_udc.0'], 'test guest only')
        device = Path('/sys/bus/usb/devices/1-1').resolve(strict=True)
        check('dummy_hcd.0' in device.parts, 'not the dummy host')
        interface = device / '1-1:1.4'
        check((interface / 'interface').read_text().strip() == 'MTP', 'MTP missing')
        for ep in interface.glob('ep_*'):
            if (ep / 'type').read_text().strip().lower() == 'bulk':
                address = int((ep / 'bEndpointAddress').read_text(), 16)
                if address & 128:
                    self.in_ep = address
                else:
                    self.out_ep = address
        number = int((device / 'devnum').read_text())
        self.fd = os.open(f'/dev/bus/usb/001/{number:03d}', os.O_RDWR)
        # USBDEVFS_CLAIMINTERFACE; only the MTP interface, never HID or disk.
        fcntl.ioctl(self.fd, 0x8004550f, struct.pack('I', 4))

    def bulk(self, ep, buf, seconds):
        # USBDEVFS_BULK on the pinned x86_64 guest.
        args = bytearray(struct.pack('@IIIP', ep, len(buf), int(seconds * 1000), ctypes.addressof(buf)))
        return fcntl.ioctl(self.fd, 0xc0185502, args)

    def bulk_out(self, data):
        buf = ctypes.create_string_buffer(data, len(data))
        check(self.bulk(self.out_ep, buf, 3) == len(data), 'short USB write')

    def bulk_in(self, timeout):
        buf = ctypes.create_string_buffer(16384)

        count = self.bulk(self.in_ep, buf, timeout)
        return buf.raw[:count]


def inode_pressure(host, storage, handle, original, stage, public):
    check(host.send_object_info(storage, 'inode.bin', 1)[0] == OK, 'inode reservation')
    fs = os.statvfs(stage)
    check(1 < fs.f_favail < 128, 'unexpected inode pool')
    fillers = [stage / f'inode-{i}' for i in range(fs.f_favail)]
    for path in fillers:
        path.touch(exist_ok=False)
    full = os.statvfs(stage)
    check(full.f_favail == 0 and full.f_bavail == fs.f_bavail, 'not inode-only pressure')
    try:
        (stage / 'extra').touch(exist_ok=False)
    except OSError as error:
        check(error.errno == errno.ENOSPC, 'not inode ENOSPC')
    else:
        raise AssertionError('expected exhausted inodes')
    check(host.operation(0x100d, data=b'z')[0] == 0x200c, 'inode write not rejected')
    check(host.send_object_info(storage, 'other.bin', 1)[0] == 0x200c, 'inode precheck')
    check(set(stage.iterdir()) == set(fillers), 'unexpected staging residue')
    check(list(public.iterdir()) == [public / 'sample.txt'], 'unexpected public object')
    check(host.names(storage) == {'sample.txt': handle}, 'unexpected host object')
    check(host.download(handle) == (OK, original), 'original damaged')
    for path in fillers:
        path.unlink()
    print('PASS inode ENOSPC: no free inodes, free blocks unchanged, 0x200c before and after '
          'reservation, no partial, original downloadable', flush=True)


def exercise(host):
    check(host.open_session() == OK, 'open')
    storage, = host.storage_ids()
    original = Path('/sample.txt').read_bytes()
    public = Path('/data/export')
    stage = Path('/data/staging')
    handle = host.names(storage)['sample.txt']
    check(host.send_object_info(storage, 'sample.txt', 7)[0] == 0x200f, 'collision not rejected')
    check((public / 'sample.txt').read_bytes() == original, 'original replaced')
    print('PASS collision: MTP 0x200f; original retained', flush=True)
    inode_pressure(host, storage, handle, original, stage, public)
    payload = b'x' * 5000
    check(host.send_object_info(storage, 'full.bin', len(payload))[0] == OK, 'reserve')
    check(not (public / 'full.bin').exists(), 'premature publication')
    # Consume capacity AFTER reservation. Leave a single page for a real
    # short write before the responder hits ENOSPC, not the quota precheck.
    filler = stage / 'pressure'
    with filler.open('xb', buffering=0) as stream:
        fs = os.statvfs(stage)
        check(fs.f_frsize == 4096 and fs.f_bavail > 1, 'unexpected tmpfs')
        os.posix_fallocate(stream.fileno(), 0, (fs.f_bavail - 1) * fs.f_frsize)
        check(os.statvfs(stage).f_bavail == 1, 'expected one free page')
        result = host.operation(0x100d, data=payload)[0]
        check(result == 0x200c, f'expected StorageFull, got {result:#x}')
        try:
            os.pwrite(stream.fileno(), b'!', filler.stat().st_size)
        except OSError as error:
            check(error.errno == errno.ENOSPC, 'not ENOSPC')
        else:
            raise AssertionError('expected actual ENOSPC')
    filler.unlink()
    partial, = stage.glob('*.partial')
    check(partial.read_bytes() == payload[:4096], 'incomplete bytes not isolated')
    check(not (public / 'full.bin').exists(), 'failed object published')
    check(host.names(storage) == {'sample.txt': handle}, 'staging visible to host')
    check(host.download(handle) == (OK, original), 'original not readable')
    print('PASS ENOSPC: 0x200c, 4096/5000 bytes private, original downloadable', flush=True)
    code, retry = host.upload(storage, 'retry.bin', payload)
    check(code == OK and host.download(retry) == (OK, payload), 'retry failed')
    check((public / 'retry.bin').read_bytes() == payload, 'bad publication')
    check(list(stage.iterdir()) == [partial], 'unexpected staging residue')
    check(host.close_session() == OK, 'close')
    print('PASS publication: fresh retry exact; only failed partial retained')


if __name__ == '__main__':
    usb = GuestUSB()
    try:
        exercise(Host(usb))
    finally:
        os.close(usb.fd)
