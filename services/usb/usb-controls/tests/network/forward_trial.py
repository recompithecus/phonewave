"""One-way sharing trial, before either SSH authorization or the reverse trial."""
import os
from pathlib import Path
import re
import select
import signal
import subprocess as sp
import sys
import time

from guest import CLIENT, SERVER, cmd, peer, procs, record, snapshot, ssh_check, start
import forward_gate as gate
from ssh_trial import disconnect, reconnect

net = gate.net
kit = net.kit
pc = peer('usb0')
control = Path('/run/usb-test/control')
owner_log = Path('/run/forward-owner.log')
events = Path('/run/forward-events')
resolver = Path('/etc/netns/usb0/resolv.conf')
received = Path('/run/forward-received')
destinations = ('192.0.2.2', 'fd43::2')
translated = ('::ffff:192.0.2.1', 'fd43::1')
client_code = CLIENT.replace('8080),1)', '8081),.35)').replace('with s,', 's.settimeout(None)\nwith s,')
# Only synthetic TCP probes: bound exponential backoff during the missing
# DHCP route so both families retry within the original regrant window.
# TCP_RTO_MAX_MS is 44 in the test kernel's linux/tcp.h.
client_code = client_code.replace('s.settimeout(None)', '''s.settimeout(None)
rto = getattr(socket, 'TCP_RTO_MAX_MS', 44)
s.setsockopt(socket.IPPROTO_TCP, rto, 4000)
assert s.getsockopt(socket.IPPROTO_TCP, rto) == 4000''')
server_code = SERVER.replace('8080', '8081').replace('            self.wfile.write',
    '            with open("/run/forward-received", "ab") as out: out.write(line)\n            self.wfile.write')
DNS = r'''import socket,struct,sys
s=socket.socket(socket.AF_INET,socket.SOCK_DGRAM)
s.bind(('192.0.2.2',53))
print('ready',flush=True)
while True:
    q,peer=s.recvfrom(512)
    name=b'\x06uplink\x04test\x00'
    question=q[12:12+len(name)+4]
    if question not in (name+b'\x00\x01\x00\x01', name+b'\x00\x1c\x00\x01') or peer[0]!='192.0.2.1':
        continue
    # create_connection uses AF_UNSPEC. This IPv4-only hostname has no AAAA
    # record; return NOERROR with no answers rather than losing that query.
    ipv4=question[-3]==1
    print('DNS', 'A' if ipv4 else 'AAAA', 'answer' if ipv4 else 'NODATA', file=sys.stderr, flush=True)
    header=struct.pack('!5H',0x8180,1,int(ipv4),0,0)
    answer=b'\xc0\x0c'+struct.pack('!HHIH',1,1,0,4)+socket.inet_aton('192.0.2.2') if ipv4 else b''
    s.sendto(q[:2]+header+question+answer,peer)
'''


def isolated():
    # Keep glibc from reaching the phone's Unix-domain cache socket. Only this
    # process and its children see the private tmpfs over the socket directory.
    return peer('usb0')+['unshare','--mount','--propagation','private','sh','-ec',
        'mount -t tmpfs tmpfs /run/nscd; test ! -e /run/nscd/socket; exec "$@"','probe']


def request(packet, expected, user='owner'):
    cmd(sys.executable, '-BS', str(kit / 'guest-service.py'), user, packet, expected)
    record(f'forward {user} {packet} -> {expected}', True)


def launch():
    with owner_log.open('a') as out:
        proc = sp.Popen(['bash', str(kit / 'guest-forward')], stdout=out, stderr=sp.STDOUT)
    procs.append(proc)
    net.until(control.is_socket)
    return proc


def servers(label):
    phone = cmd('ss', '-Hulpn4', 'sport = :67').stdout.splitlines()
    record(label + ' sole DHCP server', len(phone) == 1 and 'systemd-network' in phone[0] and
           not cmd(*pc, 'ss', '-Huln4', 'sport = :67').stdout)


def options():
    route = cmd('ip', '-n', 'usb0', '-4', 'route', 'show', 'default').stdout
    return ('via 172.16.42.1 dev end' in route, 'nameserver 192.0.2.2' in resolver.read_text())


def lease(client, offset, enabled, phase):
    expected = ['172.16.42.1', '192.0.2.2'] if enabled else ['-', '-']
    until = time.monotonic() + 18
    while time.monotonic() < until:
        if client.poll() is not None:
            raise RuntimeError('DHCP client stopped')
        for line in events.read_text().splitlines()[offset:]:
            reason, addr, gateway, dns, length = line.split()
            if [gateway, dns] == expected and options() == (enabled, enabled):
                record(phase + ' DHCP options and route', length == '24' and
                       reason == ('bound' if phase == 'forward baseline' else 'renew'))
                servers(phase)
                return
        time.sleep(.1)
    raise RuntimeError((phase, options(), events.read_text()))


