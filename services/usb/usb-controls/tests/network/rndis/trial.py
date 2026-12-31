"""Guest only: cut the virtual USB port while a single SSH owner runs."""

import json
import os
from pathlib import Path
import sys
import time
from guest import (
    CLIENT,
    SERVER,
    cases,
    cmd,
    echo,
    lease,
    peer,
    policy,
    procs,
    record,
    snapshot,
    ssh_check,
    ssh_cmd,
    start,
    topology,
)
from usb_link import H, controller, g, host_path, net, peer_cmd, udc, check_identity


def until(pred):
    deadline = time.monotonic() + 7
    while not pred():
        if time.monotonic() > deadline:
            raise TimeoutError((os.listdir(net), cmd('ip', '-br', 'link').stdout))
        time.sleep(0.06)


def gadget():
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


def move():
    until(lambda: len([p for p in net.iterdir() if p.resolve().is_relative_to(H)]) == 1)
    [p] = [p for p in net.iterdir() if p.resolve().is_relative_to(H)]
    usb = host_path(p.resolve(strict=True), p.name, (p / 'address').read_text().strip())
    print('PAIR', p.resolve(), (net / 'usb0').resolve())
    num = int((usb / 'devnum').read_text())
    bus = usb.parent.name
    port = usb.parent / (bus[3:] + '-0:1.0') / (bus + '-port1') / 'disable'
    assert port.is_file() and port.resolve().is_relative_to(H)
    cmd('ip', 'link', 'set', p.name, 'netns', 'usb0', 'name', 'end')
    check_identity(net / 'usb0')
    print('PEER', peer_cmd('readlink', '-e', '/sys/class/net/end'))
    for d in ['lo', 'end']:
        cmd('ip', '-n', 'usb0', 'link', 'set', d, 'up')
    cmd('ip', '-n', 'usb0', 'addr', 'add', 'fd42::2/64', 'dev', 'end', 'nodad')
    until(lambda: '172.16.42.1/' in cmd('ip', 'addr', 'show', 'usb0').stdout)
    addr = lease('enumerated')
    cmd('ip', '-n', 'usb0', 'addr', 'add', addr + '/24', 'dev', 'end')
    for fam, dest in [('-4', '172.16.42.1'), ('-6', 'fd42::1')]:
        route = cmd('ip', '-n', 'usb0', fam, 'route', 'get', dest).stdout
        print('ROUTE', route.strip())
        assert 'dev end' in route
    status = cmd('networkctl', 'status', 'usb0', '--no-pager').stdout
    assert '10-usb.network' in status
    print('NETWORKD', [line.strip() for line in status.splitlines() if '10-usb.network' in line])
    return port, num, addr


def stamp(phase, num):
    d = {
        k: int((net / 'usb0' / k).read_text())
        for k in [
            'ifindex',
            'carrier',
            'carrier_down_count',
            'statistics/rx_bytes',
            'statistics/tx_bytes',
        ]
    }
    print('SAMPLE', json.dumps(dict(phase=phase, device=num, **d)))
    return d


def controls(phase):
    echo(wireless, phase + ' wireless', '::ffff:192.0.2.1 test')
    echo(sentinel, phase + ' VPN', 'test')
    record(phase + ' defaults DNS and rules', protected() == guard)


def protected():
    return (
        [cmd('ip', f, 'route', 'show', 'default').stdout for f in ('-4', '-6')]
        + snapshot()[1:2]
        + snapshot()[3:]
    )


def stop(owner):
    owner.terminate()
    assert owner.wait(6) == 0 and not s.control.exists()


def revoked(kind):
    until(lambda: 'reason=' + kind + ' ' in s.owner_log.read_text())
    record(
        kind + ' revoked',
        s.gate.state() == 'off' and not s.gate.sockets() and not s.gate.marker.exists(),
    )
    s.request('status', 'ok off')


def old(flows):
    for host, p in zip(s.hosts, flows, strict=True):
        record('old session gone ' + host, p.wait(6) == 255 and p.stdout.read() == '')


if (not __debug__ or Path(__file__).resolve() != Path('/etc/usb-test/trial.py')
        or sys.argv[1:] not in ([], ['input-only'])):
    raise SystemExit('requires guarded RNDIS trial')
