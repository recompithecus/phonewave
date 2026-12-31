from pathlib import Path as P
import sys, json, time
from midi import inspect_port

phase = sys.argv[1]
c = P('configs/c.1')
f = P('functions')
h = P('/sys/bus/usb/devices/1-1')
assert P('/retained-base').is_file() and P.cwd() == P('/sys/kernel/config/usb_gadget/test')
assert 'retained_base' in P('/proc/cmdline').read_text().split()
base = ['rndis.usb0', 'acm.GS0']
midi = phase in ('grant', 'prepared', 'regrant')
expect = set(base + ['midi.trial'] * midi)
assert {x.name for x in c.iterdir() if x.is_symlink()} == expect == {x.name for x in f.iterdir()}
for name in expect:
    assert (c / name).samefile(f / name)
assert P('os_desc/c.1').samefile(c)
paths = [c, f] + [f / x for x in base] + [c / x for x in base] + [P('os_desc/c.1')]
ids = {str(x): x.lstat().st_ino for x in paths}
print('IDENTITIES', phase, ids)
ref = P('/run/ids')
if phase == 'baseline':
    ref.write_text(json.dumps(ids))
assert ids == json.loads(ref.read_text())
if phase == 'prepared':
    assert not h.exists() and not P('UDC').read_text().strip()
    sys.exit(0)
assert P('UDC').read_text().strip() == 'dummy_udc.0' and 'dummy_hcd.0' in h.resolve().parts
assert (h / 'speed').read_text().strip() == '480'
raw = (h / 'descriptors').read_bytes()
print('DESC', phase, raw.hex())
assert len(raw) == 18 + int.from_bytes(raw[20:22], 'little') and raw[4:7] == b'\xef\x02\x01'
i = 18
classes = []
eps = []
while i < len(raw):
    l, t = raw[i : i + 2]
    assert l >= 2
    if t == 4:
        classes.append(raw[i + 5 : i + 8].hex())
    if t == 5:
        eps.append(raw[i + 2])
    i += l
print('CLASSES', classes, eps)
assert (
    i == len(raw)
    and len(classes) == raw[22] == 4 + 2 * midi
    and len(set(eps)) == len(eps) == 6 + 2 * midi
)
assert (
    classes[:2] == ['0202ff', '0a0000'] and classes[2].startswith('0202') and classes[3] == '0a0000'
)
if midi:
    assert classes[4:] == ['010100', '010300']
end = time.monotonic() + 4
while True:
    drivers = [(p / 'driver').resolve().name for p in sorted(h.glob('1-1:*'))]
    nets = [p for p in P('/sys/class/net').iterdir() if p.name != 'lo']
    tty = list(P('/sys/class/tty').glob('ttyACM*'))
    ports = list(P('/sys/class/sound').glob('midiC*'))
    if (
        len(tty) == 1
        and len(nets) == 2
        and len(ports) == 2 * midi
        and drivers == ['rndis_host'] * 2 + ['cdc_acm'] * 2 + ['snd-usb-audio'] * (2 * midi)
    ):
        break
    if time.monotonic() > end:
        raise ValueError((drivers, nets, tty, ports))
    time.sleep(0.04)
assert (
    tty[0].resolve().is_relative_to(h.resolve())
    and (P('/dev') / tty[0].name).is_char_device()
    and P('/dev/ttyGS0').is_char_device()
)
assert sum(p.resolve().is_relative_to(h.resolve()) for p in ports) == midi
controller = P('/sys/devices/platform/dummy_udc.0')
if midi:
    assert inspect_port(h.resolve())['number'] != inspect_port(controller)['number']
else:
    assert not list(P('/proc/asound').glob('card*/midi*'))
for n in nets:
    print('NET', n.resolve(), (n / 'address').read_text().strip())
    assert not int((n / 'flags').read_text(), 16) & 1
    assert all(
        int((n / 'statistics' / key).read_text()) == 0 for key in ['rx_packets', 'tx_packets']
    )
[gadget] = [p for p in nets if p.resolve().is_relative_to(controller)]
assert (gadget / 'address').read_text().strip() == '02:aa:bb:00:00:11'
[host] = [p for p in nets if p.resolve().is_relative_to(h.resolve())]
assert (host / 'address').read_text().strip() == '02:aa:bb:00:00:12'
# Descriptor bytes must return to the original profile on every rebind.
profile = P('/run/midi-desc' if midi else '/run/base-desc')
if phase in ('baseline', 'grant'):
    profile.write_bytes(raw)
assert profile.read_bytes() == raw
num = int((h / 'devnum').read_text())
last = P('/run/last')
assert not last.exists() or num > int(last.read_text())
last.write_text(str(num))
print(
    'ROW',
    json.dumps(
        dict(
            phase=phase,
            device=num,
            interfaces=len(classes),
            bytes=len(raw) - 18,
            drivers=','.join(drivers),
            net=host.name,
            tty=tty[0].name,
            raw=len(ports),
            endpoints=','.join(f'{x:02x}' for x in eps),
            identity=True,
        )
    ),
)
