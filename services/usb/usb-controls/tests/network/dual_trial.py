"""Two independent grants, one unprivileged listener. NIC-free guest only."""
import os
from pathlib import Path
import re
import select
import signal
import subprocess as sp
import sys
import time

import forward_trial as f
import ssh_trial as ssh
from guest import cmd, echo, procs, record, ssh_check

log = Path('/run/dual-owner.log')


def launch():
    with log.open('a') as out:
        owner = sp.Popen(['bash', str(f.kit / 'guest-dual')], stdout=out, stderr=sp.STDOUT)
    procs.append(owner)
    f.net.until(f.control.is_socket)
    return owner


def request(packet, expected, user='owner'):
    cmd(sys.executable, '-BS', str(f.kit / 'guest-service.py'), user, packet, expected)
    record(f'dual {user} {packet} -> {expected}', True)


def deadlines(state):
    request('status', 'ok ' + state)
    pair = tuple(map(int, re.findall(r'^DEADLINES (\d+) (\d+)$', log.read_text(), re.M)[-1]))
    print('dual', state, pair)
    now = time.clock_gettime(time.CLOCK_BOOTTIME)
    record('dual ' + state + ' deadline margin', all(
        value > now + 10 if name in state else value == 0
        for name, value in zip(('ssh', 'forward'), pair)))
    return pair


def disable(cap):
    offset = len(log.read_text())
    request('disable ' + cap, 'ok off')
    record('dual explicit ' + cap + ' withdrawal',
           'CLOSED ' + cap + ' disable\n' in log.read_text()[offset:])


def ssh_live(flows, label):
    for flow, host in zip(flows, ssh.hosts):
        echo(flow, 'dual SSH survives ' + label + ' ' + host, 'test')


def forward_live(flows, label, mark):
    for flow, source in zip(flows, f.translated):
        echo(flow, 'dual forward survives ' + label + ' ' + source, source + ' test')
    record('dual same mark ' + label, f.gate.serial.read_text() == mark and
           f.gate.state() == 'active' and f.options() == (True, True))
    f.resolve('dual ' + label, True)


def old_dropped():
    rules = cmd('nft', '-n', 'list', 'chain', 'inet', 'trial', 'forward').stdout
    return len(re.findall(r'counter packets [1-9]\d* bytes \d+ drop', rules)) == 2


def ssh_first(client, controls):
    request('enable ssh', 'ok ssh')
    deadline, _ = deadlines('ssh')
    live = ssh.streams('dual first')
    request('enable forward', 'ok forward')
    f.transition(client, 'dual sharing', True)
    old = f.live('dual first')
    ssh_live(live, 'sharing grant')
    record('dual SSH deadline after grant', deadlines('ssh forward')[0] == deadline)
    controls('dual both')
    disable('forward')
    ssh_live(live, 'sharing withdrawal')
    f.stale('dual sharing off', old)
    f.transition(client, 'dual sharing withdrawn', False)
    ssh_live(live, 'DHCP removal')
    record('dual SSH deadline after withdrawal', deadlines('ssh')[0] == deadline)
    controls('dual SSH alone')
    previous = f.gate.serial.read_text()
    request('enable forward', 'ok forward')
    f.transition(client, 'dual sharing regrant', True)
    f.live('dual fresh')
    record('dual fresh mark', int(f.gate.serial.read_text()) > int(previous))
    for flow in old:
        flow.stdin.write('stale-regrant\n')
        flow.stdin.flush()
    until = time.monotonic() + 25
    while not old_dropped() and time.monotonic() < until:
        time.sleep(.2)
    record('dual both old marks dropped', old_dropped())
    record('dual old forward payload absent', 'stale-' not in f.received.read_text() and
           not select.select([p.stdout for p in old], [], [], .25)[0])
    ssh_live(live, 'sharing regrant')
    record('dual SSH deadline after regrant', deadlines('ssh forward')[0] == deadline)
    disable('forward')
    f.transition(client, 'dual reset', False)
    disable('ssh')
    record('dual first SSH stopped', all(p.wait(5) == 255 for p in live))
    deadlines('off')


