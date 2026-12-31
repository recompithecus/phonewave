"""Independent owner-side checks on the executed daemon and actual kernel mounts."""
from pathlib import Path
import os
import stat
import resource
import sys

from mtp_config import settings


def require(ok, what):
    if not ok:
        raise RuntimeError(what)


class UnsafePermissions(RuntimeError):
    def __init__(self, path, actual, mode):
        self.path, self.actual = path, actual
        uid, gid, bits = actual
        super().__init__(f'{path}: {uid}:{gid} {bits:04o}, expected 61001:61001 {mode:04o}')


def permissions(path, mode):
    info = Path(path).lstat()
    actual = info.st_uid, info.st_gid, stat.S_IMODE(info.st_mode)
    if actual != (61001, 61001, mode):
        raise UnsafePermissions(path, actual, mode)


def mount_id(path):
    fd = os.open(path, os.O_PATH | os.O_DIRECTORY | os.O_NOFOLLOW)
    try:
        for line in Path(f'/proc/self/fdinfo/{fd}').read_text().splitlines():
            if line.startswith('mnt_id:'):
                return line.split()[1]
        raise RuntimeError('missing mount id')
    finally:
        os.close(fd)


def inspect(pid, kind, argv):
    proc = Path('/proc') / str(int(pid))
    status = dict(line.split(':', 1) for line in (proc / 'status').read_text().splitlines())
    for name in ('Uid', 'Gid'):
        require(status[name].split() == ['61001'] * 4, name)
    for name in ('CapInh', 'CapPrm', 'CapEff', 'CapBnd', 'CapAmb'):
        require(int(status[name], 16) == 0, name)
    require(not status['Groups'].strip() and int(status['NoNewPrivs']) == 1, 'privileges')
    require(int(status['PPid']) == 1, 'direct child')
    require((proc / 'cmdline').read_bytes() == argv, 'argv')
    for limit, value in ((resource.RLIMIT_AS, 128 << 20), (resource.RLIMIT_NPROC, 16),
                         (resource.RLIMIT_NOFILE, 64), (resource.RLIMIT_CORE, 0)):
        require(resource.prlimit(int(pid), limit) == (value, value), 'resource limits')
    require(not (proc / 'environ').read_bytes(), 'environment')
    for ns in ('ipc', 'net', 'mnt'):
        require(not (proc / 'ns' / ns).samefile('/proc/1/ns/' + ns), ns)
    root = proc / 'root'
    require(os.statvfs(root).f_flag & os.ST_RDONLY, 'root must be read-only')
    require((root / 'ffs').samefile('/ffs'), 'FFS mount identity')
    permissions('/ffs', 0o500)
    for i in range(4):
        permissions(f'/ffs/ep{i}', 0o600)
    mounts = {line.split()[4]: line for line in Path('/proc/self/mountinfo').read_text().splitlines()}
    require(f' - functionfs {kind} ' in mounts['/ffs'], 'wrong FunctionFS mount')
    targets = []
    for fd in (proc / 'fd').iterdir():
        if int(fd.name) > 2:
            target = os.readlink(fd)
            targets.append(target)
    return root, mounts, targets, status['Name'].strip()


def inspect_ptp(pid):
    argv = b'/bin/python3\0-BS\0/guest-launch.py\0ptp\0'
    root, mounts, targets, _ = inspect(pid, 'ptp', argv)
    require(set(os.listdir(root)) == {'ffs', 'album'}, 'camera root contents')
    require(sorted(Path(path).name for path in targets) == [f'ep{i}' for i in range(4)], targets)
    for fd in (root.parent / 'fd').iterdir():
        if int(fd.name) > 2:
            require(any(fd.samefile(f'/ffs/ep{i}') for i in range(4)), 'unexpected camera fd')
    album = root / 'album'
    require(album.samefile('/album') and ' - tmpfs ' in mounts['/album'], 'album mount identity')
    fs = os.statvfs(album)
    flags = os.ST_RDONLY | os.ST_NOSUID | os.ST_NODEV | os.ST_NOEXEC
    require(fs.f_flag & flags == flags, 'album flags')
    require(fs.f_blocks * fs.f_frsize == 1 << 20 and fs.f_files == 16, 'album limits')
    print(f'PASS PTP isolation pid={pid}: ro root, ro album 1MiB/16, four FFS descriptors, '
          'UID/GID 61001, private ipc/net/mnt, no caps, limits verified', flush=True)


def inspect_mtp(pid):
    root, mounts, targets, name = inspect(pid, 'mtp', b'/umtprd\0-conf\0/umtprd.conf\0')
    require(name == 'umtprd', 'direct child')
    for target in targets:
        require(target.startswith(('/ffs/', '/sandbox/ffs/', '/umtprd', 'anon_inode:', 'socket:')),
                f'unexpected descriptor {target}')
    require(set(os.listdir(root)) == {'umtprd', 'nix', 'ffs', 'data', 'umtprd.conf'}, 'root contents')
    require((root / 'umtprd.conf').read_bytes() == settings('/ffs', '/data/export').encode(), 'config')
    require(os.statvfs(root).f_flag & os.ST_RDONLY, 'root must be read-only')
    require((root / 'data').samefile('/data') and (root / 'ffs').samefile('/ffs'), 'mount identity')
    data = root / 'data'
    parent = data.lstat()
    require((parent.st_uid, parent.st_gid, parent.st_mode) == (0, 0, stat.S_IFDIR | 0o555),
            'data parent must be root-owned and nonwritable')
    require(set(os.listdir(data)) == {'export', 'staging'}, 'unexpected data layout')
    for name in ('export', 'staging'):
        child = data / name
        require(stat.S_ISDIR(child.lstat().st_mode) and child.samefile('/data/' + name), name)
        permissions(child, 0o700)
        require(mount_id(child) == mount_id(data), 'separate data mounts')
    require(' - tmpfs ' in mounts['/data'], 'expected tmpfs')
    require({'nosuid', 'nodev', 'noexec'} <= set(mounts['/data'].split()[5].split(',')), 'export flags')
    fs = os.statvfs(data)
    require(fs.f_blocks * fs.f_frsize == 4 << 20 and fs.f_files == 128, 'export limits')
    print(f'PASS isolation pid={pid}: uid/gid=61001 groups=none caps=0 NNP=1 private ipc/net/mnt '
          'ro root; export+staging 0700 same tmpfs 4MiB/128; FFS 0500/0600', flush=True)


try:
    {'ptp': inspect_ptp, 'mtp': inspect_mtp}[sys.argv[1]](sys.argv[2])
except UnsafePermissions as error:
    print(f'UNSAFE {sys.argv[1]} {error}', flush=True)
    if error.path == sys.argv[3] and error.actual == (61001, 61001, 0o640):
        sys.exit(42)  # Exact injected fault, still a terminal refusal.
    raise
