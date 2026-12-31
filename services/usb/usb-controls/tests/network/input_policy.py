"""Input chain for the isolated guest, independent of forwarding."""

INPUT = '''      chain input {
        type filter hook input priority filter; policy accept;
        iifname "usb0" tcp dport 22 accept
        iifname "vpn" tcp dport 22 accept
        iifname "usb0" meta nfproto ipv4 udp dport 67 accept
        iifname "usb0" icmpv6 type { nd-neighbor-solicit, nd-neighbor-advert } accept
        iifname "usb0" drop
        tcp dport 22 drop
      }
'''
