"""One bounded PTY per USB-only service lifetime in the NIC-free test guest."""
import json
import os
from pathlib import Path
import pwd
import re
import select
import time

from guest import cmd, peer, record, start
from unit_trial import generic
import usb_unit as unit
import connection
from parallel_trial import Independent

home = '/run/trialpty-home'
key = '/run/trialpty-ed25519'
name = unit.account


def provision():
    assert unit.clean() and not unit.pty_config.exists() and not Path(home).exists()
    assert cmd('getent','passwd',name,check=False).returncode == 2
    cmd('useradd','-M','-U','-d',home,'-s',unit.binpath+'bash',name)
    user = pwd.getpwnam(name)
    record('unprivileged guest account with private group', user.pw_uid >= 1000 and user.pw_gid != 0
           and os.getgrouplist(name,user.pw_gid)==[user.pw_gid] and user.pw_dir == home)
    cmd('install','-d','-m','700','-o',name,'-g',name,home)
    cmd('ssh-keygen','-q','-t','ed25519','-N','','-f',key)
    Path(key+'.pub').chmod(0o644)
    # Only this listener reads the synthetic public key; no key in the user's home.
    unit.pty_config.write_text(f'''HostKey /run/usb-host
AuthorizedKeysFile {key}.pub
UsePAM yes
PasswordAuthentication no
KbdInteractiveAuthentication no
PermitRootLogin no
AuthenticationMethods publickey
AllowUsers {name}
DisableForwarding yes
PermitTTY yes
PermitUserRC no
MaxSessions 1
LoginGraceTime 5
ChannelTimeout session=15s
LogLevel VERBOSE
''')
    cmd('sshd','-t','-f',str(unit.pty_config))
    return user.pw_uid


def login(uid, host, phase, link='usb0', identity=key, port=unit.port):
    # No remote command: request a login shell, then exercise its actual tty.
    client = start(*peer(link),'ssh','-F','/dev/null','-tt','-oBatchMode=yes',
                   '-oIdentitiesOnly=yes','-oStrictHostKeyChecking=yes','-oUserKnownHostsFile=/run/pty-hosts',
                   '-oConnectTimeout=3','-oClearAllForwardings=yes','-i',identity,'-p',str(port),name+'@'+host)
    client.stdin.write("readonly TMOUT=12; test -t 0 && test -t 1 && printf 'PTY-%s:%s:%s:%s:END\\n' \"$$\" \"$UID\" \"$XDG_SESSION_ID\" \"$HOME\"\n")
    client.stdin.flush()
    end = time.monotonic()+5
    data = b''
    while time.monotonic()<end and len(data)<65536:
        if not select.select([client.stdout],[],[],.2)[0]:
            continue
        chunk = os.read(client.stdout.fileno(),4096)
        if not chunk:
            break
        data += chunk
        match = re.search(rb'PTY-([1-9][0-9]*):([0-9]+):([0-9]+):/run/trialpty-home:END',data)
        if match:
            pid, actual, session = match.groups()
            assert int(actual)==uid
            return client, int(pid), session.decode()
    raise RuntimeError('no authenticated PTY/session evidence')


def group(pid):
    return Path(f'/proc/{pid}/cgroup').read_text().strip().removeprefix('0::')


