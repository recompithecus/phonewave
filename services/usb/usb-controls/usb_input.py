"""Generate local USB input rules only. No execution, discovery or device policy."""
import re


def selector(interface):
    if type(interface) is not str or not re.fullmatch(r'[A-Za-z0-9_][A-Za-z0-9_.-]{0,14}', interface):
        raise ValueError('invalid interface')
    return f'iifname "{interface}"'


def boundary(interface, exceptions):
    return f'''table inet usb_local {{
 chain usb_only {{
  {exceptions}
  drop
 }}
 chain inbound {{
  type filter hook input priority -50; policy accept;
  {selector(interface)} jump usb_only
 }}
}}
'''
