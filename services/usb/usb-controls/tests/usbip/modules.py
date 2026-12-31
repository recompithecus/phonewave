"""Collect only the modules needed by the initramfs."""

from pathlib import Path
import subprocess
import sys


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

    for name in [
        'configfs',
        'libcomposite',
        'usbip-vudc',
        'vhci-hcd',
        'usb_f_uac2',
        'usb_f_uvc',
        'snd-seq-midi',
        'usb_f_midi',
        'snd-usb-audio',
        'uvcvideo',
    ]:
        if name in by_name:
            collect(by_name[name])


root = Path(sys.argv[2])
modules(Path(sys.argv[1]), root)
