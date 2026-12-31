"""Minimal PTP 1.0 responder for one synthetic JPEG in the isolated guest."""
import encodings.utf_16_le  # Load before entering the empty root.
import errno
import os
from pathlib import Path
import select
import signal
from struct import pack, unpack, unpack_from

OK, STORAGE, ALL = 0x2001, 0x10001, 0xffffffff
FOLDER, JPEG = 0x3001, 0x3801
OPS = tuple(range(0x1001, 0x100a))


def string(value):
    if not value:
        return b'\0'
    return bytes([len(value) + 1]) + value.encode('utf-16le') + b'\0\0'


def array(values, fmt='H'):
    return pack('<I' + fmt * len(values), len(values), *values)


INFO = (pack('<HIHBH', 100, 0, 0, 0, 0) + array(OPS) + array([]) * 3 + array([FOLDER, JPEG])
        + b''.join(map(string, ['Phonewave', 'Guest', '1.0', '0001'])))


class Album:
    def __init__(self):
        root = Path('/album')
        if not os.statvfs(root).f_flag & os.ST_RDONLY:
            raise PermissionError('writable album')
        generation = int((root / 'generation').read_text())
        if not 0 < generation < 1 << 20:
            raise ValueError('invalid album generation')
        self.objects = {}
        parent = 0
        path = root
        for index, name in enumerate(('DCIM', '100TEST', 'IMG_0001.JPG'), 1):
            path = path / name
            handle = generation << 8 | index
            kind = FOLDER if path.is_dir() else JPEG
            self.objects[handle] = (parent, kind, name)
            parent = handle
        self.photo = path.read_bytes()
        self.session = 0

    def metadata(self, handle):
        parent, kind, name = self.objects[handle]
        image = kind == JPEG
        dims = (768, 512, 24) if image else (0, 0, 0)
        date = string('20260102T030405' if image else '')
        return (pack('<IHHIH3I4IHII', STORAGE, kind, 1, len(self.photo) if image else 0,
                     0, 0, 0, 0, *dims, parent, int(not image), 0, 0) + string(name) + date * 2 + b'\0')

    def reply(self, op, args):
        if op not in OPS:
            return 0x2005, None
        if len(args) != (0, 1, 0, 0, 1, 3, 3, 1, 1)[op - OPS[0]]:
            return 0x201d, None
        if op == 0x1001:
            return OK, INFO
        if op == 0x1002:
            if self.session:
                return 0x201e, None
            if not args[0]:
                return 0x201d, None
            self.session = args[0]
            return OK, None
        if not self.session:
            return 0x2003, None
        if op == 0x1003:
            self.session = 0
            return OK, None
        if op == 0x1004:
            return OK, array([STORAGE], 'I')
        if op == 0x1005:
            if args[0] != STORAGE:
                return 0x2008, None
            return OK, pack('<HHHQQI', 3, 2, 1, len(self.photo), 0, 0) + string('Photos') + string('Synthetic')
        if op in (0x1006, 0x1007):
            storage, fmt, parent = args
            if storage not in (STORAGE, ALL):
                return 0x2008, None
            ids = [h for h, (p, kind, _) in self.objects.items()
                   if parent in (0, p or ALL) and (fmt in (0, kind) or (fmt == ALL and kind == JPEG))]
            return OK, array(ids, 'I') if op == 0x1007 else len(ids)
        handle, = args
        if handle not in self.objects:
            return 0x2009, None
        if op == 0x1008:
            return OK, self.metadata(handle)
        return (OK, self.photo) if self.objects[handle][1] == JPEG else (0x2009, None)


def descriptors(size):
    bulk = b''.join(pack('<BBBBHB', 7, 5, addr, 2, size, 0) for addr in (0x81, 2))
    return bytes([9, 4, 0, 0, 3, 6, 1, 1, 1]) + bulk + bytes([7, 5, 131, 3, 16, 0, 8])


def write(fd, data):
    if os.write(fd, data) != len(data):
        raise IOError('short FunctionFS write')


def send(fd, kind, code, tx, payload):
    buf = pack('<IHHI', 12 + len(payload), kind, code, tx) + payload
    for offset in range(0, len(buf), 16384):
        write(fd, buf[offset:offset + 16384])
    if not len(buf) % 512:
        write(fd, b'')


def disconnected():
    # PID 1 owns termination. Do not race its SIGTERM with Python teardown
    # after DISABLE, UNBIND or ESHUTDOWN. Never serve a second connection.
    print("PTP endpoint shutdown", flush=True)
    while True:
        signal.pause()  # The launcher alarm still bounds the wait.


def stop(*_):
    raise SystemExit(0)


def serve():
    signal.signal(signal.SIGTERM, stop)
    album = Album()
    ep = os.open('/ffs/ep0', os.O_RDWR)
    body = descriptors(64) + descriptors(512)
    write(ep, pack('<5I', 3, 20 + len(body), 3, 4, 4) + body)
    write(ep, pack('<4IH', 2, 22, 1, 1, 0x409) + b'PTP\0')
    inp, out, irq = [os.open('/ffs/ep' + str(i), os.O_RDWR) for i in range(1, 4)]
    active = False
    while True:
        ready = select.select([ep, out] if active else [ep], [], [])[0]
        if ep in ready:
            event = os.read(ep, 12)
            kind = event[8]
            if kind == 2:
                active = True
            if kind in (1, 3) and active:
                return disconnected()
            if kind == 4:
                if event[1] == 0x67:
                    write(ep, pack('<HH', 4, OK))
                elif event[0] & 128:
                    os.read(ep, 0)
                else:
                    write(ep, b'')
            continue
        try:
            cmd = os.read(out, 512)
            size, kind, op, tx = unpack_from('<IHHI', cmd)
            if size != len(cmd) or kind != 1 or size > 32 or size % 4:
                raise ValueError('invalid container')
            status, data = album.reply(op, unpack('<' + 'I' * ((size - 12) // 4), cmd[12:]))
            if isinstance(data, bytes):
                send(inp, 2, op, tx, data)
            send(inp, 3, status, tx, pack('<I', data) if isinstance(data, int) else b'')
        except OSError as error:
            if error.errno != errno.ESHUTDOWN:
                raise
            return disconnected()
