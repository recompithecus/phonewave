"""Independent owner-side checks on the executed daemon and actual kernel mounts."""
from pathlib import Path
import os
import stat
import sys

from mtp_config import settings


def require(ok, what):
    if not ok:
        raise RuntimeError(what)


def permissions(path, mode):
    info = Path(path).lstat()
    require((info.st_uid, info.st_gid, stat.S_IMODE(info.st_mode)) == (61001, 61001, mode),
            f'{path}: unexpected ownership or mode {info}')


def mount_id(path):
    fd = os.open(path, os.O_PATH | os.O_DIRECTORY | os.O_NOFOLLOW)
    try:
        for line in Path(f'/proc/self/fdinfo/{fd}').read_text().splitlines():
            if line.startswith('mnt_id:'):
                return line.split()[1]
        raise RuntimeError('missing mount id')
    finally:
        os.close(fd)


def inspect(pid):
    proc = Path('/proc') / str(int(pid))
    status = dict(line.split(':', 1) for line in (proc / 'status').read_text().splitlines())
    for name in ('Uid', 'Gid'):
        require(status[name].split() == ['61001'] * 4, name)
    for name in ('CapInh', 'CapPrm', 'CapEff', 'CapBnd', 'CapAmb'):
        require(int(status[name], 16) == 0, name)
    require(not status['Groups'].strip() and int(status['NoNewPrivs']) == 1, 'privileges')
    require(int(status['PPid']) == 1 and status['Name'].strip() == 'umtprd', 'direct child')
    require((proc / 'cmdline').read_bytes() == b'/umtprd\0-conf\0/umtprd.conf\0', 'argv')
    require(not (proc / 'environ').read_bytes(), 'environment')
    for ns in ('ipc', 'net', 'mnt'):
        require(not (proc / 'ns' / ns).samefile('/proc/1/ns/' + ns), ns)
    root = proc / 'root'
    permissions('/ffs', 0o500)
    for i in range(4):
        permissions(f'/ffs/ep{i}', 0o600)
    mounts = {line.split()[4]: line for line in Path('/proc/self/mountinfo').read_text().splitlines()}
    require(' - functionfs mtp ' in mounts['/ffs'], 'wrong FunctionFS mount')
    for fd in (proc / 'fd').iterdir():
        if int(fd.name) > 2:
            target = os.readlink(fd)
            require(target.startswith(('/ffs/', '/sandbox/ffs/', '/umtprd', 'anon_inode:', 'socket:')),
                    f'unexpected descriptor {target}')
    return root, mounts


def inspect_mtp(pid):
    root, mounts = inspect(pid)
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


if sys.argv[1] != 'mtp':
    raise ValueError('unknown responder')
inspect_mtp(sys.argv[2])