def resolve(phase, enabled):
    result = cmd(*isolated(), sys.executable, '-c',
                 'import socket; print(socket.gethostbyname("uplink.test."))', check=False)
    record(phase + ' isolated DNS', result.stdout.strip() == '192.0.2.2' if enabled else 'gaierror' in result.stderr)


def live(label):
    flows = []
    for index, target in enumerate(('uplink.test.', destinations[1])):
        flow = start(*isolated(), sys.executable, '-c', client_code, target)
        tag = f'{label}-{index}'
        flow.stdin.write(tag + '\n')
        flow.stdin.flush()
        reply = flow.stdout.readline().strip() if select.select([flow.stdout], [], [], 3)[0] else 'deadline'
        print('FORWARD', label, target, repr(reply), 'exit', flow.poll())
        if reply != translated[index] + ' ' + tag:
            print(gate.installed(), cmd('ip', '-n', 'usb0', 'route').stdout)
        record(f'{label} translated {target}', reply == translated[index] + ' ' + tag)
        flows.append(flow)
    return flows


def blocked(label, targets):
    for target in targets:
        response = cmd(*pc, sys.executable, '-c', client_code, target, data='forbidden\n')
        record(f'{label} blocked {target}', response.stdout.strip() == 'timeout')


def stale(label, flows):
    record(label + ' client still configured', options() == (True, True))
    for flow in flows:
        flow.stdin.write('stale-' + label + '\n')
        flow.stdin.flush()
    blocked(label, destinations)
    record(label + ' old streams stopped', not select.select([p.stdout for p in flows], [], [], .25)[0])
    record(label + ' stale input absent', 'stale-' not in received.read_text())


def old_dropped():
    rules = cmd('nft', '-n', 'list', 'chain', 'inet', 'trial', 'forward').stdout
    counts = re.findall(r'counter packets (\d+) bytes \d+ drop', rules)
    if len(counts) == 2 and all(map(int, counts)):
        print('Old TCP mark drops IPv4 and IPv6:', counts)
        return True
    return False


def cycle(client, controls):
    offset = len(events.read_text().splitlines())
    request('enable forward', 'ok forward')
    lease(client, offset, True, 'forward automatic')
    resolve('forward enabled', True)
    direct = cmd(*pc, sys.executable, '-c', client_code, destinations[0], data='numeric\n')
    record('forward numeric IPv4 translation', direct.stdout.strip() == translated[0] + ' numeric')
    old = live('forward first')
    controls('forward enabled')
    ssh_check('forward only', 'usb0', False)
    blocked('forward restricted', ('203.0.113.2', 'fd45::2', '198.51.100.2', 'fd44::2'))
    prior = events.read_text()
    request('disable forward', 'ok off')
    stale('forward disable', old)
    resolve('forward disabled before renewal', False)
    record('forward revocation before renewal', events.read_text() == prior and options() == (True, True))
    controls('forward disabled')
    lease(client, len(prior.splitlines()), False, 'forward withdrawn')
    resolve('forward withdrawn', False)
    first = int(gate.serial.read_text())
    offset = len(events.read_text().splitlines())
    request('enable forward', 'ok forward')
    lease(client, offset, True, 'forward regrant')
    record('forward fresh generation', int(gate.serial.read_text()) > first)
    # Force the return path to discover the client, not reuse the first grant.
    cmd('ip', '-6', 'neigh', 'flush', 'to', 'fd42::2', 'dev', 'usb0')
    fresh = live('forward second')
    # The old applications remain connected locally. Their queued TCP bytes
    # must hit the old-mark drop rule even when a new session succeeds.
    for proc in old:
        proc.stdin.write('stale-after-regrant\n')
        proc.stdin.flush()
    record('forward both old send queues pending', sum(
        int(row.split()[2]) > 0 for row in cmd(*pc, 'ss', '-Hnt', 'dport', '=', ':8081').stdout.splitlines()
        if row.startswith('ESTAB')) == 2)
    retransmitted = False
    until = time.monotonic() + 35
    while 'reason=expiry' not in owner_log.read_text():
        if time.monotonic() >= until:
            raise TimeoutError('forward expiry')
        if not retransmitted:
            retransmitted = old_dropped()
        time.sleep(.2)
    record('forward both old marks dropped on retransmission', retransmitted)
    request('status', 'ok off')
    stale('forward expiry', fresh)
    record('forward queued payload absent after regrant', 'stale-' not in received.read_text() and
           not select.select([p.stdout for p in old], [], [], 0)[0])
    controls('forward expiry')


