"""Exercise an owner-controlled USB SSH exception against broad guest accepts."""
import os
from pathlib import Path
import signal
import subprocess as sp
import sys
import time

from guest import cmd, echo, peer, procs, record, ssh_check, ssh_cmd, start
import ssh_gate as gate

net = gate.net
kit = net.kit
control = Path('/run/usb-test/control')
owner_log = Path('/run/ssh-owner.log')
received = Path('/run/ssh-received')
push = Path('/run/ssh-push')
hosts = ('172.16.42.1', 'fd42::1')

# Each key-authenticated server records input and can independently transmit.
# Client output and server input are compared after the next authorization.
REMOTE = r'''import select, sys
from pathlib import Path
sent = False
while True:
    if not sent and Path('/run/ssh-push').exists():
        print('stale-down', flush=True)
        sent = True
    if select.select([sys.stdin], [], [], .05)[0]:
        line = sys.stdin.readline()
        if not line:
            break
        with open('/run/ssh-received', 'a') as stream:
            stream.write(line)
        print(line.strip(), flush=True)
'''


def request(packet, expected, user='owner'):
    cmd(sys.executable, '-BS', str(kit / 'guest-service.py'), user, packet, expected)
    record(f'SSH {user} {packet} -> {expected}', True)


def launch():
    with owner_log.open('a') as out:
        proc = sp.Popen(['bash', str(kit / 'guest-ssh')], stdout=out, stderr=sp.STDOUT)
    procs.append(proc)
    net.until(control.is_socket)
    return proc


def streams(label):
    flows = []
    for host in hosts:
        ssh = ssh_cmd('usb0', host, gate.listener.key)
        if gate.listener.port != 22:
            ssh[-1:-1] = ['-p', str(gate.listener.port)]
        client = start(*ssh[:-1], '-oServerAliveInterval=1', '-oServerAliveCountMax=2', ssh[-1],
                       'python3 -u /run/ssh-echo.py')
        echo(client, f'SSH {label} live {host}', 'test')
        flows.append(client)
    rows = gate.sockets()
    record(f'SSH {label} both established', len([r for r in rows if r.startswith('ESTAB')]) == 2)
    return flows


def pending(rows):
    return sum(r.startswith('ESTAB') and int(r.split()[2]) > 0 for r in rows) == 2


def stall(flows):
    # Hold only USB SSH payload in the simulated computer, not on the phone.
    cmd(*peer('usb0'), 'nft', '-f', '-', data='''table inet stall {
        chain out { type filter hook output priority -100; policy accept;
            tcp dport PORT tcp flags & rst != rst drop
        }
        chain in { type filter hook input priority -100; policy accept;
            tcp sport PORT tcp flags & rst != rst drop
        }
    }'''.replace('PORT', str(gate.listener.port)))
    push.touch()
    for client in flows:
        client.stdin.write('stale-up\n')
        client.stdin.flush()
    net.until(lambda: pending(gate.sockets()) and pending(
        cmd(*peer('usb0'), 'ss', '-Hnt', 'dport', '=', f':{gate.listener.port}').stdout.splitlines()))
    record('SSH queued both directions on both families', True)


def disconnect():
    cmd(*peer('usb0'), 'ip', 'link', 'set', 'end', 'down')
    net.until(lambda: not net.identity())


def reconnect():
    pc = peer('usb0')
    cmd(*pc, 'ip', 'link', 'set', 'end', 'up')
    cmd(*pc, 'ip', 'addr', 'replace', 'fd42::2/64', 'dev', 'end', 'nodad')
    net.until(lambda: net.identity() and 'fd42::1/' in cmd('ip', '-6', 'addr', 'show', 'usb0').stdout)


def revoke(owner, label):
    if label == 'disable':
        request('disable ssh', 'ok off')
    elif label == 'listener':
        children = Path(f'/proc/{owner.pid}/task/{owner.pid}/children').read_text().split()
        listener, = [int(c) for c in children if b'serve-ssh' in Path(f'/proc/{c}/cmdline').read_bytes().split(b'\0')]
        os.kill(listener, signal.SIGKILL)
        owner.wait(8)
        record('SSH listener removed', not control.exists())
    elif label == 'disconnect':
        disconnect()
    else:
        line = owner_log.read_text().splitlines()[-1]
        deadline = int(line.split('deadline=')[1])
        while time.clock_gettime(time.CLOCK_BOOTTIME) < deadline - 1.5:
            request('status', 'ok ssh')
            time.sleep(.45)
    net.until(lambda: 'reason=' + label + ' ' in owner_log.read_text())
    if label == 'expiry':
        end = int(owner_log.read_text().splitlines()[-1].split('at=')[1])
        record('SSH expiry despite polling', deadline <= end <= deadline + 3)
    record(f'SSH {label} both server sockets gone', gate.state() == 'off' and not gate.sockets())
    if label == 'disconnect':
        reconnect()
    if label == 'listener':
        owner = launch()
    request('status', 'ok off')
    return owner


def scenario(controls):
    Path('/run/ssh-echo.py').write_text(REMOTE)
    gate.disable()
    # These accepts remain installed through every refusal and re-grant.
    cmd('nft', '-f', '-', data='''table inet broad {
        chain input { type filter hook input priority -5; policy accept;
            ct state established,related accept
            iifname "usb0" accept
            tcp dport 22 accept
        }
    }''')
    baseline = cmd('nft', 'list', 'table', 'inet', 'broad').stdout
    owner = launch()
    request('status', 'ok off')
    request('enable ssh', 'denied', 'root')
    request('enable ssh', 'inaccessible', 'other')
    request('enable ssh usb0', 'invalid')
    request('enable reverse', 'invalid')
    ssh_check('before grant', 'usb0', False)
    controls('SSH before grant')
    request('enable ssh', 'ok ssh')
    ssh_check('key required', 'usb0', False, 'unknown')
    for index, label in enumerate(('disable', 'expiry', 'listener', 'disconnect'), 1):
        flows = streams(label)
        if label == 'disable':
            stall(flows)
        owner = revoke(owner, label)
        if label == 'disable':
            push.unlink()
            cmd(*peer('usb0'), 'nft', 'delete', 'table', 'inet', 'stall')
        ssh_check('after ' + label, 'usb0', False)
        controls('SSH after ' + label)
        record('SSH broad accepts retained ' + label, cmd('nft', 'list', 'table', 'inet', 'broad').stdout == baseline)
        request('enable ssh', 'ok ssh')
        for client, host in zip(flows, hosts):
            record(f'SSH {label} old client terminated {host}', client.wait(5) == 255 and client.stdout.read() == '')
        record('SSH no queued input after fresh grant ' + label, received.read_text().splitlines() == ['test'] * (2 * index))
    ssh_check('fresh grant', 'usb0', True)
    request('disable ssh', 'ok off')
    owner.terminate()
    record('SSH owner stopped cleanly', owner.wait(5) == 0 and not control.exists())
    cmd('nft', '-f', '-', data='destroy table inet broad\n')
