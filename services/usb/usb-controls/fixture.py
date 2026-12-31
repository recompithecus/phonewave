"""Safety boundary for disposable Linux fixtures, not a live configfs backend."""

import os
from pathlib import Path
import stat
import sys


def require(condition, reason):
    if not condition:
        raise ValueError(reason)


def run(main):
    try:
        main(*sys.argv[1:])
    except (ValueError, OSError, RuntimeError) as error:
        sys.exit(f"{Path(sys.argv[0]).name}: {error}")


def canonical(name):
    path = Path(name)
    require(path.is_absolute() and path.resolve(strict=True) == path,
            'expected an absolute path without symlinks')
    require('\n' not in name and '\r' not in name, 'invalid path')
    return path


def mount(path):
    # st_dev alone misses bind mounts on the same filesystem.
    fd = os.open(path, os.O_PATH | os.O_NOFOLLOW)
    try:
        for line in Path(f'/proc/self/fdinfo/{fd}').read_text().splitlines():
            if line.startswith('mnt_id:'):
                return line.split()[1]
        raise ValueError('cannot verify mount')
    finally:
        os.close(fd)


def ordinary_mount(path):
    ident = mount(path)
    for line in Path('/proc/self/mountinfo').read_text().splitlines():
        if line.split()[0] == ident:
            filesystem = line.split(' - ', 1)[1].split()[0]
            require(filesystem not in ('configfs', 'sysfs', 'proc', 'devtmpfs'),
                    'not a disposable filesystem')
            return ident
    raise ValueError('unknown mount')


def regular(path):
    info = path.lstat()
    require(stat.S_ISREG(info.st_mode) and info.st_nlink == 1 and
            info.st_uid == os.geteuid(), f'unsafe file: {path}')
    return info


def validate(name):
    require(os.environ.get('USB_CONTROLS_OFFLINE') == '1', 'offline mode required')
    root = canonical(name)
    ident = ordinary_mount(root)
    info = root.stat()
    require(stat.S_ISDIR(info.st_mode) and info.st_uid == os.geteuid() and
            stat.S_IMODE(info.st_mode) == 0o700, 'expected a private gadget directory')
    functions = root / 'functions'
    config = root / 'configs/c.1'
    for path in (functions, config.parent, config):
        require(stat.S_ISDIR(path.lstat().st_mode) and mount(path) == ident,
                f'unsafe directory: {path}')
    regular(root / '.usb-controls-fixture')
    require(regular(root / 'UDC').st_size == 0, 'gadget already bound')

    # Never descend through a link. Only function associations may be links.
    pending = [root]
    while pending:
        for path in pending.pop().iterdir():
            item = path.lstat()
            require(mount(path) == ident and item.st_uid == os.geteuid(),
                    f'foreign mount or owner: {path}')
            if stat.S_ISLNK(item.st_mode):
                raw = path.readlink()
                target = functions / raw.name
                require(path.parent == config and raw.name not in ('', '..') and
                        raw in (target, Path('../../functions') / raw.name) and
                        stat.S_ISDIR(target.lstat().st_mode), f'unsafe function link: {path}')
            elif stat.S_ISDIR(item.st_mode):
                pending.append(path)
            else:
                regular(path)
    return root