def transition(client, label, enabled):
    offset = len(events.read_text().splitlines())
    client.send_signal(signal.SIGUSR1)
    lease(client, offset, enabled, label)


def losses(client, controls, owner):
    for label in ('listener', 'disconnect'):
        request('enable forward', 'ok forward')
        transition(client, label + ' sharing', True)
        flows = live('forward ' + label)
        if label == 'listener':
            children = Path(f'/proc/{owner.pid}/task/{owner.pid}/children').read_text().split()
            listener, = [int(c) for c in children if b'serve-forward' in Path(f'/proc/{c}/cmdline').read_bytes().split(b'\0')]
            os.kill(listener, signal.SIGKILL)
            owner.wait(8)
            record('forward listener removed', not control.exists())
        else:
            disconnect()
        net.until(lambda: 'reason=' + label + ' ' in owner_log.read_text())
        if label == 'disconnect':
            reconnect()
            cmd('ip', '-n', 'usb0', '-6', 'route', 'replace', 'default', 'via', 'fd42::1')
        else:
            owner = launch()
        request('status', 'ok off')
        if label == 'listener':
            stale('forward ' + label, flows)
        else:
            # Admin-down can remove the computer's route. An explicit stale
            # client route must still not restore a grant on carrier recovery.
            cmd('ip', '-n', 'usb0', 'route', 'replace', 'default', 'via', '172.16.42.1')
            blocked('forward reconnected', destinations)
            record('forward no automatic grant', gate.state() == 'off')
        controls('forward ' + label)
        transition(client, label + ' withdrawn', False)
    return owner


def prepare():
    # Take the baseline only once the other veth links have finished DAD.
    net.until(lambda: all('scope link' in cmd('ip', '-6', 'addr', 'show', 'dev', dev, 'scope',
                                              'link', '-tentative').stdout
                          for dev in ('uplink', 'other', 'vpn')))
    before = snapshot()
    gate.base.write_text(gate.installed())
    gate.disable()
    resolver.parent.mkdir(parents=True, exist_ok=True)
    resolver.touch()
    (resolver.parent / 'nsswitch.conf').write_text('hosts: files dns\npasswd: files\ngroup: files\n')
    events.touch()
    # DHCPv4 supplies the client default and resolver. The separate IPv6
    # reachability test has a synthetic static route, not a DHCPv6 claim.
    cmd('ip', '-n', 'usb0', '-6', 'route', 'replace', 'default', 'via', 'fd42::1')
    for ns, source in [('uplink', DNS), ('uplink', server_code), ('vpn', server_code), ('other', server_code)]:
        proc = start(*peer(ns), sys.executable, '-c', source)
        if proc.stdout.readline().strip() != 'ready':
            raise RuntimeError('synthetic destination not ready')
    return before


def dhcp_client():
    client = start(*pc, '/etc/busybox', 'udhcpc', '-f', '-i', 'end', '-s', str(kit / 'forward-lease'))
    lease(client, 0, False, 'forward baseline')
    return client


def restore(client, owner, before):
    client.terminate()
    client.wait(4)
    owner.terminate()
    record('forward stopped', owner.wait(5) == 0 and not control.exists())
    cmd('ip', '-n', 'usb0', '-6', 'route', 'del', 'default', 'via', 'fd42::1')
    resolver.unlink()
    (resolver.parent / 'nsswitch.conf').unlink()
    gate.profile.unlink()
    cmd('networkctl', 'reload')
    # Remove only the trial's static source if networkd kept it on reload.
    cmd('ip', '-6', 'addr', 'flush', 'dev', 'usb0', 'to', 'fe80::1/128')
    try:
        net.until(lambda: snapshot() == before)
    except TimeoutError:
        for old, new in zip(before, snapshot()):
            if old != new:
                print('forward restoration mismatch', repr(old), repr(new))
        raise
    record('forward phone routes rules resolver and firewall restored', gate.installed() == gate.base.read_text())


def scenario(controls):
    before = prepare()
    owner = launch()
    request('enable forward', 'denied', 'root')
    request('enable forward', 'inaccessible', 'other')
    request('enable forward uplink', 'invalid')
    request('enable ssh', 'invalid')
    request('enable reverse', 'invalid')
    request('status', 'ok off')
    client = dhcp_client()
    cycle(client, controls)
    transition(client, 'expiry withdrawn', False)
    owner = losses(client, controls, owner)
    restore(client, owner, before)
