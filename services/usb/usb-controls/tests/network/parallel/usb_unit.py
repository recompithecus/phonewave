"""Only in the NIC-free RNDIS guest. One service owns listeners and children."""
import os
import pwd
import re
import selectors
import socket
import struct
import subprocess
from pathlib import Path

import network as net
import connection
from usb_link import controller

controller()
unit = 'trial-usb-echo.service'
base = '/system.slice/' + unit
group = Path('/sys/fs/cgroup' + base)
port = 18022
hosts = ('172.16.42.1', 'fd42::1')
config = Path('/run/trial-usb.conf')
hold = Path('/run/hold-trial-stop')
binpath = '/run/current-system/sw/bin/'


def install():
    for name in ('usb-host', 'usb-client'):
        net.cmd('ssh-keygen', '-q', '-t', 'ed25519', '-N', '', '-f', '/run/'+name)
    config.write_text(f'''HostKey /run/usb-host
AuthorizedKeysFile /run/usb-client.pub
UsePAM no
PasswordAuthentication no
KbdInteractiveAuthentication no
PermitRootLogin prohibit-password
AuthenticationMethods publickey
AllowUsers root
DisableForwarding yes
PermitTTY no
PermitUserRC no
ForceCommand {binpath}python3 -I /run/ssh-echo.py
LogLevel ERROR
''')
    net.cmd('sshd', '-t', '-f', str(config))
    Path('/run/systemd/system', unit).write_text(f'''[Service]
Type=exec
ExecStart={binpath}python3 -BS /etc/usb-test/usb_unit.py
KillMode=control-group
TimeoutStopSec=2s
Restart=no
''')
    net.cmd('systemctl', 'daemon-reload')


pty_config = Path('/run/trial-pty.conf')
account = 'trialpty'
observation = Path('/run/trial-pty-observed')


def serve():
    if Path('/proc/self/cgroup').read_text().strip() != '0::'+base:
        raise RuntimeError('wrong unit')
    poll = selectors.DefaultSelector()
    for family, addr in zip((socket.AF_INET, socket.AF_INET6), hosts):
        sock = socket.socket(family, socket.SOCK_STREAM)
        sock.setsockopt(socket.SOL_SOCKET, socket.SO_BINDTODEVICE, b'usb0\0')
        if family == socket.AF_INET6:
            sock.setsockopt(socket.IPPROTO_IPV6, socket.IPV6_V6ONLY, 1)
        sock.bind((addr, port))
        sock.listen(4)
        poll.register(sock, selectors.EVENT_READ)
    selected = pty_config if pty_config.exists() else config
    if selected==pty_config:
        connection.receipts.write_text('')
    children = []
    while True:
        children = [p for p in children if p.poll() is None]
        for key, _ in poll.select(.1):
            conn, _ = key.fileobj.accept()
            with conn:
                # Discard unsent bytes on final close, even on cgroup kill.
                conn.setsockopt(socket.SOL_SOCKET, socket.SO_LINGER, struct.pack('ii',1,0))
                children.append(subprocess.Popen([binpath+'sshd','-i','-e','-f',str(selected)],
                                                  stdin=conn,stdout=conn))
                if selected==pty_config:
                    connection.accepted(conn,children[-1])


def prop(key):
    return net.cmd('systemctl','show',unit,'-p',key,'--value').stdout.strip()


def sockets():
    return net.cmd('ss','-Hantp','sport','=',f':{port}').stdout.splitlines()


def ready():
    listeners = [r for r in sockets() if r.startswith('LISTEN')]
    pid = prop('MainPID')
    expected = {f'{h}%usb0:{port}' for h in ('172.16.42.1','[fd42::1]')}
    addresses = {r.split()[3].replace('%usb0]',']%usb0') for r in listeners}
    return (prop('ActiveState')=='active' and prop('ControlGroup')==base and len(listeners)==2
            and addresses==expected and all(f'pid={pid},' in r for r in listeners))


def sessions():
    rows = net.cmd('loginctl','list-sessions','--no-legend','--no-pager').stdout.splitlines()
    names = [r.split()[0] for r in rows if account in r.split()]
    # The account's systemd user manager is not a login and is never a target.
    return [n for n in names if net.cmd('loginctl','show-session',n,'-p','Class','--value').stdout.strip()
            not in ('manager','manager-early')]


def close_observed_login():
    if not observation.exists() or session_clean():
        return
    pid, scope = observation.read_text().split()
    uid = pwd.getpwnam(account).pw_uid
    match = re.fullmatch(r'/user.slice/user-([0-9]+)\.slice/session-([0-9]+)\.scope',scope)
    if not match or int(match[1]) != uid or uid < 1000 or match[2] not in sessions():
        raise RuntimeError('unidentified login: leave closed')
    sid = match[2]
    props = net.cmd('loginctl','show-session',sid,'-p','Scope','-p','User','-p','Name',
                    '-p','Service','-p','Remote','-p','Class').stdout.splitlines()
    expected = {'Scope=session-'+sid+'.scope','Name='+account,'User='+str(uid),
                'Service=sshd','Remote=yes','Class=user'}
    proc = Path('/proc',pid)
    if (set(props)!=expected or proc.stat().st_uid!=uid or
            (proc/'cgroup').read_text().strip()!='0::'+scope or
            (proc/'comm').read_text().strip()!='bash'):
        raise RuntimeError('changed login: leave closed')
    # Exact guest-only session observed with its PTY, never username or user.slice.
    connection.verify(sockets(),pid,scope)
    net.cmd('loginctl','terminate-session',sid)


def session_clean():
    if not pty_config.exists():
        return True
    if observation.exists():
        pid, scope = observation.read_text().split()
        if (Path('/proc',pid).exists() or Path('/sys/fs/cgroup'+scope).exists() or
                any(scope.endswith('/session-'+sid+'.scope') for sid in sessions())):
            return False
    return True


def transport_clean():
    empty = not group.exists() or 'populated 0' in (group/'cgroup.events').read_text().splitlines()
    return empty and not sockets() and prop('ActiveState')=='inactive'


def clean():
    return transport_clean() and session_clean()


def start():
    if not clean():
        raise RuntimeError('prior lifetime still present')
    net.cmd('systemctl','start',unit)
    net.until(ready)


def stop():
    if hold.exists() and not pty_config.exists():
        raise RuntimeError('synthetic stop deferred')
    net.cmd('systemctl','stop',unit)
    if pty_config.exists():
        if hold.exists():
            raise RuntimeError('synthetic session teardown deferred')
        close_observed_login()
    net.until(clean)


if __name__ == '__main__':
    serve()
