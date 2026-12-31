"""Fixed operations for the disposable systemd test guest. No authorization here."""
import os,sys,time,subprocess as sp,json,signal
from pathlib import Path

root=Path('/run')
kit=Path('/etc/usb-test')
link=Path('/sys/class/net/usb0')
if (os.geteuid()!=0 or os.uname().nodename!='phone' or
        'scratch_usb_net=1' not in Path('/proc/cmdline').read_text().split() or
        Path('/usb-test-initramfs').exists() or Path('/proc/1/comm').read_text().strip()!='systemd' or
        Path(__file__).resolve()!=kit/'network.py' or kit.stat().st_uid or kit.stat().st_mode & 0o022 or
        not (root/'synthetic-topology').is_file() or
        not {'lo','vpn','uplink','other'} <= {p.name for p in link.parent.iterdir()} <= {'lo','vpn','uplink','other','usb0'}):
    raise SystemExit('not the disposable network guest')
os.environ["PATH"]="/run/current-system/sw/bin"


def cmd(*args,data=None,check=True):
    if args[0]=='nft':args=('/run/nft',*args[1:])
    result=sp.run(args,input=data,text=True,capture_output=True,timeout=5)
    if check and result.returncode:raise RuntimeError((args,result.stderr))
    return result


# The harness installs exactly one fixed validator. Isolated Python (-I)
# omits the script directory when systemd calls network.py directly.
sys.path.insert(0, str(kit))
from usb_link import validate
from input_policy import role, LINK


def require_veth(dev):
    info=json.loads(cmd('ip','-j','-d','link','show',dev).stdout)[0]
    if info['linkinfo']['info_kind']!='veth':raise SystemExit('unexpected interface')


validate(require_veth, link)
for dev in ('vpn','uplink','other'):
    require_veth(dev)


def until(check):
    deadline=time.monotonic()+5
    while not check():
        if time.monotonic()>=deadline:raise TimeoutError('network action')
        time.sleep(.04)


def identity():
    validate(require_veth, link)
    try:
        value=int((link/'ifindex').read_text())
        if value>0 and int((link/'carrier').read_text())==1:return str(value)
    except (OSError,ValueError):pass
    return ''


def generation():
    token=identity()
    if not token:return ''
    return token+':'+(link/'carrier_down_count').read_text().strip()


server_ip='198.18.99.2'
phone_ip='192.168.137.2'
gateway='192.168.137.1'
legacy='172.16.42.1'
profile=Path('/run/systemd/network/05-role.network')
config='''[Match]
Name=usb0
[Network]
DHCPServer=no
LinkLocalAddressing=no
IPv6AcceptRA=no
DHCP=ipv4
[DHCPv4]
UseDNS=no
UseDomains=no
UseRoutes=no
UseGateway=no
UseNTP=no
UseHostname=no
AllowList=192.168.137.1
'''
def addresses():
    return [a['local'] for link in json.loads(cmd('ip','-j','-4','addr','show','dev','usb0').stdout) for a in link['addr_info']]


def switch(content):
    profile.parent.mkdir(parents=True,exist_ok=True)
    if content: profile.write_text(content)
    else: profile.unlink()
    cmd('networkctl','reload')
    # networkd reload already reconfigures changed profiles.


route=[server_ip+'/32','via',gateway,'dev','usb0']
neutral=config.replace('DHCP=ipv4','DHCP=no')


unit='usb-test-reverse.service'
root=Path('/run')
hold=profile.with_name('06-quarantine.network')
link=Path('/sys/class/net/usb0')
py='/run/current-system/sw/bin/python3'
deny='''destroy table inet quarantine
table inet quarantine {
 chain rx { type filter hook input priority -310; policy accept; iifname "usb0" counter drop; }
 chain tx { type filter hook output priority -310; policy accept;
   ip daddr 198.18.99.2 counter drop
   ip saddr 192.168.137.2 counter drop
   oifname "usb0" counter drop
 }
 chain transit { type filter hook forward priority -310; policy accept;
   iifname "usb0" drop
   oifname "usb0" drop
 }
}'''


def stamp(name,value):
    f=root/name
    tmp=f.with_suffix('.tmp')
    tmp.write_text(str(value))
    tmp.replace(f)


scope=('src',phone_ip,'dst',server_ip,'dport','=',':8080')


def sockets():
    return cmd('ss','-H4t',*scope).stdout.strip()


def routes():
    return cmd('ip','-4','route','show','exact',server_ip+'/32').stdout.strip()


def denied():
    rules=cmd('nft','-n','list','table','inet','quarantine').stdout
    return all(item in rules for item in ('hook input','hook output','hook forward',
        'ip daddr '+server_ip,'ip saddr '+phone_ip)) and rules.count('drop')==6


def link_rules():
    return cmd('nft','-n','list','chain','inet','usb_local','link_role').stdout


def clean_state():
    if not denied() or sockets() or routes() or profile.exists() or hold.read_text()!=neutral:return False
    if cmd('nft','list','table','inet','trial').stdout!=(root/'baseline').read_text():return False
    if link_rules()!=(root/'link-baseline').read_text():return False
    if cmd('ss','-Huln4','sport = :67').stdout:return False
    if not link.exists():return True
    lease_file=Path('/run/systemd/netif/leases')/(link/'ifindex').read_text().strip()
    return not addresses() and not lease_file.exists() and not cmd('ip','-4','route','show','dev','usb0').stdout


locked=neutral.replace('[Network]', '[Link]\nActivationPolicy=always-down\n[Network]')


