"""Verify service and transport teardown under backpressure in the guarded VM."""
import json
from pathlib import Path
import re
from guest import cmd, peer, record
import usb_unit as unit


def generic():
    return (cmd('systemctl','show','sshd','-p','MainPID','-p','InvocationID').stdout,
            cmd('ss','-Hlntp','sport','=',':22').stdout)


def inspect(phase):
    members = [int(v) for v in (unit.group/'cgroup.procs').read_text().split()]
    sockets = unit.sockets()
    owners = []
    for row in sockets:
        pids = list(map(int,re.findall(r'pid=(\d+),',row)))
        assert pids and set(pids) <= set(members), row
        owners.extend(pids)
    commands = []
    for pid in members:
        proc = Path('/proc',str(pid))
        assert (proc/'cgroup').read_text().strip()=='0::'+unit.base
        name = (proc/'comm').read_text().strip()
        if b'/run/ssh-echo.py' in (proc/'cmdline').read_bytes().split(b'\0'):
            name = 'echo-command'
        commands.append(name)
        print('MEMBER',json.dumps(dict(phase=phase,pid=pid,command=name,owns_socket=pid in owners)))
    record(phase+' confined listeners, transports and forced commands',
           unit.ready() and len(sockets)==4 and commands.count('echo-command')==2
           and sum(c.startswith('sshd') for c in commands)>=2)
    return members


def exercise(s, controls):
    before = generic()
    print('GENERIC',before)
    record('generic wildcard SSH still present', ':22' in before[1])
    owner = s.launch()
    s.request('status','ok off')
    s.request('enable ssh','ok ssh')
    clients = s.streams('first')
    prior = inspect('first')
    old_id = unit.prop('InvocationID')
    controls('first')
    s.stall(clients)
    print('QUEUED',unit.sockets())
    unit.hold.touch()
    s.request('disable ssh','failed')
    s.request('enable ssh','failed')
    record('closed before deferred stop, regrant refused', s.gate.timers()==(None,None)
           and unit.ready() and unit.prop('InvocationID')==old_id and not s.gate.marker.exists())
    controls('held')
    unit.hold.unlink()
    s.net.until(unit.clean)
    s.request('status','ok off')
    print('CLEAN',unit.prop('ActiveState'),unit.group.exists(),unit.sockets())
    record('no old cgroup members or TCP state',unit.clean() and all(not Path('/proc',str(p)).exists() for p in prior))
    s.push.unlink()
    cmd(*peer('usb0'),'nft','delete','table','inet','stall')
    s.request('enable ssh','ok ssh')
    fresh = s.streams('fresh')
    inspect('fresh')
    record('new service invocation',unit.prop('InvocationID') != old_id)
    record('no queued data after regrant',all(c.wait(5)==255 and not c.stdout.read() for c in clients)
           and s.received.read_text().splitlines()==['test']*4)
    s.request('disable ssh','ok off')
    record('normal revoke cleans both families',unit.clean() and all(c.wait(5)==255 for c in fresh))
    controls('final')
    record('generic sshd listeners and invocation unchanged',generic()==before)
    owner.terminate()
    record('clean owner stop',owner.wait(6)==0 and not s.control.exists())
    print('UNIT-PASS')
