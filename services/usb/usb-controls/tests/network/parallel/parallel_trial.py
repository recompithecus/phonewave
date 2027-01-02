"""A second interactive login on generic SSH; it exits through its own shell."""
from pathlib import Path
import json
import os
import re
import select
import time

from guest import record,cmd
import connection
import usb_unit as unit


class Independent:
    def __init__(self, uid, home, name, login):
        key = '/run/trial-vpn'
        host = '203.0.113.1'
        cmd('ssh-keygen','-q','-t','ed25519','-N','','-f',key)
        # Only this ephemeral account, this VPN peer, PTY and public key.
        cmd('install','-d','-m','700','-o',name,'-g',name,home+'/.ssh')
        public = Path(key+'.pub').read_text()
        auth = Path(home,'.ssh','authorized_keys')
        with auth.open('x') as out:
            out.write('restrict,pty,from="203.0.113.2" '+public)
        auth.chmod(0o644)
        with Path('/run/pty-hosts').open('a') as out:
            out.write(host+' '+Path('/etc/ssh/ssh_host_ed25519_key.pub').read_text())
        self.client,self.shell,self.sid = login(uid,host,'vpn','vpn',key,22)
        self.scope = f'/user.slice/user-{uid}.slice/session-{self.sid}.scope'
        self.uid = uid
        self.saved = self.evidence()
        assert self.saved[1][1]
        self.confirm('before USB')

    def evidence(self):
        proc = Path('/proc',str(self.shell))
        assert proc.stat().st_uid==self.uid and (proc/'cgroup').read_text().strip()=='0::'+self.scope
        assert self.sid in unit.sessions() and self.client.poll() is None
        rows = cmd('ss','-Hntp','src','203.0.113.1','dst','203.0.113.2','sport','=',':22').stdout.splitlines()
        assert len(rows)==1
        socket = connection.identity(rows[0],self.scope)
        # Snapshot the independent login and its user manager without controlling either.
        manager = cmd('systemctl','show',f'user@{self.uid}.service','-p','InvocationID','-p','MainPID').stdout
        assert 'MainPID=0\n' not in manager and 'InvocationID=' in manager
        return connection.proc_id(self.shell),socket,manager

    def confirm(self,phase,usb=None):
        assert self.evidence()==self.saved
        if usb:
            assert set(unit.sessions())=={self.sid,usb} and usb!=self.sid
        else:
            assert unit.sessions()==[self.sid]
        self.client.stdin.write("printf 'LIVE-%s:%s:OK\\n' \"$$\" \"$XDG_SESSION_ID\"\n")
        self.client.stdin.flush()
        token = f'LIVE-{self.shell}:{self.sid}:OK'.encode()
        end = time.monotonic()+2
        data = b''
        while time.monotonic()<end and len(data)<8192 and token not in data:
            if select.select([self.client.stdout],[],[],.1)[0]:
                chunk = os.read(self.client.stdout.fileno(),4096)
                if not chunk:
                    break
                data += chunk
        print('INDEPENDENT',json.dumps(dict(phase=phase,scope=self.scope,shell=self.shell,
              inode=self.saved[1][0],responsive=token in data,usb_session=usb)),flush=True)
        record('same-account VPN PTY and manager preserved: '+phase,token in data)

    def finish(self):
        self.client.stdin.write('exit 0\n')
        self.client.stdin.flush()
        record('independent login exited itself',self.client.wait(5)==0)