def isolated():
    if profile.exists() or hold.read_text()!=locked or sockets() or routes():return False
    if not link.exists():return True
    flags=json.loads(cmd('ip','-j','link','show','usb0').stdout)[0]['flags']
    lease_file=Path('/run/systemd/netif/leases')/(link/'ifindex').read_text().strip()
    return 'UP' not in flags and not addresses() and not lease_file.exists()


def restore_trial():
    cmd('nft','-f','-',data=role(*LINK))


def revoke(attempt):
    errors=[]
    try:
        cmd('nft','-f','-',data=deny+'\n')
        if not denied():raise RuntimeError('deny not verified')
    except (OSError,RuntimeError,sp.SubprocessError) as exc:
        errors.append(str(exc))
        if link.exists():cmd('ip','link','set','dev','usb0','down',check=False)
    else:
        stamp('denied',time.monotonic_ns())
    fallback=bool(errors)
    try:
        if sockets():
            cmd('ss','-K','-4t',*scope)
    except (OSError,RuntimeError,sp.SubprocessError) as exc:
        errors.append(str(exc))
    try:
        if routes():
            cmd('ip','route','del',*route)
    except (OSError,RuntimeError,sp.SubprocessError) as exc:
        errors.append(str(exc))
    if not fallback:
        try:restore_trial()
        except (OSError,RuntimeError,sp.SubprocessError) as exc:errors.append(str(exc))
    hold.parent.mkdir(parents=True,exist_ok=True)
    hold.write_text(locked if fallback else neutral)
    profile.unlink(missing_ok=True)
    cmd('networkctl','reload')
    if fallback:
        if not isolated():raise RuntimeError('USB fallback not verified')
        print('USB fallback verified',flush=True)
    if errors:raise RuntimeError('; '.join(errors))
    if not clean_state():raise RuntimeError('postconditions')


def cleanup():
    (root/'clean').unlink(missing_ok=True)
    for attempt in range(3):
        try:
            revoke(attempt)
        except (OSError,RuntimeError,sp.SubprocessError) as exc:
            print('FAULT',attempt,str(exc)[:140],flush=True)
            stamp('retry',attempt+1)
            time.sleep(.35)
        else:
            stamp('clean',time.monotonic_ns())
            return
    raise RuntimeError('cleanup incomplete: release forbidden')


def wait_detach():
    # Only interface deletion, never timeout or carrier loss, ends quarantine.
    while not (root/'clean').exists() or link.exists():time.sleep(.025)
    if not clean_state() or link.exists():raise RuntimeError("release refused")
    cmd('nft','-f','-',data='destroy table inet quarantine\n')
    if link.exists():raise RuntimeError('link changed')
    hold.unlink()
    cmd('networkctl','reload')
    stamp('released',1)


def prepare():
    token=generation()
    if not token:raise RuntimeError('no carrier')
    hold.parent.mkdir(parents=True,exist_ok=True)
    hold.write_text(neutral)
    cmd('networkctl','reload')
    until(lambda:not addresses() and not cmd('ss','-Huln4','sport = :67').stdout)
    stamp('neutral',token)
    until(lambda:(root/'consent').exists())
    if generation()!=token:raise RuntimeError('link changed')
    cmd('nft','-f','-',data=role(f'ip saddr {gateway} udp sport 67 udp dport 68 accept'))
    switch(config)
    until(lambda:addresses()==[phone_ip])
    cmd('ip','route','add',*route)
    cmd('nft','-f','-',data=f'add rule inet usb_local link_role ip saddr {server_ip} ip daddr {phone_ip} tcp sport 8080 ct state established accept\n')
    stamp('active',token)
    signal.pause()


def running():
    return cmd('systemctl','is-active',unit,check=False).stdout.strip()=='active'


def state():
    if not hold.exists():
        return 'isolated' if profile.exists() or running() or routes() or sockets() else 'off'
    if not (root/'active').exists() or not running():return 'isolated'
    if (root/'active').read_text()!=generation() or addresses()!=[phone_ip]:return 'isolated'
    if not routes().startswith(server_ip+' via '+gateway+' dev usb0'):return 'isolated'
    return 'active'


def disable():
    cmd('systemctl','stop',unit,check=False)
    if running():return False
    if not hold.exists():return state()=='off'
    return (root/'clean').exists() and clean_state()


def enable():
    token=generation()
    if not token or state()!='off':return False
    for key in ('released','retry','neutral','active','clean','denied','consent'):
        (root/key).unlink(missing_ok=True)
    try:
        cmd('systemctl','start',unit)
        until(lambda:(root/'active').exists() or not running())
        if token==generation() and state()=='active':return True
    except (OSError,RuntimeError,sp.SubprocessError):pass
    disable()
    return False


def install():
    stub=root/'nft'
    stub.write_text('''#!/bin/sh
case " $* " in
  *' list '*) exec /run/current-system/sw/bin/nft "$@";;
esac
if test -e /run/outage; then echo rejected >> /run/rejections; exit 77; fi
exec /run/current-system/sw/bin/nft "$@"
''')
    stub.chmod(0o755)
    (root/'deny.nft').write_text(deny+'\n')
    (root/'systemd/system'/unit).write_text(f'''[Unit]
ConditionPathExists=!{hold}
[Service]
Type=exec
KillMode=control-group
TimeoutStopSec=6s
ExecStart={py} -I {kit}/network.py prepare
ExecStopPost=-/run/nft -f /run/deny.nft
ExecStopPost={py} -I {kit}/network.py cleanup
''')
    cmd('systemctl','daemon-reload')


if __name__=='__main__':
    if len(sys.argv)!=2:sys.exit(2)
    {'prepare':prepare,'cleanup':cleanup,'detach':wait_detach}[sys.argv[1]]()
