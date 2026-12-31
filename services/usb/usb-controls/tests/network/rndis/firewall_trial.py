"""Exercise the real generated NixOS firewall in a NIC-free disposable guest."""

from pathlib import Path
from guest import cmd, lease, record, ssh_check, echo
from input_trial import check, listeners
from usb_link import net, g

events = Path('/run/fw-events')
prior = Path('/var/lib/nftables/deletions.nft')


def table(name, handles=False):
    return cmd('nft', '-an' if handles else '-n', 'list', 'table', 'inet', name).stdout


def system(*args, check=True):
    return cmd('systemctl', *args, check=check)


def prepare(profile):
    print('PROFILE', profile)
    system('is-active', 'usb-boundary.service', 'nftables.service')
    print(system('cat', 'nftables.service', 'usb-bind.service').stdout)
    first = events.read_text().splitlines()
    record(
        'boundary before validated boot firewall',
        first[0] == 'BOUNDARY' and first[1].startswith('CHECK ') and first[2].startswith('PASS '),
    )
    original = table('nixos-fw')
    print('GENERATED', original)
    trust = next(line for line in original.splitlines() if 'trusted interfaces' in line)
    record('trust profile', ('usb0' in trust) == (profile == 'trusted'))
    if profile == 'scoped':
        record(
            'specific permits',
            all(
                x in original
                for x in [
                    'iifname "usb0" meta nfproto 2 udp dport 67 accept',
                    'iifname "usb0" tcp dport 22 accept',
                ]
            ),
        )
    else:
        record(
            'global SSH',
            any(
                l.strip() in ['tcp dport 22 accept', 'tcp dport { 22 } accept']
                for l in original.splitlines()
            ),
        )
    local = table('usb_local', True)
    print('LOCAL', local)
    record(
        'USB-only before bind',
        'iifname "usb0" jump usb_only' in local
        and 'drop' in local and 'tcp dport' not in local and 'jump grant_ssh' in local
        and 'tcp dport 22 drop' in table('usb_ssh')
        and not g.exists(),
    )
    # Inject after a successful boot, before binding. This is not a failed cold boot.
    backup = prior.read_bytes()
    system('stop', 'nftables.service')
    assert not g.exists() and 'usb0' not in [p.name for p in net.iterdir()]
    try:
        prior.write_bytes(backup + b'not valid guest firewall syntax\n')
        bad = system('start', 'usb-bind.service', check=False)
        print('FAULT', bad.returncode, bad.stderr, events.read_text())
        record(
            'real failed validation prevented bind',
            bad.returncode != 0
            and system('is-failed', 'nftables.service', check=False).returncode == 0
            and 'syntax error' in events.read_text()
            and not Path('/run/bind-started').exists()
            and not g.exists()
            and not (net / 'usb0').exists()
            and table('usb_local', True) == local,
        )
    finally:
        prior.write_bytes(backup)
    system('reset-failed', 'nftables.service')
    system('start', 'usb-bind.service')
    record(
        'real dependency retry bound dummy',
        (g / 'UDC').read_text().strip() == 'dummy_udc.0'
        and table('nixos-fw') == original
        and table('usb_local', True) == local,
    )
    for name in ['usb-boundary.service', 'sysinit.target', 'nftables.service', 'usb-bind.service']:
        print(
            'START',
            name,
            system('show', '-p', 'ActiveEnterTimestampMonotonic', '--value', name).stdout.strip(),
        )


def reload(phase):
    before = table('nixos-fw')
    prev = table('nixos-fw', True)
    held = [table(n, True) for n in ('usb_local', 'usb_ssh')]
    old = prior.read_bytes()
    count = events.read_text().count('PASS ')
    system('reload', 'nftables.service')
    record(
        phase + ' reload checked generated file',
        events.read_text().count('PASS ') == count + 1 and prior.read_bytes() == old,
    )
    record(
        phase + ' identical NixOS rules reinstalled',
        table('nixos-fw') == before and table('nixos-fw', True) != prev,
    )
    record(
        phase + ' private tables and handles intact',
        held == [table(n, True) for n in ('usb_local', 'usb_ssh')],
    )


def exercise(s, controls, addr):
    seen = listeners()
    owner = s.launch()
    s.request('status', 'ok off')
    check('initial', seen)
    reload('closed')
    ssh_check('closed reload', 'usb0', False)
    check('closed reload', seen)
    controls('closed reload')
    s.request('enable ssh', 'ok ssh')
    flows = s.streams('before reload')
    reload('granted')
    for host, p in zip(s.hosts, flows, strict=True):
        echo(p, 'SSH survived reload ' + host, 'test')
    ssh_check('new while granted', 'usb0', True)
    check('granted reload', seen)
    controls('granted reload')
    s.request('disable ssh', 'ok off')
    record('revoked existing server sessions', s.gate.state() == 'off' and not s.gate.sockets())
    ssh_check('revoked', 'usb0', False)
    check('revoked', seen)
    record('DHCP still works', lease('after reload') == addr)
    cmd('ip', '-n', 'usb0', '-6', 'neigh', 'flush', 'dev', 'end')
    cmd('ip', '-6', 'neigh', 'flush', 'dev', 'usb0')
    check('neighbor reset', seen)
    for ns, dev, target in [([], 'usb0', 'fd42::2'), (['-n', 'usb0'], 'end', 'fd42::1')]:
        row = cmd('ip', *ns, '-6', 'neigh', 'show', 'to', target, 'dev', dev).stdout
        print('ND', dev, row.strip())
        record('ND ' + dev, 'lladdr' in row and 'FAILED' not in row and 'INCOMPLETE' not in row)
    controls('final')
    owner.terminate()
    record('owner stopped', owner.wait(6) == 0 and not s.control.exists())
    print('FW-PASS')
