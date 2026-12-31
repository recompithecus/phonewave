"""Only the isolated guest's usb-bind.service may enter this test."""
from pathlib import Path
import sys

from guest import cmd
from dummy_gadget import gadget


if (__name__ != '__main__' or not __debug__ or len(sys.argv) != 1
        or Path(__file__).resolve() != Path('/etc/usb-test/bind.py')
        or '0::/system.slice/usb-bind.service' not in Path('/proc/self/cgroup').read_text().splitlines()):
    raise SystemExit('requires isolated usb-bind.service')

Path('/run/bind-started').touch(exist_ok=False)
assert 'iifname "usb0" jump usb_only' in cmd('nft', '-n', 'list', 'table', 'inet', 'usb_local').stdout
rules = cmd('nft', '-n', 'list', 'table', 'inet', 'usb_ssh').stdout
assert 'tcp dport 22 drop' in rules and 'tcp sport 22 drop' in rules
gadget()
