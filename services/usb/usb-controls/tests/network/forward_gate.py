"""Fixed synthetic destinations only. No client data reaches nft or networkd."""
from pathlib import Path

# Check VM identity and actual veth topology before doing any work.
import network as net

profile = Path('/run/systemd/network/10-usb.network.d/90-forward.conf')
active = Path('/run/forward-active')
serial = Path('/run/forward-serial')
base = Path('/run/forward-base')


def advertisement(enabled):
    options = 'EmitRouter=yes\nEmitDNS=yes\nDNS=192.0.2.2' if enabled else 'EmitRouter=no\nEmitDNS=no'
    # The base VM disables link-local addresses. Neighbour discovery for a
    # forwarded reply needs one when the peer is no longer in the cache.
    return '[Network]\nAddress=fe80::1/64\n[DHCPServer]\nDefaultLeaseTimeSec=24\nMaxLeaseTimeSec=24\n' + options + '\n'


def advertise(enabled):
    profile.parent.mkdir(parents=True, exist_ok=True)
    profile.write_text(advertisement(enabled))
    net.cmd('networkctl', 'reload')
    net.cmd('networkctl', 'reconfigure', 'usb0')


def rules(grant):
    # The existing trial forward chain has policy drop. Replace its exceptions
    # and NAT together. An established TCP flow cannot acquire a new grant mark.
    lines = ['flush chain inet trial forward', 'flush chain inet trial post']
    if grant:
        for family, client, target in [('ip', '172.16.42.0/24', '192.0.2.2'),
                                       ('ip6', 'fd42::/64', 'fd43::2')]:
            out = f'iifname "usb0" oifname "uplink" {family} saddr {client} {family} daddr {target}'
            back = f'iifname "uplink" oifname "usb0" {family} saddr {target} {family} daddr {client}'
            add = 'add rule inet trial forward '
            lines += [
                f'{add}{out} tcp dport 8081 tcp flags & (syn|ack) == syn ct state new ct mark set {grant}',
                f'{add}{out} tcp dport 8081 ct mark {grant} accept',
                f'{add}{back} tcp sport 8081 ct state established ct mark {grant} accept',
                f'{add}{out} tcp dport 8081 ct mark != {grant} counter drop',
                f'add rule inet trial post {out} masquerade',
            ]
            if family == 'ip':
                lines += [f'{add}{out} udp dport 53 accept',
                          f'{add}{back} udp sport 53 ct state established accept']
    net.cmd('nft', '-f', '-', data='\n'.join(lines) + '\n')


def installed():
    return net.cmd('nft', '-n', '-s', 'list', 'table', 'inet', 'trial').stdout


def state():
    if not active.exists():
        return 'off' if installed() == base.read_text() and profile.read_text() == advertisement(False) else 'isolated'
    if (net.generation() != active.read_text() or profile.read_text() != advertisement(True) or
            installed() != Path('/run/forward-rules').read_text()):
        return 'isolated'
    return 'active'


def disable():
    rules(0)  # Revoke both directions before telling DHCP to withdraw options.
    active.unlink(missing_ok=True)
    advertise(False)
    if state() != 'off':
        raise RuntimeError('forward not closed')


def enable():
    token = net.generation()
    if not token or state() != 'off':
        raise RuntimeError('not ready')
    grant = int(serial.read_text()) + 1 if serial.exists() else 1
    serial.write_text(str(grant))
    advertise(True)
    rules(grant)
    net.stamp('forward-rules', installed())
    net.stamp('forward-active', token)
    if state() != 'active':
        raise RuntimeError('grant interrupted')
