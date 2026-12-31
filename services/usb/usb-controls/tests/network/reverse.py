"""Exercise guest authorization over synthetic links, never a physical USB interface."""
import json
import os
from pathlib import Path
import signal
import socket
import subprocess as sp
import sys
import time

from guest import (CLIENT, SERVER, cases, cmd, echo, lease, peer, policy, procs,
                   record, snapshot, ssh_check, ssh_cmd, start, topology)

server_ip = '198.18.99.2'
translated = '198.18.99.1'
pc = peer('usb0')


def ready(prefix):
    proc = start(*prefix, sys.executable, '-c', SERVER)
    assert proc.stdout.readline().strip() == 'ready'


def grant(enabled, old_port=0):
    outbound = f'iifname "end" oifname "wan" ip saddr {phone_ip} ip daddr {server_ip} tcp dport 8080'
    allow = f'''{outbound} counter accept
        iifname "wan" oifname "end" ip saddr {server_ip} ip daddr {phone_ip} tcp sport 8080 ct state established counter accept''' if enabled else f'''{outbound} tcp sport {old_port} counter name oldflow drop
        {outbound} ct state new counter name fresh drop'''
    cmd(*pc, 'nft', '-f', '-', data=rules(allow))


def rules(allow):
    return f'''destroy table ip consent
    table ip consent {{
      counter oldflow {{ }}
      counter fresh {{ }}
      chain forward {{
        type filter hook forward priority filter; policy drop;
        {allow}
      }}
      chain post {{
        type nat hook postrouting priority srcnat; policy accept;
        oifname "wan" ip saddr {phone_ip} ip daddr {server_ip} tcp dport 8080 masquerade
      }}
    }}'''


phone_ip='192.168.137.2'
gateway='192.168.137.1'
legacy='172.16.42.1'
profile=Path('/run/systemd/network/05-role.network')
# Synthetic one-client responder, not ICS. Explicitly sends gateway and DNS options.
responder='''import socket,sys,struct
s=socket.socket(socket.AF_INET,socket.SOCK_DGRAM)
s.setsockopt(socket.SOL_SOCKET,socket.SO_BINDTODEVICE,b'end')
s.setsockopt(socket.SOL_SOCKET,socket.SO_BROADCAST,1)
s.bind(('',67))
print('ready',flush=True)
ip=socket.inet_aton
host=ip('192.168.137.1')
def opt(k,v): return bytes((k,len(v)))+v
while True:
    req,_=s.recvfrom(4096)
    opts=req[240:]
    while opts and opts[0] not in (53,255):
        opts=opts[1:] if not opts[0] else opts[2+opts[1]:]
    if len(opts)<3 or opts[2] not in (1,3):continue
    if sys.argv[1]=='silent':
        print('ignored',flush=True);continue
    kind=2 if opts[2]==1 else (6 if sys.argv[1]=='refuse' else 5)
    dst=ip('0.0.0.0' if kind==6 else '192.168.137.2')
    reply=bytes([2])+req[1:16]+dst+host+req[24:44]+bytes(192)+req[236:240]
    reply+=opt(53,bytes([kind]))+opt(54,host)
    if kind!=6:
        reply+=opt(1,ip('255.255.255.0'))+opt(3,host)+opt(6,host)+opt(51,struct.pack('!I',90))
    s.sendto((reply+bytes([255])).ljust(320,bytes(1)),('255.255.255.255',68))
    print({2:'offer',5:'ack',6:'nak'}[kind],flush=True)
'''


def addresses():
    return [a['local'] for link in json.loads(cmd('ip','-j','-4','addr','show','dev','usb0').stdout) for a in link['addr_info']]


def servers():
    return tuple(len(cmd(*p,'ss','-Huln4','sport = :67').stdout.splitlines()) for p in ([],pc))


def until(check):
    end=time.monotonic()+6
    while not check():
        if time.monotonic()>end:
            print('addresses',addresses(),servers(),cmd('networkctl','status','usb0',check=False).stdout)
            raise TimeoutError('transition')
        time.sleep(.08)


def protected():
    return [cmd('ip',f,'route','show','default').stdout for f in ('-4','-6')]+snapshot()[1:2]+snapshot()[3:]+[sorted(line.split(' (')[-1] for line in cmd('resolvectl','dns').stdout.splitlines()) if Path('/run/systemd/resolve/io.systemd.Resolve').exists() else '']


def probe(flow,tag):
    try:
        flow.sendall((tag+'\n').encode())
        return flow.recv(128)==f'::ffff:{translated} {tag}\n'.encode()
    except OSError:return False



def controls(label):
    echo(wireless,label+' wireless','::ffff:192.0.2.1 test')
    echo(sentinel,label+' VPN','test')
    record(label+' DNS defaults rules',protected()==guard)


def serve():
    cmd(*pc,'ip','-4','addr','flush','dev','end')
    cmd(*pc,'ip','addr','add',gateway+'/24','dev','end')
    server=start(*pc,sys.executable,'-c',responder,'serve')
    assert server.stdout.readline().strip()=='ready'
    grant(True)
    return server


