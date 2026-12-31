"""The disposable guest supplies link roles, addresses and service policy."""
from usb_input import boundary, Endpoint, Grant

DEVICE = 'usb0'
LINK = ('meta nfproto ipv4 udp dport 67 accept',
        'icmpv6 type { nd-neighbor-solicit, nd-neighbor-advert } accept')


def role(*rules):
    return 'flush chain inet usb_local link_role\n' + ''.join(
        f'add rule inet usb_local link_role {rule}\n' for rule in rules)


def service(owner, address, port):
    return Grant(owner, (Endpoint(str(address), '172.16.42.1', 'tcp', port),
                         Endpoint('fd42::2', 'fd42::1', 'tcp', port)))


USB = boundary(DEVICE, ('ssh', 'fixture')) + role(*LINK)
# USB admission lives entirely in usb_local. Keep the synthetic non-USB SSH policy.
INPUT = '''      chain input {
        type filter hook input priority filter; policy accept;
        iifname "vpn" tcp dport 22 accept
        iifname != "usb0" tcp dport 22 drop
      }
'''

if __name__ == '__main__':
    print(USB, end='')
