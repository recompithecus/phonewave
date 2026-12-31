"""Independent USB host checks. No album paths or object IDs come from the responder process."""
import sys,time,errno
import ctypes as c,os,struct
from pathlib import Path
base=Path('/sys/bus/usb/devices/1-1')
assert Path("/usb-test-initramfs").is_file() and "dummy_hcd.0" in base.resolve(strict=True).parts
def attr(p):return p.read_text().strip()
i=Path(str(base)+':1.0')
assert [attr(i/k) for k in ['bInterfaceClass','bInterfaceSubClass','bInterfaceProtocol','interface']]==['06','01','01','PTP']
eps={int(attr(p/'bEndpointAddress'),16):attr(p/'type') for p in i.glob('ep_*')}
print('EP',eps)
(bulk_in,)=[k for k,v in eps.items() if k&128 and v=='Bulk']
(bulk_out,)=[k for k,v in eps.items() if not k&128 and v=='Bulk']
assert len(eps)==3 and any(k&128 and v=='Interrupt' for k,v in eps.items())
fd=os.open('/dev/bus/usb/%03d/%03d'%tuple(int(attr(base/x)) for x in ['busnum','devnum']),os.O_RDWR)
lib=c.CDLL(None,use_errno=True)
class Bulk(c.Structure):_fields_=[('ep',c.c_uint),('len',c.c_uint),('timeout',c.c_uint),('data',c.c_void_p)]
def usb(msg=None):
    buf=c.create_string_buffer(4096 if msg is None else msg)
    b=Bulk(bulk_in if msg is None else bulk_out,4096 if msg is None else len(msg),2000,c.addressof(buf))
    n=lib.ioctl(fd,0xc0185502,c.byref(b));assert n>=0,c.get_errno()
    return buf.raw[:n]
seq=0
def tx(op,*args,status=0x2001):
    global seq
    def read():
        raw=usb();n,k,code,t=struct.unpack_from('<IHHI',raw);assert n==len(raw) and t==seq
        return k,code,raw[12:]
    usb(struct.pack('<IHHI'+'I'*len(args),12+4*len(args),1,op,seq,*args))
    k,code,data=read()
    if k==2:
        assert code==op and status==0x2001
        k,code,_=read()
    assert k==3 and code==status,(k,hex(code));seq+=1
    return data

def parse(d):
    def get(fmt):
        nonlocal d
        v=struct.unpack_from('<'+fmt,d);d=d[struct.calcsize('<'+fmt):];return v
    def string():
        n,=get('B');return get(str(n*2)+'s')[0].decode('utf-16le').rstrip('\0')
    def array():return get('H'*get('I')[0])
    assert get('HIH')==(100,0,0) and string()=='' and get('H')==(0,)
    a=[array() for _ in range(5)];assert a==[tuple(range(0x1001,0x100a)),(),(),(),(0x3001,0x3801)]
    print('PASS DeviceInfo 100 extension=0',a,[string() for _ in range(4)]);assert not d


def ids(*args):
    raw = tx(*args)
    count, = struct.unpack_from('<I', raw)
    return struct.unpack('<' + 'I' * count, raw[4:])


def partial(handle, size):
    usb(struct.pack('<IHHII', 16, 1, 0x1009, seq, handle))
    data = b''.join(usb() for _ in range(4))
    assert struct.unpack_from('<IHHI', data) == (size + 12, 2, 0x1009, seq)
    expected = Path('/first.JPG').read_bytes()
    assert len(data) == 16384 and len(data) - 12 < size == len(expected)
    assert data[12:] == expected[:len(data) - 12]
    print('PASS partial JPEG', len(data) - 12, 'of', size)
    Path('/old-handle').write_text(str(handle))
    Path('/started').touch()
    for _ in range(500):
        if Path('/reattached').exists():
            break
        time.sleep(.05)
    assert Path('/reattached').exists()
    for msg in (None, struct.pack('<IHHII', 16, 1, 0x1009, seq + 1, handle)):
        try:
            usb(msg)
        except AssertionError as error:
            assert error.args == (errno.ENODEV,), error
        else:
            raise RuntimeError('stale descriptor accepted')
    print('PASS stale USB descriptor refused read and write with ENODEV')


fresh = sys.argv[1] == 'fresh'
parse(tx(0x1001))
if fresh:
    old = int(Path('/old-handle').read_text())
    tx(0x1009, old, status=0x2003)
tx(0x1002, 7)
if fresh:
    tx(0x1008, old, status=0x2009)
    tx(0x1009, old, status=0x2009)
    print('PASS stale PTP session closed and old handle denied')
storage, = ids(0x1004)
assert struct.unpack_from('<HHH', tx(0x1005, storage)) == (3, 2, 1)
image, = ids(0x1007, storage, 0x3801, 0)
folders = ids(0x1007, storage, 0x3001, 0)
assert len(folders) == 2 and image not in folders
assert tx(0x1006, storage, 0, 0) == struct.pack('<I', 3)
meta = tx(0x1008, image)
size, = struct.unpack_from('<I', meta, 8)
parent, = struct.unpack_from('<I', meta, 38)
assert parent in folders and ids(0x1007, storage, 0x3801, parent) == (image,)
assert struct.unpack_from('<IHHIH3I4IHII', meta) == (
    storage, 0x3801, 1, size, 0, 0, 0, 0, 768, 512, 24, parent, 0, 0, 0)
for h in folders:
    tx(0x1009, h, status=0x2009)
for op, args in [(0x100b, (image, 0)), (0x100c, (storage, parent)), (0x100d, ()),
                 (0x100f, (storage,)), (0x9804, (image, 0xdc07)), (0x95c2, (image, 0, 0))]:
    tx(op, *args, status=0x2005)
print('PASS read-only PTP metadata and mutation refusals')
if fresh:
    assert size == Path('/fresh.JPG').stat().st_size
    tx(0x1003)
else:
    partial(image, size)
os.close(fd)
