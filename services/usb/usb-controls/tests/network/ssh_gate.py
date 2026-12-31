"""USB SSH enforcement in the NIC-free test VM. The shared owner grants access."""
from ipaddress import IPv4Address, IPv4Network
from pathlib import Path

# Import verifies the boot marker, systemd, synthetic topology and veth kinds.
import network as net
from input_policy import service, DEVICE
from usb_input import remaining_ms, lease_set, member
from lease_readback import membership, boot_ns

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


def policy(deadline=None):
    # The later input chain deliberately trusts usb0, port 22 and established
    # flows. Drop first, including packets belonging to existing sessions.
    incoming = outgoing = ''
    if deadline is not None:
        incoming = f'''iifname @live_guard ip saddr {peer} ip daddr 172.16.42.1 accept
            iifname @live_guard ip6 saddr fd42::2 ip6 daddr fd42::1 accept'''
        outgoing = f'''oifname @live_guard ip daddr {peer} ip saddr 172.16.42.1 accept
            oifname @live_guard ip6 daddr fd42::2 ip6 saddr fd42::1 accept'''
    update, guard = admission.revoke(), ''
    if deadline is not None:
        ms = remaining_ms(deadline, boot_ns())
        if ms > 100000:
            raise ValueError('outside guest lease range')
        update = admission.enable(DEVICE, ms)
        guard = f'add element inet usb_ssh live_guard {member(DEVICE, ms)}\n'
    net.cmd('nft', '-f', '-', data=update + f'''destroy table inet usb_ssh
    table inet usb_ssh {{
        {lease_set("guard")}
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
    }}\n''' + guard)


def live(table, name):
    text = net.cmd('nft', '-n', 'list', 'set', 'inet', table, name).stdout
    return membership(text, table, name)


def timers():
    return live('usb_local', 'live_grant_ssh'), live('usb_ssh', 'live_guard')


def state():
    rules = net.cmd('nft', '-n', 'list', 'table', 'inet', 'usb_ssh').stdout
    if not all(item in rules for item in ('jump check_in', 'jump check_out', 'hook input', 'hook output')):
        return 'isolated'
    listing = net.cmd('nft', '-n', 'list', 'chain', 'inet', 'usb_local', 'grant_ssh').stdout
    if not admission.matches(listing, marker.exists()):
        return 'isolated'
    local, guard = timers()
    if not marker.exists():
        if local or guard:
            return 'isolated'
        return 'off' if 'ip saddr' not in rules and 'ip6 saddr' not in rules else 'isolated'
    if not local or not guard or local[0] != guard[0]:
        return 'isolated'
    if rules.count('iifname @live_guard ') != 2 or rules.count('oifname @live_guard ') != 2:
        return 'isolated'
    token = net.generation()
    if token and marker.read_text() == token and 'ip saddr' in rules and 'ip6 saddr' in rules:
        return 'active'
    return 'isolated'


def disable():
    policy()
    marker.unlink(missing_ok=True)
    sockets(destroy=True)
    if sockets() or state() != 'off':
        raise RuntimeError('USB SSH cleanup incomplete')


def enable(deadline):
    token = net.generation()
    if not token or state() != 'off' or sockets():
        raise RuntimeError('USB SSH not ready')
    try:
        policy(deadline)
        remaining_ms(deadline, boot_ns())
        marker.write_text(token)
        if state() != 'active':
            raise RuntimeError('USB SSH grant interrupted')
    except Exception:
        disable()
        raise