def inspect(phase, uid, shell, session):
    rows = unit.sockets()
    established = [r for r in rows if r.startswith('ESTAB')]
    assert len(established)==1 and unit.ready()
    owners = sorted({int(p) for p in re.findall(r'pid=(\d+),',established[0])})
    assert owners and session in unit.sessions()
    details = dict(row.split('=',1) for row in cmd('loginctl','show-session',session,
                   '-p','Scope','-p','User','-p','Name','-p','Service','-p','Remote').stdout.splitlines())
    scope = group(shell)
    proc = Path('/proc',str(shell))
    tty = os.readlink(proc/'fd/0')
    assert scope.startswith(f'/user.slice/user-{uid}.slice/') and scope.endswith('/session-'+session+'.scope')
    assert details['Scope']==scope.split('/')[-1] and details['Name']==name and details['User']==str(uid)
    assert details['Service']=='sshd' and details['Remote']=='yes'
    assert proc.stat().st_uid==uid and tty.startswith('/dev/pts/') and (proc/'comm').read_text().strip()=='bash'
    connection.capture(established,shell,scope,unit.prop('InvocationID'))
    unit.observation.write_text(f'{shell} {scope}')
    for pid in [shell]+owners:
        path = group(pid)
        print('PTY_MEMBER',json.dumps(dict(phase=phase,pid=pid,role='shell' if pid==shell else 'transport',
                                         group=path,session=session,tty=tty)),flush=True)
        assert path in (scope,unit.base)
    record(phase+' PAM sshd session owns unprivileged interactive shell', True)
    return owners


def lifetime(s, controls, phase, host, uid, other):
    s.request('enable ssh','ok ssh')
    invocation = unit.prop('InvocationID')
    client, shell, session = login(uid, host, phase)
    owners = inspect(phase, uid, shell, session)
    controls('pty '+phase)
    other.confirm(phase, session)
    if phase=='initial':
        unit.hold.touch()
        s.request('disable ssh','failed')
        s.request('enable ssh','failed')
        print('AFTER_SERVICE',unit.prop('ActiveState'),unit.group.exists(),unit.sessions(),
              Path('/proc',str(shell)).exists(),[r.split()[0] for r in unit.sockets()])
        record('PTY regrant refused after service stopped with surviving login',
               session in unit.sessions() and unit.prop('ActiveState')=='inactive' and
               not unit.group.exists() and Path('/proc',str(shell)).exists() and
               not any(row.startswith('LISTEN') for row in unit.sockets()) and s.gate.timers()==(None,None))
        # A duplicate receipt means the owner cannot prove one accepted transport.
        original = connection.receipts.read_text()
        connection.receipts.write_text(original*2)
        unit.hold.unlink()
        s.request('enable ssh','failed')
        record('ambiguous acceptance refused cleanup and regrant', session in unit.sessions()
               and Path('/proc',str(shell)).exists() and s.gate.timers()==(None,None)
               and len(unit.sockets())==1 and unit.sockets()[0].startswith('ESTAB'))
        other.confirm('ambiguous', session)
        connection.receipts.write_text(original)
        # A status request makes the owner retry without waiting for polling.
        s.request('status','ok off')
    else:
        s.request('disable ssh','ok off')
    record(phase+' PTY transport removed', unit.transport_clean() and
           all(not Path('/proc',str(pid)).exists() for pid in owners) and client.wait(4)==255)
    record(phase+' PTY shell and logind scope removed',unit.session_clean() and not Path('/proc',str(shell)).exists())
    controls('pty '+phase+' off')
    other.confirm(phase+' revoked')
    return invocation


def exercise_pty(s, controls):
    before = generic()
    pam = Path('/etc/pam.d/sshd').read_bytes()
    uid = provision()
    host_key = Path('/run/usb-host.pub').read_text().strip()
    Path('/run/pty-hosts').write_text(''.join(f'[{addr}]:{unit.port} {host_key}\n' for addr in unit.hosts))
    other = Independent(uid,home,name,login)
    owner = s.launch()
    try:
        s.request('status','ok off')
        first = lifetime(s, controls,'initial',unit.hosts[0],uid,other)
        second = lifetime(s, controls,'fresh',unit.hosts[1],uid,other)
        record('fresh PTY invocation after cleanup',first != second)
        record('unchanged PAM and generic SSH',pam==Path('/etc/pam.d/sshd').read_bytes() and generic()==before)
    finally:
        print('PTY_END',unit.transport_clean(),unit.sessions(),unit.session_clean(),flush=True)
        unit.hold.unlink(missing_ok=True)
        owner.terminate()
        owner.wait(8)
    record('PTY owner stopped',owner.returncode==0 and not s.control.exists())
    other.confirm('owner stopped')
    other.finish()
    print('PTY-PASS')
