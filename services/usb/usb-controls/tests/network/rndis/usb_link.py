"""Only the pinned dummy controller and its RNDIS peer in the NIC-free guest."""

import os
from pathlib import Path
import re
import subprocess

net = Path('/sys/class/net')
g = Path('/sys/kernel/config/usb_gadget/virtual')
udc = 'dummy_udc.0'
platform = Path('/sys/devices/platform')
H = platform / 'dummy_hcd.0'
G = platform / udc
pc = ['ip', 'netns', 'exec', 'usb0']


def require(ok, reason):
    if not ok:
        raise RuntimeError(reason)


def peer_cmd(*args):
    return subprocess.check_output(pc + list(args), text=True, timeout=2).strip()


def controller():
    require(
        __debug__
        and os.geteuid() == 0
        and os.uname().release == '6.18.53'
        and os.uname().nodename == 'phone'
        and not Path('/usb-test-initramfs').exists()
        and Path('/proc/1/comm').read_text().strip() == 'systemd'
        and 'scratch_usb_net=1' in Path('/proc/cmdline').read_text().split()
        and Path(__file__).resolve() == Path('/etc/usb-test/usb_link.py'),
        'not the test VM',
    )
    devices = Path('/sys/class/udc')
    require(
        os.listdir(devices) == [udc]
        and (devices / udc).resolve(strict=True).is_relative_to(G)
        and H.is_dir(),
        'expected sole dummy controller',
    )


def host_path(path, name, address):
    relative = str(path.relative_to(H))
    require(
        re.fullmatch(r'usb(\d+)/\1-1/\1-1:1\.0/net/' + re.escape(name), relative)
        and (path.parents[1] / 'driver').resolve(strict=True).name == 'rndis_host'
        and address == '02:aa:bb:00:00:12',
        'wrong host ancestry or address',
    )
    return path.parents[2]


def validate(require_veth, link):
    check_identity(link)


def check_identity(link):
    controller()
    require(set(os.listdir(net)) == {'lo', 'usb0', 'other', 'vpn', 'uplink'}, 'guest topology')
    require(
        link.resolve(strict=True) == G / 'gadget.0/net/usb0'
        and (link / 'address').read_text().strip() == '02:aa:bb:00:00:11',
        'gadget ancestry',
    )
    config = g / 'configs/c.1'
    require(
        list(g.parent.iterdir()) == [g]
        and (g / 'UDC').read_text().strip() == udc
        and os.listdir(g / 'functions') == ['rndis.usb0']
        and [p.name for p in config.iterdir() if p.is_symlink()] == ['rndis.usb0']
        and (config / 'rndis.usb0').samefile(g / 'functions/rndis.usb0'),
        'RNDIS binding',
    )
    names = set(peer_cmd('ls', '-1', '/sys/class/net').split())
    if names == {'lo'} and (link / 'carrier').read_text().strip() == '0':
        return  # Revocation still needs to run after virtual peer removal in dummy_hcd.
    require(names == {'lo', 'end'}, 'peer topology')
    host_path(
        Path(peer_cmd('readlink', '-e', '/sys/class/net/end')),
        'end',
        peer_cmd('cat', '/sys/class/net/end/address'),
    )