def fresh():
    try:
        with socket.create_connection((server_ip,8080),.35) as sock:return probe(sock,'new')
    except OSError:return False


def detach(mode,server):
    cmd(*pc,'ip','link','del','end')
    net.wait_detach()
    record(mode+' only detach releases hold',not hold.exists() and not link.exists() and not cmd('nft','list','table','inet','quarantine',check=False).returncode==0)
    server.terminate();server.wait(3)
    grant(False,1)
    cmd('ip','link','add','usb0','type','veth','peer','name','end','netns','usb0')
    cmd('ip','link','set','usb0','up')
    cmd(*pc,'ip','link','set','end','up')
    cmd(*pc,'ip','addr','add','fd42::2/64','dev','end','nodad')
    until(lambda:servers()==(1,0) and addresses()==[legacy])
    addr=lease(mode)
    cmd(*pc,'ip','addr','add',addr+'/24','dev','end')
    ssh_check(mode+' restored','usb0',False)
    record(mode+' restored routes and firewall',snapshot()==baseline and cmd('nft','list','ruleset').stdout==rules_before)
    controls(mode+' restored')



root=Path('/run')
kit=Path('/etc/usb-test')
control=root/'usb-test/control'
link=Path('/sys/class/net/usb0')
hold=profile.with_name('06-quarantine.network')


def request(packet,expected,user='owner'):
    output=cmd(sys.executable,'-BS',str(kit/'guest-service.py'),user,packet,expected).stdout
    record(phase+' '+user+' '+packet+' -> '+expected,output.strip().endswith(' -> '+expected))


def launch():
    with (root/'owner.log').open('w') as out:
        proc=sp.Popen(['bash',str(kit/'guest-reverse')],stdout=out,stderr=sp.STDOUT)
    procs.append(proc)
    until(control.is_socket)
    return proc


def begin():
    # Separate synthetic computer starts DHCP only after phone drops its server.
    (root/'neutral').unlink(missing_ok=True)
    client=sp.Popen([sys.executable,'-BS',str(kit/'guest-service.py'),'owner','enable reverse','ok reverse'])
    procs.append(client)
    until(lambda:(root/'neutral').exists())
    record(phase+' neutral before handoff',servers()==(0,0))
    server=serve()
    net.stamp('consent',1)
    record(phase+' explicit grant',client.wait(12)==0 and net.state()=='active' and servers()==(0,1))
    request('status','ok reverse')
    flow=socket.create_connection((server_ip,8080),1)
    flow.settimeout(.35)
    record(phase+' live translated traffic',probe(flow,phase) and fresh())
    controls(phase+' live')
    return server,flow


def verify_stop(flow):
    record(phase+' verified stop',net.state()=='isolated' and net.clean_state() and (root/'clean').exists())
    record(phase+' old refused',not probe(flow,'queued-'+phase))
    record(phase+' new refused',not fresh())
    controls(phase+' stopped')


def locked():
    request('status','ok isolated')
    request('enable reverse','failed')
    record(phase+' still isolated',hold.exists() and net.clean_state() and not net.running() and not fresh())


def uptime():
    return float(Path('/proc/uptime').read_text().split()[0])


def expiry():
    global phase
    phase='expiry'
    before=uptime()
    server,flow=begin()
    lease=(root/'owner.log').read_text().splitlines()[-1]
    deadline=int(lease.split('deadline=')[1])
    record('32 second deadline',int(before)<=deadline-32<=int(uptime()))
    while uptime()<deadline-1.6:
        request('status','ok reverse')
        time.sleep(.55)
    record('live immediately before expiry',probe(flow,'near-expiry'))
    until(lambda:(root/'clean').exists())
    until(lambda:'reason=expiry' in (root/'owner.log').read_text())
    end=(root/'owner.log').read_text().splitlines()[-1]
    print('TIMING',lease,end,flush=True)
    record('original deadline enforced despite status', 'reason=expiry' in end and deadline<=int(end.split('at=')[1])<=deadline+3)
    verify_stop(flow)
    locked()
    detach(phase,server)
    request('status','ok off')
    return flow


def outage(old,owner):
    global phase
    phase='outage'
    server,flow=begin()
    record('expired stream remains dead',not probe(old,'stale-expiry'))
    old.close()
    intact=cmd('nft','list','ruleset').stdout
    net.stamp('outage',1)
    request('disable reverse','failed')
    rejects=(root/'rejections').read_text().splitlines()
    record('deny and retries rejected',len(rejects)>=4 and (root/'retry').read_text()=='3')
    for tag in ['immediate','persistent']:
        request('status','failed')
        request('enable reverse','failed')
        record(tag+' isolated without cleanup',not net.running() and net.isolated() and not (root/'clean').exists() and not (root/'released').exists())
        record(tag+' peer still serving',server.poll() is None and servers()==(0,1) and 'UP' in json.loads(cmd(*pc,'ip','-j','link','show','end').stdout)[0]['flags'])
        record(tag+' unchanged firewall',cmd('nft','list','ruleset').stdout==intact)
        record(tag+' old refused',not probe(flow,tag))
        record(tag+' new refused',not fresh())
        controls(tag)
        time.sleep(1.2)
    flow.close()
    owner.terminate()
    record('unresolved stop exits nonzero',owner.wait(5)!=0)
    log=(root/'owner.log').read_text()
    print(log)
    record('no false revocation','REVOCATION FAILED session=2 reason=disable' in log and 'REVOKED session=2' not in log)
    record('destination received only granted bytes',(root/'received').read_text().splitlines()==['disable','new','listener','new','expiry','new','near-expiry','outage','new'])


