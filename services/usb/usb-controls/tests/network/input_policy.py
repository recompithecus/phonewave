"""The disposable guest supplies link roles, addresses and service policy."""
from usb_input import boundary, selector

DEVICE = 'usb0'
LINK = ('meta nfproto ipv4 udp dport 67 accept',
        'icmpv6 type { nd-neighbor-solicit, nd-neighbor-advert } accept')
ENTRY = selector(DEVICE)
USB = boundary(DEVICE, '\n  '.join((*LINK, 'tcp dport 22 return')))
INPUT = f'''      chain input {{
        type filter hook input priority filter; policy accept;
        {ENTRY} tcp dport 22 accept
        iifname "vpn" tcp dport 22 accept
        {ENTRY} {LINK[0]}
        {ENTRY} {LINK[1]}
        {ENTRY} drop
        tcp dport 22 drop
      }}
'''

if __name__ == '__main__':
    print(USB, end='')