cmd(
    'nft',
    '-f',
    '-',
    data="""table inet early {
 chain incoming {type filter hook input priority -320; policy accept; iifname "usb0" tcp dport 22 drop;}
 chain outgoing {type filter hook output priority -320; policy accept; oifname "usb0" tcp sport 22 drop;}
}""",
)
rules = cmd('nft', '-n', 'list', 'table', 'inet', 'early').stdout
record(
    'SSH denied before USB bind and peer activation',
    all(
        rule in rules
        for rule in ('iifname "usb0" tcp dport 22 drop', 'oifname "usb0" tcp sport 22 drop')
    ),
)
policy()
gadget()
topology(rndis=True)
port, num, addr = move()
print('PORT', port, num, addr)
Path('/run/synthetic-topology').touch(exist_ok=False)
Path('/run/ssh-peer').write_text(addr)
import ssh_trial as s

s.net.install()
s.gate.disable()
assert s.gate.state() == 'off'
cmd('nft', 'delete', 'table', 'inet', 'early')
Path('/run/ssh-echo.py').write_text(s.REMOTE)
sentinel = start(*ssh_cmd('vpn', 'fd45::1'), 'cat')
server = start(*peer('uplink'), sys.executable, '-c', SERVER)
assert server.stdout.readline().strip() == 'ready'
wireless = start(sys.executable, '-c', CLIENT, '192.0.2.2')
guard = protected()
controls('initial')
if sys.argv[1:] == ["input-only"]:
    from input_trial import exercise
    exercise(s, controls, addr)
    Path('/run/cases.json').write_text(json.dumps(cases))
    for p in procs:
        p.terminate()
    sys.exit(0)
owner = s.launch()
print('CONTINUOUS', owner.pid)
s.request('status', 'ok off')
ssh_check('initial', 'usb0', False)
s.request('enable ssh', 'ok ssh')
ssh_check('bad-key', 'usb0', False, 'unknown')
before = stamp('before', num)
flows = s.streams('authorized')
after = stamp('after', num)
record(
    'gadget RX and TX advanced',
    all(after[k] > before[k] for k in ['statistics/rx_bytes', 'statistics/tx_bytes']),
)
s.request('disable ssh', 'ok off')
revoked('disable')
ssh_check('disabled', 'usb0', False)
controls('disabled')
s.request('enable ssh', 'ok ssh')
old(flows)
flows = s.streams('pre-cut')
prior = stamp('pre-cut', num)
token = s.gate.marker.read_text()
print('TOKEN', token)
print('CUT', port)
port.write_text('1')
until(
    lambda: (
        peer_cmd('ls', '-1', '/sys/class/net') == 'lo'
        and (net / 'usb0/carrier').read_text().strip() == '0'
    )
)
down = stamp('disconnected', num)
revoked('disconnect')
controls('disconnected')
port.write_text('0')
_, new, again = move()
assert again == addr and num != new
post = stamp('reconnected', new)
record('same gadget ifindex', prior['ifindex'] == down['ifindex'] == post['ifindex'])
record(
    'carrier transition',
    prior['carrier'] == 1
    and down['carrier'] == 0
    and post['carrier'] == 1
    and post['carrier_down_count'] >= down['carrier_down_count'] > prior['carrier_down_count'],
)
record('same owner and grant still off', s.gate.state() == 'off' and owner.poll() is None)
print('CONTINUOUS', owner.pid)
s.request('status', 'ok off')
ssh_check('reconnected', 'usb0', False)
s.request('enable ssh', 'ok ssh')
fresh = s.gate.marker.read_text()
print('TOKEN', fresh)
record('new carrier generation authorized', fresh != token and fresh == s.net.generation())
old(flows)
ssh_check('fresh', 'usb0', True)
controls('fresh')
stamp('fresh', new)
s.request('disable ssh', 'ok off')
stop(owner)
assert s.gate.state() == 'off' and not s.gate.sockets()
for p in procs:
    p.terminate()
print(s.owner_log.read_text())
Path('/run/cases.json').write_text(json.dumps(cases))
print('RNDIS-PASS')
