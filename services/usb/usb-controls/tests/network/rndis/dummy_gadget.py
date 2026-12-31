"""Shared setup for the isolated RNDIS guest. No standalone entry point."""
import os
from pathlib import Path

from guest import cmd
from usb_link import controller, g, net, udc


def gadget():
    if not __debug__ or Path(__file__).resolve() != Path('/etc/usb-test/dummy_gadget.py'):
        raise SystemExit('requires guarded RNDIS guest')
    assert os.listdir(net) == ['lo'] and not list(Path('/sys/class/udc').glob('*'))
    for mod in ['libcomposite', 'usb_f_rndis', 'rndis_host', 'dummy_hcd']:
        cmd('modprobe', mod)
    controller()
    assert not list(g.parent.iterdir())
    g.mkdir()
    (g / 'configs/c.1').mkdir()
    f = g / 'functions/rndis.usb0'
    f.mkdir()
    for key, value in [
        ('idVendor', '0x1d6b'),
        ('idProduct', '0x0104'),
        ('max_speed', 'high-speed'),
        ('functions/rndis.usb0/dev_addr', '02:aa:bb:00:00:11'),
        ('functions/rndis.usb0/host_addr', '02:aa:bb:00:00:12'),
    ]:
        (g / key).write_text(value)
    (g / 'configs/c.1/rndis.usb0').symlink_to(f)
    (g / 'UDC').write_text(udc)
