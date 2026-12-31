"""Collect only the modules and synthetic data needed by the initramfs."""

from pathlib import Path
import subprocess
import sys

sys.path.insert(0, str(Path(__file__).resolve().parents[1]))
from attributes import PROFILES, disk_attributes, hid_attributes
from mtp_config import settings


def modules(source, target):
    [depfile] = source.glob('lib/modules/*/modules.dep')
    deps = {}
    by_name = {}
    for line in depfile.read_text().splitlines():
        path, rest = line.split(':', 1)
        deps[path] = rest.split()
        by_name[Path(path).name.split('.')[0]] = path
    loaded = set()

    def collect(path):
        if path in loaded:
            return
        for dep in deps[path]:
            collect(dep)
        out = target / Path(path).name.removesuffix('.xz')
        with out.open('xb') as stream:
            subprocess.run(['xz', '-dc', depfile.parent / path], stdout=stream, check=True)
        with (target / 'load').open('a') as script:
            script.write(f'insmod /{out.name}\n')
        loaded.add(path)

    for name in ['configfs', 'dummy_hcd', 'libcomposite', 'usb_f_mass_storage',
                 'usb_f_fs', 'usb_f_midi', 'usb_f_hid', 'sd_mod', 'usb-storage', 'usbhid', 'hid-generic', 'evdev']:
        if name in by_name:
            collect(by_name[name])


root = Path(sys.argv[2])
modules(Path(sys.argv[1]), root)
groups = {name: hid_attributes(name) for name in PROFILES}
groups['disk'] = disk_attributes('/disk.img')
for group, attrs in groups.items():
    (root / group).mkdir()
    for key, value in attrs.items():
        (root / group / key).write_bytes(value)
(root / 'expected').write_bytes(b'USB offline guest\n'.ljust(512, b'\0'))
(root / 'sandbox/umtprd.conf').write_text(settings('/ffs', '/data/export'))
