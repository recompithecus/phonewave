"""Default synthetic usb0: deletion is valid, substitution is not."""
import json


def validate(cmd, link):
    if link.exists():
        info = json.loads(cmd('ip', '-j', '-d', 'link', 'show', 'usb0').stdout)[0]
        if info['linkinfo']['info_kind'] != 'veth':
            raise SystemExit('unexpected interface')
