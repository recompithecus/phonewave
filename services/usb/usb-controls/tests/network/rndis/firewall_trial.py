"""Exercise the real generated NixOS firewall in a NIC-free disposable guest."""

from pathlib import Path
from lease_readback import snapshot, boot_ns
from input_policy import service
import signal
import time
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
    def held():
        return [snapshot(cmd('nft', '-a', 'list', 'table', 'inet', n).stdout, phase == 'granted')
                for n in ('usb_local', 'usb_ssh')]
    saved = held()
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
        all(old_text == new_text and left <= prior_left for (old_text, prior_left), (new_text, left)
            in zip(saved, held(), strict=True)),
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
    expire(s, owner, addr)
    owner.terminate()
    record('owner stopped', owner.wait(6) == 0 and not s.control.exists())
    print('FW-PASS')


def expire(s, owner, addr):
    # Existing synthetic owner and socket. No new traffic tests or timer refresh.
    fixture = service('fixture', addr, 18083)
    s.request('enable ssh', 'ok ssh')
    initial = s.gate.timers()
    lease = [row for row in s.owner_log.read_text().splitlines() if row.startswith('LEASE ')][-1]
    deadline = int(lease.split('deadline=')[1])
    print('RESERVED', deadline, boot_ns(), initial, flush=True)
    s.request('status', 'ok ssh')
    s.request('enable ssh', 'ok ssh')
    owner.send_signal(signal.SIGSTOP)
    try:
        status = Path(f'/proc/{owner.pid}/status')
        def stopped():
            return 'State:\tT (stopped)' in status.read_text()
        s.net.until(stopped)
        fixture_start = boot_ns()
        cmd('nft', '-f', '-', data=fixture.enable('usb0', 20000))
        def other():
            return s.gate.live('usb_local', 'live_grant_fixture')
        def observed():
            pair = s.gate.timers()
            extra = other()
            print('TIMERS', boot_ns(), pair, extra, flush=True)
            return pair, extra
        pair, extra = observed()
        record('repeat did not refresh either SSH timer', all(
            a[0] == b[0] and b[1] < a[1] for a,b in zip(initial, pair, strict=True)))
        record('dual timer budget', all(0 < b[1] <= b[0] <= 12000 for b in pair))
        time.sleep(max(0, deadline + .25 - boot_ns()/1e9))
        expired, independent = observed()
        record('kernel expiry before owner cleanup', stopped() and expired == (None,None)
               and s.gate.marker.exists() and s.gate.state() == 'isolated')
        record('independent fixture retained', 0 < independent[1] < extra[1])
        time.sleep(max(0, 20.25 - (boot_ns()-fixture_start)/1e9))
        pair, extra = observed()
        record('independent fixture expired', stopped() and pair == (None,None) and extra is None)
    finally:
        owner.send_signal(signal.SIGCONT)
        cmd('nft', '-f', '-', data=fixture.revoke())
    s.net.until(lambda: s.gate.state() == 'off')
    s.request('status', 'ok off')
    record('owner cleaned after kernel expiry', 'reason=expiry' in s.owner_log.read_text())
