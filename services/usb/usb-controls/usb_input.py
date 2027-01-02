"""Pure nftables transactions for a single local input boundary.

A trusted adapter provisions the interface and per-owner endpoint allowlists.
Requests select an existing owner, never rule text or addresses. Submit each
transaction in one nft batch. No device discovery or service defaults here.
"""
from dataclasses import dataclass
from ipaddress import ip_address
import re


@dataclass(frozen=True, order=True)
class Endpoint:
    source: str
    destination: str
    transport: str
    port: int

    def rule(self):
        if type(self.port) is not int or not 1 <= self.port <= 65535:
            raise ValueError('invalid port')
        if type(self.transport) is not str or self.transport not in ('tcp', 'udp'):
            raise ValueError('invalid transport')
        addresses = []
        for value in (self.source, self.destination):
            if type(value) is not str or '%' in value:
                raise ValueError('expected a literal address')
            addr = ip_address(value)
            if addr.is_multicast or addr.is_unspecified or addr.is_loopback or getattr(addr, 'ipv4_mapped', None):
                raise ValueError('expected unicast endpoints')
            addresses.append(addr)
        src, dst = addresses
        if src.version != dst.version:
            raise ValueError('mixed address families')
        family = 'ip' if src.version == 4 else 'ip6'
        return f'{family} saddr {src} {family} daddr {dst} {self.transport} dport {self.port} accept'


def selector(interface):
    if type(interface) is not str or not re.fullmatch(r'[A-Za-z0-9_][A-Za-z0-9_.-]{0,14}', interface):
        raise ValueError('invalid interface')
    return f'iifname "{interface}"'


def slot(owner):
    if type(owner) is not str or not re.fullmatch(r'[a-z][a-z0-9_]{0,31}', owner):
        raise ValueError('invalid owner')
    return 'grant_' + owner


def owner_chains(slots):
    return [lease_set(name) for name in slots] + [f' chain {name} {{ }}' for name in slots]


def boundary(interface, owners=()):
    """Exclusive install: do not append to or adopt a pre-existing table."""
    slots = sorted(slot(owner) for owner in owners)
    if len(slots) != len(set(slots)):
        raise ValueError('duplicate owner')
    lines = ['create table inet usb_local', 'table inet usb_local {', ' chain link_role { }']
    lines.extend(owner_chains(slots))
    lines.extend([' chain usb_only {', '  jump link_role'])
    lines.extend(f'  jump {name}' for name in slots)
    lines.extend(['  drop', ' }', ' chain inbound {',
                  '  type filter hook input priority -50; policy accept;',
                  f'  {selector(interface)} jump usb_only', ' }', '}', ''])
    return '\n'.join(lines)


@dataclass(frozen=True)
class Grant:
    owner: str
    approved: tuple[Endpoint, ...]

    def __post_init__(self):
        slot(self.owner)
        if type(self.approved) is not tuple or not self.approved or any(type(e) is not Endpoint for e in self.approved):
            raise ValueError('missing endpoint approval')
        if len(set(self.rules())) != len(self.approved):
            raise ValueError('duplicate endpoint')

    def rules(self):
        return tuple(f'iifname @live_{slot(self.owner)} {rule}' for rule in sorted(e.rule() for e in self.approved))

    def revoke(self):
        return (f'flush chain inet usb_local {slot(self.owner)}\n'
                f'flush set inet usb_local live_{slot(self.owner)}\n')

    def enable(self, interface, ms):
        prefix = f'add rule inet usb_local {slot(self.owner)} '
        install = f'add element inet usb_local live_{slot(self.owner)} {member(interface, ms)}\n'
        return self.revoke() + install + ''.join(prefix + rule + '\n' for rule in self.rules())

    def matches(self, listing, active):
        """Strict numeric `nft -n list chain` readback, not grant authorization."""
        expected = ('table inet usb_local {', f'chain {slot(self.owner)} {{',
                    *(self.rules() if active else ()), '}', '}')
        return tuple(line.strip() for line in listing.splitlines() if line.strip()) == expected


def remaining_ms(deadline, now_ns):
    """Use an absolute whole-second boot deadline; never encode zero (permanent)."""
    if type(deadline) is not int or type(now_ns) is not int or now_ns < 0:
        raise ValueError('invalid clock')
    left = (deadline * 1_000_000_000 - now_ns) // 1_000_000
    if not 1 <= left <= 2**31 - 1:
        raise ValueError('expired or unrepresentable lease')
    return left


def lease_set(name):
    return f' set live_{name} {{ type ifname; flags timeout; }}'


def member(interface, ms):
    selector(interface)
    if type(ms) is not int or not 1 <= ms <= 2**31 - 1:
        raise ValueError('invalid timeout')
    return f'{{ "{interface}" timeout {ms}ms }}'
