"""USB SSH enforcement in the NIC-free test VM. The shared owner grants access."""
from ipaddress import IPv4Address, IPv4Network
from pathlib import Path

# Import verifies the boot marker, systemd, synthetic topology and veth kinds.
import network as net
from input_policy import service

marker = Path('/run/ssh-grant')
peer = IPv4Address(Path('/run/ssh-peer').read_text())
if peer not in IPv4Network('172.16.42.0/24') or not 10 <= int(peer) % 256 <= 29:
    raise SystemExit('unexpected synthetic peer')

admission = service('ssh', peer, 22)

# Include mapped addresses for a dual-stack listening socket. Never select
# unrelated SSH sessions by port alone, nor all traffic on either host.
pairs = (('-4', '172.16.42.1', str(peer)), ('-6', '[fd42::1]', '[fd42::2]'),
         ('-6', '[::ffff:172.16.42.1]', f'[::ffff:{peer}]'))


def sockets(destroy=False):
    rows = []
    for family, local, remote in pairs:
        options = ['-K'] if destroy else []
        result = net.cmd('ss', family, '-Hnt', *options, 'src', local, 'dst', remote, 'sport', '=', ':22')
        rows.extend(result.stdout.splitlines())
    return list(dict.fromkeys(row for row in rows if row.startswith('ESTAB')))


def policy(opened):
    # The later input chain deliberately trusts usb0, port 22 and established
    # flows. Drop first, including packets belonging to existing sessions.
    incoming = outgoing = ''
    if opened:
        incoming = f'''ip saddr {peer} ip daddr 172.16.42.1 accept
            ip6 saddr fd42::2 ip6 daddr fd42::1 accept'''
        outgoing = f'''ip daddr {peer} ip saddr 172.16.42.1 accept
            ip6 daddr fd42::2 ip6 saddr fd42::1 accept'''
    update = admission.enable() if opened else admission.revoke()
    net.cmd('nft', '-f', '-', data=update + f'''destroy table inet usb_ssh
    table inet usb_ssh {{
        chain check_in {{
            {incoming}
            drop
        }}
        chain check_out {{
            tcp flags & rst == rst accept
            {outgoing}
            drop
        }}
        chain inbound {{
            type filter hook input priority -310; policy accept;
            iifname "usb0" tcp dport 22 jump check_in
        }}
        chain outbound {{
            type filter hook output priority -310; policy accept;
            oifname "usb0" tcp sport 22 jump check_out
        }}
    }}''')


def state():
    rules = net.cmd('nft', '-n', 'list', 'table', 'inet', 'usb_ssh').stdout
    if not all(item in rules for item in ('jump check_in', 'jump check_out', 'hook input', 'hook output')):
        return 'isolated'
    listing = net.cmd('nft', '-n', 'list', 'chain', 'inet', 'usb_local', 'grant_ssh').stdout
    if not admission.matches(listing, marker.exists()):
        return 'isolated'
    if not marker.exists():
        return 'off' if 'ip saddr' not in rules and 'ip6 saddr' not in rules else 'isolated'
    token = net.generation()
    if token and marker.read_text() == token and 'ip saddr' in rules and 'ip6 saddr' in rules:
        return 'active'
    return 'isolated'


def disable():
    policy(False)
    marker.unlink(missing_ok=True)
    sockets(destroy=True)
    if sockets() or state() != 'off':
        raise RuntimeError('USB SSH cleanup incomplete')


def enable():
    token = net.generation()
    if not token or state() != 'off' or sockets():
        raise RuntimeError('USB SSH not ready')
    policy(True)
    try:
        marker.write_text(token)
        if state() != 'active':
            raise RuntimeError('USB SSH grant interrupted')
    except Exception:
        disable()
        raise