def forward_first(client, controls):
    request('enable forward', 'ok forward')
    f.transition(client, 'dual forward first', True)
    _, deadline = deadlines('forward')
    live = f.live('dual forward first')
    mark = f.gate.serial.read_text()
    request('enable ssh', 'ok ssh')
    old = ssh.streams('dual second')
    forward_live(live, 'SSH grant', mark)
    record('dual forward deadline after grant', deadlines('ssh forward')[1] == deadline)
    ssh.stall(old)
    disable('ssh')
    record('dual SSH sockets gone', ssh.gate.state() == 'off' and not ssh.gate.sockets())
    ssh.push.unlink()
    cmd(*f.pc, 'nft', 'delete', 'table', 'inet', 'stall')
    forward_live(live, 'SSH withdrawal', mark)
    f.transition(client, 'dual renewal without SSH', True)
    ssh_check('dual withdrawn', 'usb0', False)
    forward_live(live, 'DHCP renewal', mark)
    record('dual forward deadline after withdrawal', deadlines('forward')[1] == deadline)
    controls('dual forward alone')
    request('enable ssh', 'ok ssh')
    fresh = ssh.streams('dual fresh')
    for flow, host in zip(old, ssh.hosts):
        record('dual old SSH stopped ' + host, flow.wait(5) == 255 and flow.stdout.read() == '')
    record('dual stale SSH input absent', 'stale-' not in ssh.received.read_text())
    forward_live(live, 'SSH regrant', mark)
    record('dual forward deadline after regrant', deadlines('ssh forward')[1] == deadline)
    return fresh, live


def lose(owner, client, controls, label, ssh_flows, forwarded):
    deadlines('ssh forward')
    offset = len(log.read_text())
    if label == 'listener':
        children = Path(f'/proc/{owner.pid}/task/{owner.pid}/children').read_text().split()
        listener, = [int(c) for c in children if b'serve-dual' in Path(f'/proc/{c}/cmdline').read_bytes().split(b'\0')]
        os.kill(listener, signal.SIGKILL)
        owner.wait(8)
        record('dual listener removed', not f.control.exists())
    else:
        ssh.disconnect()
    f.net.until(lambda: all('CLOSED ' + cap + ' ' + label + '\n' in log.read_text()[offset:]
                            for cap in ('ssh', 'forward')))
    record('dual ' + label + ' both closed', not ssh.gate.sockets() and
           ssh.gate.state() == f.gate.state() == 'off')
    if label == 'listener':
        owner = launch()
    else:
        ssh.reconnect()
        for via in ('172.16.42.1', 'fd42::1'):
            cmd(*f.pc, 'ip', '-6' if ':' in via else '-4', 'route', 'replace', 'default', 'via', via)
    deadlines('off')
    f.stale('dual ' + label, forwarded)
    ssh_check('dual ' + label, 'usb0', False)
    record('dual ' + label + ' SSH stopped', all(p.wait(5) == 255 for p in ssh_flows))
    f.transition(client, 'dual ' + label + ' withdrawn', False)
    controls('dual ' + label)
    return owner


def scenario(controls):
    Path('/run/ssh-echo.py').write_text(ssh.REMOTE)
    ssh.gate.disable()
    before = f.prepare()
    owner = launch()
    request('enable ssh', 'denied', 'root')
    request('enable forward', 'inaccessible', 'other')
    request('enable reverse', 'invalid')
    deadlines('off')
    client = f.dhcp_client()
    ssh_first(client, controls)
    flows = forward_first(client, controls)
    owner = lose(owner, client, controls, 'listener', *flows)
    request('enable forward', 'ok forward')
    f.transition(client, 'dual disconnect grant', True)
    request('enable ssh', 'ok ssh')
    owner = lose(owner, client, controls, 'disconnect', ssh.streams('dual disconnect'), f.live('dual disconnect'))
    record('dual no expiry or stale replay', 'reason=expiry' not in log.read_text() and
           all('stale-' not in path.read_text() for path in (ssh.received, f.received)))
    f.restore(client, owner, before)