def exercise():
    global phase
    phase='initial'
    owner=launch()
    request('status','ok off')
    request('enable reverse','inaccessible','other')
    request('enable reverse','denied','root')
    request('enable disk','invalid')
    record('rejected calls made no changes',net.state()=='off' and snapshot()==baseline and cmd('nft','list','ruleset').stdout==rules_before)
    phase='disable'
    server,old=begin()
    request('disable reverse','ok isolated')
    verify_stop(old)
    locked()
    cmd(*pc,'ip','link','set','end','down')
    until(lambda:not net.identity())
    cmd(*pc,'ip','link','set','end','up')
    until(net.identity)
    phase='carrier restored'
    locked()
    detach('disable',server)
    request('status','ok off')
    phase='listener'
    server,flow=begin()
    record('old stream refused across fresh grant',not probe(old,'stale'))
    old.close()
    children=Path(f'/proc/{owner.pid}/task/{owner.pid}/children').read_text().split()
    listener,=[int(c) for c in children if b'serve-reverse' in Path(f'/proc/{c}/cmdline').read_bytes().split(bytes(1))]
    os.kill(listener,signal.SIGKILL)
    owner.wait(10)
    record('listener socket removed',not control.exists())
    verify_stop(flow)
    owner=launch()
    locked()
    record('destination received no stale bytes',(root/'received').read_text().splitlines()==['disable','new','listener','new'])
    flow.close()
    detach('listener',server)
    outage(expiry(),owner)


try:
    # Block USB SSH before the test interface exists, until the adapter installs
    # its closed gate. The reverse trial restores its own baseline afterwards.
    cmd('nft', '-f', '-', data='''table inet usb_ssh {
        chain bootstrap { type filter hook input priority -310; policy accept;
            iifname "usb0" tcp dport 22 drop
        }
    }''')
    policy()
    topology()
    (root/'synthetic-topology').touch(exist_ok=False)
    import network as net
    net.install()
    sentinel=start(*ssh_cmd('vpn','fd45::1'),'cat')
    ready(peer('uplink'))
    wireless=start(sys.executable,'-c',CLIENT,'192.0.2.2')
    addr=lease('initial')
    cmd(*pc,'ip','addr','add',addr+'/24','dev','end')
    guard=protected()
    (root/'ssh-peer').write_text(addr)
    (root/'forward-peer').write_text(addr)
    if sys.argv[1:] == ['dual']:
        import dual_trial
        try:
            dual_trial.scenario(controls)
        finally:
            for name in ('forward-events', 'dual-owner.log'):
                if (root/name).exists(): print((root/name).read_text())
        Path('/run/cases.json').write_text(json.dumps(cases))
        sys.exit(0)
    import forward_trial
    try:
        forward_trial.scenario(controls)
    finally:
        for name in ('forward-events', 'forward-owner.log'):
            if (root/name).exists(): print((root/name).read_text())
    import ssh_trial
    try:
        ssh_trial.scenario(controls)
    finally:
        if ssh_trial.owner_log.exists(): print(ssh_trial.owner_log.read_text())
    ssh_check('baseline','usb0',False)
    assert guard[-1]
    baseline=snapshot()
    fw=cmd('nft','list','table','inet','trial').stdout
    net.stamp('baseline',fw)
    net.stamp('link-baseline',net.link_rules())
    rules_before=cmd('nft','list','ruleset').stdout
    controls('baseline')
    cmd('ip','netns','add','outside')
    cmd(*pc,'ip','link','add','wan','type','veth','peer','name','wanpeer','netns','outside')
    for ns,dev,ip in [('usb0','wan',translated),('outside','wanpeer',server_ip)]:
        cmd('ip','-n',ns,'addr','add',ip+'/30','dev',dev)
        cmd('ip','-n',ns,'link','set',dev,'up')
    grant(False,1)
    cmd(*pc,'sysctl','-w','net.ipv4.ip_forward=1')
    SERVER=SERVER.replace('            self.wfile.write', '            with open("/run/received","ab") as out: out.write(line)\n            self.wfile.write')
    ready(peer('outside'))
    exercise()
    Path('/run/cases.json').write_text(json.dumps(cases))
finally:
    for proc in procs:proc.terminate()
