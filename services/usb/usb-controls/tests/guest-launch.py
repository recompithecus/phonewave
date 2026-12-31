"""Fixed guest-only privileged setup; exec the responder directly, never a command."""
import ctypes
import os
from pathlib import Path
import resource
import signal
import sys

from mtp_config import settings

LIBC = ctypes.CDLL(None, use_errno=True)
BIND, REMOUNT, PRIVATE, REC = 4096, 32, 1 << 18, 16384
RDONLY, NOSUID, NODEV = 1, 2, 4
PR_CAPBSET_DROP, PR_SET_NO_NEW_PRIVS = 24, 38


def checked(result):
    if result != 0:
        error = ctypes.get_errno()
        raise OSError(error, os.strerror(error))


def mount(source, target, flags):
    checked(LIBC.mount(source, target, None, ctypes.c_ulong(flags), None))


def isolate(root, storage):
    if (os.getppid() != 1 or not Path('/usb-test-initramfs').is_file() or
            'usb_dummy_test' not in Path('/proc/cmdline').read_text().split() or
            os.listdir('/sys/class/udc') != ['dummy_udc.0'] or
            Path.cwd() != Path('/sys/kernel/config/usb_gadget/test') or
            Path('UDC').read_text().strip()):
        raise PermissionError('not an unbound test guest')
    last = int(Path('/proc/sys/kernel/cap_last_cap').read_text())
    os.umask(0o077)
    os.unshare(os.CLONE_NEWNS | os.CLONE_NEWIPC | os.CLONE_NEWNET)
    mount(None, b'/', PRIVATE | REC)
    mount(root, root, BIND)
    mount(None, root, REMOUNT | BIND | RDONLY | NODEV | NOSUID)
    for path in (b'/ffs', storage):
        mount(path, root + path, BIND)
    os.chroot(root)
    os.chdir('/')
    os.closerange(3, resource.getrlimit(resource.RLIMIT_NOFILE)[0])
    for limit, value in ((resource.RLIMIT_AS, 128 << 20), (resource.RLIMIT_NPROC, 16),
                         (resource.RLIMIT_NOFILE, 64), (resource.RLIMIT_CORE, 0)):
        resource.setrlimit(limit, (value, value))
    for cap in range(last + 1):
        checked(LIBC.prctl(PR_CAPBSET_DROP, cap, 0, 0, 0))
    checked(LIBC.prctl(PR_SET_NO_NEW_PRIVS, 1, 0, 0, 0))
    os.setgroups([])
    os.setresgid(61001, 61001, 61001)
    os.setresuid(61001, 61001, 61001)


def launch_mtp(fault):
    isolate(b'/sandbox', b'/data')
    if os.access('/data', os.W_OK) or not all(
            os.access('/data/' + name, os.R_OK | os.W_OK | os.X_OK)
            for name in ('export', 'staging')):
        raise PermissionError('unsafe data directory permissions')
    if Path('/umtprd.conf').read_bytes() != settings('/ffs', '/data/export').encode():
        raise PermissionError('unexpected responder config')
    if Path('/umtprd.conf.d').exists():
        raise PermissionError('config fragments not permitted')
    signal.alarm(45)
    args = ['/umtprd', '-conf']
    if fault != 'early':
        args.append('/umtprd.conf')
    os.execve('/umtprd', args, {})


try:
    if sys.argv[1] == 'ptp':
        from ptp_camera import serve
        isolate(b'/camera', b'/album')
        signal.alarm(45)
        serve()
    elif sys.argv[1] == 'mtp':
        launch_mtp(sys.argv[2])
    else:
        raise ValueError('unknown responder')
except Exception as exc:
    print('launcher refused:', repr(exc), flush=True)
    sys.exit(78)
