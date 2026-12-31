"""Disposable VM only. All forwarding policy and addresses below are test cases."""
import os
from pathlib import Path
import select
import subprocess as sp
import sys

from input_policy import INPUT, USB

if (os.geteuid() != 0 or Path('/proc/1/comm').read_text().strip() != 'systemd'
        or Path('/usb-test-initramfs').exists()
        or Path(__file__).resolve() != Path('/etc/usb-test/guest.py')
        or 'scratch_usb_net=1' not in Path('/proc/cmdline').read_text().split()
        or os.uname().nodename != 'phone'
        or {p.name for p in Path('/sys/class/net').iterdir()} != {'lo'}):
    sys.exit('requires isolated test VM without NICs')

cases = []
procs = []
links = {'usb0': ('172.16.42.', 'fd42::'), 'uplink': ('192.0.2.', 'fd43::'),
         'other': ('198.51.100.', 'fd44::'), 'vpn': ('203.0.113.', 'fd45::')}


def cmd(*args, data=None, check=True):
    result = sp.run(args, input=data, text=True, capture_output=True, timeout=10)
    if check and result.returncode:
        raise RuntimeError((args, result.stderr, result.stdout))
    return result


def peer(name):
    return ['ip', 'netns', 'exec', name]


def start(*args):
    proc = sp.Popen(args, stdin=sp.PIPE, stdout=sp.PIPE, text=True, bufsize=1)
    procs.append(proc)
    return proc


def record(name, passed):
    print(name, passed)
    if not passed:
        raise RuntimeError(name)
    cases.append({'case': name, 'result': 'passed'})


def topology(*, rndis=False):
    for name, prefixes in links.items():
        cmd('ip', 'netns', 'add', name)
        if rndis and name == 'usb0':
            continue  # The dummy host interface moves here before activation.
        cmd('ip', 'link', 'add', name, 'type', 'veth', 'peer', 'name', 'end', 'netns', name)
        cmd('ip', 'link', 'set', name, 'up')
        for dev in ('lo', 'end'):
            cmd('ip', '-n', name, 'link', 'set', dev, 'up')
        for prefix in prefixes:
            v6 = ':' in prefix
            suffix = '/64' if v6 else '/24'
            flags = ['nodad'] if v6 else []
            if name != 'usb0':
                cmd('ip', 'addr', 'add', prefix+'1'+suffix, 'dev', name, *flags)
            if name != 'usb0' or v6:
                cmd('ip', '-n', name, 'addr', 'add', prefix+'2'+suffix, 'dev', 'end', *flags)
    for key in ('allowed', 'unknown'):
        cmd('ssh-keygen', '-q', '-t', 'ed25519', '-N', '', '-f', '/run/'+key)
    folder = Path('/root/.ssh')
    folder.mkdir(mode=0o700, exist_ok=True)
    with (folder/'authorized_keys').open('x') as out:
        out.write(Path('/run/allowed.pub').read_text())
    cmd('ip', 'route', 'add', 'default', 'via', '192.0.2.2')
    cmd('ip', '-6', 'route', 'add', 'default', 'via', 'fd43::2')


def lease(phase):
    out = Path('/run/lease')
    out.unlink(missing_ok=True)
    cmd(*peer('usb0'), '/etc/busybox', 'udhcpc', '-i', 'end', '-q', '-n', '-t', '4',
        '-T', '1', '-s', '/etc/usb-test-dhcp')
    address, router, dns = out.read_text().strip().split('|')
    record(phase+' DHCP without router/DNS', not router and not dns and address.startswith('172.16.42.'))
    return address


def policy():
    rules = USB + f'''destroy table inet trial
    table inet trial {{
{INPUT}      chain forward {{
        type filter hook forward priority filter; policy drop;
      }}
      chain post {{ type nat hook postrouting priority srcnat; policy accept;
      }}
    }}'''
    if Path('/sys/class/net/usb0').exists():
        raise RuntimeError('policy must precede USB creation')
    cmd('nft', '-f', '-', data=rules)
    chain = cmd('nft', '-n', 'list', 'table', 'inet', 'usb_local').stdout
    print('PRE-USB', chain, flush=True)
    record('USB default deny before peer activation',
           'jump usb_only' in chain and 'drop' in chain and 'tcp dport' not in chain and 'meta nfproto 2 udp dport 67 accept' in chain)


def ssh_cmd(ns, host, key='allowed'):
    return peer(ns)+['ssh', '-F', '/dev/null', '-oBatchMode=yes', '-oIdentitiesOnly=yes',
                     '-oStrictHostKeyChecking=no', '-oUserKnownHostsFile=/dev/null',
                     '-oConnectTimeout=2', '-oLogLevel=ERROR', '-i', '/run/'+key, 'root@'+host]


def ssh_check(phase, ns, permit, key='allowed'):
    for prefix in links[ns]:
        result = cmd(*ssh_cmd(ns, prefix+'1', key), 'echo verified', check=False)
        ok = result.returncode == 0 and result.stdout.strip() == 'verified'
        if not permit:
            reason = 'Permission denied (publickey)' if key == 'unknown' else 'timed out'
            ok = result.returncode == 255 and reason.lower() in result.stderr.lower()
        if not ok:
            print(result.stderr)
        record(f'{phase} SSH {ns} {prefix} {key} permit={permit}', ok)


SERVER = '''import socketserver, socket, sys
class Echo(socketserver.StreamRequestHandler):
    def handle(self):
        for line in self.rfile:
            self.wfile.write(self.client_address[0].encode()+b" "+line)
class Server(socketserver.ThreadingTCPServer):
    address_family = socket.AF_INET6
with Server(("::", 8080), Echo) as s:
    print("ready",flush=True)
    s.serve_forever()
'''
CLIENT = '''import socket,sys
try:
    s=socket.create_connection((sys.argv[1],8080),1)
except TimeoutError:
    print("timeout",flush=True)
    sys.exit(0)
with s, s.makefile('r') as f:
    for line in sys.stdin:
        s.sendall(line.encode())
        print(f.readline().strip(),flush=True)
'''


def echo(proc, name, expected):
    proc.stdin.write('test\n')
    proc.stdin.flush()
    ready = select.select([proc.stdout], [], [], 3)[0]
    if expected is None:
        record(name, not ready or proc.stdout.readline().strip() == '')
    else:
        record(name, bool(ready) and proc.stdout.readline().strip() == expected)


def snapshot():
    return [cmd('ip', family, what, 'show').stdout for family in ('-4', '-6')
            for what in ('route', 'rule')] + [Path('/etc/resolv.conf').read_bytes()]
